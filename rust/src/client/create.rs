//! new folders, documents and templates, and the options of a new document

use super::commit::{Edit, Mutation, NewItem, edit_metadata};
use super::{Client, Start};
use crate::entities::{
    Destination, DocumentBody, DocumentKind, DocumentRef, FolderRef, ItemFile, ItemId, ItemKind,
    ItemRef, PageId, Parent, TemplateRef,
};
use crate::error::{Conflicted, CreateDocumentError, CreateError, Error, Result};
use crate::files::field::{line_height, set_zoom};
use crate::files::{
    BackgroundFilter, BookInfo, CoverPage, DocumentContent, DocumentFields, FolderContent,
    Nullable, Orientation, Tag, Tags, TextAlignment, Zoom,
};
use crate::files::{FileName, FileRole};
use crate::files::{Metadata, Template};
use crate::kind::Kind;
use crate::platform::{BodyFailure, Platform};
use crate::raw::index::role_of;
use crate::raw::stage_files_index;
use crate::raw::{BlobName, RootIndex, SchemaVersion, SendBodyError, StagedBlob};
use serde_json::{Map, Value};
use std::sync::Arc;

impl<P: Platform> Client<P> {
    /// create a pdf or epub document under `parent`, which may be the trash
    ///
    /// # Errors
    /// [`CreateDocumentError::ParentNotFound`] if the folder no longer exists,
    /// [`CreateDocumentError::Body`] if the platform could not read `body`,
    /// [`CreateDocumentError::Unavailable`] if the store does not hold a stored `body`, and
    /// [`Error::GenerationConflict`] if the retries ran out.
    pub async fn create_document(
        &self,
        name: &str,
        body: DocumentBody<'_, P::Body>,
        parent: impl Into<Destination>,
        options: &DocumentOptions<'_>,
    ) -> std::result::Result<DocumentRef, CreateDocumentError<P::Error>> {
        let parent = parent.into();
        let (kind, body, folder) = (body.kind(), body.to_body(), folder_of(parent));
        let parent = Parent::from(parent);
        // minted outside the retry, so a lost race re-sends the same document under the same id
        let id = ItemId::mint();
        let file_name = FileName::Role(FileRole::Body(kind));
        // hashed first, as the small files hold its size; then sent beside them, not ahead
        let hashes = self
            .raw
            .hash_body(body)
            .await
            .map_err(|failure| match failure {
                BodyFailure::Platform(error) => CreateDocumentError::Body(error),
                BodyFailure::Unavailable(hash) => CreateDocumentError::Unavailable(hash),
            })?;
        let files = self.stage_document(
            id,
            name,
            usize::try_from(hashes.size).unwrap_or(usize::MAX),
            kind.into(),
            parent,
            options,
        );
        let sent = ItemFile::new(id, file_name.clone(), hashes.sha256, hashes.size);
        let sending = async {
            self.raw
                .send_body(id, &file_name, body, &hashes)
                .await
                .map_err(|error| match error {
                    SendBodyError::Unavailable(hash) => CreateDocumentError::Unavailable(hash),
                    SendBodyError::Account(error) => CreateDocumentError::Account(error),
                })
        };
        self.commit_new_item_beside(id, folder, (files, vec![sent]), sending, |parent, index| {
            let listed = parent_listed(parent, &index);
            std::future::ready(
                listed.map_err(|parent| CreateDocumentError::ParentNotFound { parent }),
            )
        })
        .await
    }

    /// a new document's `.metadata`, `.content` and `.pagedata`, for a body of `size` bytes
    fn stage_document(
        &self,
        id: ItemId,
        name: &str,
        size: usize,
        file_type: DocumentKind,
        parent: Parent,
        options: &DocumentOptions<'_>,
    ) -> Vec<StagedBlob> {
        let mut metadata = Metadata::new_item(name, parent, ItemKind::Document);
        let now = metadata.last_modified();
        metadata.fields_mut().starred = options.starred;
        let content = document_content(file_type, size, now, options, PageId::mint());
        vec![
            self.raw
                .stage_text(id, FileRole::Metadata.into(), metadata.to_bytes()),
            self.raw
                .stage_text(id, FileRole::Content.into(), content.to_bytes()),
            self.raw
                .stage_text(id, FileRole::PageData.into(), "\n".to_owned()),
        ]
    }

