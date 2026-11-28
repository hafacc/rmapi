//! a document as one zip, to export and import

use crate::client::Client;
use crate::entities::{Destination, DocumentRef, ItemId, ItemKind, Parent};
use crate::error::{
    Cause, Error, ValidationError, account_error, write_parent_not_a_folder, write_parent_not_found,
};
use crate::files::Metadata;
use crate::files::{FileName, FileRole};
use crate::platform::Platform;
use bytes::Bytes;
use futures_util::future::try_join_all;
use std::fmt::{self, Display, Formatter};
use std::io::{Cursor, Read as _, Write as _};
use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// why an archive could not be read
#[derive(Debug)]
#[non_exhaustive]
pub enum ArchiveError {
    /// the archive is not a readable zip
    Unreadable(Cause),
    /// the archive's files unpack to more bytes than allowed
    TooLarge {
        /// the most bytes allowed
        limit: u64,
    },
    /// the archive has no `.metadata` file
    NoMetadata,
    /// the archive's `.metadata` is not at its top level
    NestedMetadata {
        /// its path in the archive
        path: String,
    },
    /// an archived file is not named as the archive's `.metadata` is
    MisnamedFile {
        /// its path in the archive
        path: String,
        /// the name the `.metadata` has before its suffix
        id: String,
    },
    /// an archived file's name holds a colon or a control character
    UnusableName {
        /// its path in the archive
        path: String,
    },
    /// the archive's `.metadata` is not metadata
    Metadata(ValidationError),
    /// the archive's `.metadata` is not a document's
    NotADocument {
        /// the kind of item it is
        kind: ItemKind,
    },
}

impl Display for ArchiveError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(_) => formatter.write_str("the archive could not be read"),
            Self::TooLarge { limit } => write!(
                formatter,
                "the archive's files unpack to more than {limit} bytes"
            ),
            Self::NoMetadata => formatter.write_str("the archive holds no .metadata file"),
            Self::NestedMetadata { path } => {
                write!(formatter, "the archive's .metadata is nested at '{path}'")
            }
            Self::MisnamedFile { path, id } => {
                write!(
                    formatter,
                    "the archived file '{path}' is not named for '{id}'"
                )
            }
            Self::UnusableName { path } => write!(
                formatter,
                "the archived file '{}' has a colon or a control character in its name",
                path.escape_debug()
            ),
            Self::Metadata(_) => formatter.write_str("the archive's .metadata is not metadata"),
            Self::NotADocument { kind } => {
                let kind = match kind {
                    ItemKind::Folder => "folder",
                    ItemKind::Document => "document",
                    ItemKind::Template => "template",
                };
                write!(formatter, "the archive holds a {kind}, not a document")
            }
        }
    }
}

impl std::error::Error for ArchiveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unreadable(cause) => Some(cause.error()),
            Self::Metadata(error) => Some(error),
            _ => None,
        }
    }
}

/// why [`Client::document_archive`] failed
#[derive(Debug)]
#[non_exhaustive]
pub enum ExportError<T> {
    /// a request failed
    Account(Error<T>),
    /// the archive could not be written
    Unwritable(Cause),
}

account_error!(ExportError);

impl<T: Display> Display for ExportError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Unwritable(_) => formatter.write_str("the archive could not be written"),
        }
    }
}

impl<T: std::error::Error + 'static> std::error::Error for ExportError<T> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Unwritable(cause) => Some(cause.error()),
        }
    }
}

/// why [`Client::create_document_from_archive`] failed
#[derive(Debug)]
#[non_exhaustive]
pub enum ImportError<T> {
    /// a request failed
    Account(Error<T>),
    /// the archive is not a zip of one document
    Archive(ArchiveError),
    /// the folder the archive names or the options give does not exist
    ParentNotFound {
        /// the document that would have been made
        id: ItemId,
        /// the folder asked for
        parent: ItemId,
    },
    /// the parent the archive names is not a folder
    ParentNotAFolder {
        /// the document that would have been made
        id: ItemId,
        /// the parent asked for
        parent: ItemId,
    },
}

account_error!(ImportError);

