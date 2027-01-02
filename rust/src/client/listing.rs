//! a listing of every item with its files

use super::{Client, READ_CONCURRENCY};
use crate::entities::{DocumentRef, FolderRef, ItemKind, ItemRef, TemplateRef, TypedRef};
use crate::error::{Error, Result};
use crate::files::Metadata;
use crate::files::{DocumentContent, FolderContent, TemplateContent};
use crate::platform::Platform;
use crate::raw::{ItemIndex, RootIndex};
use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use std::sync::Arc;

/// every item of an account, in the order of their ids
#[derive(Debug, Clone)]
pub struct ItemRefs {
    index: Arc<RootIndex>,
    left: std::ops::Range<usize>,
}

impl ItemRefs {
    pub(super) fn new(index: Arc<RootIndex>) -> Self {
        let left = 0..index.items().len();
        Self { index, left }
    }
}

impl Iterator for ItemRefs {
    type Item = ItemRef;

    fn next(&mut self) -> Option<ItemRef> {
        let at = self.left.next()?;
        self.index.items().get(at).map(crate::raw::RootEntry::item)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.left.size_hint()
    }
}

impl DoubleEndedIterator for ItemRefs {
    fn next_back(&mut self) -> Option<ItemRef> {
        let at = self.left.next_back()?;
        self.index.items().get(at).map(crate::raw::RootEntry::item)
    }
}

impl ExactSizeIterator for ItemRefs {}

impl std::iter::FusedIterator for ItemRefs {}

/// one item of a [`list_items`](Client::list_items) listing, of the kind its `.metadata`
/// says
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ListedItem {
    /// a document
    #[non_exhaustive]
    Document {
        /// the document at the state listed
        item: DocumentRef,
        /// its `.metadata`
        metadata: Metadata,
    },
    /// a folder
    #[non_exhaustive]
    Folder {
        /// the folder at the state listed
        item: FolderRef,
        /// its `.metadata`
        metadata: Metadata,
    },
    /// a template
    #[non_exhaustive]
    Template {
        /// the template at the state listed
        item: TemplateRef,
        /// its `.metadata`
        metadata: Metadata,
    },
}

/// one item of a [`list_items_with_content`](Client::list_items_with_content) listing, of
/// the kind its `.metadata` says
#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::large_enum_variant,
    reason = "a document's `.content` is wide, as in `Content`, and a listing holds each item once"
)]
#[non_exhaustive]
pub enum ListedItemWithContent {
    /// a document
    #[non_exhaustive]
    Document {
        /// the document at the state listed
        item: DocumentRef,
        /// its `.metadata`
        metadata: Metadata,
        /// its `.content`
        content: DocumentContent,
    },
    /// a folder
    #[non_exhaustive]
    Folder {
        /// the folder at the state listed
        item: FolderRef,
        /// its `.metadata`
        metadata: Metadata,
        /// its `.content`, which has no tags if it has none
        content: FolderContent,
    },
    /// a template
    #[non_exhaustive]
    Template {
        /// the template at the state listed
        item: TemplateRef,
        /// its `.metadata`
        metadata: Metadata,
        /// its `.content`, which holds no definition
        content: TemplateContent,
    },
}

/// the getters both kinds of listed item share
macro_rules! listed_getters {
    ($listed:ident) => {
        impl $listed {
            /// the item at the state listed
            #[must_use]
            pub const fn item(&self) -> TypedRef {
                match self {
                    Self::Document { item, .. } => TypedRef::Document(*item),
                    Self::Folder { item, .. } => TypedRef::Folder(*item),
                    Self::Template { item, .. } => TypedRef::Template(*item),
                }
            }

            /// its `.metadata`
            #[must_use]
            pub const fn metadata(&self) -> &Metadata {
                match self {
                    Self::Document { metadata, .. }
                    | Self::Folder { metadata, .. }
                    | Self::Template { metadata, .. } => metadata,
                }
            }
        }
    };
}

