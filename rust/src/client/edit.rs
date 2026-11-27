//! renaming, moving, starring, trashing and purging items, and putting their json files back

use super::{Client, Start};
use crate::entities::{
    Destination, FileHash, FolderRef, InstallId, ItemFile, ItemId, ItemKind, ItemRef, Parent,
};
use crate::error::{
    Conflicted, Error, ItemError, MoveError, MoveManyError, PurgeItemsError, RestoreError, Result,
};
use crate::files::{FileName, FileRole, Metadata, MetadataFields, Template};
use crate::kind::sealed::ContentOf as _;
use crate::kind::{self, Kind};
use crate::platform::Platform;
use crate::raw::{ItemIndex, RootEntry, RootIndex, RootInfo, SchemaVersion, StagedBlob};
use futures_util::future::try_join_all;
use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// the result of an edit of one item through the platform `P`, of a reference of kind `K`
type ItemResult<T, P, K = kind::Any> = std::result::Result<T, ItemError<<P as Platform>::Error, K>>;

/// the result of a bulk edit, of references of kind `K`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManyResult<K: Kind = kind::Any> {
    pub(crate) done: Vec<ItemRef<K>>,
    pub(crate) changed: Vec<ItemRef<K>>,
    pub(crate) not_found: Vec<ItemRef<K>>,
}

impl<K: Kind> Default for ManyResult<K> {
    fn default() -> Self {
        Self {
            done: Vec::new(),
            changed: Vec::new(),
            not_found: Vec::new(),
        }
    }
}

impl<K: Kind> ManyResult<K> {
    /// the new reference of each item moved, or the reference of each item purged
    #[must_use]
    pub fn done(&self) -> &[ItemRef<K>] {
        &self.done
    }

    /// the current reference of each item that changed since its reference was read, left
    /// as it is
    #[must_use]
    pub fn changed(&self) -> &[ItemRef<K>] {
        &self.changed
    }

    /// the references of the items the root index no longer lists
    #[must_use]
    pub fn not_found(&self) -> &[ItemRef<K>] {
        &self.not_found
    }

    /// hand each item `index` lists as it was read to `act` once, and list the rest
    fn sort(
        &mut self,
        index: &RootIndex,
        items: impl IntoIterator<Item = impl Borrow<ItemRef<K>>>,
        mut act: impl FnMut(RootEntry),
    ) {
        let mut seen: HashSet<ItemId> = HashSet::new();
        let mut changed: Vec<ItemRef<K>> = Vec::new();
        for item in items {
            let item = *item.borrow();
            match listed::<(), K>(index, item) {
                Ok(current) => {
                    if seen.insert(item.id()) {
                        act(current);
                    }
                }
                Err(ItemError::HashChanged { current }) => changed.push(current),
                Err(_) => self.not_found.push(item),
            }
        }
        // an item also asked for as it is now is acted on, so it is not left as it was
        let mut reported: HashSet<ItemId> = HashSet::new();
        self.changed = changed
            .into_iter()
            .filter(|current| !seen.contains(&current.id()) && reported.insert(current.id()))
            .collect();
    }
}

impl<P: Platform> Client<P> {
    async fn stage_metadata_edit(
        &self,
        entry: RootEntry,
        schema: SchemaVersion,
        edit: impl FnOnce(&mut MetadataFields),
    ) -> Result<(RootEntry, Vec<StagedBlob>), P> {
        let now = crate::now_millis();
        let dated = |metadata: &mut MetadataFields| {
            // before the edit, so a caller can still date it themselves
            date(metadata, now);
            edit(metadata);
        };
        let (entry, _, uploads) = self
            .stage_item_edit(entry, schema, dated, Vec::new())
            .await?;
        Ok((entry, uploads))
    }

    /// rewrite an item's `.metadata` and replace its files of the same names, where a
    /// template's definition put with a new name renames the item
    pub(super) async fn stage_item_edit(
        &self,
        entry: RootEntry,
        schema: SchemaVersion,
        edit: impl FnOnce(&mut MetadataFields),
        replaced: Vec<StagedBlob>,
    ) -> Result<StagedItem, P> {
        let (staged, _) = self
            .stage_written_edit(entry, schema, edit, (replaced, true))
            .await?;
        Ok(staged)
    }

