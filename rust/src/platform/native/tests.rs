use super::{
    NativeBody, NativeError, NativeOptions, NativePlatform, NativeState, NativeStore, OnAnswer,
};
#[cfg(feature = "library")]
use crate::ClientFiles as _;
use crate::entities::FileHash;
#[cfg(feature = "library")]
use crate::library::Handles as _;
use crate::platform::{
    Blob, BodyHashes, Downloaded, Method, Platform as _, Received, Request, Store as _,
};
use crate::platform::{Body, BodyFailure};
#[cfg(feature = "library")]
use crate::test_support::assert_send;
use async_lock::Barrier;
use bytes::Bytes;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

/// one request as the server read it
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// an http server on a loopback port, answering each request on a connection of its own
async fn serve<Answer>(answer: Answer) -> (String, Arc<Mutex<Vec<Seen>>>)
where
    Answer: Fn(&Seen) -> (u16, Vec<u8>) + Send + Sync + 'static,
{
    let answer = Arc::new(answer);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let answer = Arc::clone(&answer);
            let record = Arc::clone(&record);
            tokio::spawn(async move {
                let mut read = Vec::new();
                let mut buffer = [0u8; 4096];
                let head_end = loop {
                    let count = stream.read(&mut buffer).await.unwrap();
                    if count == 0 {
                        return;
                    }
                    read.extend_from_slice(&buffer[..count]);
                    if let Some(at) = read.windows(4).position(|window| window == b"\r\n\r\n") {
                        break at + 4;
                    }
                };
                let head = String::from_utf8_lossy(&read[..head_end]).into_owned();
                let mut lines = head.split("\r\n");
                let mut start = lines.next().unwrap().split(' ');
                let method = start.next().unwrap().to_owned();
                let path = start.next().unwrap().to_owned();
                let headers: Vec<(String, String)> = lines
                    .filter_map(|line| line.split_once(": "))
                    .map(|(name, value)| (name.to_lowercase(), value.to_owned()))
                    .collect();
                let length: usize = headers
                    .iter()
                    .find(|(name, _)| name == "content-length")
                    .map_or(0, |(_, value)| value.parse().unwrap());
                let mut body = read[head_end..].to_vec();
                while body.len() < length {
                    let count = stream.read(&mut buffer).await.unwrap();
                    body.extend_from_slice(&buffer[..count]);
                }
                let seen = Seen {
                    method,
                    path,
                    headers,
                    body,
                };
                let (status, reply) = answer(&seen);
                record.lock().unwrap().push(seen);
                let head = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    reply.len()
                );
                stream.write_all(head.as_bytes()).await.unwrap();
                stream.write_all(&reply).await.unwrap();
                stream.shutdown().await.unwrap();
            });
        }
    });
    (url, seen)
}

fn get(url: &str) -> Request {
    Request::new(Method::Get, url, vec![("rm-filename", "a".into())], None)
}

/// a platform in memory with `options`
fn with<A: OnAnswer>(options: NativeOptions<A>) -> NativePlatform<A> {
    NativePlatform::new(NativeStore::default(), NativeState::default(), options)
}

/// options that retry a request `retries` times
fn retrying(retries: u32) -> NativeOptions {
    NativeOptions {
        max_transient_retries: retries,
        ..NativeOptions::default()
    }
}

/// the account of the platforms kept in a directory
fn account() -> crate::auth::AccountId {
    crate::auth::AccountId::new("auth0|an-account")
}

fn platform() -> NativePlatform {
    // a millisecond of backoff at most, so a retried request does not hold a test up
    with(retrying(2))
}

#[tokio::test]
async fn a_batch_is_answered_in_order_and_a_refusal_is_an_answer() {
    let (url, seen) = serve(|seen: &Seen| {
        if seen.path == "/missing" {
            (404, b"gone".to_vec())
        } else {
            (200, seen.path.clone().into_bytes())
        }
    })
    .await;
    let requests: Vec<Request> = ["/one", "/missing", "/three"]
        .iter()
        .map(|path| get(&format!("{url}{path}")))
        .collect();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let hearing = Arc::clone(&heard);
    let platform = with(retrying(2).with_on_answer(move |_: &Request, status| {
        hearing.lock().unwrap().push(status);
    }));
    assert!(format!("{platform:?}").starts_with("NativePlatform"));
    let answers = platform.send_many(&requests).await;
    heard.lock().unwrap().sort_unstable();
    assert_eq!(*heard.lock().unwrap(), [200, 200, 404]);
    let answers: Vec<(u16, Bytes)> = answers
        .into_iter()
        .map(Result::unwrap)
        .map(|answer| {
            assert_eq!(answer.sha256(), FileHash::of(&answer.response().body));
            let response = answer.into_response();
            (response.status, response.body)
        })
        .collect();
    assert_eq!(
        answers,
        [
            (200, Bytes::from_static(b"/one")),
            (404, Bytes::from_static(b"gone")),
            (200, Bytes::from_static(b"/three")),
        ]
    );
    let seen = seen.lock().unwrap();
    assert!(seen.iter().all(|request| {
        request.method == "GET"
            && request
                .headers
                .contains(&("rm-filename".to_owned(), "a".to_owned()))
    }));
}

