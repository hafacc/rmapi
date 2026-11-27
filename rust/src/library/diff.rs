//! the changes that turn one tree into another

use super::change::ItemEdit;
use super::tree::{ItemChange, Tree};

/// the changes that make `base` hold what `incoming` holds, matching items by id
#[must_use]
pub(crate) fn derive(base: &Tree, incoming: &Tree) -> Vec<ItemEdit> {
    let mut changes = Vec::new();
    for change in incoming.changes_from(base) {
        let (id, before, now) = match change {
            ItemChange::Added(id, now) => (id, None, now),
            ItemChange::Changed { id, before, after } => (id, Some(before), after),
            ItemChange::Removed(_) => continue,
        };
        let Some(before) = before else {
            changes.push(ItemEdit::Create {
                id: *id,
                name: now.name.value.clone(),
                parent: now.parent.value,
                // only a create sets these
                document_kind: now.document_kind,
                template: now.template,
                starred: now.starred.value,

                size_bytes: now.account_size_bytes,
                stamp: now.name.stamp,
                last_opened_page: now.last_opened_page.value,
                opened_stamp: now.last_opened_page.stamp,
            });
            continue;
        };
        if before.name.value != now.name.value {
            changes.push(ItemEdit::SetName {
                id: *id,
                name: now.name.value.clone(),
                stamp: now.name.stamp,
            });
        }
        if before.parent.value != now.parent.value {
            changes.push(ItemEdit::SetParent {
                id: *id,
                parent: now.parent.value,
                stamp: now.parent.stamp,
            });
        }
        if before.starred.value != now.starred.value {
            changes.push(ItemEdit::SetStarred {
                id: *id,
                starred: now.starred.value,
                stamp: now.starred.stamp,
            });
        }
        // `None` means the account holds no position, which does not replace the one held here
        let moved = now
            .last_opened_page
            .value
            .filter(|page| before.last_opened_page.value != Some(*page));
        if let Some(page) = moved {
            changes.push(ItemEdit::SetLastOpenedPage {
                id: *id,
                page,
                stamp: now.last_opened_page.stamp,
            });
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::derive;
    use crate::entities::InstallId;
    use crate::entities::{DocumentKind, ItemId, Parent};
    use crate::fake::id;
    use crate::library::change::{ItemEdit, apply};
    use crate::library::stamp::{Stamp, Stamped, Writer};
    use crate::library::tree::{Item, Tree};
    use std::assert_matches;

    fn remote(millis: u64) -> Stamp {
        Stamp::remote(millis)
    }

    fn local(millis: u64) -> Stamp {
        Stamp {
            millis,
            writer: Writer::Install(InstallId::named("a")),
        }
    }

    fn item(name: &str, parent: Parent, millis: u64) -> Item {
        Item {
            document_kind: Some(DocumentKind::Pdf),
            template: false,

            account_size_bytes: 0,
            hash: None,
            files: crate::library::tree::no_files(),
            content: None,
            name: Stamped::new(name.to_owned(), remote(millis)),
            parent: Stamped::new(parent, remote(millis)),
            starred: Stamped::new(false, remote(millis)),
            last_opened_page: Stamped::new(None, Stamp::never()),
            unreadable: false,
            never_read: false,
        }
    }

    fn tree(items: &[(ItemId, Item)]) -> Tree {
        Tree::from_items(items.iter().cloned())
    }

    #[test]
    fn an_unseen_item_arrives_as_a_creation_carrying_its_format() {
        let mut incoming = item("book", Parent::Root, 5);
        incoming.document_kind = Some(DocumentKind::Epub);
        incoming.account_size_bytes = 900;
        let changes = derive(&Tree::default(), &tree(&[(id("a"), incoming)]));
        assert_matches!(
            &changes[..],
            [ItemEdit::Create {
                document_kind: Some(DocumentKind::Epub),
                template: false,
                size_bytes: 900,
                ..
            }]
        );
    }

    #[test]
    fn only_fields_that_moved_become_changes() {
        let base = tree(&[(id("a"), item("name", Parent::Root, 1))]);
        let incoming = tree(&[(id("a"), item("name", Parent::Trash, 9))]);
        let changes = derive(&base, &incoming);
        assert_eq!(changes.len(), 1);
        assert_matches!(changes[0], ItemEdit::SetParent { .. });
    }

    #[test]
    fn a_local_rename_beats_the_untouched_name_of_a_moved_item() {
        // ours renamed at 5; theirs moved at 9 and left the name stamped 1
        let mut base = tree(&[(id("a"), item("original", Parent::Root, 1))]);
        let mine = ItemEdit::SetName {
            id: id("a"),
            name: "mine".to_owned(),
            stamp: local(5),
        };
        let incoming = tree(&[(id("a"), item("original", Parent::Trash, 9))]);

        let changes = derive(&base, &incoming);
        apply(&mut base, &changes);
        apply(&mut base, &[mine]);

        let item = base.get(id("a")).unwrap();
        assert_eq!(item.name.value, "mine");
        assert_eq!(item.parent.value, Parent::Trash);
    }

    #[test]
    fn a_null_reading_position_never_wipes_one_we_hold() {
        let mut base = tree(&[(id("a"), item("book", Parent::Root, 1))]);
        base.update(&id("a"), |item| {
            item.last_opened_page = Stamped::new(Some(12), local(5));
        });
        let incoming = tree(&[(id("a"), item("book", Parent::Root, 9))]);

        let changes = derive(&base, &incoming);
        apply(&mut base, &changes);
        assert_eq!(base.get(id("a")).unwrap().last_opened_page.value, Some(12));
    }

    #[test]
    fn a_reported_reading_position_arrives() {
        let base = tree(&[(id("a"), item("book", Parent::Root, 1))]);
        let mut now = item("book", Parent::Root, 1);
        now.last_opened_page = Stamped::new(Some(7), remote(9));
        let changes = derive(&base, &tree(&[(id("a"), now)]));
        assert_matches!(changes[..], [ItemEdit::SetLastOpenedPage { page: 7, .. }]);
    }

    #[test]
    fn an_unchanged_snapshot_derives_nothing() {
        let base = tree(&[(id("a"), item("book", Parent::Root, 1))]);
        assert_eq!(derive(&base, &base.clone()), []);
    }

    #[test]
    fn applying_what_was_derived_reproduces_the_snapshot_values() {
        let mut base = tree(&[(id("a"), item("before", Parent::Root, 1))]);
        let mut now = item("after", Parent::Trash, 9);
        now.starred = Stamped::new(true, remote(9));
        let incoming = tree(&[(id("a"), now)]);

        let changes = derive(&base, &incoming);
        apply(&mut base, &changes);
        let item = base.get(id("a")).unwrap();
        assert_eq!(item.name.value, "after");
        assert_eq!(item.parent.value, Parent::Trash);
        assert!(item.starred.value);
    }
}