    /// create a folder under `parent`, which may be the trash
    ///
    /// # Errors
    /// [`CreateError::ParentNotFound`] if the folder no longer exists, and
    /// [`Error::GenerationConflict`] if the retries ran out.
    pub async fn create_folder(
        &self,
        name: &str,
        parent: impl Into<Destination>,
    ) -> std::result::Result<FolderRef, CreateError<P::Error>> {
        let parent = parent.into();
        let folder = folder_of(parent);
        let id = ItemId::mint();
        let metadata = Metadata::new_item(name, parent.into(), ItemKind::Folder);
        let files = self.stage_folder_files(id, &metadata);
        self.commit_new_item(id, folder, files, |parent, index| {
            std::future::ready(folder_listed(parent, &index))
        })
        .await
    }

    /// create a template from its definition under `parent`, which may be the trash, named
    /// as the definition names it
    ///
    /// # Errors
    /// As for [`create_folder`](Client::create_folder).
    pub async fn create_template(
        &self,
        template: &Template,
        parent: impl Into<Destination>,
    ) -> std::result::Result<TemplateRef, CreateError<P::Error>> {
        let parent = parent.into();
        let folder = folder_of(parent);
        let id = ItemId::mint();
        let metadata = Metadata::new_item(template.name(), parent.into(), ItemKind::Template);
        let mut files = self.stage_template_files(id, &metadata);
        files.push(
            self.raw
                .stage_text(id, FileRole::Template.into(), template.to_bytes()),
        );
        self.commit_new_item(id, folder, files, |parent, index| {
            std::future::ready(folder_listed(parent, &index))
        })
        .await
    }

    fn stage_folder_files(&self, id: ItemId, metadata: &Metadata) -> Vec<StagedBlob> {
        // written always, since a device may treat a folder without one as damaged
        let mut content = FolderContent::default();
        content.fields_mut().tags = Some(Tags::default());
        vec![
            self.raw
                .stage_text(id, FileRole::Metadata.into(), metadata.to_bytes()),
            self.raw
                .stage_text(id, FileRole::Content.into(), content.to_bytes()),
        ]
    }

    /// stage an item a batch creates
    fn stage_new_item(
        &self,
        id: ItemId,
        batch: &[&Mutation],
        schema: SchemaVersion,
        modified: u64,
    ) -> NewItem {
        let document = batch.iter().find_map(|mutation| match &mutation.edit {
            Edit::CreateDocument {
                name,
                parent,
                content,
                body,
            } => Some((name, parent, content, body)),
            _ => None,
        });
        let Some((name, parent, content, body)) = document else {
            let mut files = self.stage_new_folder(id, batch, modified);
            stage_put_files(id, batch, &mut files);
            return new_item(id, files, &[], schema);
        };
        let mut metadata = Metadata::new_item_at(name, *parent, ItemKind::Document, modified);
        edit_metadata(metadata.fields_mut(), batch, modified);
        let mut files = vec![
            self.raw
                .stage_text(id, FileRole::Metadata.into(), metadata.to_bytes()),
            self.raw
                .stage_file(id, FileRole::Content.into(), content.clone()),
            self.raw
                .stage_text(id, FileRole::PageData.into(), "\n".to_owned()),
        ];
        stage_put_files(id, batch, &mut files);
        new_item(id, files, std::slice::from_ref(body), schema)
    }

