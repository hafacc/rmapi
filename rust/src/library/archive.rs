//! a document of the library as one zip, as this device shows it, a file at a time

use super::document::content_bytes;
use super::tree::Item;
use super::{ExportError, FileError, Library, LibraryRef, PageError, ReadFailure};
use crate::client::zip_options;
use crate::entities::{ItemFile, ItemId, ItemKind, PageId};
use crate::error::Cause;
use crate::files::{FileName, FileRole, Metadata};
use crate::platform::Platform;
use crate::poison::lock;
use bytes::Bytes;
#[cfg(test)]
use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::fmt::{self, Debug, Formatter};
use std::io::{self, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex};
use zip::ZipWriter;
use zip::result::ZipError;

/// one file of an archive, read when it is its turn
enum Part {
    /// a file the account lists, as it lists it
    Listed(ItemFile),
    /// the `.content` with the edits not yet sent
    Content(Bytes),
    /// a page with the edits not yet sent, left out if it is gone by then
    Page(PageId),
    /// the `.metadata` as this device shows it
    Metadata,
}

impl Part {
    /// the name the file is zipped under
    fn name(&self) -> FileName {
        match self {
            Self::Listed(file) => file.name.clone(),
            Self::Content(_) => FileRole::Content.into(),
            Self::Page(page) => FileName::Page(*page),
            Self::Metadata => FileRole::Metadata.into(),
        }
    }
}

/// the error of a file that could not be read for an archive
fn file_error<T>(error: FileError<T>) -> ExportError<T> {
    match error {
        FileError::Account(error) => ExportError::Account(error),
        FileError::Store(error) => ExportError::Store(error),
        FileError::NotHeld(id) => ExportError::NotHeld(id),
    }
}

/// an error for an archive that could not be written
fn unwritable<T>(error: impl Into<ZipError>) -> ExportError<T> {
    ExportError::Unwritable(Cause::of(error.into()))
}

/// what a zip has written and not yet handed on, where it may still go back
#[derive(Default)]
struct Held {
    /// the bytes handed on, which come before `bytes`
    handed: u64,
    /// the bytes written and not handed on
    bytes: Vec<u8>,
    /// where the next write goes, counted from the start of the zip
    position: u64,
}

impl Held {
    /// hand on the bytes before `position`, after which the zip no longer goes back
    fn hand_on(&mut self, position: u64) -> Bytes {
        let count = usize::try_from(position.saturating_sub(self.handed))
            .unwrap_or(usize::MAX)
            .min(self.bytes.len());
        self.handed = self
            .handed
            .saturating_add(u64::try_from(count).unwrap_or(u64::MAX));
        let rest = self.bytes.split_off(count);
        Bytes::from(std::mem::replace(&mut self.bytes, rest))
    }
}

/// what a zip writes into, held until it is handed on so the zip can go back over the file
/// it is on
struct Window(Arc<Mutex<Held>>);

impl Write for Window {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut held = lock(&self.0);
        let offset =
            usize::try_from(held.position.saturating_sub(held.handed)).unwrap_or(usize::MAX);
        let overlap = held.bytes.len().saturating_sub(offset).min(buf.len());
        let (over, after) = buf.split_at(overlap);
        if let Some(written) = held.bytes.get_mut(offset..offset.saturating_add(overlap)) {
            written.copy_from_slice(over);
        }
        held.bytes.extend_from_slice(after);
        held.position = held
            .position
            .saturating_add(u64::try_from(buf.len()).unwrap_or(u64::MAX));
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Window {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let mut held = lock(&self.0);
        let end = held
            .handed
            .saturating_add(u64::try_from(held.bytes.len()).unwrap_or(u64::MAX));
        let target = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => end.checked_add_signed(by),
            SeekFrom::Current(by) => held.position.checked_add_signed(by),
        };
        match target {
            Some(target) if (held.handed..=end).contains(&target) => {
                held.position = target;
                Ok(target)
            }
            _ => Err(io::Error::other(
                "an archive goes back only over the file it is writing",
            )),
        }
    }
}