impl<T> From<ArchiveError> for ImportError<T> {
    fn from(error: ArchiveError) -> Self {
        Self::Archive(error)
    }
}

impl<T: Display> Display for ImportError<T> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(error) => Display::fmt(error, formatter),
            Self::Archive(error) => Display::fmt(error, formatter),
            Self::ParentNotFound { id, parent } => write_parent_not_found(formatter, *id, *parent),
            Self::ParentNotAFolder { id, parent } => {
                write_parent_not_a_folder(formatter, *id, *parent)
            }
        }
    }
}

impl<T: std::error::Error + 'static> std::error::Error for ImportError<T> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Account(error) => error.source(),
            Self::Archive(error) => error.source(),
            Self::ParentNotFound { .. } | Self::ParentNotAFolder { .. } => None,
        }
    }
}

/// the options of [`create_document_from_archive`](Client::create_document_from_archive)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveOptions<'text> {
    /// the parent of the restored document (default: the archived parent, or the root for the trash)
    pub parent: Option<Destination>,
    /// the name of the restored document (default: the archived name)
    pub name: Option<&'text str>,
    /// the most bytes the archive's files may unpack to (default: 1 GiB)
    pub max_bytes: u64,
}

impl ArchiveOptions<'_> {
    /// the most bytes an archive's files may unpack to by default, 1 GiB
    pub const DEFAULT_MAX_BYTES: u64 = 1 << 30;
}

impl Default for ArchiveOptions<'_> {
    fn default() -> Self {
        Self {
            parent: None,
            name: None,
            max_bytes: Self::DEFAULT_MAX_BYTES,
        }
    }
}

/// how a file named `name` is zipped: a pdf or epub as it is, since it is compressed already
pub(crate) fn zip_options(name: &FileName) -> SimpleFileOptions {
    let method = match name {
        FileName::Role(FileRole::Body(_)) => CompressionMethod::Stored,
        _ => CompressionMethod::Deflated,
    };
    SimpleFileOptions::default().compression_method(method)
}

impl<P: Platform> Client<P> {
    /// every file of a document, zipped under the names the cloud gives them
    ///
    /// # Errors
    /// [`ExportError::Account`] if a request was refused, and [`ExportError::Unwritable`] if
    /// the zip could not be written.
    pub async fn document_archive(
        &self,
        item: DocumentRef,
    ) -> Result<Bytes, ExportError<P::Error>> {
        let id = item.id();
        let index = self.raw.item_index(item).await?;
        let files = try_join_all(index.files.iter().map(|file| self.raw().blob(file))).await?;
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (file, bytes) in index.files.iter().zip(files) {
            zip.start_file(file.name.display(id).to_string(), zip_options(&file.name))
                .map_err(unwritable)?;
            zip.write_all(&bytes).map_err(unwritable)?;
        }
        Ok(zip.finish().map_err(unwritable)?.into_inner().into())
    }

