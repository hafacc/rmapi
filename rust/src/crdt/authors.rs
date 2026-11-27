//! author tables, the slot an install takes in one, and combining two

use crate::entities::InstallId;
use crate::files::AuthorUuid;
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error as StdError;
use std::fmt::{self, Display, Formatter};

/// why two author tables cannot be combined
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuthorError {
    /// one table gives a number to two uuids, or a uuid two numbers
    Damaged {
        /// the author number named twice, or the second number of a uuid named twice
        author: u16,
    },
    /// the two tables give one uuid different author numbers
    Moved {
        /// the uuid
        uuid: AuthorUuid,
    },
    /// every author number a file can name is taken
    Full,
    /// an author would move to another number in a file with ids that cannot be read
    Unmovable {
        /// the author number that would move
        author: u16,
    },
}

impl Display for AuthorError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Damaged { author } => {
                write!(
                    formatter,
                    "the author table names author {author} ambiguously"
                )
            }
            Self::Moved { uuid } => {
                write!(
                    formatter,
                    "author {uuid} has a different number on each side"
                )
            }
            Self::Full => formatter.write_str("every author number is taken"),
            Self::Unmovable { author } => write!(
                formatter,
                "author {author} cannot move to another number past ids that cannot be read"
            ),
        }
    }
}

impl StdError for AuthorError {}

/// an author's uuid as a table holds it: text in a `.content`, sixteen bytes in a page
pub(crate) trait AuthorKey: Ord + Clone {
    /// the key as tables compare it, whatever its case
    fn lowered(&self) -> Self;

    /// the uuid an error names
    fn uuid(&self) -> AuthorUuid;

    /// the slot the author takes on joining a table, as [`joining_slot`] gives
    fn joining_slot(&self, taken: &BTreeSet<u16>, limit: u16) -> Result<u16, AuthorError>;
}

impl AuthorKey for String {
    fn lowered(&self) -> Self {
        self.to_ascii_lowercase()
    }

    fn uuid(&self) -> AuthorUuid {
        AuthorUuid::parse(self)
    }

    fn joining_slot(&self, taken: &BTreeSet<u16>, limit: u16) -> Result<u16, AuthorError> {
        joining_slot(self, taken, limit)
    }
}

// its bytes sort as its lower-case text does, so both keys break a clash alike
impl AuthorKey for InstallId {
    fn lowered(&self) -> Self {
        *self
    }

    fn uuid(&self) -> AuthorUuid {
        AuthorUuid::Id(*self)
    }

    fn joining_slot(&self, taken: &BTreeSet<u16>, limit: u16) -> Result<u16, AuthorError> {
        joining_slot(&self.to_string(), taken, limit)
    }
}

/// the combined author table, and the slots each side must rename before merging
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct AuthorPlan<K> {
    /// slot to uuid
    pub(crate) table: BTreeMap<u16, K>,
    /// our slots to rename, old to new
    pub(crate) ours: BTreeMap<u16, u16>,
    /// their slots to rename, old to new
    pub(crate) theirs: BTreeMap<u16, u16>,
}

/// a table as slot to uuid, refusing one that is ambiguous
fn table<K: AuthorKey>(rows: &[(u16, K)]) -> Result<BTreeMap<u16, K>, AuthorError> {
    let mut by_slot = BTreeMap::new();
    let mut slots_by_uuid: BTreeMap<&K, u16> = BTreeMap::new();
    for (slot, uuid) in rows {
        let clashes = by_slot.insert(*slot, uuid.clone()).is_some()
            || slots_by_uuid.insert(uuid, *slot).is_some();
        if clashes {
            return Err(AuthorError::Damaged { author: *slot });
        }
    }
    Ok(by_slot)
}

/// the lowest unused slot from 2, or else slot 1
fn lowest_free_slot(taken: &BTreeSet<u16>, limit: u16) -> Result<u16, AuthorError> {
    (2..=limit)
        .chain([1])
        .find(|slot| *slot <= limit && !taken.contains(slot))
        .ok_or(AuthorError::Full)
}

/// the slot, from 2 to 255, that an install asks for first, taken from a hash of its uuid
pub(crate) fn preferred_slot(uuid: &str) -> u16 {
    let digest = Sha256::digest(uuid.to_ascii_lowercase().as_bytes());
    let head = digest.first_chunk::<8>().copied().unwrap_or_default();
    let spread = u64::from_be_bytes(head) % 254;
    u16::try_from(spread).unwrap_or_default().saturating_add(2)
}