listed_getters!(ListedItem);
listed_getters!(ListedItemWithContent);

/// an item as a listing reads it
trait Listed: Sized {
    /// read `item` through `client`
    async fn read<P: Platform>(client: &Client<P>, item: ItemRef) -> Result<Self, P>;
}

impl Listed for ListedItem {
    async fn read<P: Platform>(client: &Client<P>, item: ItemRef) -> Result<Self, P> {
        Ok(client.list_one(item).await?.1)
    }
}

impl Listed for ListedItemWithContent {
    async fn read<P: Platform>(client: &Client<P>, item: ItemRef) -> Result<Self, P> {
        client.list_one_with_content(item).await
    }
}

/// every item of an account as `I`, with the items that could not be read set apart
#[derive(Debug)]
pub struct Listing<T, I = ListedItem> {
    items: Vec<I>,
    unreadable: Vec<(ItemRef, Error<T>)>,
}

impl<T, I> Listing<T, I> {
    /// the items read, in the order of their ids
    #[must_use]
    pub fn items(&self) -> &[I] {
        &self.items
    }

    /// each item whose files are missing or malformed, with what was wrong
    #[must_use]
    pub fn unreadable(&self) -> &[(ItemRef, Error<T>)] {
        &self.unreadable
    }

    /// the items read and the unreadable ones, by value
    #[must_use]
    pub fn into_parts(self) -> (Vec<I>, Vec<(ItemRef, Error<T>)>) {
        (self.items, self.unreadable)
    }
}

impl<P: Platform> Client<P> {
    /// every item in the account with its `.metadata`
    ///
    /// An item whose files are missing or malformed is listed in
    /// [`Listing::unreadable`] rather than failing the listing.
    /// [`list_items_with_content`](Client::list_items_with_content) reads each `.content`
    /// too, and [`list_refs`](Client::list_refs) lists the items without reading them.
    ///
    /// # Errors
    /// [`Error::Status`] if a request was refused, and [`Error::Validation`] if the root
    /// index could not be read.
    pub async fn list_items(&self) -> Result<Listing<P::Error>, P> {
        self.list().await
    }

    /// every item in the account with its `.metadata` and its `.content`
    ///
    /// # Errors
    /// As for [`list_items`](Client::list_items).
    pub async fn list_items_with_content(
        &self,
    ) -> Result<Listing<P::Error, ListedItemWithContent>, P> {
        self.list().await
    }

    /// every item in the account, read as an `I`
    async fn list<I: Listed>(&self) -> Result<Listing<P::Error, I>, P> {
        let index = self.root_index().await?;
        let refs = index.items();
        let mut items = Vec::with_capacity(refs.len());
        let mut unreadable = Vec::new();
        let read = async |place: usize, item: ItemRef| (place, I::read(self, item).await);
        let mut waiting = refs.iter().enumerate();
        // refilled as each ends, so one slow read holds up only itself, and put back in order
        // after
        let mut reading = FuturesUnordered::new();
        loop {
            while reading.len() < READ_CONCURRENCY
                && let Some((place, entry)) = waiting.next()
            {
                reading.push(read(place, entry.item()));
            }
            let Some((place, listed)) = reading.next().await else {
                break;
            };
            match listed {
                Ok(listed) => items.push((place, listed)),
                Err(error) if error.is_unreadable() => unreadable.push((place, error)),
                Err(error) => return Err(error),
            }
        }
        items.sort_unstable_by_key(|(place, _)| *place);
        unreadable.sort_unstable_by_key(|(place, _)| *place);
        let unreadable = unreadable
            .into_iter()
            .filter_map(|(place, error)| Some((refs.get(place)?.item(), error)))
            .collect();
        Ok(Listing {
            items: items.into_iter().map(|(_, listed)| listed).collect(),
            unreadable,
        })
    }

