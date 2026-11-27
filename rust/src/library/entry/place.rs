//! the root, the trash, the stray items, the places that hold items, and where an item sits
//! or can be put

use super::{Document, Entry, Folder, Template};
use crate::client::DocumentOptions;
use crate::entities::{DocumentBody, ItemId, Parent};
use crate::files::Template as Definition;
use crate::library::tree::Tree;
use crate::library::{CreateError, Library, LibraryRef, PurgeError, sealed};
use crate::platform::Platform;
use std::fmt::{self, Debug, Formatter};
use std::sync::Arc;

/// the top level of a library
#[derive(Clone)]
pub struct Root<R> {
    library: R,
    tree: Arc<Tree>,
}

/// the trash of a library
#[derive(Clone)]
pub struct Trash<R> {
    library: R,
    tree: Arc<Tree>,
}

/// the items of a library under neither the root nor the trash
///
/// Its [`children`](Stray::children) are the topmost of them: each item whose parent is
/// missing or is not a folder, and each item of a parent cycle. What is inside those is
/// inside them, as anywhere else. An app should show them with a warning; nothing is written
/// to fix their parents. It is not a [`Place`]: nothing is created or moved into it.
#[derive(Clone)]
pub struct Stray<R> {
    library: R,
    tree: Arc<Tree>,
}

impl<R> Debug for Root<R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Root").finish_non_exhaustive()
    }
}

impl<R> Debug for Trash<R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Trash").finish_non_exhaustive()
    }
}

impl<R> Debug for Stray<R> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Stray").finish_non_exhaustive()
    }
}

impl<R: LibraryRef> Root<R> {
    /// the top level of `library`
    pub(crate) fn new(library: R) -> Self {
        let tree = library.library().tree();
        Self { library, tree }
    }
}

impl<R: LibraryRef> Trash<R> {
    /// the trash of `library`
    pub(crate) fn new(library: R) -> Self {
        let tree = library.library().tree();
        Self { library, tree }
    }
}

impl<R: LibraryRef> Stray<R> {
    /// the stray items of `library`
    pub(crate) fn new(library: R) -> Self {
        let tree = library.library().tree();
        Self { library, tree }
    }
}

impl<R: Clone> Stray<R> {
    /// the topmost stray items, in id order
    pub fn children(&self) -> impl Iterator<Item = Entry<R>> + '_ {
        self.tree
            .strays()
            .filter_map(|id| Entry::find(self.library.clone(), &self.tree, id))
    }
}

/// a place in a library that holds items
///
/// The top level ([`Root`]), a [`Folder`] and the [`Trash`] are places, and [`Stray`] is
/// not. An item created in the trash is a trashed item, which the next sync sends as one.
///
/// # Examples
///
/// ```no_run
/// # async fn example<P: rmapi::platform::Platform>(library: &rmapi::library::Library<P>) {
/// use rmapi::library::{Handles, Place};
///
/// let reading = library.root().create_folder("reading");
/// reading.create_folder("papers");
/// for entry in reading.children() {
///     println!("{}", entry.name());
/// }
/// # }
/// ```
pub trait Place<R: LibraryRef + Clone>: sealed::Place {
    /// the items directly inside the place, in id order
    fn children(&self) -> impl Iterator<Item = Entry<R>> + '_;

    /// create a folder in the place, which the next sync sends
    fn create_folder(&self, name: &str) -> Folder<R>;

    /// create a pdf or epub document in the place, which the next sync sends
    ///
    /// # Errors
    /// [`CreateError::Body`] if the platform could not read the body,
    /// [`CreateError::Unavailable`] if the store does not hold the body named, and
    /// [`CreateError::Store`] if the store fails.
    fn create_document(
        &self,
        name: &str,
        body: DocumentBody<'_, <R::Platform as Platform>::Body>,
        options: &DocumentOptions<'_>,
    ) -> impl Future<Output = Result<Document<R>, CreateError<<R::Platform as Platform>::Error>>>;

    /// create a template of `definition` in the place, named as the definition names itself,
    /// which the next sync sends
    ///
    /// # Errors
    /// The platform's error if the store could not keep the definition.
    fn create_template(
        &self,
        definition: &Definition,
    ) -> impl Future<Output = Result<Template<R>, <R::Platform as Platform>::Error>>;
}

