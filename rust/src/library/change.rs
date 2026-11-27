//! the [`ItemEdit`] an edit queues, and applying a list of them to a tree

use super::stamp::{Stamp, Stamped};
use super::tree::{Item, Tree};
use crate::entities::{DocumentKind, ItemId, Parent};
use serde::{Deserialize, Serialize};

/// one stamped edit to an item
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ItemEdit {
    /// create an item
    Create {
        /// the item
        id: ItemId,
        /// the name
        name: String,
        /// the parent
        parent: Parent,
        /// the kind of document, or `None` for a folder or a template
        document_kind: Option<DocumentKind>,
        /// whether it is a template
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        template: bool,
        /// whether it is starred
        starred: bool,
        /// the size in bytes the account reports
        size_bytes: u64,
        /// the stamp of the creation
        stamp: Stamp,
        /// the page the reader was last on, if any
        last_opened_page: Option<u32>,
        /// the stamp of the reading position
        opened_stamp: Stamp,
    },
    /// rename an item
    SetName {
        /// the item
        id: ItemId,
        /// the new name
        name: String,
        /// the stamp of the edit
        stamp: Stamp,
    },
    /// move an item, including into and out of the trash
    SetParent {
        /// the item
        id: ItemId,
        /// the new parent
        parent: Parent,
        /// the stamp of the edit
        stamp: Stamp,
    },
    /// star or unstar an item
    SetStarred {
        /// the item
        id: ItemId,
        /// whether it is starred
        starred: bool,
        /// the stamp of the edit
        stamp: Stamp,
    },
    /// set the page the reader was last on, counting from zero
    SetLastOpenedPage {
        /// the item
        id: ItemId,
        /// the page
        page: u32,
        /// the stamp of the edit
        stamp: Stamp,
    },
    /// remove an item from the account for good
    Purge {
        /// the item
        id: ItemId,
        /// the stamp of the edit
        stamp: Stamp,
        /// where the item was when a purge of a folder or the trash took it along, which it
        /// must still be under when sent; `None` for the item the purge was asked of
        #[serde(default, skip_serializing_if = "Option::is_none")]
        within: Option<Parent>,
    },
}

impl ItemEdit {
    /// the item this edit changes
    #[must_use]
    pub(crate) const fn id(&self) -> ItemId {
        match self {
            Self::Create { id, .. }
            | Self::SetName { id, .. }
            | Self::SetParent { id, .. }
            | Self::SetStarred { id, .. }
            | Self::SetLastOpenedPage { id, .. }
            | Self::Purge { id, .. } => *id,
        }
    }

    /// the stamp of this edit
    #[must_use]
    pub(crate) const fn stamp(&self) -> Stamp {
        match self {
            Self::Create { stamp, .. }
            | Self::SetName { stamp, .. }
            | Self::SetParent { stamp, .. }
            | Self::SetStarred { stamp, .. }
            | Self::SetLastOpenedPage { stamp, .. }
            | Self::Purge { stamp, .. } => *stamp,
        }
    }
}