#[tokio::test]
async fn a_server_error_is_retried_only_where_a_request_may_be_sent_again() {
    let (url, seen) = serve(|seen: &Seen| {
        if seen.body == b"twice" {
            (503, Vec::new())
        } else {
            (200, Vec::new())
        }
    })
    .await;
    let statuses = Arc::new(Mutex::new(Vec::new()));
    let heard = Arc::clone(&statuses);
    let platform = with(retrying(2).with_on_answer(move |_: &Request, status| {
        heard.lock().unwrap().push(status);
    }));
    let retried = Request::new(
        Method::Put,
        &url,
        Vec::new(),
        Some(Bytes::from_static(b"twice")),
    );
    assert_eq!(
        platform.send_many(std::slice::from_ref(&retried)).await[0]
            .as_ref()
            .unwrap()
            .response()
            .status,
        503
    );
    assert_eq!(seen.lock().unwrap().len(), 3);
    assert_eq!(*statuses.lock().unwrap(), [503, 503, 503]);
    assert_eq!(
        platform
            .send_many(&[Request {
                retryable: false,
                ..retried
            }])
            .await[0]
            .as_ref()
            .unwrap()
            .response()
            .status,
        503
    );
    assert_eq!(seen.lock().unwrap().len(), 4);

    let empty = Request::new(Method::Post, &url, Vec::new(), Some(Bytes::new()));
    platform.send_many(&[empty]).await[0].as_ref().unwrap();
    let last = seen.lock().unwrap().last().cloned().unwrap();
    assert!(
        last.headers
            .contains(&("content-length".to_owned(), "0".to_owned())),
        "an empty body still says how long it is"
    );
}

#[tokio::test]
async fn a_request_with_no_answer_fails_alone() {
    let (url, _) = serve(|seen: &Seen| (200, seen.path.clone().into_bytes())).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let nowhere = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let answers = with(retrying(0))
        .send_many(&[
            get(&format!("{url}/one")),
            get(&nowhere),
            get(&format!("{url}/three")),
        ])
        .await;
    assert!(matches!(
        answers.as_slice(),
        [Ok(one), Err(NativeError::Http(_)), Ok(three)]
            if one.response().body == "/one" && three.response().body == "/three"
    ));
}

#[tokio::test]
async fn a_body_is_sent_from_bytes_a_file_or_the_store() {
    let (url, seen) = serve(|_: &Seen| (200, b"kept".to_vec())).await;
    let directory = crate::test_support::scratch("upload");
    let file = directory.join("body.pdf");
    let contents = vec![7u8; 600_000];
    std::fs::write(&file, &contents).unwrap();

    let platform = NativePlatform::in_directory(
        directory.join("store"),
        &account(),
        NativeOptions::default(),
    );
    let request = Request::new(Method::Put, &url, Vec::new(), None);
    let from_file = NativeBody::from_file(&file);
    let answer = platform
        .upload(&request, Body::Given(&from_file))
        .await
        .unwrap();
    assert_eq!(
        (answer.status, answer.body),
        (200, Bytes::from_static(b"kept"))
    );
    let from_bytes = NativeBody::from_bytes(Bytes::from_static(b"small"));
    platform
        .upload(&request, Body::Given(&from_bytes))
        .await
        .unwrap();
    let hash = FileHash::of(b"stored");
    platform
        .store()
        .put(&[Blob::new(hash, Bytes::from_static(b"stored"))])
        .await
        .unwrap();
    platform.upload(&request, Body::Stored(hash)).await.unwrap();
    let missing = platform
        .upload(&request, Body::Stored(FileHash::of(b"never")))
        .await;
    let never = FileHash::of(b"never");
    assert!(matches!(missing, Err(BodyFailure::Unavailable(hash)) if hash == never));

    let bodies: Vec<Vec<u8>> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.body.clone())
        .collect();
    assert_eq!(bodies, [contents, b"small".to_vec(), b"stored".to_vec()]);
    let _ = std::fs::remove_dir_all(&directory);
}

