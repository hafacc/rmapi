//! the notification socket of a native platform

use super::NativeError;
use crate::platform::{Frame, Handshake, Request, Response, Socket};
use futures_util::{SinkExt as _, StreamExt as _};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

/// open the socket `asked` names within `ping_interval`, sending its headers, that pings after
/// `ping_interval` of silence
pub(super) async fn connect(
    asked: &Request,
    ping_interval: Duration,
) -> Result<Handshake<NativeSocket>, NativeError> {
    let mut request = asked
        .url
        .as_str()
        .into_client_request()
        .map_err(NativeError::socket)?;
    for (name, value) in &asked.headers {
        request.headers_mut().insert(
            HeaderName::from_bytes(name.as_bytes())
                .map_err(|error| NativeError::socket(Error::from(error)))?,
            HeaderValue::from_str(value)
                .map_err(|error| NativeError::socket(Error::from(error)))?,
        );
    }
    let opened = tokio::time::timeout(ping_interval, connect_async(request))
        .await
        .map_err(|_| NativeError::OpenTimeout)?;
    match opened {
        Ok((stream, _)) => Ok(Handshake::Open(NativeSocket {
            stream,
            ping_interval,
            awaiting_pong: false,
        })),
        Err(Error::Http(response)) => {
            let status = response.status().as_u16();
            let body = response.into_body().unwrap_or_default();
            Ok(Handshake::Refused(Response::new(status, body)))
        }
        Err(error) => Err(NativeError::socket(error)),
    }
}

/// one notification socket of a [`NativePlatform`](super::NativePlatform)
#[derive(Debug)]
pub struct NativeSocket {
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
    ping_interval: Duration,
    awaiting_pong: bool,
}

impl Socket for NativeSocket {
    type Error = NativeError;

    async fn receive(&mut self) -> Result<Frame, NativeError> {
        loop {
            match tokio::time::timeout(self.ping_interval, self.stream.next()).await {
                Err(_) if self.awaiting_pong => return Err(NativeError::PingTimeout),
                Err(_) => {
                    self.stream
                        .send(Message::Ping(Vec::new().into()))
                        .await
                        .map_err(NativeError::socket)?;
                    self.awaiting_pong = true;
                }
                Ok(None) => return Ok(Frame::Closed),
                Ok(Some(message)) => {
                    self.awaiting_pong = false;
                    match message.map_err(NativeError::socket)? {
                        Message::Text(text) => return Ok(Frame::Text(text.as_str().to_owned())),
                        Message::Binary(bytes) => return Ok(Frame::Binary(bytes)),
                        Message::Close(_) => return Ok(Frame::Closed),
                        Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
                    }
                }
            }
        }
    }

    async fn close(&mut self) {
        // best effort, per the trait: the socket is abandoned either way
        let _ = self.stream.close(None).await;
    }
}

#[cfg(test)]
mod tests {
    use super::{NativeSocket, connect};
    use crate::platform::native::NativeError;
    use crate::platform::{Frame, Handshake, Socket as _};
    use bytes::Bytes;
    use futures_util::{SinkExt as _, StreamExt as _};
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
    use tokio_tungstenite::tungstenite::http::StatusCode;
    use tokio_tungstenite::tungstenite::{Message, Utf8Bytes};
    use tokio_tungstenite::{accept_async, accept_hdr_async};