    /// create a new document from a [`document_archive`](Client::document_archive)
    ///
    /// A document archived from the trash is created in the root.
    ///
    /// # Errors
    /// [`ImportError::Archive`] if `archive` is not a zip of one document,
    /// [`ImportError::ParentNotFound`] if its folder does not exist in the account, and
    /// [`ImportError::ParentNotAFolder`] if the parent it names is not a folder.
    pub async fn create_document_from_archive(
        &self,
        archive: &[u8],
        options: &ArchiveOptions<'_>,
    ) -> Result<DocumentRef, ImportError<P::Error>> {
        let files = read_archive(archive, options.max_bytes)?;
        let suffix = FileRole::Metadata.suffix();
        let metadata_path = files
            .iter()
            .map(|(path, _)| path.as_str())
            .find(|path| path.ends_with(suffix))
            .ok_or(ArchiveError::NoMetadata)?
            .to_owned();
        let metadata_path = metadata_path.as_str();
        let old_id = metadata_path.strip_suffix(suffix).unwrap_or(metadata_path);
        if old_id.contains('/') {
            return Err(ArchiveError::NestedMetadata {
                path: metadata_path.to_owned(),
            }
            .into());
        }

        // minted before the commit's retry, so a lost race re-sends the same blobs
        let id = ItemId::mint();
        let now = crate::now_millis();
        let mut parent = Parent::Root;
        let staged = files
            .into_iter()
            .map(|(path, bytes)| {
                let rest = path
                    .strip_prefix(old_id)
                    .ok_or_else(|| ArchiveError::MisnamedFile {
                        path: path.clone(),
                        id: old_id.to_owned(),
                    })?;
                // an index is lines of fields split by colons, and a name is one field
                if rest.contains(|found: char| found == ':' || found.is_control()) {
                    return Err(ArchiveError::UnusableName { path: path.clone() });
                }
                let name = FileName::parse(id, &format!("{id}{rest}"));
                if path == metadata_path {
                    let mut read = Metadata::parse(&bytes).map_err(ArchiveError::Metadata)?;
                    let metadata = read.fields_mut();
                    if metadata.kind != ItemKind::Document {
                        return Err(ArchiveError::NotADocument {
                            kind: metadata.kind,
                        });
                    }
                    metadata.parent = match (options.parent, metadata.parent) {
                        (Some(parent), _) => Parent::from(parent),
                        (None, Parent::Trash) => Parent::Root,
                        (None, archived) => archived,
                    };
                    if let Some(name) = options.name {
                        name.clone_into(&mut metadata.name);
                    }
                    metadata.last_modified = now;
                    parent = metadata.parent;
                    Ok(self.raw().stage_text(id, name, read.to_bytes()))
                } else {
                    Ok(self.raw().stage_file(id, name, bytes))
                }
            })
            .collect::<Result<Vec<_>, ArchiveError>>()?;
        let folder = match parent {
            Parent::Folder(folder) => Some(folder),
            Parent::Root | Parent::Trash => None,
        };
        self.commit_new_item(id, folder, staged, |parent, index| async move {
            match self.parent_metadata(parent, &index).await? {
                None => Err(ImportError::ParentNotFound { id, parent }),
                Some(metadata) if metadata.kind() != ItemKind::Folder => {
                    Err(ImportError::ParentNotAFolder { id, parent })
                }
                Some(_) => Ok(()),
            }
        })
        .await
    }
}

/// the files of a zip, refused if they unpack to more than `limit` bytes between them
fn read_archive(archive: &[u8], limit: u64) -> Result<Vec<(String, Vec<u8>)>, ArchiveError> {
    let unreadable = |error: ZipError| ArchiveError::Unreadable(Cause::of(error));
    let mut zip = ZipArchive::new(Cursor::new(archive)).map_err(unreadable)?;
    let mut files = Vec::new();
    let mut left = limit;
    for position in 0..zip.len() {
        let mut file = zip.by_index(position).map_err(unreadable)?;
        if !file.is_dir() {
            let name = file.name().map_err(unreadable)?.into_owned();
            let too_large = || ArchiveError::TooLarge { limit };
            if file.size() > left {
                return Err(too_large());
            }
            // the size an entry declares is not what it unpacks to
            let mut bytes = Vec::new();
            let read = file
                .by_ref()
                .take(left.saturating_add(1))
                .read_to_end(&mut bytes)
                .map_err(|error| unreadable(error.into()))?;
            left = u64::try_from(read)
                .ok()
                .and_then(|read| left.checked_sub(read))
                .ok_or_else(too_large)?;
            files.push((name, bytes));
        }
    }
    Ok(files)
}

/// an error for an archive that could not be written
fn unwritable<T>(error: impl Into<ZipError>) -> ExportError<T> {
    ExportError::Unwritable(Cause::of(error.into()))
}