    /// [`stage_item_edit`](Self::stage_item_edit), and the `.metadata` it writes with the
    /// hash of its bytes, where a template's definition in `replaced` renames the item only
    /// if `names_item`
    pub(super) async fn stage_written_edit(
        &self,
        entry: RootEntry,
        schema: SchemaVersion,
        edit: impl FnOnce(&mut MetadataFields),
        (replaced, names_item): (Vec<StagedBlob>, bool),
    ) -> Result<StagedWrite, P> {
        let id = entry.id;
        let mut files = self.raw.item_index(entry.item()).await?;
        let mut metadata = self.metadata_in(id, &files).await?;
        let before = metadata.name().to_owned();
        let fields = metadata.fields_mut();
        edit(fields);
        let replaced = if fields.kind == ItemKind::Template {
            self.named_alike(id, &files, (&before, fields), replaced, names_item)
                .await?
        } else {
            replaced
        };
        // after the edit, so a caller cannot clear what tells the device someone else wrote this
        count_edit(fields);
        let staged = self
            .raw
            .stage_text(id, FileRole::Metadata.into(), metadata.to_bytes());
        let written = (metadata.fields().clone(), staged.hash());
        files.insert_all(
            replaced
                .iter()
                .chain([&staged])
                .filter_map(StagedBlob::item_file),
        );
        let (new_entry, index) = self.raw.stage_item_index(id, &files, schema);
        let mut uploads = replaced;
        uploads.extend([staged, index]);
        Ok(((new_entry, files.files, uploads), written))
    }

    /// keep a template's name and its definition's name the same: a new name for the item,
    /// once `fields` were `before`, names the definition too, and a definition put with
    /// another name in `replaced` renames the item if `names_item`, or is named as the item if
    /// not; a definition that does not read is left as it is
    async fn named_alike(
        &self,
        id: ItemId,
        files: &ItemIndex,
        (before, fields): (&str, &mut MetadataFields),
        mut replaced: Vec<StagedBlob>,
        names_item: bool,
    ) -> Result<Vec<StagedBlob>, P> {
        let template_file = FileName::from(FileRole::Template);
        // the definition put alongside, taken out to put back as it is or renamed
        let put = replaced
            .iter()
            .position(|staged| {
                staged
                    .item_file()
                    .is_some_and(|file| file.name == template_file)
            })
            .map(|index| replaced.swap_remove(index));
        if fields.name == before && names_item {
            if let Some(staged) = &put
                && let Ok(definition) = Template::parse(staged.bytes(), 0)
                && definition.name() != fields.name
            {
                definition.name().clone_into(&mut fields.name);
            }
            replaced.extend(put);
            return Ok(replaced);
        }
        let bytes = match (&put, files.role(FileRole::Template)) {
            (Some(staged), _) => staged.bytes().clone(),
            (None, Some(file)) => self.raw.blob(file).await?,
            (None, None) => return Ok(replaced),
        };
        let renamed = match Template::parse(&bytes, 0) {
            Ok(mut definition) if definition.name() != fields.name => {
                definition.named_as_read(&fields.name);
                Some(
                    self.raw
                        .stage_text(id, template_file, definition.to_bytes()),
                )
            }
            Ok(_) | Err(_) => put,
        };
        replaced.extend(renamed);
        Ok(replaced)
    }