    /// stage an item a batch restores from the files its last index named
    pub(super) async fn stage_restored_item(
        &self,
        id: ItemId,
        batch: &[&Mutation],
        schema: SchemaVersion,
        modified: u64,
    ) -> Result<NewItem, P> {
        let restore = batch.iter().find_map(|mutation| match &mutation.edit {
            Edit::Restore {
                name,
                parent,
                kind,
                files,
            } => Some((name, parent, *kind, files)),
            _ => None,
        });
        let Some((name, parent, kind, old)) = restore else {
            return Ok(self.stage_new_item(id, batch, schema, modified));
        };
        let read = match role_of(old, FileRole::Metadata) {
            Some(file) => match self.read_metadata(file).await {
                Ok(metadata) => Some(metadata),
                Err(Error::Status { status: 404, .. }) => None,
                Err(error) => return Err(error),
            },
            None => None,
        };
        let mut metadata =
            read.unwrap_or_else(|| Metadata::new_item_at(name, *parent, kind, modified));
        let fields = metadata.fields_mut();
        fields.name.clone_from(name);
        fields.parent = *parent;
        if fields.deleted.is_some() {
            fields.deleted = Some(false);
        }
        edit_metadata(fields, batch, modified);
        let mut files =
            vec![
                self.raw
                    .stage_text(id, FileRole::Metadata.into(), metadata.to_bytes()),
            ];
        stage_put_files(id, batch, &mut files);
        Ok(new_item(id, files, old, schema))
    }

    /// stage the files of a folder or template a batch creates, but for a template's
    /// `.template`, which a put of the batch writes
    fn stage_new_folder(&self, id: ItemId, batch: &[&Mutation], modified: u64) -> Vec<StagedBlob> {
        let (name, parent, kind) = batch
            .iter()
            .find_map(|mutation| match &mutation.edit {
                Edit::CreateFolder { name, parent } => {
                    Some((name.as_str(), *parent, ItemKind::Folder))
                }
                Edit::CreateTemplate { name, parent } => {
                    Some((name.as_str(), *parent, ItemKind::Template))
                }
                _ => None,
            })
            .unwrap_or(("", Parent::Root, ItemKind::Folder));
        let mut metadata = Metadata::new_item_at(name, parent, kind, modified);
        edit_metadata(metadata.fields_mut(), batch, modified);
        if kind == ItemKind::Template {
            self.stage_template_files(id, &metadata)
        } else {
            self.stage_folder_files(id, &metadata)
        }
    }

    /// a new template's `.metadata` and its `.content`, which holds no fields
    fn stage_template_files(&self, id: ItemId, metadata: &Metadata) -> Vec<StagedBlob> {
        vec![
            self.raw
                .stage_text(id, FileRole::Metadata.into(), metadata.to_bytes()),
            self.raw
                .stage_text(id, FileRole::Content.into(), TEMPLATE_STUB),
        ]
    }

    /// upload an item's files once, then retry only the root write, each time once `check`
    /// passes for the item's folder, if it goes in one, and the root index
    pub(super) async fn commit_new_item<K: Kind, E, Check>(
        &self,
        id: ItemId,
        folder: Option<ItemId>,
        files: Vec<StagedBlob>,
        check: impl Fn(ItemId, Arc<RootIndex>) -> Check,
    ) -> std::result::Result<ItemRef<K>, E>
    where
        E: Conflicted + From<Error<P::Error>>,
        Check: Future<Output = std::result::Result<(), E>>,
    {
        let beside = std::future::ready(Ok(()));
        self.commit_new_item_beside(id, folder, (files, Vec::new()), beside, check)
            .await
    }