#[cfg(test)]
mod tests {
    use super::{ArchiveError, ArchiveOptions, ExportError, ImportError};
    use crate::BodyKind;
    use crate::ClientFiles as _;
    use crate::client::DocumentOptions;
    use crate::entities::{Destination, DocumentBody, Parent};
    use crate::fake::{FakeCloud, client};
    use std::io::{Cursor, Write as _};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    fn zipped(files: &[(&str, &[u8])], method: CompressionMethod) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(method);
        for (name, bytes) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[tokio::test]
    async fn an_archive_compresses_every_file_but_the_pdf() {
        let cloud = FakeCloud::default();
        let id = crate::fake::id("compressed");
        let hash = cloud.insert_document(&id.text(), "compressed", b"pdf bytes");
        let archive = client(&cloud)
            .document_archive(crate::ItemRef::assume(id, hash))
            .await
            .unwrap();

        let mut zip = zip::ZipArchive::new(Cursor::new(archive)).unwrap();
        let methods: Vec<_> = (0..zip.len())
            .map(|index| {
                let file = zip.by_index(index).unwrap();
                (file.name().unwrap().ends_with(".pdf"), file.compression())
            })
            .collect();
        assert!(
            methods.contains(&(true, CompressionMethod::Stored)),
            "{methods:?}"
        );
        assert!(
            methods.contains(&(false, CompressionMethod::Deflated)),
            "{methods:?}"
        );
        assert!(
            !methods.contains(&(false, CompressionMethod::Stored)),
            "{methods:?}"
        );
    }

    #[tokio::test]
    async fn an_item_whose_index_lists_a_file_twice_cannot_be_zipped() {
        let cloud = FakeCloud::default();
        let id = crate::fake::id("twice");
        cloud.insert_document(&id.text(), "twice", b"pdf bytes");
        let lines = cloud.item_lines(&id.text());
        let index = format!("3\n{}\n{}\n", lines.join("\n"), lines[0]);
        let hash = cloud.set_item_index(&id.text(), index.into_bytes());

        let error = client(&cloud)
            .document_archive(crate::ItemRef::assume(id, hash))
            .await
            .unwrap_err();
        assert!(matches!(&error, ExportError::Unwritable(_)), "{error:?}");
    }

    #[tokio::test]
    async fn an_archive_from_a_folder_this_account_lacks_is_refused() {
        let source = FakeCloud::default();
        let api = client(&source);
        let folder = api.create_folder("box", Destination::Root).await.unwrap();
        let inside = api
            .create_document(
                "inside",
                DocumentBody::Given {
                    body: &bytes::Bytes::from_static(b"pdf bytes"),
                    kind: BodyKind::Pdf,
                },
                Destination::Folder(folder),
                &DocumentOptions::default(),
            )
            .await
            .unwrap();
        let archive = api.document_archive(inside).await.unwrap();

        let target = FakeCloud::default();
        let restore = client(&target);
        let error = restore
            .create_document_from_archive(&archive, &ArchiveOptions::default())
            .await
            .unwrap_err();
        assert!(
            matches!(&error, ImportError::ParentNotFound { parent, .. } if *parent == folder.id()),
            "{error}"
        );
        assert_eq!(restore.list_refs().await.unwrap().collect::<Vec<_>>(), []);

        restore
            .create_document_from_archive(
                &archive,
                &ArchiveOptions {
                    parent: Some(Destination::Root),
                    ..ArchiveOptions::default()
                },
            )
            .await
            .unwrap();
        assert!(target.has_no_dangling_parents());

        let other = FakeCloud::default();
        other.insert_document(&folder.id().text(), "not a folder", b"pdf");
        let error = client(&other)
            .create_document_from_archive(&archive, &ArchiveOptions::default())
            .await
            .unwrap_err();
        assert!(
            matches!(&error, ImportError::ParentNotAFolder { parent, .. } if *parent == folder.id()),
            "{error}"
        );
    }

