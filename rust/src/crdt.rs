//! the rules `.rm` pages and `.content` files share for comparing writes

mod authors;

pub use authors::AuthorError;
pub(crate) use authors::plan_yield;
#[cfg(test)]
pub(crate) use authors::preferred_slot;
pub(crate) use authors::{joining_slot, plan_authors};

/// the sort key of a register write, where the highest wins
// the tablet's tie-break is unconfirmed, see docs/crdt.md §9
pub(crate) const fn register_rank(author: u64, counter: u64) -> (u64, u64) {
    (counter, author)
}

#[cfg(test)]
mod tests {
    use super::register_rank;

    #[test]
    fn ranks_the_counter_before_the_author() {
        assert!(register_rank(1, 5) > register_rank(9, 4));
        assert!(register_rank(2, 5) > register_rank(1, 5));
    }

    #[test]
    fn ids_and_stamps_sort_as_writes() {
        use crate::files::CrdtStamp;
        use crate::files::page::blocks::CrdtId;
        assert!(CrdtId::new(1, 5) > CrdtId::new(9, 4));
        assert!(CrdtId::new(2, 5) > CrdtId::new(1, 5));
        assert!(CrdtStamp::new(1, 5) > CrdtStamp::new(9, 4));
        assert!(CrdtStamp::new(2, 5) > CrdtStamp::new(1, 5));
    }
}