#[tokio::test]
async fn a_download_is_kept_under_the_digest_it_arrived_with() {
    let (url, _) = serve(|seen: &Seen| {
        if seen.path == "/gone" {
            (404, b"no".to_vec())
        } else {
            (200, b"the pdf".to_vec())
        }
    })
    .await;
    let directory = crate::test_support::scratch("download");
    let hash = FileHash::of(b"the pdf");
    for platform in [
        NativePlatform::default(),
        NativePlatform::in_directory(&directory, &account(), NativeOptions::default()),
    ] {
        let received = Received::default();
        let fetched = platform
            .download(&get(&format!("{url}/pdf")), &received)
            .await
            .unwrap();
        assert_eq!(received.bytes(), 7, "each chunk is reported as it arrives");
        assert_eq!(
            fetched,
            Downloaded::Stored {
                size: 7,
                sha256: hash
            }
        );
        assert_eq!(
            platform.store().get(hash).await.unwrap().unwrap(),
            "the pdf"
        );
        let refused = platform
            .download(&get(&format!("{url}/gone")), &Received::default())
            .await
            .unwrap();
        assert!(matches!(refused, Downloaded::Refused(response) if response.status == 404));
    }
    if let NativeStore::Files(files) =
        NativePlatform::in_directory(&directory, &account(), NativeOptions::default()).store()
    {
        assert!(files.path_for(hash).exists());
    }
    let _ = std::fs::remove_dir_all(&directory);
}

#[tokio::test]
async fn a_body_hashes_alike_from_memory_and_from_a_file() {
    let directory = crate::test_support::scratch("hash");
    let contents: Vec<u8> = (0..700_000u32)
        .map(|value| value.to_le_bytes()[0])
        .collect();
    let file = directory.join("body");
    std::fs::write(&file, &contents).unwrap();
    let platform = NativePlatform::default();

    let expected = BodyHashes::of(&contents);
    let from_file = NativeBody::from_file(&file);
    assert_eq!(
        platform.hash(Body::Given(&from_file)).await.unwrap(),
        expected
    );
    let from_bytes = NativeBody::from_bytes(contents.clone());
    assert_eq!(
        platform.hash(Body::Given(&from_bytes)).await.unwrap(),
        expected
    );

    let hash = FileHash::of(b"held");
    platform
        .store()
        .put(&[Blob::new(hash, Bytes::from_static(b"held"))])
        .await
        .unwrap();
    assert_eq!(
        platform.hash(Body::Stored(hash)).await.unwrap(),
        BodyHashes::of(b"held")
    );
    let never = FileHash::of(b"never");
    assert!(matches!(
        platform.hash(Body::Stored(never)).await,
        Err(BodyFailure::Unavailable(hash)) if hash == never
    ));
    let _ = std::fs::remove_dir_all(&directory);
}

#[tokio::test]
async fn a_client_handed_in_is_the_one_sent_through() {
    let (url, seen) = serve(|_: &Seen| (200, Vec::new())).await;
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert("x-own", reqwest::header::HeaderValue::from_static("yes"));
    let client = NativeOptions::client_builder()
        .default_headers(headers)
        .build()
        .unwrap();
    let platform = with(NativeOptions {
        client,
        ..NativeOptions::default()
    });
    platform.send_many(&[get(&url)]).await[0].as_ref().unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    for request in seen.iter() {
        assert!(
            request
                .headers
                .contains(&("x-own".to_owned(), "yes".to_owned()))
        );
    }
}

#[test]
fn the_clock_and_randomness_are_the_machine_s() {
    let options = NativeOptions {
        client: NativeOptions::client_builder().build().unwrap(),
        concurrency: std::num::NonZeroUsize::MIN,
        ping_interval: Duration::from_secs(1),
        ..NativeOptions::default()
    };
    assert!(format!("{options:?}").starts_with("NativeOptions"));
    let _platform = with(options);
    let io = NativeError::from(std::io::Error::other("disk"));
    assert_eq!(io.to_string(), "a file could not be read or written");
    assert!(std::error::Error::source(&io).is_some());
    assert!(std::error::Error::source(&NativeError::PingTimeout).is_none());
    let unavailable = BodyFailure::<NativeError>::Unavailable(FileHash::of(b""));
    assert_eq!(
        unavailable.to_string(),
        format!("the store does not hold blob {}", FileHash::of(b""))
    );
    assert!(std::error::Error::source(&unavailable).is_none());
}