/// the methods of [`Place`], over the place's own `spot`
macro_rules! place_methods {
    () => {
        fn children(&self) -> impl Iterator<Item = Entry<R>> + '_ {
            children(self.spot())
        }

        fn create_folder(&self, name: &str) -> Folder<R> {
            let (library, _, parent) = self.spot();
            create_folder(library, parent, name)
        }

        async fn create_document(
            &self,
            name: &str,
            body: DocumentBody<'_, <R::Platform as Platform>::Body>,
            options: &DocumentOptions<'_>,
        ) -> Result<Document<R>, CreateError<<R::Platform as Platform>::Error>> {
            let (library, _, parent) = self.spot();
            create_document(library, parent, (name, body), options).await
        }

        async fn create_template(
            &self,
            definition: &Definition,
        ) -> Result<Template<R>, <R::Platform as Platform>::Error> {
            let (library, _, parent) = self.spot();
            let (id, tree) = library
                .library()
                .create_template_in(definition, parent)
                .await?;
            Ok(Template::made(library.clone(), tree, id))
        }
    };
}

impl<R> sealed::Place for Root<R> {}

impl<R: LibraryRef + Clone> Place<R> for Root<R> {
    place_methods!();
}

impl<R> sealed::Place for Trash<R> {}

impl<R: LibraryRef + Clone> Place<R> for Trash<R> {
    place_methods!();
}

impl<R> sealed::Place for Folder<R> {}

impl<R: LibraryRef + Clone> Place<R> for Folder<R> {
    place_methods!();
}

impl<R: LibraryRef> Trash<R> {
    /// purge everything in the trash, and return the ids of the items queued to purge
    ///
    /// The sync purges those of them still in the trash then, as
    /// [`Folder::purge_all`] does.
    pub fn purge(&self) -> impl ExactSizeIterator<Item = ItemId> + use<R> {
        self.library.library().purge_trash().into_iter()
    }

    /// purge exactly the items `ids`, each in the trash or in a folder there, and not what
    /// is inside them, queued at once so the next sync sends them together
    ///
    /// The sync purges those of them still in the trash then, as [`purge`](Self::purge)
    /// does.
    ///
    /// # Errors
    /// [`PurgeError::NotHeld`] for an id the library does not hold, and
    /// [`PurgeError::NotInTrash`] for one not in the trash; nothing is purged then.
    pub fn purge_items(&self, ids: &[ItemId]) -> Result<(), PurgeError> {
        self.library.library().purge_trashed(ids)
    }
}

impl<R: Clone> Trash<R> {
    /// everything in the trash, folders and what is inside them, as
    /// [`purge`](Self::purge) would purge it now
    pub fn all(&self) -> impl ExactSizeIterator<Item = Entry<R>> + use<R> {
        let entries: Vec<Entry<R>> = self
            .tree
            .trash_ids()
            .filter_map(|id| Entry::find(self.library.clone(), &self.tree, id))
            .collect();
        entries.into_iter()
    }
}

/// create a folder in `parent` of `library`, which the next sync sends
fn create_folder<R: LibraryRef + Clone>(library: &R, parent: Parent, name: &str) -> Folder<R> {
    let (id, tree) = library.library().create_folder_in(name, parent);
    Folder::made(library.clone(), tree, id)
}

/// create a pdf or epub document in `parent` of `library`, which the next sync sends
async fn create_document<R: LibraryRef + Clone>(
    library: &R,
    parent: Parent,
    (name, body): (&str, DocumentBody<'_, <R::Platform as Platform>::Body>),
    options: &DocumentOptions<'_>,
) -> Result<Document<R>, CreateError<<R::Platform as Platform>::Error>> {
    let (id, tree) = library
        .library()
        .create_document_shown(name, body, parent, options)
        .await?;
    Ok(Document::made(library.clone(), tree, id))
}

impl<R> Root<R> {
    /// the library, tree and parent of the items at the top level
    const fn spot(&self) -> Spot<'_, R> {
        (&self.library, &self.tree, Parent::Root)
    }
}

impl<R> Trash<R> {
    /// the library, tree and parent of the items in the trash
    const fn spot(&self) -> Spot<'_, R> {
        (&self.library, &self.tree, Parent::Trash)
    }
}

/// a library, its tree, and a parent in it
pub(super) type Spot<'tree, R> = (&'tree R, &'tree Arc<Tree>, Parent);