    /// write an item's `.metadata` with its edits made, in one root write, and return the
    /// item's new reference
    ///
    /// The `.metadata` must still be the one the account lists for the item, whatever else
    /// of it changed since `item` was read. The file is dated now, unless an edit set its
    /// date or it has a later one, and its version counts up, as an edit on the tablet does.
    /// Once written, `metadata` holds what was written as read, with no edits. A file with no
    /// edits makes no write.
    ///
    /// # Errors
    /// [`ItemError::NotFound`] if the account no longer lists the item,
    /// [`ItemError::HashChanged`] if its `.metadata` changed since `metadata` was read (read
    /// the newer one through the error's `current`, [`merge`](Metadata::merge) the edits onto
    /// it, and put that), and [`Error::GenerationConflict`] if the retries ran out.
    pub async fn put_metadata<K: Kind>(
        &self,
        item: ItemRef<K>,
        metadata: &mut Metadata,
    ) -> ItemResult<ItemRef<K>, P, K> {
        let (read, edited) = (metadata.read_hash(), metadata.has_edits());
        let (fields, dated) = (metadata.fields(), metadata.dated_by_edit());
        let (written_ref, written) = self
            .with_generation_retry(|start| async move {
                let Start { root, index, .. } = &start;
                let current = self
                    .unchanged_file(index, item, FileRole::Metadata, read)
                    .await?;
                if !edited {
                    // an identical file would burn a generation and tell every device
                    return start.unwritten((current.item(), None));
                }
                let now = crate::now_millis();
                let edit = |written: &mut MetadataFields| {
                    fields.clone_into(written);
                    if !dated {
                        date(written, now);
                    }
                };
                let ((new_entry, _, uploads), written) = self
                    .stage_written_edit(current, root.schema_version, edit, (Vec::new(), true))
                    .await?;
                let new_ref = self.commit_one(root, index, (new_entry, uploads)).await?;
                Ok::<_, ItemError<P::Error, K>>((new_ref, Some(written)))
            })
            .await?;
        if let Some((fields, hash)) = written {
            metadata.moved_on(fields, hash);
        }
        Ok(ItemRef::assume_of(written_ref))
    }

    /// the entry `index` lists for the item of `item`, if its file `role` is still the one
    /// read from bytes with the hash `read`, or `None` if it had none
    async fn unchanged_file<K: Kind>(
        &self,
        index: &RootIndex,
        item: ItemRef<K>,
        role: FileRole,
        read: Option<FileHash>,
    ) -> ItemResult<RootEntry, P, K> {
        let Some(current) = index.get(item.id()).copied() else {
            return Err(ItemError::NotFound(item.id()));
        };
        let files = self.raw.item_index(current.item()).await?;
        if files.role(role).map(|file| file.hash) == read {
            Ok(current)
        } else {
            Err(ItemError::HashChanged {
                current: ItemRef::assume_of(current.item()),
            })
        }
    }

    /// write the file `staged` in place of the file `role` of the item of `item`, if that is
    /// still the one read from bytes with the hash `read`, date its `.metadata` now and count
    /// its version up, and return the item's new reference with the `.metadata` written and
    /// the hash of the file `role` written, or the item's reference and `None` when there is
    /// nothing to write; a template's definition renames the item only if `names_item`
    pub(super) async fn put_file<K: Kind>(
        &self,
        item: ItemRef<K>,
        (role, read): (FileRole, Option<FileHash>),
        staged: Option<&StagedBlob>,
        names_item: bool,
    ) -> ItemResult<(ItemRef<K>, Option<(MetadataFields, FileHash)>), P, K> {
        let (written_ref, put) = self
            .with_generation_retry(|start| async move {
                let Start { root, index, .. } = &start;
                let current = self.unchanged_file(index, item, role, read).await?;
                let Some(staged) = staged else {
                    // an identical file would burn a generation and tell every device
                    return start.unwritten((current.item(), None));
                };
                let now = crate::now_millis();
                let dated = |metadata: &mut MetadataFields| date(metadata, now);
                let replaced = (vec![staged.clone()], names_item);
                let ((new_entry, files, uploads), (written, _)) = self
                    .stage_written_edit(current, root.schema_version, dated, replaced)
                    .await?;
                // the file as written, which a rename may have named anew
                let hash = ItemIndex::new(files)
                    .role(role)
                    .map_or_else(|| staged.hash(), |file| file.hash);
                let new_ref = self.commit_one(root, index, (new_entry, uploads)).await?;
                Ok::<_, ItemError<P::Error, K>>((new_ref, Some((written, hash))))
            })
            .await?;
        Ok((ItemRef::assume_of(written_ref), put))
    }

    /// the `.metadata` of `item`, for an edit of one of its fields
    ///
    /// A reference whose hash is of another item's files is refused as having changed, as
    /// its put would be.
    async fn listed_metadata<K: Kind>(&self, item: ItemRef<K>) -> ItemResult<Metadata, P, K> {
        match self.metadata_of(item).await {
            Ok(metadata) => Ok(metadata),
            Err(error) => {
                let (_, index) = self.root_entries().await?;
                listed(&index, item)?;
                Err(error.into())
            }
        }
    }