/// a server that answers the nth connection with the nth of `replies`, then closes or holds it
async fn serve_raw(replies: Vec<(&'static [u8], bool)>) -> (String, Arc<Mutex<usize>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let served = Arc::new(Mutex::new(0));
    let count = Arc::clone(&served);
    tokio::spawn(async move {
        for (reply, hold) in replies {
            let (mut stream, _) = listener.accept().await.unwrap();
            *count.lock().unwrap() += 1;
            tokio::spawn(async move {
                let mut read = Vec::new();
                let mut buffer = [0u8; 4096];
                while !read.windows(4).any(|window| window == b"\r\n\r\n") {
                    let count = stream.read(&mut buffer).await.unwrap();
                    if count == 0 {
                        return;
                    }
                    read.extend_from_slice(&buffer[..count]);
                }
                stream.write_all(reply).await.unwrap();
                stream.flush().await.unwrap();
                if hold {
                    std::future::pending::<()>().await;
                }
                let _ = stream.shutdown().await;
            });
        }
    });
    (url, served)
}

const CUT_SHORT: &[u8] = b"HTTP/1.1 200 OK\r\ncontent-length: 10\r\nconnection: close\r\n\r\nhal";
const WHOLE: &[u8] = b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\nwhole";

#[tokio::test]
async fn an_answer_cut_short_is_asked_for_again_where_the_request_may_be() {
    let (url, served) = serve_raw(vec![(CUT_SHORT, false), (WHOLE, false)]).await;
    let answers = platform().send_many(&[get(&url)]).await;
    assert_eq!(answers[0].as_ref().unwrap().response().body, "whole");
    assert_eq!(*served.lock().unwrap(), 2);

    let (url, served) = serve_raw(vec![(CUT_SHORT, false), (WHOLE, false)]).await;
    let answers = platform()
        .send_many(&[Request {
            retryable: false,
            ..get(&url)
        }])
        .await;
    assert!(matches!(answers[0], Err(NativeError::Http(_))));
    assert_eq!(*served.lock().unwrap(), 1);

    let (url, served) = serve_raw(vec![(CUT_SHORT, false), (WHOLE, false)]).await;
    let directory = crate::test_support::scratch("cut");
    let received = Received::default();
    let fetched = NativePlatform::in_directory(&directory, &account(), retrying(2))
        .download(&get(&url), &received)
        .await
        .unwrap();
    assert_eq!(received.bytes(), 5, "a retry reports from the start again");
    assert_eq!(
        fetched,
        Downloaded::Stored {
            size: 5,
            sha256: FileHash::of(b"whole")
        }
    );
    assert_eq!(*served.lock().unwrap(), 2);
    assert_eq!(temporaries(&directory), 0, "the half that arrived is gone");
    let _ = std::fs::remove_dir_all(&directory);
}

/// how many temporary files sit anywhere under `directory`
fn temporaries(directory: &std::path::Path) -> usize {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return 0;
    };
    entries
        .map(|entry| entry.unwrap().path())
        .map(|path| {
            if path.is_dir() {
                temporaries(&path)
            } else {
                usize::from(path.extension().is_some_and(|extension| extension == "tmp"))
            }
        })
        .sum()
}

#[tokio::test]
async fn a_download_that_is_dropped_leaves_no_file_behind() {
    let (url, _) = serve_raw(vec![(CUT_SHORT, true)]).await;
    let directory = crate::test_support::scratch("dropped");
    let platform = NativePlatform::in_directory(&directory, &account(), retrying(0));
    let request = get(&url);
    let received = Received::default();
    let mut download = Box::pin(platform.download(&request, &received));
    // until the half that arrives is in a file of its own
    for _ in 0..500 {
        let waited = tokio::time::timeout(Duration::from_millis(10), &mut download);
        assert!(waited.await.is_err(), "the body never ends");
        if temporaries(&directory) > 0 {
            break;
        }
    }
    assert_eq!(temporaries(&directory), 1);
    drop(download);
    assert_eq!(temporaries(&directory), 0);
    let _ = std::fs::remove_dir_all(&directory);
}

#[tokio::test]
async fn a_request_for_the_status_alone_does_not_wait_for_the_body() {
    let (url, _) = serve_raw(vec![(CUT_SHORT, true)]).await;
    let answers = tokio::time::timeout(
        Duration::from_secs(20),
        platform().send_many(&[Request {
            status_only: true,
            ..get(&url)
        }]),
    )
    .await
    .expect("answered once the status arrived, though the body never ends");
    let answer = answers[0].as_ref().unwrap();
    assert_eq!(answer.sha256(), FileHash::of(b""));
    let answer = answer.response();
    assert_eq!((answer.status, answer.body.len()), (200, 0));
}

#[tokio::test]
async fn a_server_that_goes_quiet_is_given_up_on() {
    let (url, _) = serve_raw(vec![(b"", true), (CUT_SHORT, true)]).await;
    let brief = Duration::from_millis(100);
    let client = NativeOptions::client_builder()
        .connect_timeout(brief)
        .read_timeout(brief)
        .build()
        .unwrap();
    let platform = with(NativeOptions {
        client,
        ..retrying(0)
    });
    for silent in ["before the status", "part way through the body"] {
        let answers =
            tokio::time::timeout(Duration::from_secs(20), platform.send_many(&[get(&url)]))
                .await
                .unwrap_or_else(|_| panic!("still waiting on a server quiet {silent}"));
        assert!(
            matches!(&answers[0], Err(NativeError::Http(cause))
                if cause.error().downcast_ref::<crate::HttpError>().map(crate::HttpError::inner).is_some_and(|error| error.is_timeout() || error.is_body() || error.is_decode())),
            "{silent}: {:?}",
            answers[0]
        );
    }
}