/// the slot `uuid` takes on joining a table, its [`preferred_slot`] or the next free one
pub(crate) fn joining_slot(
    uuid: &str,
    taken: &BTreeSet<u16>,
    limit: u16,
) -> Result<u16, AuthorError> {
    let preferred = preferred_slot(uuid);
    (preferred..=limit)
        .chain(2..preferred)
        .chain([1])
        .find(|slot| *slot <= limit && !taken.contains(slot))
        .ok_or(AuthorError::Full)
}

/// a table as slot to lower-case uuid
fn lowered<K: AuthorKey>(rows: &[(u16, K)]) -> Result<BTreeMap<u16, K>, AuthorError> {
    let rows: Vec<(u16, K)> = rows
        .iter()
        .map(|(slot, uuid)| (*slot, uuid.lowered()))
        .collect();
    table(&rows)
}

/// the slot renames, old to new, a copy's authors take before it merges into `settled`
pub(crate) fn plan_yield<K: AuthorKey>(
    ours: &[(u16, K)],
    settled: &[(u16, K)],
    ours_used: &BTreeSet<u16>,
    settled_used: &BTreeSet<u16>,
    limit: u16,
) -> Result<BTreeMap<u16, u16>, AuthorError> {
    let (ours, settled) = (lowered(ours)?, lowered(settled)?);
    let settled_slots: BTreeMap<&K, u16> =
        settled.iter().map(|(slot, uuid)| (uuid, *slot)).collect();
    let mut taken: BTreeSet<u16> = ours_used.union(settled_used).copied().collect();
    taken.extend(ours.keys().chain(settled.keys()));
    let mut moves: BTreeMap<u16, u16> = BTreeMap::new();
    for (slot, uuid) in &ours {
        if let Some(theirs) = settled_slots.get(uuid) {
            if theirs != slot {
                moves.insert(*slot, *theirs);
            }
        } else if settled.contains_key(slot) {
            let fresh = uuid.joining_slot(&taken, limit)?;
            taken.insert(fresh);
            moves.insert(*slot, fresh);
        }
    }
    // a move onto a slot this copy still uses is left for the merge to refuse
    loop {
        let blocked: Vec<u16> = moves
            .iter()
            .filter(|(_, to)| {
                (ours_used.contains(to) || ours.contains_key(to)) && !moves.contains_key(to)
            })
            .map(|(from, _)| *from)
            .collect();
        if blocked.is_empty() {
            return Ok(moves);
        }
        for from in blocked {
            moves.remove(&from);
        }
    }
}