/// a document's archive, zipped a file at a time, from
/// [`Document::archive_chunks`](super::Document::archive_chunks)
///
/// Each [`next_chunk`](Self::next_chunk) fetches and zips the next file, so no more than
/// about one file is held at once.
pub struct ArchiveChunks<R> {
    library: R,
    id: ItemId,
    item: Item,
    parts: VecDeque<Part>,
    zip: Option<ZipWriter<Window>>,
    held: Arc<Mutex<Held>>,
}

impl<R> Debug for ArchiveChunks<R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ArchiveChunks")
            .field("id", &self.id)
            .field("left", &self.parts.len())
            .finish_non_exhaustive()
    }
}

impl<R: LibraryRef> ArchiveChunks<R> {
    /// the archive of document `id` of `library`, its files planned now and read as they
    /// are zipped
    pub(crate) async fn new(
        library: R,
        id: ItemId,
    ) -> Result<Self, ExportError<<R::Platform as Platform>::Error>> {
        let (item, parts) = library.library().archive_parts(id).await?;
        let held = Arc::new(Mutex::new(Held::default()));
        let zip = ZipWriter::new(Window(Arc::clone(&held)));
        Ok(Self {
            library,
            id,
            item,
            parts,
            zip: Some(zip),
            held,
        })
    }

    /// the next bytes of the zip, or `None` once it is all handed out
    ///
    /// # Errors
    /// As for [`Document::archive`](super::Document::archive); the zip is unfinished then.
    pub async fn next_chunk(
        &mut self,
    ) -> Result<Option<Bytes>, ExportError<<R::Platform as Platform>::Error>> {
        let library = self.library.library();
        while let Some(part) = self.parts.pop_front() {
            let name = part.name();
            let bytes = match part {
                Part::Listed(file) => Some(library.listed_bytes(self.id, &file).await?),
                Part::Content(bytes) => Some(bytes),
                Part::Page(page) => library.archived_page(self.id, page).await?,
                Part::Metadata => {
                    let metadata = library.shown_metadata(self.id, &self.item).await?;
                    Some(Bytes::from(metadata.to_bytes()))
                }
            };
            let (Some(bytes), Some(zip)) = (bytes, self.zip.as_mut()) else {
                continue;
            };
            // starting a file finishes the one before, which the zip then never goes back to
            let finished = lock(&self.held).position;
            zip.start_file(name.display(self.id).to_string(), zip_options(&name))
                .map_err(unwritable)?;
            let ready = lock(&self.held).hand_on(finished);
            zip.write_all(&bytes).map_err(unwritable)?;
            if !ready.is_empty() {
                return Ok(Some(ready));
            }
        }
        let Some(zip) = self.zip.take() else {
            return Ok(None);
        };
        zip.finish().map_err(unwritable)?;
        Ok(Some(lock(&self.held).hand_on(u64::MAX)))
    }
}

/// archive documents
impl<P: Platform> Library<P> {
    /// zip the files of document `id` as this device shows them into `sink`
    pub(crate) async fn archive<W: Write>(
        &self,
        id: ItemId,
        mut sink: W,
    ) -> Result<W, ExportError<P::Error>> {
        let mut chunks = ArchiveChunks::new(self, id).await?;
        while let Some(chunk) = chunks.next_chunk().await? {
            sink.write_all(&chunk).map_err(unwritable)?;
        }
        Ok(sink)
    }