    /// write `metadata` back once `check` passes for the item as listed and the root index
    async fn commit_metadata<K: Kind, E, Check>(
        &self,
        item: ItemRef<K>,
        metadata: &Metadata,
        check: impl Fn(RootEntry, Arc<RootIndex>) -> Check,
    ) -> std::result::Result<ItemRef<K>, E>
    where
        E: Conflicted + From<Error<P::Error>> + From<ItemError<P::Error, K>>,
        Check: Future<Output = std::result::Result<(), E>>,
    {
        let edited = metadata.has_edits();
        let (fields, dated, check) = (metadata.fields(), metadata.dated_by_edit(), &check);
        let written = self
            .with_generation_retry(|start| async move {
                let Start { root, index, .. } = &start;
                let current = listed(index, item)?;
                check(current, Arc::clone(index)).await?;
                if !edited {
                    // an identical file would burn a generation and tell every device
                    return start.unwritten(None);
                }
                let now = crate::now_millis();
                let edit = |written: &mut MetadataFields| {
                    fields.clone_into(written);
                    if !dated {
                        date(written, now);
                    }
                };
                let (new_entry, _, uploads) = self
                    .stage_item_edit(current, root.schema_version, edit, Vec::new())
                    .await?;
                let written = self.commit_one(root, index, (new_entry, uploads)).await?;
                Ok::<_, E>(Some(written))
            })
            .await?;
        Ok(written.map_or(item, ItemRef::assume_of))
    }

    /// write an item's `.content` with its edits made, in one root write, and return the
    /// item's new reference
    ///
    /// The `.content` must still be the one the account lists for the item, whatever else of
    /// it changed since `item` was read. It dates the item's `.metadata` now and counts its
    /// version up, as an edit on the tablet does, and signs its page edits as the client's
    /// install. Once written, `content` holds what was written as read, with no edits. A file
    /// with no edits makes no write.
    ///
    /// # Errors
    /// As for [`put_metadata`](Client::put_metadata): after
    /// [`ItemError::HashChanged`], read the newer `.content` through the error's `current`,
    /// [`merge`](crate::files::DocumentContent::merge) the edits onto it, and put that.
    pub async fn put_content<K: Kind>(
        &self,
        item: ItemRef<K>,
        content: &mut K::Content,
    ) -> ItemResult<ItemRef<K>, P, K> {
        let install = install_uuid(self.raw.install());
        let staged = content.edited().then(|| {
            let bytes = content.bytes_to_put(&install);
            self.raw
                .stage_text(item.id(), FileRole::Content.into(), bytes)
        });
        let read = content.hash_as_read();
        let (written_ref, put) = self
            .put_file(item, (FileRole::Content, read), staged.as_ref(), false)
            .await?;
        if let Some((written, hash)) = put {
            content.written_as_put(&install, written.last_modified, hash);
        }
        Ok(written_ref)
    }

    /// rename an item: a shortcut for reading its `.metadata`, setting its name and putting it
    ///
    /// # Errors
    /// As for [`put_metadata`](Client::put_metadata).
    pub async fn rename<K: Kind>(
        &self,
        item: ItemRef<K>,
        name: &str,
    ) -> ItemResult<ItemRef<K>, P, K> {
        let mut metadata = self.listed_metadata(item).await?;
        self.put_metadata(item, metadata.set_name(name)).await
    }

    /// move an item, including into and out of the trash
    ///
    /// # Errors
    /// As for [`rename`](Client::rename), [`MoveError::ParentNotFound`] if the folder no
    /// longer exists, and [`MoveError::ParentInsideItem`] if it is the item or is inside it.
    pub async fn move_to<K: Kind>(
        &self,
        item: ItemRef<K>,
        destination: impl Into<Destination>,
    ) -> std::result::Result<ItemRef<K>, MoveError<P::Error, K>> {
        let destination = destination.into();
        let mut metadata = self.listed_metadata(item).await?;
        metadata.set_parent(destination.into());
        let id = item.id();
        self.commit_metadata(item, &metadata, |_, index| async move {
            let Destination::Folder(folder) = destination else {
                return Ok(());
            };
            let parent = folder.id();
            match self.place_in(&[id], parent, &index).await? {
                Ok(_) => Ok(()),
                Err(Misplaced::ParentNotFound) => Err(MoveError::ParentNotFound { id, parent }),
                Err(Misplaced::ParentInsideItem(_)) => {
                    Err(MoveError::ParentInsideItem { id, parent })
                }
            }
        })
        .await
    }