/// the items of a tree directly inside a parent, in id order
fn children<R: Clone>((library, tree, parent): Spot<'_, R>) -> impl Iterator<Item = Entry<R>> + '_ {
    tree.children(parent)
        .filter_map(move |id| Entry::find(library.clone(), tree, id))
}

/// where an item sits: its parent
#[derive(Debug, Clone)]
pub enum Location<R> {
    /// at the top level
    Root(Root<R>),
    /// in the trash
    Trash(Trash<R>),
    /// in a folder, which may be in a parent cycle with the item
    Folder(Folder<R>),
    /// under an id the library holds no folder of, which makes the item
    /// [stray](Top::Stray)
    Missing(ItemId),
}

impl<R> Location<R> {
    /// the place `parent` names in `tree`
    pub(super) fn of(library: R, tree: &Arc<Tree>, parent: Parent) -> Self {
        match parent {
            Parent::Root => Self::Root(Root {
                library,
                tree: Arc::clone(tree),
            }),
            Parent::Trash => Self::Trash(Trash {
                library,
                tree: Arc::clone(tree),
            }),
            Parent::Folder(id) => match Entry::find(library, tree, id) {
                Some(Entry::Folder(folder)) => Self::Folder(folder),
                Some(Entry::Document(_) | Entry::Template(_)) | None => Self::Missing(id),
            },
        }
    }
}

impl<R: LibraryRef + Clone> Location<R> {
    /// the items directly inside the place, in id order, which is none for a missing folder
    pub fn children(&self) -> impl Iterator<Item = Entry<R>> + '_ {
        let spot = match self {
            Self::Root(root) => Some(root.spot()),
            Self::Trash(trash) => Some(trash.spot()),
            Self::Folder(folder) => Some(folder.spot()),
            Self::Missing(_) => None,
        };
        spot.into_iter().flat_map(children)
    }
}

/// where following an item's parents up ends
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Top {
    /// at the root, where the device lists items
    Root,
    /// in the trash
    Trash,
    /// at a missing folder, an id that is not a folder's, or a parent cycle, which
    /// [`Stray`] lists the topmost items of
    Stray,
}

impl Top {
    /// where `id` ends up in `tree`
    pub(super) fn of(tree: &Tree, id: ItemId) -> Self {
        tree.reachable().place(id)
    }
}

/// where an item is moved to: the root, the trash or a folder
///
/// A [`Folder`], [`Root`] or [`Trash`], by value or by reference, converts into one, so
/// [`move_to`](Folder::move_to) takes `&folder` and `library.root()` as well as
/// `Destination::Root`. [`Stray`] does not: nothing is moved into it.
#[derive(Debug, Clone)]
pub enum Destination<R> {
    /// the top level of the library
    Root,
    /// the trash
    Trash,
    /// a folder
    Folder(Folder<R>),
}

impl<R> From<Folder<R>> for Destination<R> {
    fn from(folder: Folder<R>) -> Self {
        Self::Folder(folder)
    }
}

impl<R: Clone> From<&Folder<R>> for Destination<R> {
    fn from(folder: &Folder<R>) -> Self {
        Self::Folder(folder.clone())
    }
}

impl<R> From<Root<R>> for Destination<R> {
    fn from(_: Root<R>) -> Self {
        Self::Root
    }
}

impl<R> From<&Root<R>> for Destination<R> {
    fn from(_: &Root<R>) -> Self {
        Self::Root
    }
}

impl<R> From<Trash<R>> for Destination<R> {
    fn from(_: Trash<R>) -> Self {
        Self::Trash
    }
}

impl<R> From<&Trash<R>> for Destination<R> {
    fn from(_: &Trash<R>) -> Self {
        Self::Trash
    }
}

impl<R: LibraryRef> Destination<R> {
    /// the parent an item of `library` put here names, or the id of a folder of another
    /// library
    pub(in crate::library) fn parent_in<P: Platform>(
        &self,
        library: &Library<P>,
    ) -> Result<Parent, ItemId> {
        match self {
            Self::Root => Ok(Parent::Root),
            Self::Trash => Ok(Parent::Trash),
            Self::Folder(folder) if folder.of_library(library) => Ok(Parent::Folder(folder.id())),
            Self::Folder(folder) => Err(folder.id()),
        }
    }
}