    /// the request that opens a socket to `url`, sending `headers`
    fn get(url: &str, headers: &[(&'static str, &str)]) -> crate::platform::Request {
        let headers = headers
            .iter()
            .map(|(name, value)| (*name, (*value).into()))
            .collect();
        crate::platform::Request::new(crate::platform::Method::Get, url, headers, None)
    }

    async fn listener() -> (TcpListener, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        (listener, url)
    }

    const PING: Duration = Duration::from_secs(30);

    fn opened(handshake: Handshake<NativeSocket>) -> NativeSocket {
        match handshake {
            Handshake::Open(socket) => socket,
            Handshake::Refused(response) => panic!("refused with {}", response.status),
        }
    }

    #[expect(
        clippy::result_large_err,
        reason = "the handshake callback's signature is tungstenite's"
    )]
    #[tokio::test]
    async fn a_socket_carries_headers_and_hands_back_every_kind_of_message() {
        let (listener, url) = listener().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let check = |request: &Request, response: Response| {
                assert_eq!(request.headers()["authorization"], "Bearer token");
                Ok(response)
            };
            let mut socket = accept_hdr_async(stream, check).await.unwrap();
            socket
                .send(Message::Text(Utf8Bytes::from("hello")))
                .await
                .unwrap();
            socket
                .send(Message::Binary(vec![1, 2].into()))
                .await
                .unwrap();
            socket.close(None).await.unwrap();
        });

        let mut socket = opened(
            connect(&get(&url, &[("Authorization", "Bearer token")]), PING)
                .await
                .unwrap(),
        );
        assert_eq!(socket.receive().await.unwrap(), Frame::Text("hello".into()));
        assert_eq!(
            socket.receive().await.unwrap(),
            Frame::Binary(Bytes::from_static(&[1, 2]))
        );
        assert_eq!(socket.receive().await.unwrap(), Frame::Closed);
        server.await.unwrap();
    }

    #[expect(
        clippy::result_large_err,
        reason = "the handshake callback's signature is tungstenite's"
    )]
    #[tokio::test]
    async fn a_refused_upgrade_is_an_answer_rather_than_an_error() {
        let (listener, url) = listener().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let refuse = |_: &Request, _: Response| {
                let mut refusal = ErrorResponse::new(Some("expired".to_owned()));
                *refusal.status_mut() = StatusCode::UNAUTHORIZED;
                Err(refusal)
            };
            assert!(accept_hdr_async(stream, refuse).await.is_err());
        });

        let Handshake::Refused(response) = connect(&get(&url, &[]), PING).await.unwrap() else {
            panic!("a refused upgrade opened");
        };
        assert_eq!(response.status, 401);
        assert_eq!(response.text(), "expired");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_server_that_is_not_there_is_an_error() {
        let (listener, url) = listener().await;
        drop(listener);
        assert!(connect(&get(&url, &[]), PING).await.is_err());
        assert!(connect(&get("not a url", &[]), PING).await.is_err());
        assert!(
            connect(&get(&url, &[("bad name", "value")]), PING)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_secure_address_is_attempted_over_tls_rather_than_panicking() {
        let (listener, url) = listener().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            drop(stream);
        });
        let secure = url.replacen("ws://", "wss://", 1);
        assert!(connect(&get(&secure, &[]), PING).await.is_err());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_quiet_socket_that_answers_pings_stays_open() {
        let (listener, url) = listener().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            // reading is what answers the client's pings
            let pinged = socket.next().await.unwrap().unwrap();
            assert!(pinged.is_ping());
            socket.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(150)).await;
            socket.send(Message::Text("late".into())).await.unwrap();
            while let Some(message) = socket.next().await {
                if message.unwrap().is_close() {
                    return;
                }
            }
            panic!("the client never said goodbye");
        });

        let mut socket = opened(
            connect(&get(&url, &[]), Duration::from_millis(100))
                .await
                .unwrap(),
        );
        assert_eq!(socket.receive().await.unwrap(), Frame::Text("late".into()));
        socket.close().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_socket_that_stops_answering_pings_is_an_error() {
        let (listener, url) = listener().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let socket = accept_async(stream).await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
            drop(socket);
        });

        let mut socket = opened(
            connect(&get(&url, &[]), Duration::from_millis(20))
                .await
                .unwrap(),
        );
        let Err(NativeError::PingTimeout) = socket.receive().await else {
            panic!("a silent socket was not refused as timed out");
        };
        assert_eq!(
            NativeError::PingTimeout.to_string(),
            "the notification socket stopped answering pings"
        );
        server.await.unwrap();
    }
}