    /// move an item out of the trash to the root
    ///
    /// # Errors
    /// As for [`rename`](Client::rename), and [`RestoreError::NotInTrash`] if neither the
    /// item nor a folder it is in is in the trash.
    pub async fn restore<K: Kind>(
        &self,
        item: ItemRef<K>,
    ) -> std::result::Result<ItemRef<K>, RestoreError<P::Error, K>> {
        self.restore_to(item, None).await
    }

    /// move an item out of the trash into `folder`
    ///
    /// # Errors
    /// As for [`restore`](Client::restore), [`RestoreError::ParentNotFound`] if the folder no
    /// longer exists, [`RestoreError::ParentInsideItem`] if it is the item or is inside it,
    /// and [`RestoreError::ParentInTrash`] if it is in the trash.
    pub async fn restore_into<K: Kind>(
        &self,
        item: ItemRef<K>,
        folder: FolderRef,
    ) -> std::result::Result<ItemRef<K>, RestoreError<P::Error, K>> {
        self.restore_to(item, Some(folder.id())).await
    }

    /// move an item out of the trash to the root or into the folder `folder`
    async fn restore_to<K: Kind>(
        &self,
        item: ItemRef<K>,
        folder: Option<ItemId>,
    ) -> std::result::Result<ItemRef<K>, RestoreError<P::Error, K>> {
        let mut metadata = self.listed_metadata(item).await?;
        metadata.set_parent(folder.map_or(Parent::Root, Parent::Folder));
        let id = item.id();
        self.commit_metadata(item, &metadata, |current, index| async move {
            let metadata = self.entry_metadata(current).await?;
            if self.walk_up(metadata, &index).await?.end != Some(Parent::Trash) {
                return Err(RestoreError::NotInTrash(id));
            }
            let Some(parent) = folder else {
                return Ok(());
            };
            match self.place_in(&[id], parent, &index).await? {
                Ok(above) if above.end == Some(Parent::Trash) => {
                    Err(RestoreError::ParentInTrash { id, parent })
                }
                Ok(_) => Ok(()),
                Err(Misplaced::ParentNotFound) => Err(RestoreError::ParentNotFound { id, parent }),
                Err(Misplaced::ParentInsideItem(_)) => {
                    Err(RestoreError::ParentInsideItem { id, parent })
                }
            }
        })
        .await
    }

    /// upload one staged item and point the root at an index that lists it
    pub(super) async fn commit_one(
        &self,
        root: &RootInfo,
        index: &RootIndex,
        (new_entry, uploads): (RootEntry, Vec<StagedBlob>),
    ) -> Result<ItemRef, P> {
        let mut index = RootIndex::clone(index);
        index.insert(new_entry);
        self.raw.upload_many(uploads).await?;
        self.write_root(root, index).await?;
        Ok(new_entry.item())
    }

    /// move an item to the trash
    ///
    /// # Errors
    /// As for [`rename`](Client::rename).
    pub async fn trash<K: Kind>(&self, item: ItemRef<K>) -> ItemResult<ItemRef<K>, P, K> {
        let mut metadata = self.listed_metadata(item).await?;
        self.put_metadata(item, metadata.set_parent(Parent::Trash))
            .await
    }

    /// star or unstar an item: a shortcut for reading its `.metadata`, setting whether it is
    /// starred and putting it
    ///
    /// # Errors
    /// As for [`put_metadata`](Client::put_metadata).
    pub async fn star<K: Kind>(
        &self,
        item: ItemRef<K>,
        starred: bool,
    ) -> ItemResult<ItemRef<K>, P, K> {
        let mut metadata = self.listed_metadata(item).await?;
        self.put_metadata(item, metadata.set_starred(starred)).await
    }

    /// move many items in one root write
    ///
    /// # Errors
    /// [`MoveManyError::ParentNotFound`] if the folder no longer exists,
    /// [`MoveManyError::ParentInsideItem`] if it is one of the items or is inside one, and
    /// [`Error::GenerationConflict`] if the retries ran out.
    pub async fn move_many<K: Kind>(
        &self,
        items: impl IntoIterator<Item = impl Borrow<ItemRef<K>>> + Clone,
        destination: impl Into<Destination>,
    ) -> std::result::Result<ManyResult<K>, MoveManyError<P::Error>> {
        let destination = destination.into();
        self.move_checked(items, destination.into(), |ids, index| async move {
            let (Destination::Folder(folder), Some(first)) = (destination, ids.first()) else {
                return Ok(());
            };
            let parent = folder.id();
            match self.place_in(&ids, parent, &index).await? {
                Ok(_) => Ok(()),
                Err(Misplaced::ParentNotFound) => {
                    Err(MoveManyError::ParentNotFound { id: *first, parent })
                }
                Err(Misplaced::ParentInsideItem(id)) => {
                    Err(MoveManyError::ParentInsideItem { id, parent })
                }
            }
        })
        .await
    }