#[tokio::test]
async fn a_batch_has_no_more_requests_in_flight_than_the_concurrency() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    // the requests in flight, the most at once, and what holds each answer until the round's
    // concurrency has arrived
    let round = Arc::new(Mutex::new((0usize, 0usize, Arc::new(Barrier::new(1)))));
    let counts = Arc::clone(&round);
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let counts = Arc::clone(&counts);
            tokio::spawn(async move {
                let barrier = {
                    let mut counts = counts.lock().unwrap();
                    counts.0 += 1;
                    counts.1 = counts.1.max(counts.0);
                    Arc::clone(&counts.2)
                };
                let mut read = Vec::new();
                let mut buffer = [0u8; 4096];
                while !read.windows(4).any(|window| window == b"\r\n\r\n") {
                    let count = stream.read(&mut buffer).await.unwrap();
                    if count == 0 {
                        return;
                    }
                    read.extend_from_slice(&buffer[..count]);
                }
                let waited = tokio::time::timeout(Duration::from_secs(10), barrier.wait()).await;
                // a request let through early stays counted a little longer, so one more
                // in flight than the concurrency shows in the peak
                tokio::time::sleep(Duration::from_millis(20)).await;
                counts.lock().unwrap().0 -= 1;
                if waited.is_ok() {
                    stream.write_all(WHOLE).await.unwrap();
                }
                let _ = stream.shutdown().await;
            });
        }
    });
    let requests: Vec<Request> = std::iter::repeat_with(|| get(&url)).take(4).collect();
    for concurrency in [1, 4] {
        *round.lock().unwrap() = (0, 0, Arc::new(Barrier::new(concurrency)));
        let platform = with(NativeOptions {
            concurrency: std::num::NonZeroUsize::new(concurrency).unwrap(),
            ..NativeOptions::default()
        });
        let answers = platform.send_many(&requests).await;
        assert!(answers.iter().all(Result::is_ok), "{answers:?}");
        assert_eq!(round.lock().unwrap().1, concurrency);
    }
}

#[tokio::test]
async fn batches_sent_at_once_have_no_more_requests_in_flight_than_the_concurrency() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    // the requests in flight and the most at once
    let counts = Arc::new(Mutex::new((0usize, 0usize)));
    let counting = Arc::clone(&counts);
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let counts = Arc::clone(&counting);
            tokio::spawn(async move {
                let mut read = Vec::new();
                let mut buffer = [0u8; 4096];
                while !read.windows(4).any(|window| window == b"\r\n\r\n") {
                    let count = stream.read(&mut buffer).await.unwrap();
                    if count == 0 {
                        return;
                    }
                    read.extend_from_slice(&buffer[..count]);
                }
                {
                    let mut counts = counts.lock().unwrap();
                    counts.0 += 1;
                    counts.1 = counts.1.max(counts.0);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
                counts.lock().unwrap().0 -= 1;
                stream.write_all(WHOLE).await.unwrap();
                let _ = stream.shutdown().await;
            });
        }
    });
    let platform = with(NativeOptions {
        concurrency: std::num::NonZeroUsize::new(2).unwrap(),
        ..NativeOptions::default()
    });
    let requests: Vec<Request> = std::iter::repeat_with(|| get(&url)).take(2).collect();
    let batches = futures_util::future::join_all(
        std::iter::repeat_with(|| platform.send_many(&requests)).take(4),
    )
    .await;
    assert!(batches.iter().flatten().all(Result::is_ok), "{batches:?}");
    assert_eq!(counts.lock().unwrap().1, 2);
}

#[tokio::test]
async fn a_socket_opens_and_pings_on_the_interval_set() {
    use crate::platform::{Handshake, Socket as _};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        // never read, so no ping is answered
        let socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        drop(socket);
        // accepted and never upgraded
        let (silent, _) = listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        drop(silent);
    });
    let platform = with(NativeOptions {
        ping_interval: Duration::from_millis(20),
        ..NativeOptions::default()
    });
    let request = Request::new(Method::Get, &url, Vec::new(), None);
    let Handshake::Open(mut socket) = platform.connect(&request).await.unwrap() else {
        panic!("the upgrade was refused");
    };
    assert!(matches!(
        socket.receive().await,
        Err(NativeError::PingTimeout)
    ));
    let opening = platform.connect(&request).await;
    assert!(
        matches!(opening, Err(NativeError::OpenTimeout)),
        "{:?}",
        opening.err()
    );
    assert_eq!(
        NativeError::OpenTimeout.to_string(),
        "the notification socket did not open in time"
    );
    server.await.unwrap();
}

