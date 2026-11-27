//! one request per blob, however many readers ask for it at once

use crate::entities::FileHash;
use crate::poison::lock;
use bytes::Bytes;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

/// the blob reads in flight, by hash
#[derive(Debug, Default)]
pub(crate) struct Flights(Mutex<HashMap<FileHash, Arc<Mutex<Flight>>>>);

#[derive(Debug, Default)]
struct Flight {
    done: bool,
    /// what the read brought back; `None` once done means it failed or was dropped
    bytes: Option<Bytes>,
    waiters: Vec<Waker>,
}

/// whether a reader of a blob fetches it or waits for the reader that is
pub(crate) enum Joined<'flights> {
    Lead(Leading<'flights>),
    Follow(Following),
}

impl Flights {
    pub(crate) fn join(&self, hash: FileHash) -> Joined<'_> {
        let mut flights = lock(&self.0);
        if let Some(flight) = flights.get(&hash) {
            Joined::Follow(Following(Arc::clone(flight)))
        } else {
            let flight = Arc::new(Mutex::new(Flight::default()));
            flights.insert(hash, Arc::clone(&flight));
            Joined::Lead(Leading {
                flights: self,
                hash,
                flight,
            })
        }
    }
}

/// the one read of a blob, which releases its waiters when dropped
pub(crate) struct Leading<'flights> {
    flights: &'flights Flights,
    hash: FileHash,
    flight: Arc<Mutex<Flight>>,
}

impl Leading<'_> {
    /// give what was read to everyone waiting
    pub(crate) fn landed(self, bytes: &Bytes) {
        lock(&self.flight).bytes = Some(bytes.clone());
    }
}

impl Drop for Leading<'_> {
    fn drop(&mut self) {
        lock(&self.flights.0).remove(&self.hash);
        let waiters = {
            let mut flight = lock(&self.flight);
            flight.done = true;
            std::mem::take(&mut flight.waiters)
        };
        for waiter in waiters {
            waiter.wake();
        }
    }
}

/// a wait for another reader's read, giving the bytes or `None` if it failed
pub(crate) struct Following(Arc<Mutex<Flight>>);

impl Future for Following {
    type Output = Option<Bytes>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Bytes>> {
        let mut flight = lock(&self.0);
        if flight.done {
            Poll::Ready(flight.bytes.clone())
        } else {
            if !flight
                .waiters
                .iter()
                .any(|waiter| waiter.will_wake(context.waker()))
            {
                flight.waiters.push(context.waker().clone());
            }
            Poll::Pending
        }
    }
}