/// apply changes to a tree in order, skipping an id the tree does not hold
pub(crate) fn apply<'edit>(tree: &mut Tree, changes: impl IntoIterator<Item = &'edit ItemEdit>) {
    for change in changes {
        match change {
            ItemEdit::Create {
                id,
                name,
                parent,
                document_kind,
                template,
                starred,
                size_bytes,
                stamp,
                last_opened_page,
                opened_stamp,
            } => {
                let created = Item {
                    document_kind: *document_kind,
                    template: *template,

                    account_size_bytes: *size_bytes,
                    hash: None,
                    files: super::tree::no_files(),

                    content: None,
                    name: Stamped::new(name.clone(), *stamp),
                    parent: Stamped::new(*parent, *stamp),
                    starred: Stamped::new(*starred, *stamp),
                    last_opened_page: Stamped::new(*last_opened_page, *opened_stamp),
                    unreadable: false,
                    never_read: false,
                };
                if tree.get(*id).is_none() {
                    tree.insert(*id, created);
                }
            }
            ItemEdit::SetName { id, name, stamp } => {
                tree.update(id, |item| {
                    item.name = Stamped::new(name.clone(), *stamp);
                });
            }
            ItemEdit::SetParent { id, parent, stamp } => {
                tree.update(id, |item| {
                    item.parent = Stamped::new(*parent, *stamp);
                });
            }
            ItemEdit::SetStarred { id, starred, stamp } => {
                tree.update(id, |item| {
                    item.starred = Stamped::new(*starred, *stamp);
                });
            }
            ItemEdit::SetLastOpenedPage { id, page, stamp } => {
                tree.update(id, |item| {
                    item.last_opened_page = Stamped::new(Some(*page), *stamp);
                });
            }
            ItemEdit::Purge { id, .. } => tree.remove(id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ItemEdit, apply};
    use crate::entities::InstallId;
    use crate::entities::{DocumentKind, Parent};
    use crate::fake::id;
    use crate::library::stamp::{Stamp, Writer};
    use crate::library::tree::Tree;

    fn stamp(millis: u64) -> Stamp {
        Stamp {
            millis,
            writer: Writer::Install(InstallId::named("a")),
        }
    }

    fn create(name: &str, millis: u64) -> ItemEdit {
        ItemEdit::Create {
            id: id("a"),
            name: name.to_owned(),
            parent: Parent::Root,
            document_kind: Some(DocumentKind::Epub),
            template: false,
            starred: false,

            size_bytes: 10,
            stamp: stamp(millis),
            last_opened_page: Some(4),
            opened_stamp: stamp(millis),
        }
    }

    #[test]
    fn edits_and_items_are_saved_under_these_names() {
        let saved = serde_json::to_value(create("book", 1)).unwrap();
        let install = InstallId::named("a").to_string();
        let device = serde_json::json!({"millis": 1, "writer": {"Install": install}});
        assert_eq!(
            saved,
            serde_json::json!({"Create": {
                "id": id("a"),
                "name": "book",
                "parent": "",
                "document_kind": "epub",
                "starred": false,

                "size_bytes": 10,
                "stamp": device,
                "last_opened_page": 4,
                "opened_stamp": device,
            }})
        );
        let account = Stamp {
            millis: 3,
            writer: Writer::Account,
        };
        let edits = [
            ItemEdit::SetName {
                id: id("a"),
                name: "new".to_owned(),
                stamp: account,
            },
            ItemEdit::SetParent {
                id: id("a"),
                parent: Parent::Trash,
                stamp: account,
            },
            ItemEdit::SetStarred {
                id: id("a"),
                starred: true,
                stamp: account,
            },
            ItemEdit::SetLastOpenedPage {
                id: id("a"),
                page: 2,
                stamp: account,
            },
            ItemEdit::Purge {
                id: id("a"),
                stamp: account,
                within: None,
            },
        ];
        let stamp = serde_json::json!({"millis": 3, "writer": "Account"});
        assert_eq!(
            serde_json::to_value(edits).unwrap(),
            serde_json::json!([
                {"SetName": {"id": id("a"), "name": "new", "stamp": stamp}},
                {"SetParent": {"id": id("a"), "parent": "trash", "stamp": stamp}},
                {"SetStarred": {"id": id("a"), "starred": true, "stamp": stamp}},
                {"SetLastOpenedPage": {"id": id("a"), "page": 2, "stamp": stamp}},
                {"Purge": {"id": id("a"), "stamp": stamp}},
            ])
        );

        let mut tree = Tree::default();
        apply(&mut tree, &[create("book", 1)]);
        let saved = serde_json::to_value(&tree).unwrap();
        assert_eq!(
            saved,
            serde_json::json!({"items": {id("a").to_string(): {
                "document_kind": "epub",

                "account_size_bytes": 10,
                "hash": null,
                "files": [],

                "content": null,
                "name": {"value": "book", "stamp": device},
                "parent": {"value": "", "stamp": device},
                "starred": {"value": false, "stamp": device},
                "last_opened_page": {"value": 4, "stamp": device},
            }}})
        );
    }

    #[test]
    fn creating_carries_every_field() {
        let mut tree = Tree::default();
        apply(&mut tree, &[create("book", 1)]);
        let item = tree.get(id("a")).unwrap();
        assert_eq!(item.name.value, "book");
        assert_eq!(item.document_kind, Some(DocumentKind::Epub));
        assert_eq!(item.account_size_bytes, 10);
        assert_eq!(item.last_opened_page.value, Some(4));
    }

    #[test]
    fn a_rename_ordered_before_its_create_is_lost() {
        let mut tree = Tree::default();
        apply(
            &mut tree,
            &[
                ItemEdit::SetName {
                    id: id("a"),
                    name: "renamed".to_owned(),
                    stamp: stamp(9),
                },
                create("original", 1),
            ],
        );
        // the rename comes before the create, so it is lost
        let mut other = Tree::default();
        apply(
            &mut other,
            &[
                create("original", 1),
                ItemEdit::SetName {
                    id: id("a"),
                    name: "renamed".to_owned(),
                    stamp: stamp(9),
                },
            ],
        );
        assert_eq!(other.get(id("a")).unwrap().name.value, "renamed");
        assert_eq!(tree.get(id("a")).unwrap().name.value, "original");
    }

    #[test]
    fn applying_twice_lands_in_the_same_place() {
        let changes = vec![
            create("book", 1),
            ItemEdit::SetName {
                id: id("a"),
                name: "renamed".to_owned(),
                stamp: stamp(5),
            },
            ItemEdit::SetParent {
                id: id("a"),
                parent: Parent::Trash,
                stamp: stamp(6),
            },
        ];
        let mut once = Tree::default();
        apply(&mut once, &changes);
        let mut twice = once.clone();
        apply(&mut twice, &changes);
        assert_eq!(once, twice);
    }

    #[test]
    fn order_does_not_matter() {
        let create = create("book", 1);
        let rename = ItemEdit::SetName {
            id: id("a"),
            name: "renamed".to_owned(),
            stamp: stamp(5),
        };
        let star = ItemEdit::SetStarred {
            id: id("a"),
            starred: true,
            stamp: stamp(6),
        };
        let mut forward = Tree::default();
        apply(
            &mut forward,
            &[create.clone(), rename.clone(), star.clone()],
        );
        let mut shuffled = Tree::default();
        apply(&mut shuffled, &[create, star, rename]);
        assert_eq!(forward, shuffled);
    }

    #[test]
    fn a_write_to_something_that_is_gone_evaporates() {
        let mut tree = Tree::default();
        apply(
            &mut tree,
            &[ItemEdit::SetName {
                id: id("missing"),
                name: "nowhere".to_owned(),
                stamp: stamp(1),
            }],
        );
        assert!(tree.is_empty());
    }

    #[test]
    fn a_delete_lands_the_same_wherever_it_falls_in_the_list() {
        let mut other = create("other", 1);
        if let ItemEdit::Create { id: created, .. } = &mut other {
            *created = id("other");
        }
        let changes = vec![
            ItemEdit::SetName {
                id: id("a"),
                name: "renamed".to_owned(),
                stamp: stamp(10),
            },
            ItemEdit::Purge {
                id: id("a"),
                stamp: stamp(20),
                within: None,
            },
            ItemEdit::SetStarred {
                id: id("a"),
                starred: true,
                stamp: stamp(30),
            },
        ];
        let mut base = Tree::default();
        apply(&mut base, &[create("book", 1), other]);

        let mut forward = base.clone();
        apply(&mut forward, &changes);
        let mut backward = base.clone();
        apply(
            &mut backward,
            &changes.iter().rev().cloned().collect::<Vec<_>>(),
        );
        let mut twice = forward.clone();
        apply(&mut twice, &changes);

        assert!(forward.get(id("a")).is_none());
        assert_eq!(forward, backward);
        assert_eq!(forward, twice);
        assert_eq!(forward.len(), 1, "and nothing else moved");
    }
}