#[test]
fn a_batch_is_as_large_as_it_is_set_to_be() {
    let hundred = std::num::NonZeroUsize::new(100).unwrap();
    assert_eq!(NativePlatform::default().max_batch().get(), 32);
    let platform = with(NativeOptions {
        max_batch: hundred,
        ..NativeOptions::default()
    });
    assert_eq!(platform.max_batch(), hundred);
}

#[cfg(feature = "library")]
fn assert_send_sync<T: Send + Sync>() {}

/// a native host spawns these and shares the handles between threads
#[cfg(feature = "library")]
#[test]
fn native_handles_errors_and_futures_are_send() {
    use crate::client::Client;
    use crate::entities::InstallId;
    use crate::entities::PageId;
    use crate::entities::{ItemId, ItemRef};
    use crate::error::Error;
    use crate::library::{Library, PageError};
    use crate::notifications::Notifications;

    assert_send_sync::<NativePlatform>();
    assert_send_sync::<Client<NativePlatform>>();
    assert_send_sync::<Library<NativePlatform>>();
    assert_send_sync::<Error<NativeError>>();
    assert_send_sync::<PageError<NativeError>>();
    assert_send_sync::<Notifications<Arc<Client<NativePlatform>>>>();

    let client = Client::from_session(
        NativePlatform::default(),
        crate::fake::given_session(),
        &crate::ClientOptions::default(),
    );
    let item = ItemRef::new(
        ItemId::parse("0b5a8c1e-6f7d-4a2b-9c3d-1e2f3a4b5c6d").unwrap(),
        FileHash::of(b"item"),
    );
    assert_send(&client.list_items());
    assert_send(&client.metadata(item));
    assert_send(&client.rename(item, "renamed"));
    assert_send(&client.create_folder("folder", crate::entities::Destination::Root));
    let mut notifications = client.notifications();
    assert_send(&notifications);
    assert_send(&notifications.next());

    let library = crate::library::tests::empty_as(client, InstallId::named("laptop")).unwrap();
    assert_send(&library.sync(&crate::library::SyncOptions::default()));
    assert_send(&library.sync_until_sent(Duration::from_secs(1)));
    assert_send(&library.wait_for_change(crate::library::LibraryVersion::default()));
    assert_send(&async {
        let document = library.document(item.id())?;
        let page = document.page(PageId::named("page")).await.ok()??;
        page.open(crate::files::page::DeviceModel::Rm110).await.ok()
    });
    assert_send(&async {
        let document = library.document(item.id())?;
        let pages: Vec<_> = document.pages().await.ok()?.collect();
        let copies = document
            .copy_pages(pages, crate::files::PagePosition::End)
            .await;
        copies.ok()
    });
    assert_send(&async {
        let entry = library.entry(item.id())?;
        entry.store_files_with_progress(|_| {}).await.ok()?;
        Some(entry.unstored_files().await.ok()?.len())
    });
    assert_send(&library.unstored_files());
    assert_send(&library.prune_store());
}

#[cfg(feature = "library")]
fn assert_error<E: std::error::Error + Send + Sync + 'static>() {}