    #[tokio::test]
    async fn an_archive_restores_as_a_copy_under_a_new_id() {
        let cloud = FakeCloud::default();
        let api = client(&cloud);
        let folder = api.create_folder("box", Destination::Root).await.unwrap();
        let original = api
            .create_document(
                "original",
                DocumentBody::Given {
                    body: &bytes::Bytes::from_static(b"pdf bytes"),
                    kind: BodyKind::Pdf,
                },
                Destination::Root,
                &DocumentOptions::default(),
            )
            .await
            .unwrap();
        let content = api.content(original).await.unwrap();
        let page = content.page_order().next().unwrap();
        let original = api
            .put_many_page_bytes(original, &[(page, bytes::Bytes::from_static(b"strokes"))])
            .await
            .unwrap();

        let archive = api.document_archive(original).await.unwrap();
        let copy = api
            .create_document_from_archive(
                &archive,
                &ArchiveOptions {
                    parent: Some(Destination::Folder(folder)),
                    name: Some("copy"),
                    ..ArchiveOptions::default()
                },
            )
            .await
            .unwrap();
        assert!(cloud.is_whole() && cloud.has_no_dangling_parents());

        assert_ne!(copy.id(), original.id());
        assert_eq!(
            api.body(copy, Some(BodyKind::Pdf)).await.unwrap().1,
            &b"pdf bytes"[..]
        );
        assert_eq!(
            api.page_bytes(copy, page).await.unwrap(),
            Some(bytes::Bytes::from_static(b"strokes"))
        );
        let metadata = api.metadata(copy).await.unwrap();
        assert_eq!(metadata.name(), "copy");
        assert_eq!(metadata.parent(), Parent::Folder(folder.id()));
        assert_eq!(
            api.metadata(original).await.unwrap().name(),
            "original",
            "the original is untouched"
        );
        assert_eq!(api.list_refs().await.unwrap().count(), 3);
    }

    #[tokio::test]
    async fn a_deflated_archive_as_rmapi_kt_writes_it_restores_to_the_root_from_the_trash() {
        let cloud = FakeCloud::default();
        let api = client(&cloud);
        let metadata = crate::files::Metadata::new_item_at(
            "kept",
            Parent::Trash,
            crate::entities::ItemKind::Document,
            1,
        )
        .to_bytes();
        let page = format!("old/{}.rm", crate::entities::PageId::named("page"));
        let archive = zipped(
            &[
                ("old.metadata", &metadata),
                ("old.content", b"{}"),
                (&page, b"strokes"),
            ],
            CompressionMethod::Deflated,
        );

        let restored = api
            .create_document_from_archive(&archive, &ArchiveOptions::default())
            .await
            .unwrap();
        let metadata = api.metadata(restored).await.unwrap();
        assert_eq!((metadata.name(), metadata.parent()), ("kept", Parent::Root));
        assert_ne!(metadata.last_modified(), 1, "stamped as written now");
        let files = api.raw().item_index(restored).await.unwrap();
        let page = crate::files::FileName::Page(crate::entities::PageId::named("page"));
        assert!(files.get(&page).is_some());
    }

    #[tokio::test]
    async fn an_archive_of_a_folder_or_template_is_refused() {
        let cloud = FakeCloud::default();
        let api = client(&cloud);
        let old = crate::fake::id("old");
        for kind in [
            crate::entities::ItemKind::Folder,
            crate::entities::ItemKind::Template,
        ] {
            let metadata =
                crate::files::Metadata::new_item_at("box", Parent::Root, kind, 1).to_bytes();
            let archive = zipped(
                &[(&format!("{old}.metadata"), &metadata)],
                CompressionMethod::Stored,
            );
            let error = api
                .create_document_from_archive(&archive, &ArchiveOptions::default())
                .await
                .unwrap_err();
            assert!(
                matches!(
                    error,
                    ImportError::Archive(ArchiveError::NotADocument { kind: refused }) if refused == kind
                ),
                "{error}"
            );
        }
        assert_eq!(api.list_refs().await.unwrap().collect::<Vec<_>>(), []);
    }

