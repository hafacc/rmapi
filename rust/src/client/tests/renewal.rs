//! fetching and renewing a session from the device token a client was made with

use super::pdf_name;
use crate::auth::{DeviceToken, SessionToken};
use crate::client::{Client, ClientOptions};
use crate::entities::FileHash;
use crate::fake::{DEVICE_TOKEN, FakeCloud, GIVEN_SESSION, SESSION, TestEnv, client, options};
use crate::platform::{Body, BodyHashes};
use crate::raw::Broadcast;
use bytes::Bytes;
use futures_util::future::try_join_all;

/// a session token of `a-device` the fake issues once told to
const FRESH: &str = "a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.fresh";

fn device() -> DeviceToken {
    DeviceToken::parse(DEVICE_TOKEN).unwrap()
}

/// a client of the device token, renewing as `options` say, before any request
fn of_device(cloud: &FakeCloud, options: &ClientOptions) -> Client<TestEnv> {
    crate::fake::of_device(TestEnv::new(cloud.clone()), &device(), options)
}

/// a client of the device token, renewing as `options` say, that has fetched its first
/// session
async fn connected_with(cloud: &FakeCloud, options: &ClientOptions) -> Client<TestEnv> {
    let api = of_device(cloud, options);
    api.refresh().await.unwrap();
    api
}

#[tokio::test]
async fn a_client_of_a_device_token_is_made_offline() {
    let cloud = FakeCloud::default();
    cloud.fail_requests(u64::MAX);
    let api = of_device(&cloud, &options());
    assert_eq!(api.device_id().as_str(), "a-device");
    assert_eq!(cloud.traffic().session_fetches, 0);
}

#[tokio::test]
async fn the_first_request_fetches_the_session() {
    let cloud = FakeCloud::default();
    let api = of_device(&cloud, &options());
    api.refresh().await.unwrap();
    assert_eq!(&*api.raw().bearer(), format!("Bearer {SESSION}"));
    assert_eq!(cloud.traffic().session_fetches, 1);
}

#[tokio::test]
async fn first_requests_made_together_fetch_the_session_once() {
    let cloud = FakeCloud::default();
    let api = of_device(&cloud, &options());
    let refreshes = std::iter::repeat_with(|| api.refresh()).take(5);
    try_join_all(refreshes).await.unwrap();
    assert_eq!(cloud.traffic().session_fetches, 1);
}

#[tokio::test]
async fn a_revoked_device_token_fails_the_first_requests_after_one_fetch() {
    let cloud = FakeCloud::default();
    cloud.revoke_device();
    let api = of_device(&cloud, &options());
    let refreshes = std::iter::repeat_with(|| api.refresh()).take(3);
    for outcome in futures_util::future::join_all(refreshes).await {
        let error = outcome.unwrap_err();
        assert!(error.is_unauthorized(), "{error:?}");
    }
    let traffic = cloud.traffic();
    assert_eq!(traffic.session_fetches, 1);
    assert_eq!(
        cloud.calls().crossings,
        1,
        "none sent without a session: {traffic:?}"
    );
}

#[tokio::test]
async fn a_first_session_of_another_device_fails_the_first_requests_unsent() {
    let cloud = FakeCloud::default();
    // {"device-id":"other"}
    cloud.answer_auth_with("a.eyJkZXZpY2UtaWQiOiJvdGhlciJ9.other");
    let api = of_device(&cloud, &options());
    let refreshes = std::iter::repeat_with(|| api.refresh()).take(3);
    for outcome in futures_util::future::join_all(refreshes).await {
        let Err(crate::Error::Validation(error)) = outcome else {
            panic!("expected a validation error, got {outcome:?}");
        };
        let crate::ValidationErrorKind::SessionDevice(other) = error.kind() else {
            panic!("expected another device's session, got {error:?}");
        };
        assert_eq!(other.found.as_str(), "other");
    }
    let traffic = cloud.traffic();
    assert_eq!(traffic.session_fetches, 1);
    assert_eq!(
        cloud.calls().crossings,
        1,
        "none sent without a session: {traffic:?}"
    );
}

