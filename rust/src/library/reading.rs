//! reading a library and following its changes

use super::tree::Tree;
use super::{
    Changes, Conflict, Document, Entries, Entry, Folder, Library, Root, Stray, Template, Trash,
    sealed,
};
use crate::client::Client;
use crate::entities::ItemId;
use crate::platform::Platform;
use crate::poison::lock;
use std::fmt::Debug;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// a library's version, which moves with every change it shows and which only that library
/// understands
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(any(test, feature = "bindings"), derive(Default))]
pub struct LibraryVersion {
    /// the stamp of the library it is a version of
    library: u32,
    /// the version within that library, which starts at zero
    version: u64,
}

/// the stamp of the next library loaded
static NEXT_LIBRARY: AtomicU32 = AtomicU32::new(1);

/// a stamp for a library, which no other library loaded by this process has
pub(super) fn next_library_stamp() -> u32 {
    NEXT_LIBRARY.fetch_add(1, Ordering::Relaxed)
}

impl LibraryVersion {
    /// version `version` of the library stamped `library`
    pub(crate) const fn new(library: u32, version: u64) -> Self {
        Self { library, version }
    }

    /// the version within the library stamped `library`, or `None` if it is another's
    pub(crate) fn within(self, library: u32) -> Option<u64> {
        (self.library == library).then_some(self.version)
    }

    /// the version a pair from [`to_raw`](Self::to_raw) stands for
    #[cfg(feature = "bindings")]
    #[must_use]
    pub const fn from_raw((library, version): (u32, u64)) -> Self {
        Self { library, version }
    }

    /// the version as the stamp of its library and a number, for a binding to pass through
    #[cfg(feature = "bindings")]
    #[must_use]
    pub const fn to_raw(self) -> (u32, u64) {
        (self.library, self.version)
    }
}

#[cfg(test)]
impl std::ops::Add<u64> for LibraryVersion {
    type Output = Self;

    fn add(self, more: u64) -> Self {
        Self::new(self.library, self.version + more)
    }
}

#[cfg(test)]
impl std::ops::Sub<u64> for LibraryVersion {
    type Output = Self;

    fn sub(self, less: u64) -> Self {
        Self::new(self.library, self.version - less)
    }
}

/// a reference to a library, which is a `&Library` or an `Arc` of one
pub trait LibraryRef: sealed::LibraryRef {
    /// the library's platform
    type Platform: Platform;

    /// the library
    fn library(&self) -> &Library<Self::Platform>;
}

impl<P: Platform, R: Deref<Target = Library<P>>> sealed::LibraryRef for R {}

impl<P: Platform, R: Deref<Target = Library<P>>> LibraryRef for R {
    type Platform = P;

    fn library(&self) -> &Library<P> {
        self
    }
}

/// the methods that hand out a library's items
///
/// Called on a `Library` or a `&Library`, a method hands out handles that borrow it, such as
/// a `Root<&Library<P>>`. Called on an `Arc<Library>`, it hands out handles that hold a clone
/// of the `Arc`, such as a `Root<Arc<Library<P>>>`, which can outlive the borrow and move to
/// another task.
///
/// # Examples
///
/// ```no_run
/// # #[cfg(feature = "native")]
/// # fn example(library: rmapi::library::Library<rmapi::platform::native::NativePlatform>) {
/// use rmapi::library::{Handles, Place};
/// use std::sync::Arc;
///
/// for entry in library.root().children() {
///     println!("{}", entry.name());
/// }
/// let shared = Arc::new(library);
/// let root = shared.root();
/// let count = std::thread::spawn(move || root.children().count()).join();
/// println!("{count:?} items at the top level");
/// # }
/// ```
pub trait Handles: sealed::Handles {
    /// what each handle holds: the `&Library` or the `Arc<Library>`
    type Ref: LibraryRef + Clone;

    /// the top level of the library
    #[must_use]
    fn root(self) -> Root<Self::Ref>;

    /// the trash
    #[must_use]
    fn trash(self) -> Trash<Self::Ref>;

    /// the items under neither the root nor the trash
    #[must_use]
    fn stray(self) -> Stray<Self::Ref>;

    /// the document with this id, or `None` if the library holds no document of that id
    #[must_use]
    fn document(self, id: ItemId) -> Option<Document<Self::Ref>>;

    /// the folder with this id, or `None` if the library holds no folder of that id
    #[must_use]
    fn folder(self, id: ItemId) -> Option<Folder<Self::Ref>>;