    /// [`commit_new_item`](Client::commit_new_item) of the staged `files` and the `sent`
    /// ones, running `beside` while the files upload
    async fn commit_new_item_beside<K: Kind, E, Check>(
        &self,
        id: ItemId,
        folder: Option<ItemId>,
        (files, sent): (Vec<StagedBlob>, Vec<ItemFile>),
        beside: impl Future<Output = std::result::Result<(), E>>,
        check: impl Fn(ItemId, Arc<RootIndex>) -> Check,
    ) -> std::result::Result<ItemRef<K>, E>
    where
        E: Conflicted + From<Error<P::Error>>,
        Check: Future<Output = std::result::Result<(), E>>,
    {
        let check = &check;
        // before anything is sent, so a body is not uploaded for an item with nowhere to go
        let checked = if let Some(folder) = folder {
            let checking = |start: Start| async move {
                check(folder, start.index).await?;
                Ok::<_, E>(start.root)
            };
            Some(self.with_generation_retry(checking).await?)
        } else {
            None
        };
        let uploading = async {
            let schema = match checked.or_else(|| self.held_root()) {
                Some(root) => root.schema_version,
                None => self.refresh().await?.schema_version,
            };
            let made = new_item(id, files, &sent, schema);
            self.raw.upload_many(made.uploads).await?;
            Ok(made.entry)
        };
        let uploading = async { uploading.await.map_err(E::from) };
        let ((), entry) = futures_util::future::try_join(beside, uploading).await?;

        self.with_generation_retry(|start| async move {
            if let Some(folder) = folder {
                check(folder, Arc::clone(&start.index)).await?;
            }
            let mut index = RootIndex::clone(&start.index);
            index.insert(entry);
            Ok::<_, E>(self.write_root(&start.root, index).await?)
        })
        .await?;
        Ok(ItemRef::assume(entry.id, entry.hash))
    }
}

/// the `.content` of a template, which holds no fields
const TEMPLATE_STUB: &[u8] = b"null";

/// the folder `parent` names, if it names one
const fn folder_of(parent: Destination) -> Option<ItemId> {
    match parent {
        Destination::Root | Destination::Trash => None,
        Destination::Folder(folder) => Some(folder.id()),
    }
}

/// whether `index` lists `parent`, the folder a new item goes in, or the folder it lacks
fn parent_listed(parent: ItemId, index: &RootIndex) -> std::result::Result<(), ItemId> {
    if index.get(parent).is_some() {
        Ok(())
    } else {
        Err(parent)
    }
}

/// [`parent_listed`] as a folder's or template's create fails
fn folder_listed<T>(parent: ItemId, index: &RootIndex) -> std::result::Result<(), CreateError<T>> {
    parent_listed(parent, index).map_err(|parent| CreateError::ParentNotFound { parent })
}

/// a new item of the staged `files` and of `held`, which the account already has
fn new_item(
    id: ItemId,
    files: Vec<StagedBlob>,
    held: &[ItemFile],
    schema: SchemaVersion,
) -> NewItem {
    let mut listed: Vec<ItemFile> = files.iter().filter_map(StagedBlob::item_file).collect();
    let staged = listed.len();
    for file in held {
        if !listed.iter().take(staged).any(|new| new.name == file.name) {
            listed.push(file.clone());
        }
    }
    let (entry, index) = stage_files_index(id, &listed, schema);
    let mut uploads = files;
    uploads.push(index);
    NewItem {
        entry,
        files: listed.into(),
        uploads,
    }
}

/// stage the files a batch writes, each in place of one of the same name
pub(super) fn stage_put_files(id: ItemId, batch: &[&Mutation], files: &mut Vec<StagedBlob>) {
    for mutation in batch {
        if let Edit::PutFile { name, hash, bytes } = &mutation.edit {
            files.retain(|file| !matches!(file.name(), BlobName::File(_, held) if held == name));
            files.push(crate::raw::staged_file(
                id,
                name.clone(),
                *hash,
                bytes.clone(),
            ));
        }
    }
}