#[tokio::test]
async fn a_busy_auth_host_fails_the_first_request_and_the_next_fetches_again() {
    let cloud = FakeCloud::default();
    cloud.busy_auth(1);
    let api = of_device(&cloud, &options());
    let error = api.refresh().await.unwrap_err();
    assert!(error.is_transient(), "{error:?}");
    api.refresh().await.unwrap();
    assert_eq!(cloud.traffic().session_fetches, 2);
}

#[tokio::test]
async fn a_session_set_before_any_request_is_checked_against_the_device_token() {
    let cloud = FakeCloud::default();
    let api = of_device(&cloud, &options());
    // {"device-id":"other"}
    let other = SessionToken::parse("a.eyJkZXZpY2UtaWQiOiJvdGhlciJ9.other").unwrap();
    let crate::SetSessionError::OtherDevice(refused) = api.set_session(other).unwrap_err() else {
        panic!("expected another device's session");
    };
    assert_eq!(refused.expected.as_str(), "a-device");
    assert_eq!(refused.found.as_str(), "other");
    api.set_session(SessionToken::parse(GIVEN_SESSION).unwrap())
        .unwrap();
    api.refresh().await.unwrap();
    assert_eq!(&*api.raw().bearer(), format!("Bearer {GIVEN_SESSION}"));
    assert_eq!(cloud.traffic().session_fetches, 0);
}

/// a connected client whose session has expired, and which renews to [`FRESH`]
async fn expired(cloud: &FakeCloud) -> Client<TestEnv> {
    let api = connected_with(cloud, &options()).await;
    cloud.expire_session(SESSION);
    cloud.answer_auth_with(FRESH);
    api
}

#[tokio::test]
async fn an_expired_session_is_renewed_and_the_call_succeeds() {
    let cloud = FakeCloud::default();
    let folder = crate::fake::id("folder");
    cloud.insert_item(folder.text().as_str(), "reading", crate::Parent::Root);
    let api = expired(&cloud).await;
    let listing = api.list_items().await.unwrap();
    assert_eq!(listing.items().len(), 1);
    assert_eq!(&*api.raw().bearer(), format!("Bearer {FRESH}"));
    assert_eq!(
        cloud.traffic().session_fetches,
        2,
        "the first fetch and one renewal"
    );
}

#[tokio::test]
async fn requests_refused_together_renew_the_session_once() {
    let cloud = FakeCloud::default();
    let api = expired(&cloud).await;
    let refreshes = std::iter::repeat_with(|| api.refresh()).take(5);
    let roots = try_join_all(refreshes).await.unwrap();
    assert!(roots.iter().all(|root| *root == roots[0]));
    assert_eq!(cloud.traffic().session_fetches, 2);
}

#[tokio::test]
async fn a_client_that_may_not_renew_fails_unauthorized() {
    let cloud = FakeCloud::default();
    let never = ClientOptions {
        max_session_renewals: 0,
        ..options()
    };
    let api = connected_with(&cloud, &never).await;
    cloud.expire_session(SESSION);
    let error = api.refresh().await.unwrap_err();
    assert!(error.is_unauthorized(), "{error:?}");
    assert_eq!(cloud.traffic().session_fetches, 1, "the first fetch alone");
}

#[tokio::test]
async fn a_client_made_from_a_session_fails_unauthorized() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    cloud.expire_session(GIVEN_SESSION);
    let error = api.refresh().await.unwrap_err();
    assert!(error.is_unauthorized(), "{error:?}");
    assert_eq!(cloud.traffic().session_fetches, 0);
}