    /// the item `id` as held, with the files of its archive in order, each once
    async fn archive_parts(
        &self,
        id: ItemId,
    ) -> Result<(Item, VecDeque<Part>), ExportError<P::Error>> {
        let (item, created) = {
            let state = lock(&self.state);
            let item = state
                .ledger
                .derived
                .get(id)
                .cloned()
                .ok_or(ExportError::NotHeld(id))?;
            let created = state.ledger.created.get(&id).map(|made| made.body.clone());
            (item, created)
        };
        let mut parts: VecDeque<Part> = VecDeque::new();
        let listed = item.files().iter().chain(created.as_ref());
        for file in listed {
            if !matches!(
                file.name,
                FileName::Role(FileRole::Content | FileRole::Metadata) | FileName::Page(_)
            ) {
                // a later file of the same name, a body made here, is the one kept
                parts.retain(|part| part.name() != file.name);
                parts.push_back(Part::Listed(file.clone()));
            }
        }
        // a `.content` that is not a document's is archived as the account lists it, with
        // the pages it lists
        let content = match self.content(id).await {
            Ok(content) => content.filter(|content| content.as_document().is_some()),
            Err(ReadFailure::WrongContent { .. }) => None,
            Err(ReadFailure::Store(error)) => return Err(ExportError::Store(error)),
            Err(ReadFailure::NotHeld(id)) => return Err(ExportError::NotHeld(id)),
            Err(ReadFailure::Copy(error)) => return Err(ExportError::Copy(error)),
        };
        if let Some(content) = content {
            parts.push_back(Part::Content(Bytes::from(content_bytes(&content))));
            let order = content
                .as_document()
                .into_iter()
                .flat_map(crate::files::DocumentContent::page_order);
            parts.extend(order.map(Part::Page));
        } else {
            let listed_pages = item
                .files()
                .iter()
                .filter(|file| matches!(file.name, FileName::Page(_)));
            parts.extend(listed_pages.cloned().map(Part::Listed));
            let content = item
                .files()
                .iter()
                .find(|file| file.name == FileRole::Content.into());
            parts.extend(content.cloned().map(Part::Listed));
        }
        parts.push_back(Part::Metadata);
        Ok((item, parts))
    }

    /// page `page` of document `id` with the edits not yet sent, or `None` if an edit since
    /// the archive was planned left it out
    async fn archived_page(
        &self,
        id: ItemId,
        page: PageId,
    ) -> Result<Option<Bytes>, ExportError<P::Error>> {
        match self.page(id, page).await {
            Ok(Some(drawn)) => Ok(Some(Bytes::from(drawn.to_bytes()))),
            Ok(None) | Err(PageError::PageNotFound { .. } | PageError::WrongContent { .. }) => {
                Ok(None)
            }
            Err(PageError::Account(error)) => Err(ExportError::Account(error)),
            Err(PageError::Store(error)) => Err(ExportError::Store(error)),
            Err(PageError::NotHeld(id)) => Err(ExportError::NotHeld(id)),
            Err(PageError::Copy(error)) => Err(ExportError::Copy(error)),
        }
    }

    /// the bytes of a file the account lists for `id`
    async fn listed_bytes(
        &self,
        id: ItemId,
        file: &ItemFile,
    ) -> Result<Bytes, ExportError<P::Error>> {
        if let Some(bytes) = self.stored(file.hash).await? {
            Ok(bytes)
        } else {
            self.file(id, file).await.map_err(file_error)
        }
    }

    /// the `.metadata` of `item`, held as `id`, as this device shows it
    async fn shown_metadata(
        &self,
        id: ItemId,
        item: &Item,
    ) -> Result<Metadata, ExportError<P::Error>> {
        let listed = item
            .files()
            .iter()
            .find(|file| file.name == FileName::Role(FileRole::Metadata));
        let read = match listed {
            Some(file) => Metadata::parse(&self.listed_bytes(id, file).await?).ok(),
            None => None,
        };
        let modified = item.modified_at();
        let mut metadata = read.unwrap_or_else(|| {
            Metadata::new_item_at(item.name(), item.parent(), ItemKind::Document, modified)
        });
        metadata
            .set_name(item.name())
            .set_parent(item.parent())
            .set_starred(item.starred())
            .set_last_opened_page(item.last_opened_page());
        Ok(metadata)
    }
}

#[cfg(test)]
/// the files of a zip by name
pub(crate) fn read_back(archive: &[u8]) -> BTreeMap<String, Vec<u8>> {
    use std::io::Read as _;
    let mut zip = zip::ZipArchive::new(io::Cursor::new(archive)).expect("a zip");
    (0..zip.len())
        .map(|index| {
            let mut file = zip.by_index(index).expect("a file");
            let name = file.name().expect("a name").into_owned();
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).expect("its bytes");
            (name, bytes)
        })
        .collect()
}
