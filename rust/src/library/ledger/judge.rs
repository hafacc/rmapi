//! judging each queued edit against what the account changed since the base

use crate::entities::ItemId;
use crate::library::change::ItemEdit;
use crate::library::report::Lost;
use crate::library::stamp::{Stamp, Stamped};
use crate::library::tree::{Item, Tree};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem::{Discriminant, discriminant};
use std::sync::Arc;

/// what becomes of one queued edit when a fetch lands
#[derive(Debug)]
pub(super) enum Verdict {
    /// still to send
    Keep,
    /// the account already holds it
    Settled,
    /// given up
    LostEdit(Lost),
}

/// judge one queued edit against `base`, the last fetch, and `account`, the account now
fn judge(
    change: &ItemEdit,
    base: &Tree,
    account: &Tree,
    kept: &HashSet<ItemId>,
    restoring: &BTreeMap<ItemId, Arc<Item>>,
) -> Verdict {
    let id = change.id();
    let Some(now) = account.get(id) else {
        return match change {
            // made here and not yet sent, or being put back
            _ if kept.contains(&id) || restoring.contains_key(&id) => Verdict::Keep,
            ItemEdit::Purge { .. } => Verdict::Settled,
            _ => Verdict::LostEdit(Lost::Purged),
        };
    };
    let before = base.get(id);
    match change {
        // already in the account, from a push whose answer never arrived
        ItemEdit::Create { .. } => Verdict::Settled,
        ItemEdit::Purge { .. } => Verdict::Keep,
        ItemEdit::SetName { name, stamp, .. } => field(
            before.map(|item| &item.name.value),
            &now.name,
            name,
            stamp,
            |theirs| ItemEdit::SetName {
                id,
                name: theirs.value.clone(),
                stamp: theirs.stamp,
            },
        ),
        ItemEdit::SetParent { parent, stamp, .. } => field(
            before.map(|item| &item.parent.value),
            &now.parent,
            parent,
            stamp,
            |theirs| ItemEdit::SetParent {
                id,
                parent: theirs.value,
                stamp: theirs.stamp,
            },
        ),
        ItemEdit::SetStarred { starred, stamp, .. } => field(
            before.map(|item| &item.starred.value),
            &now.starred,
            starred,
            stamp,
            |theirs| ItemEdit::SetStarred {
                id,
                starred: theirs.value,
                stamp: theirs.stamp,
            },
        ),
        ItemEdit::SetLastOpenedPage { page, stamp, .. } => match now.last_opened_page.value {
            // the account holds no value, so there is nothing to lose to
            None => Verdict::Keep,
            Some(theirs) => field(
                before.and_then(|item| item.last_opened_page.value).as_ref(),
                &Stamped::new(theirs, now.last_opened_page.stamp),
                page,
                stamp,
                |theirs| ItemEdit::SetLastOpenedPage {
                    id,
                    page: theirs.value,
                    stamp: theirs.stamp,
                },
            ),
        },
    }
}

/// the item and field a queued edit writes, if it writes one field
const fn written(change: &ItemEdit) -> Option<(ItemId, Discriminant<ItemEdit>)> {
    match change {
        ItemEdit::SetName { .. }
        | ItemEdit::SetParent { .. }
        | ItemEdit::SetStarred { .. }
        | ItemEdit::SetLastOpenedPage { .. } => Some((change.id(), discriminant(change))),
        ItemEdit::Create { .. } | ItemEdit::Purge { .. } => None,
    }
}

/// judge every queued edit with [`judge`], the last write to a field deciding for the earlier ones
pub(super) fn judge_queue(
    changes: &[ItemEdit],
    base: &Tree,
    account: &Tree,
    kept: &HashSet<ItemId>,
    restoring: &BTreeMap<ItemId, Arc<Item>>,
) -> Vec<Verdict> {
    let mut last: HashMap<(ItemId, Discriminant<ItemEdit>), usize> = HashMap::new();
    for (index, change) in changes.iter().enumerate() {
        if let Some(field) = written(change) {
            last.insert(field, index);
        }
    }
    let mut verdicts: Vec<Verdict> = changes
        .iter()
        .map(|change| judge(change, base, account, kept, restoring))
        .collect();
    for (index, change) in changes.iter().enumerate() {
        let later = written(change)
            .and_then(|field| last.get(&field))
            // every edit to an item the account lacks has the same verdict
            .filter(|later| **later != index && account.get(change.id()).is_some());
        if let Some(later) = later {
            let shared = match verdicts.get(*later) {
                Some(Verdict::Keep) => Verdict::Keep,
                _ => Verdict::Settled,
            };
            if let Some(verdict) = verdicts.get_mut(index) {
                *verdict = shared;
            }
        }
    }
    verdicts
}

/// judge one field, where `before` is the base's value if the base had the item
fn field<T: PartialEq>(
    before: Option<&T>,
    now: &Stamped<T>,
    ours: &T,
    stamp: &Stamp,
    theirs: impl FnOnce(&Stamped<T>) -> ItemEdit,
) -> Verdict {
    if before == Some(&now.value) {
        Verdict::Keep
    } else if &now.value == ours {
        Verdict::Settled
    } else if stamp > &now.stamp {
        Verdict::Keep
    } else {
        Verdict::LostEdit(Lost::Overruled(theirs(now)))
    }
}

/// the ids of the items the queue creates
pub(super) fn creates(changes: &[ItemEdit]) -> impl Iterator<Item = &ItemId> {
    changes.iter().filter_map(|change| match change {
        ItemEdit::Create { id, .. } => Some(id),
        _ => None,
    })
}

/// the ids of the items the queue purges
pub(super) fn purges(changes: &[ItemEdit]) -> impl Iterator<Item = &ItemId> {
    changes.iter().filter_map(|change| match change {
        ItemEdit::Purge { id, .. } => Some(id),
        _ => None,
    })
}