    /// one item's files and the item with its `.metadata`
    async fn list_one(&self, item: ItemRef) -> Result<(ItemIndex, ListedItem), P> {
        let id = item.id();
        let files = self.raw.item_index(item).await?;
        let metadata = self.metadata_in(id, &files).await?;
        let listed = match metadata.kind() {
            ItemKind::Document => ListedItem::Document {
                item: ItemRef::assume_of(item),
                metadata,
            },
            ItemKind::Folder => ListedItem::Folder {
                item: ItemRef::assume_of(item),
                metadata,
            },
            ItemKind::Template => ListedItem::Template {
                item: ItemRef::assume_of(item),
                metadata,
            },
        };
        Ok((files, listed))
    }

    /// one item with its `.metadata` and its `.content`
    async fn list_one_with_content(&self, item: ItemRef) -> Result<ListedItemWithContent, P> {
        let id = item.id();
        let (files, listed) = self.list_one(item).await?;
        let listed = match listed {
            ListedItem::Document { item, metadata } => ListedItemWithContent::Document {
                content: self.content_in(id, &files, &metadata).await?,
                item,
                metadata,
            },
            ListedItem::Folder { item, metadata } => ListedItemWithContent::Folder {
                content: self.content_in(id, &files, &metadata).await?,
                item,
                metadata,
            },
            ListedItem::Template { item, metadata } => ListedItemWithContent::Template {
                content: self.content_in(id, &files, &metadata).await?,
                item,
                metadata,
            },
        };
        Ok(listed)
    }
}

#[cfg(test)]
mod tests {
    use super::{ListedItemWithContent, READ_CONCURRENCY};
    use crate::ClientFiles as _;
    use crate::entities::Parent;
    use crate::fake::{FakeCloud, TestEnv, client, given_session, id, options};
    use crate::files::Content;

    /// the `.content` listed with `item`, of any kind
    fn content_of(item: &ListedItemWithContent) -> Content {
        match item {
            ListedItemWithContent::Document { content, .. } => Content::Document(content.clone()),
            ListedItemWithContent::Folder { content, .. } => Content::Folder(content.clone()),
            ListedItemWithContent::Template { content, .. } => Content::Template(content.clone()),
        }
    }

    #[tokio::test]
    async fn lists_what_one_call_per_item_would() {
        let cloud = FakeCloud::default();
        cloud.insert_item(id("folder").text().as_str(), "folder", Parent::Root);
        cloud.insert_document(id("book").text().as_str(), "book", b"pdf");
        cloud.insert_item(
            id("inside").text().as_str(),
            "inside",
            Parent::Folder(id("folder")),
        );
        cloud.remove_file_ending(id("inside").text().as_str(), ".content");
        let api = client(&cloud);

        let listing = api.list_items_with_content().await.unwrap();
        assert!(listing.unreadable().is_empty());
        let listed = listing.items();
        let refs = api.list_refs().await.unwrap().collect::<Vec<_>>();
        assert_eq!(
            listed
                .iter()
                .map(|item| item.item().untyped())
                .collect::<Vec<_>>(),
            refs
        );
        for (item, reference) in listed.iter().zip(&refs) {
            assert_eq!(item.metadata(), &*api.metadata(*reference).await.unwrap());
            assert_eq!(
                Some(content_of(item)),
                api.content(*reference)
                    .await
                    .ok()
                    .map(|read| read.into_inner().1)
            );
        }
        let missing = listed
            .iter()
            .find(|item| item.item().id() == id("inside"))
            .unwrap();
        assert!(
            matches!(missing, ListedItemWithContent::Folder { content, .. } if content.tags().is_none()),
            "a folder without .content lists as one with no tags"
        );
        let bare = api.list_items().await.unwrap();
        assert_eq!(
            bare.items()
                .iter()
                .map(|item| (item.item(), item.metadata()))
                .collect::<Vec<_>>(),
            listed
                .iter()
                .map(|item| (item.item(), item.metadata()))
                .collect::<Vec<_>>(),
            "both listings list the same items"
        );
    }

