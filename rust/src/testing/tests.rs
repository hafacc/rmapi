//! the fake cloud's answers, against what the account answers

use super::{AUTH_HOST, FakeCloud, RAW_HOST, UPLOAD_HOST};
use crate::entities::FileHash;
use crate::fake::{DEVICE_TOKEN, TestEnv};
use crate::platform::{BodyHashes, Method, Platform as _, Request};
use crate::raw::index::serialize_index;
use crate::raw::{IndexEntry, IndexEntryKind, SchemaVersion};
use bytes::Bytes;
use serde_json::json;
use std::sync::Arc;

const SESSION: &str = "Bearer a-session";

/// a cloud's answer to a request it does not fail at the transport
trait Answered {
    fn answered(&self, request: &Request) -> crate::platform::Response;
}

impl Answered for FakeCloud {
    fn answered(&self, request: &Request) -> crate::platform::Response {
        self.answer(request).unwrap()
    }
}

fn request(
    method: Method,
    url: String,
    headers: &[(&'static str, &str)],
    body: Option<&[u8]>,
) -> Request {
    let headers = headers
        .iter()
        .map(|(name, value)| (*name, Arc::from(*value)))
        .collect();
    Request::new(method, url, headers, body.map(Bytes::copy_from_slice))
}

/// `request` with its header `name` replaced by `value`, or dropped
fn with_header(mut request: Request, name: &'static str, value: Option<&str>) -> Request {
    request
        .headers
        .retain(|(held, _)| !held.eq_ignore_ascii_case(name));
    if let Some(value) = value {
        request.headers.push((name, Arc::from(value)));
    }
    request
}

fn with_method(mut request: Request, method: Method) -> Request {
    request.method = method;
    request
}

fn blob_url(hash: FileHash) -> String {
    format!("{RAW_HOST}/sync/v3/files/{hash}")
}

/// a write of `body` as the file `name`, under the hash `address`
fn blob_write(address: FileHash, name: &str, body: &[u8]) -> Request {
    request(
        Method::Put,
        blob_url(address),
        &[
            ("Authorization", SESSION),
            ("rm-filename", name),
            ("x-goog-hash", &BodyHashes::of(body).crc32c_header()),
        ],
        Some(body),
    )
}

fn blob_read(hash: FileHash) -> Request {
    request(
        Method::Get,
        blob_url(hash),
        &[("Authorization", SESSION), ("rm-filename", "a.pdf")],
        None,
    )
}

fn root_read() -> Request {
    request(
        Method::Get,
        format!("{RAW_HOST}/sync/v4/root"),
        &[("Authorization", SESSION)],
        None,
    )
}

/// the account's root hash, as hex, and its generation
fn root_of(cloud: &FakeCloud) -> (String, u64) {
    let answer: serde_json::Value =
        serde_json::from_slice(&cloud.answered(&root_read()).body).unwrap();
    (
        answer["hash"].as_str().unwrap().to_owned(),
        answer["generation"].as_u64().unwrap(),
    )
}

fn root_write(body: &serde_json::Value) -> Request {
    request(
        Method::Put,
        format!("{RAW_HOST}/sync/v3/root"),
        &[("Authorization", SESSION)],
        Some(body.to_string().as_bytes()),
    )
}

/// a root write that moves the account to the root it already has
fn current_root_write(cloud: &FakeCloud) -> Request {
    let (hash, generation) = root_of(cloud);
    root_write(&json!({ "hash": hash, "generation": generation, "broadcast": true }))
}

fn ingestion() -> Request {
    let meta = crate::hash::base64(json!({ "file_name": "a.pdf" }).to_string().as_bytes());
    request(
        Method::Post,
        format!("{UPLOAD_HOST}/doc/v2/files"),
        &[
            ("Authorization", SESSION),
            ("Content-Type", "application/pdf"),
            ("rm-meta", &meta),
            ("rm-source", "RoR-Browser"),
        ],
        Some(b"%PDF"),
    )
}

fn registration() -> Request {
    let body = json!({ "code": "abcdefgh", "deviceDesc": "desktop-linux", "deviceID": "an-id" });
    request(
        Method::Post,
        format!("{AUTH_HOST}/token/json/2/device/new"),
        &[("Authorization", "Bearer")],
        Some(body.to_string().as_bytes()),
    )
}

fn session_fetch() -> Request {
    request(
        Method::Post,
        format!("{AUTH_HOST}/token/json/2/user/new"),
        &[("Authorization", &format!("Bearer {DEVICE_TOKEN}"))],
        Some(b""),
    )
}

/// one request of each kind the account acts on once a session is proved
fn session_requests(cloud: &FakeCloud) -> Vec<Request> {
    let body = b"%PDF";
    vec![
        root_read(),
        current_root_write(cloud),
        blob_write(FileHash::of(body), "a.pdf", body),
        blob_read(FileHash::of(body)),
        ingestion(),
    ]
}

#[test]
fn a_request_that_proves_no_session_is_refused() {
    let cloud = FakeCloud::default();
    let device = format!("Bearer {DEVICE_TOKEN}");
    for sent in session_requests(&cloud) {
        assert_eq!(cloud.answered(&sent).status, 200, "{}", sent.url);
        for wrong in [
            None,
            Some(""),
            Some("Bearer"),
            Some("Bearer "),
            Some("a-session"),
            Some("Basic a-session"),
            Some("Bearer a session"),
            Some(device.as_str()),
        ] {
            let refused = with_header(sent.clone(), "Authorization", wrong);
            assert_eq!(
                cloud.answered(&refused).status,
                401,
                "{wrong:?} to {}",
                sent.url
            );
        }
        let mut twice = sent.clone();
        twice.headers.push(("authorization", Arc::from(SESSION)));
        assert_eq!(cloud.answered(&twice).status, 401, "twice to {}", sent.url);
    }
}

#[test]
fn a_registration_carries_a_bare_bearer_and_names_its_device() {
    let cloud = FakeCloud::default();
    assert_eq!(cloud.answered(&registration()).status, 200);
    for wrong in [None, Some(SESSION), Some("bearer")] {
        let refused = with_header(registration(), "Authorization", wrong);
        assert_eq!(cloud.answered(&refused).status, 401, "{wrong:?}");
    }
    for missing in ["code", "deviceDesc", "deviceID"] {
        let mut body: serde_json::Value =
            serde_json::from_slice(&registration().body.unwrap()).unwrap();
        body.as_object_mut().unwrap().remove(missing);
        let mut refused = registration();
        refused.body = Some(Bytes::from(body.to_string()));
        assert_eq!(cloud.answered(&refused).status, 400, "without {missing}");
    }
}

#[test]
fn a_session_is_given_only_for_a_device_token() {
    let cloud = FakeCloud::default();
    assert_eq!(cloud.answered(&session_fetch()).status, 200);
    for wrong in [None, Some("Bearer"), Some(DEVICE_TOKEN)] {
        let refused = with_header(session_fetch(), "Authorization", wrong);
        assert_eq!(cloud.answered(&refused).status, 401, "{wrong:?}");
    }
}

#[test]
fn a_method_a_route_does_not_take_is_answered_405() {
    let cloud = FakeCloud::default();
    let body = b"%PDF";
    for (sent, wrong) in [
        (root_read(), Method::Put),
        (root_read(), Method::Post),
        (current_root_write(&cloud), Method::Get),
        (current_root_write(&cloud), Method::Post),
        (blob_write(FileHash::of(body), "a.pdf", body), Method::Post),
        (ingestion(), Method::Put),
        (registration(), Method::Get),
        (session_fetch(), Method::Get),
    ] {
        let refused = with_method(sent, wrong);
        assert_eq!(
            cloud.answered(&refused).status,
            405,
            "{wrong:?} {}",
            refused.url
        );
    }
}

#[test]
fn a_url_the_cloud_has_no_route_for_is_answered_404() {
    let cloud = FakeCloud::default();
    for url in [
        format!("{RAW_HOST}/sync/v4/files/{}", FileHash::of(b"")),
        format!("{RAW_HOST}/sync/v3/files/not-a-hash"),
        format!("{UPLOAD_HOST}/sync/v4/root"),
        format!("{AUTH_HOST}/doc/v2/files"),
    ] {
        let sent = request(Method::Get, url, &[("Authorization", SESSION)], None);
        assert_eq!(cloud.answered(&sent).status, 404, "{}", sent.url);
    }
}

#[test]
fn a_blob_whose_checksum_is_not_its_bodys_is_refused() {
    let cloud = FakeCloud::default();
    let body = b"%PDF";
    let sent = blob_write(FileHash::of(body), "a.pdf", body);
    let other = BodyHashes::of(b"other").crc32c_header();
    let bare = BodyHashes::of(body).crc32c_header().replace("crc32c=", "");
    for wrong in [None, Some(""), Some(other.as_str()), Some(bare.as_str())] {
        let refused = with_header(sent.clone(), "x-goog-hash", wrong);
        assert_eq!(cloud.answered(&refused).status, 400, "{wrong:?}");
    }
    assert_eq!(cloud.answered(&blob_read(FileHash::of(body))).status, 404);
    assert_eq!(cloud.answered(&sent).status, 200);
    assert_eq!(
        cloud.answered(&blob_read(FileHash::of(body))).body,
        &body[..]
    );
}

#[test]
fn a_blob_sent_under_a_hash_that_is_not_its_bodys_is_refused() {
    let cloud = FakeCloud::default();
    let elsewhere = FileHash::of(b"other");
    let refused = blob_write(elsewhere, "a.pdf", b"%PDF");
    assert_eq!(cloud.answered(&refused).status, 400);
    assert_eq!(cloud.answered(&blob_read(elsewhere)).status, 404);
}

#[test]
fn a_schema_three_index_is_stored_under_its_files_hashes_and_nowhere_else() {
    let cloud = FakeCloud::default();
    let file = IndexEntry {
        kind: IndexEntryKind::File,
        hash: FileHash::of(b"%PDF"),
        name: "doc.pdf".to_owned(),
        subfiles: 0,
        size: 4,
    };
    let (index, bytes) = serialize_index("doc", &[file], SchemaVersion::V3);
    assert_ne!(index.hash, FileHash::of(&bytes));
    let refused = blob_write(FileHash::of(&bytes), "doc.docSchema", &bytes);
    assert_eq!(cloud.answered(&refused).status, 400);
    let sent = blob_write(index.hash, "doc.docSchema", &bytes);
    assert_eq!(cloud.answered(&sent).status, 200);
}

#[test]
fn a_blob_without_a_file_name_or_an_index_under_a_files_name_is_refused() {
    let cloud = FakeCloud::default();
    let body = b"%PDF";
    let sent = blob_write(FileHash::of(body), "a.pdf", body);
    for wrong in [None, Some("")] {
        let refused = with_header(sent.clone(), "rm-filename", wrong);
        assert_eq!(cloud.answered(&refused).status, 400, "{wrong:?}");
    }
    let (index, bytes) = serialize_index("doc", &[], SchemaVersion::V4);
    let refused = blob_write(index.hash, "doc.content", &bytes);
    assert_eq!(cloud.answered(&refused).status, 400);
    let sent = blob_write(index.hash, "doc.docSchema", &bytes);
    assert_eq!(cloud.answered(&sent).status, 200);
}

#[test]
fn a_root_write_at_another_generation_is_refused() {
    let cloud = FakeCloud::default();
    let (hash, generation) = root_of(&cloud);
    for wrong in [generation - 1, generation + 1] {
        let refused = root_write(&json!({ "hash": hash, "generation": wrong, "broadcast": true }));
        assert_eq!(cloud.answered(&refused).status, 412, "{wrong}");
    }
    assert_eq!(root_of(&cloud), (hash, generation));
    assert_eq!(cloud.answered(&current_root_write(&cloud)).status, 200);
    assert_eq!(root_of(&cloud).1, generation + 1);
}

#[test]
fn a_root_write_that_names_a_blob_never_sent_or_is_no_root_write_is_refused() {
    let cloud = FakeCloud::default();
    let (hash, generation) = root_of(&cloud);
    let unsent = FileHash::of(b"never sent").to_string();
    for wrong in [
        json!({ "hash": unsent, "generation": generation, "broadcast": true }),
        json!({ "hash": hash, "generation": generation }),
        json!({ "hash": hash, "generation": generation.to_string(), "broadcast": true }),
        json!({ "hash": "root", "generation": generation, "broadcast": true }),
        json!({ "generation": generation, "broadcast": false }),
    ] {
        assert_eq!(cloud.answered(&root_write(&wrong)).status, 400, "{wrong}");
    }
    assert_eq!(root_of(&cloud), (hash, generation));
}

#[test]
fn a_range_is_answered_416_whether_or_not_the_blob_is_held() {
    let cloud = FakeCloud::default();
    let body = b"%PDF";
    cloud.insert_document("doc", "doc", body);
    for (hash, plain) in [
        (FileHash::of(body), 200),
        (FileHash::of(b"never sent"), 404),
    ] {
        assert_eq!(cloud.answered(&blob_read(hash)).status, plain);
        let ranged = with_header(blob_read(hash), "Range", Some("bytes=0-0"));
        assert_eq!(cloud.answered(&ranged).status, 416);
    }
}

#[tokio::test]
async fn a_status_only_read_is_answered_by_its_status_alone() {
    let cloud = FakeCloud::default();
    let body = b"%PDF";
    cloud.insert_document("doc", "doc", body);
    let env = TestEnv::new(cloud.clone());
    let reads = [
        Request {
            status_only: true,
            ..blob_read(FileHash::of(body))
        },
        Request {
            status_only: true,
            ..blob_read(FileHash::of(b"never sent"))
        },
    ];
    let answers = env.send_many(&reads).await;
    let seen: Vec<(u16, usize)> = answers
        .iter()
        .map(|answer| answer.as_ref().unwrap().response())
        .map(|response| (response.status, response.body.len()))
        .collect();
    assert_eq!(seen, [(200, 0), (404, 0)]);
    assert_eq!(cloud.traffic().blob_bytes_read, 0);
}

#[test]
fn an_ingestion_without_its_kind_name_or_source_is_refused() {
    let cloud = FakeCloud::default();
    for missing in ["Content-Type", "rm-meta", "rm-source"] {
        let refused = with_header(ingestion(), missing, None);
        assert_eq!(cloud.answered(&refused).status, 400, "without {missing}");
    }
    let nameless = crate::hash::base64(b"{}");
    for wrong in ["a.pdf", nameless.as_str()] {
        let refused = with_header(ingestion(), "rm-meta", Some(wrong));
        assert_eq!(cloud.answered(&refused).status, 400, "{wrong}");
    }
    assert_eq!(cloud.named_items().len(), 0);
    assert_eq!(cloud.answered(&ingestion()).status, 200);
    assert_eq!(cloud.named_items().len(), 1);
}

#[test]
fn the_default_tokens_are_the_ones_the_tests_name() {
    let cloud = FakeCloud::default();
    assert_eq!(cloud.device_token(), DEVICE_TOKEN);
    assert_eq!(super::session_token("a-device"), crate::fake::SESSION);
    let other = FakeCloud::new(&super::CloudOptions {
        device_id: "5bd526e8-a264-4e7b-ac82-78fbd72960b8",
        account_id: "auth0|someone",
        ..super::CloudOptions::default()
    });
    let token = crate::DeviceToken::parse(other.device_token()).unwrap();
    assert_eq!(
        token.device_id().as_str(),
        "5bd526e8-a264-4e7b-ac82-78fbd72960b8"
    );
    assert_eq!(token.account().as_str(), "auth0|someone");
}

#[test]
fn a_seeding_is_one_root_write_of_every_item() {
    let cloud = FakeCloud::default();
    let folder = cloud.new_item_id();
    let page = cloud.new_page_id();
    let ids: Vec<String> = std::iter::repeat_with(|| cloud.new_item_id().to_string())
        .take(5)
        .collect();
    let mut seeding = cloud.seeding();
    seeding
        .folder(&folder.to_string(), "reading", crate::Parent::Root)
        .pdf(&ids[0], "paper", crate::Parent::Folder(folder), b"%PDF")
        .epub(&ids[1], "book", crate::Parent::Root, b"PK")
        .notebook(
            &ids[2],
            "notes",
            crate::Parent::Root,
            &[
                super::NotebookPage {
                    id: page,
                    rm: Some(b"drawn"),
                },
                super::NotebookPage {
                    id: cloud.new_page_id(),
                    rm: None,
                },
            ],
        )
        .template(&ids[3], "grid", crate::Parent::Root, b"{}")
        .files(&ids[4], &[("loose.bin", b"raw")]);
    seeding.put().unwrap();
    assert_eq!(cloud.generation(), 2, "one root write");
    assert!(cloud.is_whole());
    let items = cloud.items();
    assert_eq!(items.len(), 6);
    let paper = cloud.item(&ids[0]).unwrap();
    assert_eq!(paper.name, "paper");
    assert_eq!(paper.kind, Some(crate::ItemKind::Document));
    assert_eq!(paper.parent, Some(crate::Parent::Folder(folder)));
    assert_eq!(
        cloud.file(&ids[0], &format!("{}.pdf", ids[0])).unwrap(),
        b"%PDF"
    );
    assert_eq!(
        cloud
            .file(&ids[2], &format!("{}/{page}.rm", ids[2]))
            .unwrap(),
        b"drawn"
    );
    assert_eq!(
        cloud.file_names(&ids[2]).len(),
        3,
        "the page never drawn has no file"
    );
    let loose = cloud.item(&ids[4]).unwrap();
    assert_eq!((loose.kind, loose.name.as_str()), (None, ""));
}

#[cfg(feature = "client")]
#[tokio::test]
async fn a_seeded_notebook_with_no_pages_reads_and_takes_a_page() {
    let cloud = FakeCloud::default();
    let empty = "aaaaaaaa-bbbb-4ccc-8ddd-000000000009";
    cloud
        .seeding()
        .notebook(empty, "empty", crate::Parent::Root, &[])
        .put()
        .unwrap();
    let api = crate::fake::client(&cloud);
    let listing = api.list_items_with_content().await.unwrap();
    assert!(listing.unreadable().is_empty());
    let item = listing.items().first().unwrap().item();
    let item = api
        .check_kind::<crate::kind::Document>(item.untyped())
        .await
        .unwrap();
    let mut content = crate::ClientFiles::content(&api, item).await.unwrap();
    assert_eq!(content.page_order().count(), 0);
    content.add_page(crate::files::PagePosition::End).unwrap();
    content.push(crate::OnConflict::Fail).await.unwrap();
}

#[test]
fn the_sample_account_has_its_share_of_each_kind() {
    let cloud = FakeCloud::default();
    cloud
        .seeding()
        .sample_account(100, &[b"page"])
        .put()
        .unwrap();
    let items = cloud.items();
    let kinds = |wanted| {
        items
            .iter()
            .filter(|item| item.kind == Some(wanted))
            .count()
    };
    assert_eq!(items.len(), 100);
    assert_eq!(kinds(crate::ItemKind::Folder), 10);
    assert_eq!(kinds(crate::ItemKind::Document), 90);
    assert!(cloud.is_whole());
    assert_eq!(
        items[0].id, "aaaaaaaa-bbbb-4ccc-8ddd-100000000000",
        "the ids of the other benchmarks"
    );
}

#[test]
fn a_metadata_edit_is_written_back_when_put() {
    let cloud = FakeCloud::default();
    cloud.insert_item(
        "aaaaaaaa-bbbb-4ccc-8ddd-000000000001",
        "old",
        crate::Parent::Root,
    );
    let before = cloud.generation();
    let mut edit = cloud
        .metadata_edit("aaaaaaaa-bbbb-4ccc-8ddd-000000000001")
        .unwrap();
    edit.set_name("new")
        .set_deleted(true)
        .set_last_modified(5_000);
    assert_eq!(cloud.generation(), before, "nothing written until the put");
    edit.put().unwrap();
    let item = cloud.item("aaaaaaaa-bbbb-4ccc-8ddd-000000000001").unwrap();
    assert_eq!((item.name.as_str(), item.deleted), ("new", true));
    assert_eq!(cloud.generation(), before + 1);
    assert!(cloud.metadata_edit("missing").is_none());
}

#[test]
fn every_request_is_logged_and_counted() {
    let cloud = FakeCloud::default();
    cloud.answered(&root_read());
    cloud.drop_requests(1);
    assert!(cloud.answer(&root_read()).is_err());
    let logged = cloud.requests();
    assert_eq!(logged.len(), 2);
    assert_eq!(logged[0].status, Some(200));
    assert_eq!(logged[0].header("authorization"), Some(SESSION));
    assert_eq!(logged[1].status, None, "failed at the transport");
    assert_eq!(cloud.traffic().requests, 2);
    assert_eq!(cloud.traffic().root_reads, 1);
    cloud.reset_traffic();
    assert_eq!(cloud.requests(), []);
    assert_eq!(cloud.traffic(), super::Traffic::default());
}

#[test]
fn with_checks_off_nothing_is_logged_or_checked() {
    let cloud = FakeCloud::new(&super::CloudOptions {
        checks: false,
        ..super::CloudOptions::default()
    });
    let unchecked = with_header(
        blob_write(FileHash::of(b"other"), "a.pdf", b"%PDF"),
        "x-goog-hash",
        None,
    );
    assert_eq!(cloud.answered(&unchecked).status, 200);
    assert_eq!(cloud.blob(FileHash::of(b"other")).unwrap(), b"%PDF");
    let (_, generation) = root_of(&cloud);
    let unsent = FileHash::of(b"never sent").to_string();
    let write = root_write(&json!({ "hash": unsent, "generation": generation }));
    assert_eq!(cloud.answered(&write).status, 200);
    assert_eq!(root_of(&cloud), (unsent, generation + 1));
    let stale = root_write(&json!({ "hash": FileHash::of(b"").to_string(), "generation": 1 }));
    assert_eq!(
        cloud.answered(&stale).status,
        412,
        "a lost race still loses"
    );
    assert_eq!(cloud.requests(), []);
    assert_eq!(cloud.traffic().root_writes, 2);
    cloud.forget_blobs_over(3);
    assert!(cloud.blob(FileHash::of(b"other")).is_none());
}

#[test]
fn the_failure_switches_answer_as_the_network_and_the_account_would() {
    let cloud = FakeCloud::default();
    cloud.answer_next(418, b"teapot");
    assert_eq!(cloud.answered(&root_read()).status, 418);
    cloud.server_errors(1);
    assert_eq!(cloud.answered(&root_read()).status, 503);
    cloud.refuse_sessions(1);
    assert_eq!(
        cloud.answered(&session_fetch()).status,
        200,
        "a token's is spared"
    );
    assert_eq!(cloud.answered(&root_read()).status, 401);
    cloud.lose_answers(1);
    assert!(cloud.answer(&root_read()).is_err());
    cloud.set_offline(true);
    assert!(cloud.answer(&root_read()).is_err());
    cloud.set_offline(false);
    assert_eq!(cloud.answered(&root_read()).status, 200);
    cloud.busy_auth(1);
    assert_eq!(cloud.answered(&session_fetch()).status, 503);
}

#[test]
fn an_expired_session_is_refused_and_a_renewal_gets_another() {
    let cloud = FakeCloud::default();
    let first = cloud.answered(&session_fetch()).text().into_owned();
    let with = |token: &str| {
        with_header(
            root_read(),
            "Authorization",
            Some(&format!("Bearer {token}")),
        )
    };
    assert_eq!(cloud.answered(&with(&first)).status, 200);
    cloud.expire_all_sessions();
    assert_eq!(cloud.answered(&with(&first)).status, 401);
    let second = cloud.answered(&session_fetch()).text().into_owned();
    assert_ne!(first, second);
    assert_eq!(cloud.answered(&with(&second)).status, 200);
    cloud.expire_session(&second);
    assert_eq!(cloud.answered(&with(&second)).status, 401);
    cloud.revoke_device();
    assert_eq!(cloud.answered(&session_fetch()).status, 401);
}

#[test]
fn an_ingested_file_is_named_and_kept_as_its_kind() {
    let cloud = FakeCloud::default();
    let folder = with_header(ingestion(), "Content-Type", Some("folder"));
    let answer: serde_json::Value = serde_json::from_slice(&cloud.answered(&folder).body).unwrap();
    let item = cloud.item(answer["docID"].as_str().unwrap()).unwrap();
    assert_eq!(item.kind, Some(crate::ItemKind::Folder));
    assert_eq!(item.name, "a.pdf");
    assert_eq!(answer["hash"].as_str().unwrap(), item.hash.to_string());
    assert_eq!(cloud.traffic().ingests, 1);
}

fn socket_request(token: Option<&str>) -> Request {
    let headers = token
        .map(|token| ("Authorization", Arc::from(format!("Bearer {token}"))))
        .into_iter()
        .collect();
    Request::new(
        Method::Get,
        "wss://raw.test/notifications/ws/json/1",
        headers,
        None,
    )
}

#[tokio::test]
async fn a_socket_hears_each_root_write_and_ends_on_a_hang_up() {
    use crate::platform::{Frame, Handshake, Socket as _};
    let cloud = FakeCloud::default();
    assert!(matches!(
        cloud.connect(&socket_request(None)),
        Ok(Handshake::Refused(response)) if response.status == 401
    ));
    let Ok(Handshake::Open(mut socket)) = cloud.connect(&socket_request(Some("a-session"))) else {
        panic!("an open socket");
    };
    assert_eq!(cloud.open_sockets(), 1);
    assert_eq!(cloud.handshakes().len(), 2);
    let write = with_header(
        current_root_write(&cloud),
        "Authorization",
        Some(&format!("Bearer {}", crate::fake::SESSION)),
    );
    assert_eq!(cloud.answered(&write).status, 200);
    let Frame::Text(text) = socket.receive().await.unwrap() else {
        panic!("a sync event");
    };
    let event: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        event["message"]["attributes"]["sourceDeviceID"], "a-device",
        "from the device of the writer's session"
    );
    cloud.set_notify_on_root_write(false);
    assert_eq!(cloud.answered(&current_root_write(&cloud)).status, 200);
    cloud.announce("tablet", "SyncComplete");
    let Frame::Text(text) = socket.receive().await.unwrap() else {
        panic!("the announcement alone");
    };
    assert!(text.contains("tablet"), "{text}");
    cloud.hang_up();
    assert_eq!(socket.receive().await.unwrap(), Frame::Closed);
    assert_eq!(cloud.open_sockets(), 0);
    cloud.set_offline(true);
    assert!(cloud.connect(&socket_request(Some("a-session"))).is_err());
    assert_eq!(cloud.traffic().sockets_opened, 1);
}
