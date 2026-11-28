//! tests of a client a library signed out through

use super::{client, document_with_a_page};
use crate::ClientFiles as _;
use crate::client::Client;
use crate::fake::{FakeCloud, SESSION, TestEnv, given_session, options};
use crate::poison::lock;
use std::time::Duration;

/// a client of the fake's device token that has fetched its first session
async fn connected(cloud: &FakeCloud) -> Client<TestEnv> {
    let device = crate::auth::DeviceToken::parse(crate::fake::DEVICE_TOKEN).unwrap();
    let api = crate::fake::of_device(TestEnv::new(cloud.clone()), &device, &options());
    api.refresh().await.unwrap();
    api
}

#[tokio::test]
async fn a_session_set_after_signing_out_is_ignored() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    api.refresh().await.unwrap();
    api.sign_out();
    let before = cloud.calls().crossings;

    assert!(api.set_session(given_session()).is_ok());
    let error = api.refresh().await.unwrap_err();
    assert!(error.is_unauthorized(), "{error:?}");
    assert_eq!(cloud.calls().crossings, before);
}

#[tokio::test(start_paused = true)]
async fn a_renewal_due_when_signing_out_fails_unauthorized_without_a_fetch() {
    let cloud = FakeCloud::default();
    let api = connected(&cloud).await;
    cloud.expire_session(SESSION);
    cloud.pace(Duration::from_millis(10), Duration::ZERO);
    let fetches = cloud.traffic().session_fetches;

    // the refused root read is in flight when the client signs out
    let signing_out = async {
        tokio::time::sleep(Duration::from_millis(5)).await;
        api.sign_out();
    };
    let (refreshed, ()) = tokio::join!(api.refresh(), signing_out);
    let error = refreshed.unwrap_err();
    assert!(error.is_unauthorized(), "{error:?}");
    assert_eq!(cloud.traffic().session_fetches, fetches);
}

#[tokio::test]
async fn a_push_with_no_edits_after_signing_out_succeeds_and_sends_nothing() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, _) = document_with_a_page(&api).await;
    let mut content = api.content(document).await.unwrap();
    api.sign_out();
    let before = cloud.calls().crossings;

    assert_eq!(
        content.push(crate::OnConflict::Fail).await.unwrap(),
        document
    );
    assert_eq!(cloud.calls().crossings, before);
}

#[tokio::test]
async fn signing_out_forgets_the_root_and_the_indexes_held() {
    let cloud = FakeCloud::default();
    let api = client(&cloud);
    let (document, _) = document_with_a_page(&api).await;
    api.page_order(document, &api.raw().item_index(document).await.unwrap())
        .await
        .unwrap();
    assert!(lock(&api.newest_root).is_some());
    assert!(lock(&api.root_index).is_some());
    assert!(lock(&api.page_order).is_some());

    api.sign_out();
    assert!(lock(&api.newest_root).is_none());
    assert!(lock(&api.root_index).is_none());
    assert!(lock(&api.page_order).is_none());
}