    #[tokio::test]
    async fn reads_only_what_was_asked_for() {
        let cloud = FakeCloud::default();
        for index in 0..5 {
            let name = index.to_string();
            cloud.insert_item(id(&name).text().as_str(), &name, Parent::Root);
        }
        let api = client(&cloud);
        let before = cloud.traffic().blob_reads;
        let named = api.list_items().await.unwrap();
        assert_eq!(named.items().len(), 5);
        assert_eq!(
            cloud.traffic().blob_reads - before,
            11,
            "the root index, an index and a .metadata for each item, and no .content"
        );
    }

    #[tokio::test]
    async fn reads_a_batch_of_items_in_a_few_calls() {
        let cloud = FakeCloud::default();
        let items = READ_CONCURRENCY + 200;
        for index in 0..items {
            cloud.insert_item(id(&index.to_string()).text().as_str(), "item", Parent::Root);
        }
        let api = crate::fake::from_session(
            TestEnv::new(cloud.clone()).with_max_batch(1024),
            given_session(),
            &options(),
        );
        let before = cloud.calls().crossings;
        let listing = api.list_items_with_content().await.unwrap();
        assert_eq!(listing.items().len(), items);
        let crossings = cloud.calls().crossings - before;
        assert!(
            crossings <= 8,
            "{crossings} calls to the platform for {items} items"
        );
    }

    #[tokio::test]
    async fn one_slow_read_holds_up_no_other_item() {
        let cloud = FakeCloud::default();
        let items = READ_CONCURRENCY as u64 * 2;
        for index in 0..items {
            let name = index.to_string();
            cloud.insert_item(id(&name).text().as_str(), &name, Parent::Root);
        }
        let api = crate::fake::from_session(
            TestEnv::new(cloud.clone()).with_max_batch(1),
            given_session(),
            &options(),
        );
        let refs = api.list_refs().await.unwrap().collect::<Vec<_>>();
        cloud.stall_reads_of(refs[0].hash());
        let before = cloud.traffic().blob_reads;

        let listing = api.list_items();
        let settled = async {
            for _ in 0..10_000 {
                tokio::task::yield_now().await;
            }
            let read = cloud.traffic().blob_reads - before;
            cloud.let_go(refs[0].hash());
            read
        };
        let (listing, read) = tokio::join!(listing, settled);
        assert!(read >= 2 * (items - 1), "{read} reads of {items} items");
        let listed = listing.unwrap();
        assert_eq!(
            listed
                .items()
                .iter()
                .map(|item| item.item().untyped())
                .collect::<Vec<_>>(),
            refs
        );
    }

    #[tokio::test]
    async fn sets_apart_an_item_without_metadata() {
        let cloud = FakeCloud::default();
        cloud.insert_item(id("item").text().as_str(), "item", Parent::Root);
        cloud.insert_item(id("kept").text().as_str(), "kept", Parent::Root);
        cloud.remove_file_ending(id("item").text().as_str(), ".metadata");
        let api = client(&cloud);
        let listing = api.list_items().await.unwrap();
        assert_eq!(listing.items().len(), 1);
        assert_eq!(listing.items()[0].metadata().name(), "kept");
        let [(unreadable, error)] = listing.unreadable() else {
            panic!("one item is unreadable");
        };
        assert_eq!(unreadable.id(), id("item"));
        assert_eq!(
            error.to_string(),
            "the account sent something this crate cannot read"
        );
    }

    #[tokio::test]
    async fn sets_apart_an_item_whose_content_does_not_read() {
        let cloud = FakeCloud::default();
        cloud.insert_document(id("book").text().as_str(), "book", b"pdf");
        cloud.remove_file_ending(id("book").text().as_str(), ".content");
        let api = client(&cloud);
        assert_eq!(api.list_items().await.unwrap().items().len(), 1);
        let listing = api.list_items_with_content().await.unwrap();
        assert_eq!(listing.items(), []);
        assert_eq!(listing.unreadable()[0].0.id(), id("book"));
    }
}
