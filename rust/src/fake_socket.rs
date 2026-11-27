//! a websocket that plays a script, for tests of the notification stream

use crate::fake::Unreachable;
use crate::platform::{Frame, Handshake, Request, Response, Socket};
use crate::poison::lock;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// what one open does
#[derive(Debug)]
pub(crate) enum Script {
    /// the handshake gets no answer
    Unreachable,
    /// the server answers the upgrade with this status
    Refuse(u16),
    /// the socket opens, plays these, then ends
    Open(Vec<Step>),
}

/// one thing an open socket does
#[derive(Debug)]
pub(crate) enum Step {
    Frame(Frame),
    /// the connection breaks
    Break,
    /// the socket stays open and sends nothing
    #[cfg_attr(
        not(feature = "library"),
        expect(dead_code, reason = "only a sign-out ends a wait on it")
    )]
    Quiet,
}

impl Step {
    pub(crate) fn text(text: &str) -> Self {
        Self::Frame(Frame::Text(text.to_owned()))
    }
}

/// what the sockets saw
#[derive(Debug, Default)]
struct Record {
    scripts: VecDeque<Script>,
    /// every open, as the url and headers it was asked for
    connects: Vec<(String, Vec<(String, String)>)>,
    closes: usize,
}

/// scripted sockets, whose clones share one script and record
#[derive(Debug, Clone, Default)]
pub(crate) struct FakeSockets(Arc<Mutex<Record>>);

impl FakeSockets {
    pub(crate) fn new(scripts: impl IntoIterator<Item = Script>) -> Self {
        let sockets = Self::default();
        lock(&sockets.0).scripts.extend(scripts);
        sockets
    }

    pub(crate) fn connects(&self) -> Vec<(String, Vec<(String, String)>)> {
        lock(&self.0).connects.clone()
    }

    pub(crate) fn closes(&self) -> usize {
        lock(&self.0).closes
    }
}

impl FakeSockets {
    pub(crate) fn connect(&self, request: &Request) -> Result<Handshake<FakeSocket>, Unreachable> {
        let mut record = lock(&self.0);
        record.connects.push((
            request.url.clone(),
            request
                .headers
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (**value).to_owned()))
                .collect(),
        ));
        let authorized = request
            .header("authorization")
            .and_then(|value| value.strip_prefix("Bearer "))
            .is_some_and(|token| !token.is_empty());
        if authorized {
            match record.scripts.pop_front() {
                Some(Script::Unreachable) => Err(Unreachable),
                Some(Script::Refuse(status)) => Ok(Handshake::Refused(Response::new(
                    status,
                    b"refused".to_vec(),
                ))),
                Some(Script::Open(steps)) => Ok(Handshake::Open(FakeSocket {
                    steps: steps.into(),
                    record: Arc::clone(&self.0),
                })),
                None => Ok(Handshake::Refused(Response::new(404, Vec::new()))),
            }
        } else {
            Ok(Handshake::Refused(Response::new(
                401,
                b"unauthorized".to_vec(),
            )))
        }
    }
}

/// one open socket, playing its script
#[derive(Debug)]
pub(crate) struct FakeSocket {
    steps: VecDeque<Step>,
    record: Arc<Mutex<Record>>,
}

impl Socket for FakeSocket {
    type Error = Unreachable;

    async fn receive(&mut self) -> Result<Frame, Unreachable> {
        match self.steps.pop_front() {
            Some(Step::Frame(frame)) => Ok(frame),
            Some(Step::Break) => Err(Unreachable),
            Some(Step::Quiet) => std::future::pending().await,
            None => Ok(Frame::Closed),
        }
    }

    async fn close(&mut self) {
        lock(&self.record).closes += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::{FakeSockets, Script};
    use crate::platform::{Handshake, Method, Request};

    #[test]
    fn an_open_that_proves_no_session_is_refused_and_plays_no_script() {
        let sockets = FakeSockets::new([Script::Open(Vec::new())]);
        for wrong in [None, Some("Bearer"), Some("Bearer "), Some("a-session")] {
            let headers = wrong
                .map(|value| ("Authorization", value.into()))
                .into_iter()
                .collect();
            let request = Request::new(Method::Get, "wss://x", headers, None);
            assert!(
                matches!(
                    sockets.connect(&request),
                    Ok(Handshake::Refused(response)) if response.status == 401
                ),
                "{wrong:?}"
            );
        }
        let headers = vec![("authorization", "Bearer a-session".into())];
        let request = Request::new(Method::Get, "wss://x", headers, None);
        assert!(matches!(sockets.connect(&request), Ok(Handshake::Open(_))));
        assert_eq!(sockets.connects().len(), 5);
    }
}
