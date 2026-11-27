//! the pages a client holds a copy of, one copy of each at a time

use super::Client;
use crate::entities::{ItemId, PageId};
use crate::error::AlreadyOpen;
use crate::platform::Platform;
use crate::poison::lock;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

/// the pages a client holds a copy of, shared with each copy
#[derive(Debug, Default)]
pub(super) struct Claims(Arc<Mutex<HashSet<(ItemId, PageId)>>>);

/// a page a client holds a copy of, let go when dropped
#[expect(unnameable_types, reason = "what a held page keeps of a sealed trait")]
#[derive(Debug)]
pub struct PageClaim {
    held: Arc<Mutex<HashSet<(ItemId, PageId)>>>,
    key: (ItemId, PageId),
}

impl Drop for PageClaim {
    fn drop(&mut self) {
        lock(&self.held).remove(&self.key);
    }
}

impl<P: Platform> Client<P> {
    /// hold page `page` of `id`, or fail if a copy of it is held
    pub(crate) fn claim_one(&self, id: ItemId, page: PageId) -> Result<PageClaim, AlreadyOpen> {
        let mut claims = self.claim(id, [page])?;
        claims.pop().ok_or(AlreadyOpen { id, page })
    }

    /// hold every page of `pages` of `id`, or none if a copy of one is held
    pub(crate) fn claim(
        &self,
        id: ItemId,
        pages: impl IntoIterator<Item = PageId>,
    ) -> Result<Vec<PageClaim>, AlreadyOpen> {
        let Claims(shared) = &self.claims;
        let mut held = lock(shared);
        let mut claims = Vec::new();
        for page in pages {
            let key = (id, page);
            if held.insert(key) {
                claims.push(PageClaim {
                    held: Arc::clone(shared),
                    key,
                });
            } else {
                // unlocked first, since dropping a claim takes the lock
                drop(held);
                drop(claims);
                return Err(AlreadyOpen { id, page });
            }
        }
        Ok(claims)
    }
}