    /// the template with this id, or `None` if the library holds no template of that id
    #[must_use]
    fn template(self, id: ItemId) -> Option<Template<Self::Ref>>;

    /// the document, folder or template with this id, if the library holds one
    #[must_use]
    fn entry(self, id: ItemId) -> Option<Entry<Self::Ref>>;

    /// every item as it is now, including edits not yet sent
    #[must_use]
    fn entries(self) -> Entries<Self::Ref>;

    /// the changes after `version`, or `None` if the library no longer remembers it or
    /// `version` is another library's; read [`entries`](Self::entries) again then
    #[must_use]
    fn changes_since(self, version: LibraryVersion) -> Option<Changes<Self::Ref>>;

    /// the document and template files whose local edits were not sent, kept to read and
    /// discard, each with why
    fn conflicts(self) -> impl ExactSizeIterator<Item = Conflict<Self::Ref>>;
}

/// the methods of [`Handles`], over the handles' reference `$reference` to the library
/// `$library`
macro_rules! handle_methods {
    ($library:ident => $reference:expr) => {
        fn root($library) -> Root<Self::Ref> {
            Root::new($reference)
        }

        fn trash($library) -> Trash<Self::Ref> {
            Trash::new($reference)
        }

        fn stray($library) -> Stray<Self::Ref> {
            Stray::new($reference)
        }

        fn document($library, id: ItemId) -> Option<Document<Self::Ref>> {
            Document::get($reference, id)
        }

        fn folder($library, id: ItemId) -> Option<Folder<Self::Ref>> {
            Folder::get($reference, id)
        }

        fn template($library, id: ItemId) -> Option<Template<Self::Ref>> {
            Template::get($reference, id)
        }

        fn entry($library, id: ItemId) -> Option<Entry<Self::Ref>> {
            Entry::get($reference, id)
        }

        fn entries($library) -> Entries<Self::Ref> {
            Entries::of($reference)
        }

        fn changes_since($library, version: LibraryVersion) -> Option<Changes<Self::Ref>> {
            Changes::since($reference, version)
        }

        fn conflicts($library) -> impl ExactSizeIterator<Item = Conflict<Self::Ref>> {
            Conflict::list($reference)
        }
    };
}

impl<P: Platform> sealed::Handles for &Library<P> {}

impl<'library, P: Platform> Handles for &'library Library<P> {
    type Ref = &'library Library<P>;

    handle_methods!(self => self);
}

impl<P: Platform> sealed::Handles for &Arc<Library<P>> {}

impl<P: Platform> Handles for &Arc<Library<P>> {
    type Ref = Arc<Library<P>>;

    handle_methods!(self => Arc::clone(self));
}

/// read the library
impl<P: Platform> Library<P> {
    /// the library as it is now, including edits not yet sent
    pub(crate) fn tree(&self) -> Arc<Tree> {
        Arc::clone(&lock(&self.state).ledger.shown)
    }

    /// the library's current version
    #[must_use]
    pub fn version(&self) -> LibraryVersion {
        LibraryVersion::new(self.stamp, lock(&self.state).ledger.changes_log.version)
    }

    /// wait until the version is past `since` and return it, or return the version at once
    /// if `since` is another library's
    ///
    /// This is how to follow the library's changes: wait from the version last seen, then
    /// read what changed with [`changes_since`](Handles::changes_since).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use rmapi::library::{Handles as _, Library};
    /// # async fn follow<P: rmapi::platform::Platform>(library: &Library<P>) {
    /// let mut seen = library.version();
    /// loop {
    ///     let now = library.wait_for_change(seen).await;
    ///     let _changed = library.changes_since(seen);
    ///     seen = now;
    /// }
    /// # }
    /// ```
    pub async fn wait_for_change(&self, since: LibraryVersion) -> LibraryVersion {
        loop {
            let listening = self.moved.listen();
            // read after listening, so a change in between is not missed
            let version = self.version();
            if since
                .within(self.stamp)
                .is_none_or(|since| version.version > since)
            {
                return version;
            }
            listening.await;
        }
    }

    /// the client for the account this library syncs with, which other callers may share
    #[expect(
        clippy::missing_const_for_fn,
        reason = "const would promise that this stays the read of a plain field"
    )]
    pub fn client(&self) -> &Arc<Client<P>> {
        &self.client
    }

    /// the platform's store, which holds bodies and pages
    pub(crate) fn store(&self) -> &P::Store {
        self.client.platform().store()
    }
}