    /// move many items in one root write once `check` passes for their ids and the root index
    async fn move_checked<K: Kind, E, Check>(
        &self,
        items: impl IntoIterator<Item = impl Borrow<ItemRef<K>>> + Clone,
        parent: Parent,
        check: impl Fn(Vec<ItemId>, Arc<RootIndex>) -> Check,
    ) -> std::result::Result<ManyResult<K>, E>
    where
        E: Conflicted + From<Error<P::Error>>,
        Check: Future<Output = std::result::Result<(), E>>,
    {
        let check = &check;
        self.with_generation_retry(|start| {
            let items = items.clone();
            async move {
                let Start { root, index, .. } = &start;
                let mut result = ManyResult::default();
                let mut moving: Vec<RootEntry> = Vec::new();
                result.sort(index, items, |current| moving.push(current));
                if !moving.is_empty() {
                    let ids: Vec<ItemId> = moving.iter().map(|current| current.id).collect();
                    check(ids, Arc::clone(index)).await?;
                }
                // staged together, so the reads of one moment go to the platform as one batch
                let schema = root.schema_version;
                let staging = moving.iter().map(|current| {
                    self.stage_metadata_edit(*current, schema, |metadata| {
                        metadata.parent = parent;
                    })
                });
                let staged = try_join_all(staging).await?;
                if staged.is_empty() {
                    // committing an identical index would burn a generation
                    return start.unwritten(result);
                }
                let mut index = RootIndex::clone(index);
                let mut uploads = Vec::new();
                for (new_entry, files) in staged {
                    result.done.push(ItemRef::assume_of(new_entry.item()));
                    index.insert(new_entry);
                    uploads.extend(files);
                }
                self.raw.upload_many(uploads).await?;
                self.write_root(root, index).await?;
                Ok(result)
            }
        })
        .await
    }

    /// move many items to the trash in one root write
    ///
    /// # Errors
    /// [`Error::GenerationConflict`] if the retries ran out.
    pub async fn trash_many<K: Kind>(
        &self,
        items: impl IntoIterator<Item = impl Borrow<ItemRef<K>>> + Clone,
    ) -> Result<ManyResult<K>, P> {
        self.move_checked(items, Parent::Trash, |_, _| async { Ok(()) })
            .await
    }

    /// remove an item from the account for good; what was inside a folder stays, naming the
    /// purged folder as its parent (a library shows it as stray), and
    /// [`purge_all`](Client::purge_all) takes it along
    ///
    /// # Errors
    /// [`ItemError::NotFound`] if the account no longer lists the item,
    /// [`ItemError::HashChanged`] if the item changed since `item` was read,
    /// [`Error::GenerationConflict`] if the retries ran out.
    pub async fn purge<K: Kind>(&self, item: ItemRef<K>) -> ItemResult<(), P, K> {
        let result = self.purge_many([item]).await?;
        if let Some(current) = result.changed.first() {
            Err(ItemError::HashChanged { current: *current })
        } else if result.done.is_empty() {
            Err(ItemError::NotFound(item.id()))
        } else {
            Ok(())
        }
    }

    /// purge many items in one root write
    ///
    /// # Errors
    /// [`Error::GenerationConflict`] if the retries ran out.
    pub async fn purge_many<K: Kind>(
        &self,
        items: impl IntoIterator<Item = impl Borrow<ItemRef<K>>> + Clone,
    ) -> Result<ManyResult<K>, P> {
        self.with_generation_retry(|start| {
            let items = items.clone();
            async move {
                let mut result = ManyResult::default();
                let mut purged: Vec<ItemRef<K>> = Vec::new();
                result.sort(&start.index, items, |current| {
                    purged.push(ItemRef::assume_of(current.item()));
                });
                let going: HashSet<ItemId> = purged.iter().map(ItemRef::id).collect();
                self.write_without(&start, &going).await?;
                result.done = purged;
                Ok(result)
            }
        })
        .await
    }