/// the options of a new document
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentOptions<'text> {
    /// whether to star it (default: false)
    pub starred: bool,
    /// the page the thumbnail comes from (default: the last visited page)
    pub cover: CoverPage,
    /// the authors (default: none)
    pub authors: Option<&'text [&'text str]>,
    /// the title (default: none)
    pub title: Option<&'text str>,
    /// the publication date, an ISO date or a timestamp (default: none)
    pub publication_date: Option<&'text str>,
    /// the publisher (default: none)
    pub publisher: Option<&'text str>,
    /// extra metadata, mostly the pens used and their settings (default: none)
    pub extra_metadata: Option<&'text Map<String, Value>>,
    /// the font to render text in, or empty for the device's own (default: empty)
    pub font_name: &'text str,
    /// the line height, which the device offers as 100, 120 and 200, or `None` for its own
    /// (default: `None`)
    pub line_height: Option<u32>,
    /// the margin in pixels, which the device offers as 50, 125 and 225 (default: 125)
    pub margins: u32,
    /// how the page is laid out (default: portrait)
    pub orientation: Orientation,
    /// tag names to apply (default: none)
    pub tags: &'text [&'text str],
    /// how text is aligned (default: justify)
    pub text_alignment: TextAlignment,
    /// the font size, which the device offers as 0.7, 0.8, 1, 1.2, 1.5 and 2 (default: 1)
    pub text_scale: f64,
    /// how the document is scaled to the screen (default: best fit)
    pub zoom: Zoom,
    /// the adaptive contrast filter (default: none)
    pub background_filter: Option<BackgroundFilter>,
}

impl Default for DocumentOptions<'_> {
    fn default() -> Self {
        Self {
            starred: false,
            cover: CoverPage::LastVisited,
            authors: None,
            title: None,
            publication_date: None,
            publisher: None,
            extra_metadata: None,
            font_name: "",
            line_height: None,
            margins: 125,
            orientation: Orientation::Portrait,
            tags: &[],
            text_alignment: TextAlignment::Justify,
            text_scale: 1.0,
            zoom: Zoom::BestFit,
            background_filter: None,
        }
    }
}

pub(crate) fn document_content(
    file_type: DocumentKind,
    size: usize,
    now: u64,
    options: &DocumentOptions<'_>,
    page_id: PageId,
) -> DocumentContent {
    let owned = |text: Option<&str>| text.map(str::to_owned);
    let mut content = DocumentFields {
        file_type,
        cover_page_number: options.cover.number(),
        book_info: BookInfo {
            authors: options
                .authors
                .map(|authors| authors.iter().map(|author| (*author).to_owned()).collect()),
            title: owned(options.title),
            publication_date: owned(options.publication_date),
            publisher: owned(options.publisher),
            extra: Map::new(),
        },
        extra_metadata: options.extra_metadata.cloned().unwrap_or_default(),
        font_name: options.font_name.to_owned(),
        line_height: line_height(options.line_height),
        orientation: options.orientation.clone(),
        // the device wants one page claimed and listed; it corrects both on first open
        page_count: 1,
        original_page_count: Some(1),
        pages: Some(Nullable::Value(vec![page_id])),
        redirection_page_map: Some(vec![0]),
        text_alignment: options.text_alignment.clone(),
        text_scale: options.text_scale.into(),
        margins: Some(options.margins.into()),
        tags: Some(Tags::Structured(
            options
                .tags
                .iter()
                .map(|name| Tag::new(*name, now))
                .collect(),
        )),
        page_tags: Some(Vec::new()),
        format_version: Some(1),
        last_opened_page: None,
        size_in_bytes: Some(size.to_string()),
        dummy_document: None,
        zoom_mode: None,
        custom_zoom_scale: None,
        custom_zoom_center_x: None,
        custom_zoom_center_y: None,
        custom_zoom_page_width: None,
        custom_zoom_page_height: None,
        custom_zoom_orientation: None,
        view_background_filter: options.background_filter.clone(),
        transform: None,
        keyboard_metadata: None,
        page_list: None,
        extra: Map::new(),
    };
    set_zoom(&mut content, &options.zoom);
    DocumentContent::from_fields(content)
}