/// every public error is a thread-safe `'static` error, and the public handles and values
/// are `Send + Sync`, so a later field cannot take either away unnoticed
#[cfg(feature = "library")]
#[test]
fn public_errors_and_handles_are_thread_safe() {
    use crate::entities::{FileHash, InstallId, ItemId, ItemRef, PageId};
    use crate::files::page::blocks::{AuthorId, CrdtId};
    use crate::files::page::{LayerId, Page, PageMut};
    use crate::kind::Any;
    use crate::library::{Changes, Entries, Entry, Folder, Library};
    use crate::platform::SavedState;
    use crate::platform::native::{NativeState, StateDir};
    use crate::{error, files, library};

    assert_error::<crate::ValidationError>();
    assert_error::<crate::ValidationErrorKind>();
    assert_error::<crate::auth::TokenError>();
    assert_error::<crate::auth::ConnectCodeError>();
    assert_error::<crate::OtherDevice>();
    assert_error::<crate::OtherAccount>();
    assert_error::<crate::SetSessionError>();
    assert_error::<crate::ParseIdError>();
    assert_error::<crate::ParseHashError>();
    assert_error::<NativeError>();
    assert_error::<error::AlreadyOpen>();
    assert_error::<error::Error<NativeError>>();
    assert_error::<error::KindError<NativeError>>();
    assert_error::<error::ItemError<NativeError>>();
    assert_error::<error::MoveError<NativeError>>();
    assert_error::<error::MoveManyError<NativeError>>();
    assert_error::<error::RestoreError<NativeError>>();
    assert_error::<error::CreateError<NativeError>>();
    assert_error::<error::PageError<NativeError>>();
    assert_error::<error::OpenPageError<NativeError>>();
    assert_error::<error::AllPagesError<NativeError>>();
    assert_error::<error::PutPageError<NativeError>>();
    assert_error::<error::BodyError<NativeError>>();
    assert_error::<files::DocumentEditError>();
    assert_error::<files::ContentEditError>();
    assert_error::<files::ContentMergeError>();
    assert_error::<files::AnyContentMergeError>();
    assert_error::<files::PageNotFound>();
    assert_error::<files::page::AuthorError>();
    assert_error::<files::page::ReadError>();
    assert_error::<files::page::EditError>();
    assert_error::<files::page::LayerError>();
    assert_error::<files::page::TextError>();
    assert_error::<files::page::MergeError>();
    assert_error::<files::page::ResolveError>();
    assert_error::<library::MoveError>();
    assert_error::<library::RestoreError>();
    assert_error::<library::NotHeld>();
    assert_error::<library::CreateError<NativeError>>();
    assert_error::<library::BodyError<NativeError>>();
    assert_error::<library::StoreBodyError<NativeError>>();
    assert_error::<library::PageError<NativeError>>();
    assert_error::<library::OpenPageError<NativeError>>();
    assert_error::<library::DefinitionError<NativeError>>();
    assert_error::<library::ContentError<NativeError>>();
    assert_error::<library::ConflictError<NativeError>>();
    assert_error::<library::SyncError<NativeError>>();
    assert_error::<library::FetchError<NativeError>>();
    assert_error::<library::FileError<NativeError>>();
    assert_error::<library::UntilSentError<NativeError>>();
    assert_error::<library::LoadError<NativeError>>();
    assert_error::<library::LoadFailed<NativePlatform>>();
    assert_error::<library::ContentError<NativeError>>();
    assert_error::<library::CopyError>();
    assert_error::<library::ConflictReason>();
    assert_error::<library::ContentConflict>();
    #[cfg(feature = "archive")]
    {
        assert_error::<crate::ArchiveError>();
        assert_error::<crate::ExportError<NativeError>>();
        assert_error::<crate::ImportError<NativeError>>();
    }

    assert_send_sync::<Page>();
    assert_send_sync::<PageMut<'static>>();
    assert_send_sync::<crate::ClientPage<&crate::Client<NativePlatform>>>();
    assert_send_sync::<crate::ClientContent<Arc<crate::Client<NativePlatform>>>>();
    assert_send_sync::<files::DocumentContent>();
    assert_send_sync::<files::Metadata>();
    assert_send_sync::<crate::Listing<NativeError>>();
    assert_send_sync::<crate::ManyResult>();
    assert_send_sync::<ItemRef<Any>>();
    assert_send_sync::<ItemId>();
    assert_send_sync::<PageId>();
    assert_send_sync::<InstallId>();
    assert_send_sync::<FileHash>();
    assert_send_sync::<LayerId>();
    assert_send_sync::<AuthorId>();
    assert_send_sync::<CrdtId>();
    assert_send_sync::<crate::raw::RawClient<NativePlatform>>();
    assert_send_sync::<Entry<&'static Library<NativePlatform>>>();
    assert_send_sync::<Folder<&'static Library<NativePlatform>>>();
    assert_send_sync::<Entries<&'static Library<NativePlatform>>>();
    assert_send_sync::<Changes<&'static Library<NativePlatform>>>();
    assert_send_sync::<StateDir>();
    assert_send_sync::<NativeState>();
    assert_send_sync::<SavedState>();
}

#[tokio::test]
async fn a_body_is_kept_under_its_hash_from_bytes_or_a_file() {
    let directory = crate::test_support::scratch("keep");
    let contents: Vec<u8> = (0..700_000u32)
        .map(|value| value.to_le_bytes()[0])
        .collect();
    let file = directory.join("body");
    std::fs::write(&file, &contents).unwrap();
    let expected = BodyHashes::of(&contents);
    let small = BodyHashes::of(b"small");

    for platform in [
        NativePlatform::default(),
        NativePlatform::in_directory(
            directory.join("store"),
            &account(),
            NativeOptions::default(),
        ),
    ] {
        assert_eq!(
            platform.keep(&NativeBody::from_file(&file)).await.unwrap(),
            expected
        );
        assert_eq!(
            platform.keep(&NativeBody::from_file(&file)).await.unwrap(),
            expected,
            "a second time, over the first"
        );
        assert_eq!(
            platform
                .keep(&NativeBody::from_bytes(&b"small"[..]))
                .await
                .unwrap(),
            small
        );
        let store = platform.store();
        assert_eq!(
            store.has(&[expected.sha256, small.sha256]).await.unwrap(),
            [true, true]
        );
        assert_eq!(store.get(expected.sha256).await.unwrap().unwrap(), contents);
        assert_eq!(store.get(small.sha256).await.unwrap().unwrap(), "small");
        assert!(
            platform
                .keep(&NativeBody::from_file(directory.join("missing")))
                .await
                .is_err()
        );
    }
    assert_eq!(temporaries(&directory.join("store")), 0);
    let _ = std::fs::remove_dir_all(&directory);
}