#[tokio::test]
async fn a_revoked_device_token_fails_unauthorized_after_one_renewal() {
    let cloud = FakeCloud::default();
    let patient = ClientOptions {
        max_session_renewals: 3,
        ..options()
    };
    let api = connected_with(&cloud, &patient).await;
    cloud.expire_session(SESSION);
    cloud.revoke_device();
    let refreshes = std::iter::repeat_with(|| api.refresh()).take(3);
    let outcomes = futures_util::future::join_all(refreshes).await;
    for outcome in outcomes {
        let error = outcome.unwrap_err();
        assert!(error.is_unauthorized(), "{error:?}");
    }
    assert_eq!(
        cloud.traffic().session_fetches,
        2,
        "the first fetch and one renewal"
    );

    // a request made after the failed renewal renews again
    api.refresh().await.unwrap_err();
    assert_eq!(cloud.traffic().session_fetches, 3);
}

#[tokio::test]
async fn a_root_write_refused_for_its_session_is_sent_again() {
    let cloud = FakeCloud::default();
    let api = connected_with(&cloud, &options()).await;
    let root = api.refresh().await.unwrap();
    cloud.expire_session(SESSION);
    cloud.answer_auth_with(FRESH);
    let update = api
        .raw()
        .put_root(root.hash, root.generation, Broadcast::Silent)
        .await
        .unwrap();
    assert_eq!(update.hash, root.hash);
    let traffic = cloud.traffic();
    let once = cloud.calls().once;
    let root_writes = once
        .iter()
        .filter(|url| url.ends_with("/sync/v3/root"))
        .count();
    assert_eq!(root_writes, 2, "refused, then sent again: {once:?}");
    assert_eq!(traffic.root_writes, 1, "acted on once");
}

#[tokio::test]
async fn a_body_upload_and_a_download_renew_the_session() {
    let cloud = FakeCloud::default();
    let api = expired(&cloud).await;
    let body = Bytes::from_static(b"%PDF-1.7 a body");
    let hashes = BodyHashes::of(&body);
    let item = crate::fake::id("document");
    api.raw()
        .send_body(item, &pdf_name(), Body::Given(&body), &hashes)
        .await
        .unwrap();
    assert_eq!(cloud.traffic().session_fetches, 2);

    cloud.expire_session(FRESH);
    cloud.answer_auth_with("a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.third");
    api.raw().clear_cache();
    let size = api
        .raw()
        .download(&crate::entities::ItemFile::new(
            item,
            pdf_name(),
            FileHash::of(&body),
            0,
        ))
        .await
        .unwrap();
    assert_eq!(size, body.len() as u64);
    assert_eq!(cloud.traffic().session_fetches, 3);
}

#[tokio::test]
async fn a_busy_auth_host_fails_no_other_request_unauthorized() {
    let cloud = FakeCloud::default();
    let api = expired(&cloud).await;
    cloud.busy_auth(1);
    let refreshes = std::iter::repeat_with(|| api.refresh()).take(5);
    let outcomes = futures_util::future::join_all(refreshes).await;
    for outcome in &outcomes {
        if let Err(error) = outcome {
            assert!(error.is_transient(), "{error:?}");
        }
    }
    assert!(
        outcomes.iter().any(Result::is_ok),
        "a later renewal got through"
    );
}

#[tokio::test]
async fn readers_of_one_blob_share_a_failed_renewal() {
    let cloud = FakeCloud::default();
    let folder = crate::fake::id("folder");
    let hash = cloud.insert_item(folder.text().as_str(), "notes", crate::Parent::Root);
    let folder = crate::ItemRef::new(folder, hash);
    let api = connected_with(&cloud, &options()).await;
    cloud.expire_session(SESSION);
    cloud.revoke_device();
    let reads = std::iter::repeat_with(|| api.raw().item_index(folder)).take(5);
    let outcomes = futures_util::future::join_all(reads).await;
    for outcome in outcomes {
        let error = outcome.unwrap_err();
        assert!(error.is_unauthorized(), "{error:?}");
    }
    assert_eq!(
        cloud.traffic().session_fetches,
        2,
        "the first fetch and one renewal"
    );
}