/// combine two author tables, moving the higher uuid to a free slot where both used one
pub(crate) fn plan_authors<K: AuthorKey>(
    ours: &[(u16, K)],
    theirs: &[(u16, K)],
    used: &BTreeSet<u16>,
    limit: u16,
) -> Result<AuthorPlan<K>, AuthorError> {
    let (ours, theirs) = (lowered(ours)?, lowered(theirs)?);
    for (slot, uuid) in &ours {
        let moved = theirs
            .iter()
            .any(|(other, found)| found == uuid && other != slot);
        if moved {
            return Err(AuthorError::Moved { uuid: uuid.uuid() });
        }
    }
    let mut taken: BTreeSet<u16> = used.clone();
    taken.extend(ours.keys().chain(theirs.keys()));
    let mut plan = AuthorPlan {
        table: ours.clone(),
        ours: BTreeMap::new(),
        theirs: BTreeMap::new(),
    };
    for (slot, uuid) in &theirs {
        match ours.get(slot) {
            None => {
                plan.table.insert(*slot, uuid.clone());
            }
            Some(mine) if mine == uuid => {}
            Some(mine) => {
                let moved = lowest_free_slot(&taken, limit)?;
                taken.insert(moved);
                if uuid > mine {
                    plan.theirs.insert(*slot, moved);
                    plan.table.insert(moved, uuid.clone());
                } else {
                    plan.ours.insert(*slot, moved);
                    plan.table.insert(*slot, uuid.clone());
                    plan.table.insert(moved, mine.clone());
                }
            }
        }
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::{
        AuthorError, AuthorUuid, joining_slot, lowest_free_slot, plan_authors, plan_yield,
        preferred_slot,
    };
    use std::collections::{BTreeMap, BTreeSet};

    fn rows(entries: &[(u16, &str)]) -> Vec<(u16, String)> {
        entries
            .iter()
            .map(|(slot, uuid)| (*slot, (*uuid).to_owned()))
            .collect()
    }

    #[test]
    fn unions_tables_that_agree() {
        let plan = plan_authors(
            &rows(&[(1, "a"), (2, "b")]),
            &rows(&[(1, "A"), (3, "c")]),
            &BTreeSet::new(),
            255,
        )
        .unwrap();
        assert_eq!(
            plan.table.into_iter().collect::<Vec<_>>(),
            rows(&[(1, "a"), (2, "b"), (3, "c")])
        );
        assert!(plan.ours.is_empty() && plan.theirs.is_empty());
    }

    #[test]
    fn moves_the_higher_uuid_of_a_clash_to_the_lowest_free_slot() {
        let used = BTreeSet::from([0, 4]);
        let theirs_higher = plan_authors(
            &rows(&[(1, "t"), (2, "a")]),
            &rows(&[(1, "t"), (2, "b")]),
            &used,
            255,
        )
        .unwrap();
        assert_eq!(
            theirs_higher.theirs.into_iter().collect::<Vec<_>>(),
            [(2, 3)]
        );
        assert!(theirs_higher.ours.is_empty());
        assert_eq!(theirs_higher.table[&3], "b");

        let ours_higher = plan_authors(
            &rows(&[(1, "t"), (2, "b")]),
            &rows(&[(1, "t"), (2, "a")]),
            &used,
            255,
        )
        .unwrap();
        assert_eq!(ours_higher.ours.into_iter().collect::<Vec<_>>(), [(2, 3)]);
        assert_eq!(ours_higher.table, theirs_higher.table);
    }

    #[test]
    fn a_clash_leaves_the_tablet_slot_alone_while_another_is_free() {
        let plan = plan_authors(
            &rows(&[(2, "a")]),
            &rows(&[(2, "b")]),
            &BTreeSet::from([0, 2]),
            255,
        )
        .unwrap();
        assert_eq!(plan.theirs.into_iter().collect::<Vec<_>>(), [(2, 3)]);

        let full: BTreeSet<u16> = (0..=255).filter(|slot| *slot != 1).collect();
        let last = plan_authors(&rows(&[(2, "a")]), &rows(&[(2, "b")]), &full, 255).unwrap();
        assert_eq!(last.theirs.into_iter().collect::<Vec<_>>(), [(2, 1)]);
    }

    #[test]
    fn a_copy_yields_to_the_settled_one() {
        let none = BTreeSet::new();
        let moves = |ours: &[(u16, &str)], settled: &[(u16, &str)], used: &BTreeSet<u16>| {
            plan_yield(&rows(ours), &rows(settled), used, &none, 255)
                .unwrap()
                .into_iter()
                .collect::<Vec<_>>()
        };
        assert_eq!(
            moves(&[(1, "t"), (7, "a")], &[(1, "T"), (8, "b")], &none),
            []
        );
        // an author both name follows, whichever uuid sorts higher
        assert_eq!(moves(&[(7, "a")], &[(9, "A")], &none), [(7, 9)]);
        assert_eq!(moves(&[(7, "z")], &[(9, "z"), (7, "a")], &none), [(7, 9)]);
        // an author whose slot the settled copy gave away takes the slot it would on joining
        for (mine, theirs) in [("a", "z"), ("z", "a")] {
            let joined = joining_slot(mine, &BTreeSet::from([7]), 255).unwrap();
            assert_eq!(moves(&[(7, mine)], &[(7, theirs)], &none), [(7, joined)]);
        }
        // two authors that change places both move
        assert_eq!(
            moves(&[(7, "a"), (9, "b")], &[(9, "a"), (7, "b")], &none),
            [(7, 9), (9, 7)]
        );
        // one that would land on a slot still in use stays
        assert_eq!(moves(&[(7, "a")], &[(9, "a")], &BTreeSet::from([9])), []);
        assert_eq!(
            plan_yield(&rows(&[(1, "a"), (1, "b")]), &[], &none, &none, 255),
            Err(AuthorError::Damaged { author: 1 })
        );
    }

    #[test]
    fn refuses_what_it_cannot_combine() {
        let none = BTreeSet::new();
        assert_eq!(
            plan_authors(&rows(&[(1, "a"), (1, "b")]), &[], &none, 255),
            Err(AuthorError::Damaged { author: 1 })
        );
        assert_eq!(
            plan_authors(&rows(&[(1, "a"), (2, "a")]), &[], &none, 255),
            Err(AuthorError::Damaged { author: 2 })
        );
        assert_eq!(
            plan_authors(&rows(&[(1, "a")]), &rows(&[(2, "a")]), &none, 255),
            Err(AuthorError::Moved {
                uuid: AuthorUuid::parse("a")
            })
        );
        assert_eq!(
            plan_authors(&rows(&[(1, "a")]), &rows(&[(1, "b")]), &none, 1),
            Err(AuthorError::Full)
        );
    }

    #[test]
    fn a_moved_author_is_named_by_its_install_id_whatever_its_case() {
        let install = "5bd526e8-a264-4e7b-ac82-78fbd72960b8";
        let moved = plan_authors(
            &rows(&[(1, &install.to_ascii_uppercase())]),
            &rows(&[(2, install)]),
            &BTreeSet::new(),
            255,
        );
        let expected = crate::entities::InstallId::parse(install).unwrap();
        assert_eq!(
            moved,
            Err(AuthorError::Moved {
                uuid: AuthorUuid::Id(expected)
            })
        );
    }

    #[test]
    fn install_ids_plan_as_their_text_does() {
        let installs = [
            "0f000000-0000-4000-8000-000000000000",
            "a0000000-0000-4000-8000-000000000000",
            "10000000-0000-4000-8000-0000000000ff",
            "ffffffff-0000-4000-8000-000000000000",
        ]
        .map(|text| crate::entities::InstallId::parse(text).unwrap());
        for (ours, theirs) in [(0, 1), (1, 0), (1, 2), (2, 0)] {
            let (ours, theirs) = (installs[ours], installs[theirs]);
            let bytes = plan_authors(
                &[(1, installs[3]), (2, ours)],
                &[(1, installs[3]), (2, theirs)],
                &BTreeSet::new(),
                255,
            )
            .unwrap();
            let text = plan_authors(
                &rows(&[(1, &installs[3].to_string()), (2, &ours.to_string())]),
                &rows(&[(1, &installs[3].to_string()), (2, &theirs.to_string())]),
                &BTreeSet::new(),
                255,
            )
            .unwrap();
            assert_eq!((bytes.ours, bytes.theirs), (text.ours, text.theirs));
            let named: BTreeMap<u16, String> = bytes
                .table
                .into_iter()
                .map(|(slot, id)| (slot, id.to_string()))
                .collect();
            assert_eq!(named, text.table);
        }
    }

    #[test]
    fn takes_the_lowest_free_slot_from_two_then_the_tablets() {
        assert_eq!(lowest_free_slot(&BTreeSet::from([0, 1, 3]), 3), Ok(2));
        assert_eq!(lowest_free_slot(&BTreeSet::from([0, 2, 3]), 3), Ok(1));
        assert_eq!(
            lowest_free_slot(&BTreeSet::from([1, 2]), 2),
            Err(AuthorError::Full)
        );
        for (error, text) in [
            (
                AuthorError::Damaged { author: 1 },
                "the author table names author 1 ambiguously",
            ),
            (
                AuthorError::Moved {
                    uuid: AuthorUuid::parse("a"),
                },
                "author a has a different number on each side",
            ),
            (AuthorError::Full, "every author number is taken"),
        ] {
            assert_eq!(error.to_string(), text);
        }
    }

    const OURS: &str = "9f0e2c1a-5b3d-4e6f-8a7b-0c1d2e3f4a5b";

    #[test]
    fn an_install_prefers_one_slot_whatever_its_case() {
        assert_eq!(preferred_slot(OURS), 236);
        assert_eq!(preferred_slot(&OURS.to_uppercase()), 236);
        assert_eq!(preferred_slot("1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d"), 193);
    }

    #[test]
    fn installs_spread_over_every_slot_from_two() {
        let installs = 254 * 40;
        let mut counts: BTreeMap<u16, u32> = BTreeMap::new();
        for number in 0..installs {
            let uuid = format!("00000000-0000-4000-8000-{number:012x}");
            *counts.entry(preferred_slot(&uuid)).or_default() += 1;
        }
        assert_eq!(
            counts.keys().copied().collect::<Vec<_>>(),
            (2..=255).collect::<Vec<_>>()
        );
        assert!(
            counts.values().all(|count| (15..=70).contains(count)),
            "{counts:?}"
        );
    }

    #[test]
    fn joins_at_the_preferred_slot_or_the_next_free_one_up() {
        let none = BTreeSet::new();
        assert_eq!(joining_slot(OURS, &none, 255), Ok(236));
        assert_eq!(joining_slot(OURS, &none, u16::MAX), Ok(236));
        assert_eq!(
            joining_slot(OURS, &BTreeSet::from([236, 237]), 255),
            Ok(238)
        );
        let top: BTreeSet<u16> = (236..=255).collect();
        assert_eq!(joining_slot(OURS, &top, 255), Ok(2), "wraps to 2");
        let all_but_one: BTreeSet<u16> = (2..=255).collect();
        assert_eq!(joining_slot(OURS, &all_but_one, 255), Ok(1));
        assert_eq!(joining_slot(OURS, &none, 100), Ok(2), "above the limit");
        let everything: BTreeSet<u16> = (0..=255).collect();
        assert_eq!(joining_slot(OURS, &everything, 255), Err(AuthorError::Full));
        assert_eq!(joining_slot(OURS, &none, 0), Err(AuthorError::Full));
    }
}