#[cfg(feature = "library")]
#[tokio::test]
async fn a_library_document_from_a_file_that_cannot_be_read_says_the_body_failed() {
    use crate::library::Place as _;
    let client = crate::Client::from_session(
        NativePlatform::default(),
        crate::fake::given_session(),
        &crate::ClientOptions::default(),
    );
    let install = crate::entities::InstallId::named("laptop");
    let library = crate::library::tests::empty_as(client, install).unwrap();
    let missing = NativeBody::from_file(std::env::temp_dir().join("rmapi-rs-no-such-body.pdf"));
    let created = library
        .root()
        .create_document(
            "missing",
            crate::DocumentBody::Given {
                body: &missing,
                kind: crate::BodyKind::Pdf,
            },
            &crate::DocumentOptions::default(),
        )
        .await;
    let Err(error) = created else {
        panic!("a missing file makes no document");
    };
    assert!(matches!(error, crate::library::CreateError::Body(_)));
    assert_eq!(error.to_string(), "the platform could not read the body");
    assert_eq!(library.unsent(), 0);
}

/// the library of `account`, kept in `directory`
#[cfg(feature = "library")]
async fn library_in(
    directory: &std::path::Path,
    account: &crate::auth::AccountId,
) -> crate::library::Library<NativePlatform> {
    let client = crate::Client::from_session(
        NativePlatform::in_directory(directory, account, NativeOptions::default()),
        crate::fake::given_session(),
        &crate::ClientOptions::default(),
    );
    crate::library::Library::load(client, &crate::library::LibraryOptions::default())
        .await
        .unwrap()
}

#[cfg(feature = "library")]
#[tokio::test]
async fn two_accounts_in_one_directory_see_nothing_of_each_other() {
    use crate::library::Place as _;
    let directory = crate::test_support::scratch("accounts");
    let other = crate::auth::AccountId::new("auth0|another-account");
    let blob = Blob::new(FileHash::of(b"mine"), Bytes::from_static(b"mine"));

    let mine = library_in(&directory, &account()).await;
    mine.root().create_folder("mine");
    mine.save().await.unwrap();
    mine.store().put(std::slice::from_ref(&blob)).await.unwrap();
    drop(mine);

    let theirs = library_in(&directory, &other).await;
    assert_eq!(theirs.tree().items().count(), 0);
    assert_eq!(theirs.store().has(&[blob.hash()]).await.unwrap(), [false]);
    theirs.root().create_folder("theirs");
    theirs.save().await.unwrap();
    drop(theirs);

    let mine = library_in(&directory, &account()).await;
    assert_eq!(mine.tree().items().count(), 1);
    assert_eq!(mine.store().has(&[blob.hash()]).await.unwrap(), [true]);
    let _ = std::fs::remove_dir_all(&directory);
}

#[cfg(feature = "library")]
#[tokio::test]
async fn signing_out_leaves_nothing_of_the_account() {
    use crate::library::Place as _;
    let directory = crate::test_support::scratch("signed-out");
    let other = crate::auth::AccountId::new("auth0|another-account");
    let theirs = library_in(&directory, &other).await;
    theirs.root().create_folder("theirs");
    theirs.save().await.unwrap();
    drop(theirs);

    let mine = library_in(&directory, &account()).await;
    mine.root().create_folder("mine");
    mine.save().await.unwrap();
    mine.compact().await.unwrap();
    let blob = Blob::new(FileHash::of(b"mine"), Bytes::from_static(b"mine"));
    mine.store().put(&[blob]).await.unwrap();
    assert!(directory.join(account().storage_name()).exists());
    mine.sign_out().await.unwrap();
    assert!(!directory.join(account().storage_name()).exists());

    let theirs = library_in(&directory, &other).await;
    assert_eq!(
        theirs.tree().items().count(),
        1,
        "another account's copy stays"
    );
    let _ = std::fs::remove_dir_all(&directory);
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn a_machine_id_is_per_user() {
    use super::machine_of_user;
    assert_eq!(
        machine_of_user("machine", "501"),
        machine_of_user("machine", "501")
    );
    assert_ne!(
        machine_of_user("machine", "501"),
        machine_of_user("machine", "502"),
        "another user, another id"
    );
    assert_eq!(
        machine_of_user("machine", "501"),
        *FileHash::of(b"machine\n501").as_bytes(),
        "the hash of the machine and the user, a line each"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn a_machine_with_no_id_of_its_own_has_none() {
    use super::names_machine;
    for placeholder in ["", "\n", "uninitialized", "uninitialized\n"] {
        assert!(!names_machine(placeholder), "{placeholder:?}");
    }
    assert!(names_machine("0123456789abcdef0123456789abcdef"));
}