    /// purge exactly the items `ids`, each in the trash or in a folder there, and not what is
    /// inside them, in one root write
    ///
    /// Where each is is read from the account at the moment of the write.
    ///
    /// # Errors
    /// [`PurgeItemsError::NotFound`] for an id the account does not list,
    /// [`PurgeItemsError::NotInTrash`] for one not in the trash, and
    /// [`Error::GenerationConflict`] in [`PurgeItemsError::Account`] if the retries ran out;
    /// nothing is purged then.
    pub async fn purge_trash_items(
        &self,
        ids: &[ItemId],
    ) -> std::result::Result<(), PurgeItemsError<P::Error>> {
        self.with_generation_retry(|start| async move {
            let checks = ids.iter().map(|&id| {
                let index = &start.index;
                async move {
                    let entry = *index.get(id).ok_or(PurgeItemsError::NotFound(id))?;
                    let metadata = self.entry_metadata(entry).await?;
                    if self.walk_up(metadata, index).await?.end == Some(Parent::Trash) {
                        Ok(id)
                    } else {
                        Err(PurgeItemsError::NotInTrash(id))
                    }
                }
            });
            let going: HashSet<ItemId> = try_join_all(checks).await?.into_iter().collect();
            self.write_without(&start, &going).await?;
            Ok(())
        })
        .await
    }

    /// purge a folder and everything below it in one root write, and return the id of each
    /// item purged
    ///
    /// What is below it is read from the account at the moment of the write, following each
    /// item's parent through nested folders and parent cycles, so an item another device moved
    /// in or out just before is handled as the account then has it. An item whose `.metadata`
    /// cannot be read is left in the account, and with it anything below it.
    ///
    /// # Errors
    /// As for [`purge`](Client::purge).
    pub async fn purge_all(&self, folder: FolderRef) -> ItemResult<Vec<ItemId>, P, kind::Folder> {
        self.with_generation_retry(|start| async move {
            listed(&start.index, folder)?;
            let parents = self.parents(start.index.items()).await?;
            let mut going = below(&parents, Parent::Folder(folder.id()));
            going.insert(folder.id());
            Ok(self.write_without(&start, &going).await?)
        })
        .await
    }

    /// purge everything in the trash in one root write, and return the id of each item
    /// purged
    ///
    /// An item whose `.metadata` cannot be read is left in the account, and with it anything
    /// below it.
    ///
    /// # Errors
    /// [`Error::GenerationConflict`] if the retries ran out.
    pub async fn purge_trash(&self) -> Result<Vec<ItemId>, P> {
        self.with_generation_retry(|start| async move {
            let parents = self.parents(start.index.items()).await?;
            let trashed = below(&parents, Parent::Trash);
            self.write_without(&start, &trashed).await
        })
        .await
    }

    /// write the index of `start` without the items in `going`, and return those it listed
    async fn write_without(
        &self,
        start: &Start,
        going: &HashSet<ItemId>,
    ) -> Result<Vec<ItemId>, P> {
        let purged: Vec<ItemId> = start
            .index
            .refs()
            .map(|item| item.id())
            .filter(|id| going.contains(id))
            .collect();
        if purged.is_empty() {
            // an unchanged root index would burn a generation and tell nobody anything
            start.unwritten(purged)
        } else {
            let mut kept = RootIndex::clone(&start.index);
            kept.retain(|entry| !going.contains(&entry.id));
            self.write_root(&start.root, kept).await?;
            Ok(purged)
        }
    }

    /// the `.metadata` of `folder`, or `None` if `index` does not list it
    pub(super) async fn parent_metadata(
        &self,
        folder: ItemId,
        index: &RootIndex,
    ) -> Result<Option<Metadata>, P> {
        match index.get(folder) {
            Some(entry) => Ok(Some(self.entry_metadata(*entry).await?)),
            None => Ok(None),
        }
    }

