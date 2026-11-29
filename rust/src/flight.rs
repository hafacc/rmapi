//! one run of a piece of work per blob, however many callers ask for it at once

use crate::entities::FileHash;
use crate::poison::lock;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

/// the work in flight, by hash, each giving a `Value`
#[derive(Debug)]
pub(crate) struct Flights<Value>(Mutex<HashMap<FileHash, Arc<Mutex<Flight<Value>>>>>);

impl<Value> Default for Flights<Value> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

#[derive(Debug)]
struct Flight<Value> {
    done: bool,
    /// what the work gave; `None` once done means it failed or was dropped
    value: Option<Value>,
    waiters: Vec<Waker>,
}

/// whether a caller does the work for a blob or waits for the caller that is
enum Joined<'flights, Value> {
    Lead(Leading<'flights, Value>),
    Follow(Following<Value>),
}

impl<Value: Clone> Flights<Value> {
    /// the value of `work` for `hash`, run once for every caller asking at the same time; a
    /// caller whose leader fails runs it again itself
    pub(crate) async fn share<Error>(
        &self,
        hash: FileHash,
        work: impl AsyncFnOnce() -> Result<Value, Error>,
    ) -> Result<Value, Error> {
        let leading = loop {
            match self.join(hash) {
                Joined::Lead(leading) => break leading,
                Joined::Follow(following) => {
                    if let Some(value) = following.await {
                        return Ok(value);
                    }
                }
            }
        };
        let done = work().await;
        if let Ok(value) = &done {
            leading.landed(value.clone());
        }
        done
    }

    fn join(&self, hash: FileHash) -> Joined<'_, Value> {
        let mut flights = lock(&self.0);
        if let Some(flight) = flights.get(&hash) {
            Joined::Follow(Following(Arc::clone(flight)))
        } else {
            let flight = Arc::new(Mutex::new(Flight {
                done: false,
                value: None,
                waiters: Vec::new(),
            }));
            flights.insert(hash, Arc::clone(&flight));
            Joined::Lead(Leading {
                flights: self,
                hash,
                flight,
            })
        }
    }
}

/// the one run of the work for a blob, which releases its waiters when dropped
struct Leading<'flights, Value> {
    flights: &'flights Flights<Value>,
    hash: FileHash,
    flight: Arc<Mutex<Flight<Value>>>,
}

impl<Value> Leading<'_, Value> {
    /// give what the work gave to everyone waiting
    fn landed(self, value: Value) {
        lock(&self.flight).value = Some(value);
    }
}

impl<Value> Drop for Leading<'_, Value> {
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

/// a wait for another caller's work, giving its value or `None` if it failed
struct Following<Value>(Arc<Mutex<Flight<Value>>>);

impl<Value: Clone> Future for Following<Value> {
    type Output = Option<Value>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Value>> {
        let mut flight = lock(&self.0);
        if flight.done {
            Poll::Ready(flight.value.clone())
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