    #[tokio::test]
    async fn an_archive_that_unpacks_past_the_limit_is_refused() {
        let cloud = FakeCloud::default();
        let api = client(&cloud);
        let metadata = crate::files::Metadata::new_item_at(
            "big",
            Parent::Root,
            crate::entities::ItemKind::Document,
            1,
        )
        .to_bytes();
        let zeros = vec![0; 1 << 20];
        let archive = zipped(
            &[("old.metadata", &metadata), ("old.pdf", &zeros)],
            CompressionMethod::Deflated,
        );
        assert!(archive.len() < 4096, "a megabyte of zeros deflates small");
        let fits = u64::try_from(metadata.len() + zeros.len()).unwrap();

        let error = api
            .create_document_from_archive(
                &archive,
                &ArchiveOptions {
                    max_bytes: fits - 1,
                    ..ArchiveOptions::default()
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(&error, ImportError::Archive(ArchiveError::TooLarge { limit }) if *limit == fits - 1),
            "{error}"
        );
        assert_eq!(api.list_refs().await.unwrap().collect::<Vec<_>>(), []);

        // an entry that declares a small size and unpacks to a large one
        let mut lying = archive.clone();
        let size = u32::try_from(zeros.len()).unwrap().to_le_bytes();
        let mut patched = 0;
        for at in 0..lying.len() - 4 {
            if lying[at..at + 4] == size {
                lying[at..at + 4].copy_from_slice(&16u32.to_le_bytes());
                patched += 1;
            }
        }
        assert_eq!(patched, 2, "the local header and the central directory");
        let error = api
            .create_document_from_archive(
                &lying,
                &ArchiveOptions {
                    max_bytes: 4096,
                    ..ArchiveOptions::default()
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(error, ImportError::Archive(_)), "{error}");

        api.create_document_from_archive(
            &archive,
            &ArchiveOptions {
                max_bytes: fits,
                ..ArchiveOptions::default()
            },
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    #[expect(
        clippy::type_complexity,
        reason = "each case pairs an archive's bytes with a check of its error"
    )]
    async fn an_archive_that_is_not_a_document_is_refused() {
        let cloud = FakeCloud::default();
        let api = client(&cloud);
        let injected = format!("old.a:0:0\n{}:0:old.pdf:0:5", "0".repeat(64));
        let refusals: [(Vec<u8>, fn(&ArchiveError) -> bool); 8] = [
            (
                zipped(
                    &[(&injected, b"{}"), ("old.metadata", b"{}")],
                    CompressionMethod::Stored,
                ),
                |kind| {
                    matches!(kind, ArchiveError::UnusableName { path }
                        if path.starts_with("old.a:0:0\n"))
                },
            ),
            (
                zipped(
                    &[("old.a:b", b"{}"), ("old.metadata", b"{}")],
                    CompressionMethod::Stored,
                ),
                |kind| {
                    matches!(kind, ArchiveError::UnusableName { path }
                        if path == "old.a:b")
                },
            ),
            (
                zipped(
                    &[("old.a\rb", b"{}"), ("old.metadata", b"{}")],
                    CompressionMethod::Stored,
                ),
                |kind| matches!(kind, ArchiveError::UnusableName { .. }),
            ),
            (b"not a zip".to_vec(), |kind| {
                matches!(kind, ArchiveError::Unreadable(_))
            }),
            (
                zipped(&[("old.content", b"{}")], CompressionMethod::Stored),
                |kind| matches!(kind, ArchiveError::NoMetadata),
            ),
            (
                zipped(&[("old/nested.metadata", b"{}")], CompressionMethod::Stored),
                |kind| {
                    matches!(kind, ArchiveError::NestedMetadata { path }
                        if path == "old/nested.metadata")
                },
            ),
            (
                zipped(
                    &[("other.content", b"{}"), ("old.metadata", b"{}")],
                    CompressionMethod::Stored,
                ),
                |kind| {
                    matches!(kind, ArchiveError::MisnamedFile { path, id }
                        if path == "other.content" && id == "old")
                },
            ),
            (
                zipped(&[("old.metadata", b"not json")], CompressionMethod::Stored),
                |kind| matches!(kind, ArchiveError::Metadata(_)),
            ),
        ];
        for (archive, expected) in refusals {
            let error = api
                .create_document_from_archive(&archive, &ArchiveOptions::default())
                .await
                .unwrap_err();
            let ImportError::Archive(error) = error else {
                panic!("{error}");
            };
            assert!(expected(&error), "{error}");
        }
        assert_eq!(api.list_refs().await.unwrap().collect::<Vec<_>>(), []);
    }
}