    /// the folders above `folder` if `items` can go into it, or why they cannot
    async fn place_in(
        &self,
        items: &[ItemId],
        folder: ItemId,
        index: &RootIndex,
    ) -> Result<std::result::Result<WalkUp, Misplaced>, P> {
        let Some(metadata) = self.parent_metadata(folder, index).await? else {
            return Ok(Err(Misplaced::ParentNotFound));
        };
        let above = self.walk_up(metadata, index).await?;
        let inside = std::iter::once(folder)
            .chain(above.folders.iter().copied())
            .find_map(|here| items.iter().find(|item| **item == here));
        match inside {
            Some(item) => Ok(Err(Misplaced::ParentInsideItem(*item))),
            None => Ok(Ok(above)),
        }
    }

    /// the folders above an item whose `.metadata` is `metadata`, as `index` lists them
    async fn walk_up(&self, mut metadata: Metadata, index: &RootIndex) -> Result<WalkUp, P> {
        let mut folders = Vec::new();
        // no further up than there are items, which ends in a loop the account already has
        for _ in 0..=index.items().len() {
            let Parent::Folder(above) = metadata.parent() else {
                return Ok(WalkUp {
                    folders,
                    end: Some(metadata.parent()),
                });
            };
            let Some(entry) = index.get(above) else {
                break;
            };
            metadata = self.entry_metadata(*entry).await?;
            // an item stored under one that is not a folder is stray, not inside it
            if metadata.kind() != ItemKind::Folder {
                break;
            }
            folders.push(above);
        }
        Ok(WalkUp { folders, end: None })
    }
}

/// the folders above an item, nearest first
struct WalkUp {
    /// the folders the account lists
    folders: Vec<ItemId>,
    /// the root or the trash, or `None` at a parent the account does not list or that is not
    /// a folder, or in a loop
    end: Option<Parent>,
}

/// why items cannot go into a folder
enum Misplaced {
    /// the account does not list the folder
    ParentNotFound,
    /// the folder is this item or is inside it
    ParentInsideItem(ItemId),
}

/// the entry of `item`, if `index` lists it at that state
pub(super) fn listed<T, K: Kind>(
    index: &RootIndex,
    item: ItemRef<K>,
) -> std::result::Result<RootEntry, ItemError<T, K>> {
    // by id as well as hash, as under schema 3 two items with the same files share a hash
    match index.get(item.id()) {
        Some(entry) if entry.hash == item.hash() => Ok(*entry),
        Some(entry) => Err(ItemError::HashChanged {
            current: ItemRef::assume_of(entry.item()),
        }),
        None => Err(ItemError::NotFound(item.id())),
    }
}

/// the staged edit of an item: its new entry, its files and the blobs to upload
type StagedItem = (RootEntry, Vec<ItemFile>, Vec<StagedBlob>);

/// a staged edit of an item, and the `.metadata` it writes with the hash of its bytes
type StagedWrite = (StagedItem, (MetadataFields, FileHash));

/// the text of the install `install`'s uuid, as a page list's author table names it
pub(super) fn install_uuid(install: InstallId) -> String {
    uuid::Uuid::from_bytes(*install.as_bytes())
        .hyphenated()
        .to_string()
}

/// set `lastModified` to `millis`, unless the item already has a later one
pub(super) fn date(metadata: &mut MetadataFields, millis: u64) {
    metadata.last_modified = metadata.last_modified.max(millis);
}

/// count a `.metadata`'s version up and mark it written by a client other than the device
fn count_edit(metadata: &mut MetadataFields) {
    metadata.version = Some(metadata.version.unwrap_or(0).saturating_add(1));
    metadata.metadata_modified = Some(true);
}

/// every id below `place`, through folders only
fn below(items: &[(ItemId, Parent, ItemKind)], place: Parent) -> HashSet<ItemId> {
    let mut children: HashMap<Parent, Vec<ItemId>> = HashMap::new();
    let mut folders: HashSet<ItemId> = HashSet::new();
    for (id, parent, kind) in items {
        children.entry(*parent).or_default().push(*id);
        if *kind == ItemKind::Folder {
            folders.insert(*id);
        }
    }
    let mut found = HashSet::new();
    let mut frontier: Vec<ItemId> = children.remove(&place).unwrap_or_default();
    while let Some(id) = frontier.pop() {
        // also ends a parent cycle, which would otherwise loop forever; an item stored under
        // one that is not a folder shows as stray, not inside it
        if found.insert(id) && folders.contains(&id) {
            frontier.extend(children.remove(&Parent::Folder(id)).unwrap_or_default());
        }
    }
    found
}
