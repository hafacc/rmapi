use super::{
    BASE_BACKOFF, MAX_BACKOFF, Notification, Notifications, UnreadableFrame, parse_sync_event,
    socket_url,
};
use crate::ClientFiles as _;
use crate::auth::SessionToken;
use crate::client::Client;
use crate::error::Error;
use crate::fake::{FakeCloud, TestEnv, options};
use crate::fake_socket::{FakeSockets, Script, Step};
use crate::platform::Frame;
use crate::test_support::assert_send;
use futures_util::FutureExt as _;
use std::sync::Arc;
use std::time::Duration;

/// a frame the account sent
const SYNC_COMPLETE: &str = r#"{"message":{"attributes":{"auth0UserID":"auth0|5f99caa969ad40006ef20957","event":"SyncComplete","eventType":"SyncEventNotification","eventVersion":"1","orgID":"","sourceDeviceID":"RM02A004250117J","userID":"auth0|5f99caa969ad40006ef20957"},"data":null,"messageid":"21279395402976696"}}"#;

/// a frame with the push service's tracing header
const SYNC_COMPLETE_TRACED: &str = r#"{"message":{"attributes":{"auth0UserID":"auth0|5f99caa969ad40006ef20957","event":"SyncComplete","eventType":"SyncEventNotification","eventVersion":"1","googclient_traceparent":"00-61386430468a4dd2b552cf594c9ca8c8-8638993528d01010-00","orgID":"","sourceDeviceID":"RM02A004250117J","userID":"auth0|5f99caa969ad40006ef20957"},"data":null,"messageid":"21279799870539392"}}"#;

fn from_device(device: &str) -> String {
    SYNC_COMPLETE.replace("RM02A004250117J", device)
}

fn with_event(event: &str) -> String {
    SYNC_COMPLETE.replace("\"SyncComplete\"", &format!("\"{event}\""))
}

fn without(key: &str) -> String {
    SYNC_COMPLETE.replace(&format!("\"{key}\""), &format!("\"{key}x\""))
}

fn client(sockets: &FakeSockets) -> Client<TestEnv> {
    crate::fake::from_session(
        TestEnv::new(FakeCloud::default()).with_sockets(sockets.clone()),
        crate::fake::given_session(),
        &options(),
    )
}

fn source(event: &super::SyncEvent) -> &str {
    event.attributes.source_device_id.as_str()
}

/// the device a notification says synced, or `"maybe missed"`
fn named(notification: &Notification) -> &str {
    match notification {
        Notification::Synced(event) => source(event),
        Notification::MaybeMissed => "maybe missed",
    }
}

/// the device the next sync names, after any that may have been missed
async fn next_sync<R: crate::ClientRef>(notifications: &mut Notifications<R>) -> String {
    loop {
        let notification = notifications.next().await.unwrap();
        if notification != Notification::MaybeMissed {
            return named(&notification).to_owned();
        }
    }
}

#[test]
fn a_frame_the_account_sent_reads_as_the_event_it_is() {
    let event = parse_sync_event(SYNC_COMPLETE).unwrap().unwrap();
    let attributes = &event.attributes;
    assert_eq!(attributes.event, super::SyncEventKind::SyncComplete);
    assert_eq!(attributes.source_device_id.as_str(), "RM02A004250117J");
    assert!(event.is_from(&attributes.source_device_id));
    assert!(!event.is_from(&crate::DeviceId::new("another")));
    assert_eq!(attributes.auth0_user_id, "auth0|5f99caa969ad40006ef20957");
    assert_eq!(
        attributes.user_id.as_deref(),
        Some("auth0|5f99caa969ad40006ef20957")
    );
    assert_eq!(
        attributes.event_type.as_deref(),
        Some("SyncEventNotification")
    );
    assert_eq!(attributes.event_version.as_deref(), Some("1"));
    assert_eq!(attributes.org_id.as_deref(), Some(""));
    assert!(attributes.extra.is_empty());
    assert_eq!(event.message_id.as_deref(), Some("21279395402976696"));
    assert_eq!(event.extra.get("data"), Some(&serde_json::Value::Null));
}

#[test]
fn an_attribute_of_the_push_service_is_kept_rather_than_refused() {
    let event = parse_sync_event(SYNC_COMPLETE_TRACED).unwrap().unwrap();
    assert_eq!(source(&event), "RM02A004250117J");
    assert!(
        event
            .attributes
            .extra
            .contains_key("googclient_traceparent")
    );
}

#[test]
fn what_only_remarkable_sends_is_absent_rather_than_fatal() {
    let sparse = r#"{"message":{"attributes":{"event":"SyncComplete","sourceDeviceID":"RM01","auth0UserID":"auth0|1"}}}"#;
    let event = parse_sync_event(sparse).unwrap().unwrap();
    assert_eq!(source(&event), "RM01");
    assert_eq!(event.attributes.user_id, None);
    assert_eq!(event.attributes.event_type, None);
    assert_eq!(event.attributes.event_version, None);
    assert_eq!(event.attributes.org_id, None);
    assert_eq!(event.message_id, None);
}

#[test]
fn another_kind_of_event_is_passed_over_whatever_its_shape() {
    assert!(matches!(
        parse_sync_event(&with_event("ScreenShareStarted")),
        Ok(None)
    ));
    let bare = r#"{"message":{"attributes":{"event":"ScreenshareMessage"}}}"#;
    assert!(matches!(parse_sync_event(bare), Ok(None)));
}

#[test]
fn a_frame_missing_what_every_sync_carries_is_unreadable() {
    for key in ["event", "sourceDeviceID", "auth0UserID"] {
        assert_eq!(parse_sync_event(&without(key)), Err(UnreadableFrame));
    }
    for frame in [r#"{"message":{}}"#, r#"{"message":"hi"}"#, "{}", "not json"] {
        assert_eq!(parse_sync_event(frame), Err(UnreadableFrame), "{frame}");
    }
}

#[test]
fn the_socket_address_swaps_the_scheme_of_the_raw_host() {
    assert_eq!(
        socket_url("https://eu.tectonic.remarkable.com"),
        "wss://eu.tectonic.remarkable.com/notifications/ws/json/1"
    );
    assert_eq!(
        socket_url("http://localhost:3000"),
        "ws://localhost:3000/notifications/ws/json/1"
    );
    assert_eq!(
        socket_url("wss://already"),
        "wss://already/notifications/ws/json/1"
    );
}

#[tokio::test]
async fn a_notification_arrives_over_a_socket_carrying_the_session_token() {
    let sockets = FakeSockets::new([Script::Open(vec![Step::text(SYNC_COMPLETE)])]);
    let api = client(&sockets);
    let mut notifications = api.notifications();

    assert_eq!(next_sync(&mut notifications).await, "RM02A004250117J");
    let connects = sockets.connects();
    assert_eq!(
        connects,
        vec![(
            "wss://raw.test/notifications/ws/json/1".to_owned(),
            vec![(
                "Authorization".to_owned(),
                format!("Bearer {}", crate::fake::GIVEN_SESSION)
            )],
        )]
    );
    assert_eq!(api.platform().slept(), []);
}

#[cfg(feature = "library")]
#[tokio::test]
async fn an_open_socket_delivers_nothing_after_signing_out() {
    let sockets = FakeSockets::new([Script::Open(vec![
        Step::text(&from_device("RM01")),
        Step::text(&from_device("RM02")),
    ])]);
    let api = client(&sockets);
    let mut notifications = api.notifications();
    assert_eq!(next_sync(&mut notifications).await, "RM01");

    api.raw().sign_out();
    let error = notifications.next().await.unwrap_err();
    assert!(error.is_unauthorized(), "{error:?}");
    assert_eq!(sockets.closes(), 1);
}

#[cfg(feature = "library")]
#[tokio::test]
async fn a_call_waiting_on_a_quiet_socket_ends_on_signing_out() {
    let sockets = FakeSockets::new([Script::Open(vec![Step::Quiet])]);
    let api = client(&sockets);
    let mut notifications = api.notifications();

    let signing_out = async {
        tokio::task::yield_now().await;
        api.raw().sign_out();
    };
    assert_eq!(
        notifications.next().await.unwrap(),
        Notification::MaybeMissed
    );
    let (outcome, ()) = tokio::join!(notifications.next(), signing_out);
    let error = outcome.unwrap_err();
    assert!(error.is_unauthorized(), "{error:?}");
    assert_eq!((sockets.connects().len(), sockets.closes()), (1, 1));
}

#[tokio::test(start_paused = true)]
async fn a_socket_the_account_hangs_up_on_is_replaced_by_another() {
    let sockets = FakeSockets::new([
        Script::Open(vec![
            Step::text(&from_device("RM01")),
            Step::Frame(Frame::Closed),
        ]),
        Script::Open(vec![Step::text(&from_device("RM02"))]),
    ]);
    let api = client(&sockets);
    let mut notifications = api.notifications();

    assert_eq!(next_sync(&mut notifications).await, "RM01");
    assert_eq!(
        notifications.next().await.unwrap(),
        Notification::MaybeMissed
    );
    assert_eq!(next_sync(&mut notifications).await, "RM02");
    assert_eq!(sockets.connects().len(), 2);
    let waits = api.platform().slept();
    assert_eq!(waits.len(), 1);
    assert!(waits[0] <= backoff_ceiling(0));
}

#[tokio::test(start_paused = true)]
async fn sockets_that_end_as_soon_as_they_open_are_waited_out_for_longer_each_time() {
    let cut_short = || Script::Open(Vec::new());
    let sockets = FakeSockets::new([
        cut_short(),
        cut_short(),
        cut_short(),
        cut_short(),
        cut_short(),
        Script::Open(vec![Step::text(&from_device("RM01"))]),
        Script::Open(vec![Step::text(&from_device("RM02"))]),
    ]);
    let api = client(&sockets);
    let mut notifications = api.notifications();

    assert_eq!(next_sync(&mut notifications).await, "RM01");
    let waits = api.platform().slept();
    assert_eq!(waits.len(), 5);
    for (ended, wait) in (1..).zip(&waits) {
        assert!(*wait <= backoff_ceiling(ended), "{waits:?}");
    }
    assert!(
        waits.iter().any(|wait| *wait > backoff_ceiling(0)),
        "none waited longer than the first would: {waits:?}"
    );

    // one that delivered something ends as a matter of course, and starts the count over
    assert_eq!(next_sync(&mut notifications).await, "RM02");
    let waits = api.platform().slept();
    assert!(waits[5] <= backoff_ceiling(0), "{waits:?}");
}

#[tokio::test(start_paused = true)]
async fn a_socket_that_breaks_after_opening_is_replaced_too() {
    let sockets = FakeSockets::new([
        Script::Open(vec![Step::Break]),
        Script::Open(vec![Step::text(SYNC_COMPLETE)]),
    ]);
    let api = client(&sockets);
    let mut notifications = api.notifications();

    assert_eq!(
        notifications.next().await.unwrap(),
        Notification::MaybeMissed
    );
    assert_eq!(next_sync(&mut notifications).await, "RM02A004250117J");
    assert_eq!(sockets.connects().len(), 2);
}

#[tokio::test]
async fn an_event_of_another_kind_never_reaches_the_caller() {
    let sockets = FakeSockets::new([Script::Open(vec![
        Step::text(&with_event("ScreenShareStarted")),
        Step::text(&from_device("RM02")),
    ])]);
    let api = client(&sockets);
    let mut notifications = api.notifications();

    assert_eq!(next_sync(&mut notifications).await, "RM02");
}

#[tokio::test]
async fn a_frame_that_cannot_be_read_may_be_a_missed_sync_and_leaves_the_socket_open() {
    let sockets = FakeSockets::new([Script::Open(vec![
        Step::text(r#"{"message":{}}"#),
        Step::Frame(Frame::Binary(bytes::Bytes::from_static(&[0xde, 0xad]))),
        Step::text(&from_device("RM02")),
    ])]);
    let api = client(&sockets);
    let mut notifications = api.notifications();

    // the first is of the socket's open
    for expected in ["maybe missed", "maybe missed", "maybe missed", "RM02"] {
        assert_eq!(named(&notifications.next().await.unwrap()), expected);
    }
    assert_eq!(sockets.closes(), 0);
    assert_eq!(sockets.connects().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn sockets_that_end_after_a_frame_that_cannot_be_read_are_waited_out_too() {
    let refusing = || Script::Open(vec![Step::text(r#"{"error":"try later"}"#)]);
    let sockets = FakeSockets::new(std::iter::repeat_with(refusing).take(20));
    let api = client(&sockets);
    let mut notifications = api.notifications();

    // each socket gives one for its open and one for its frame
    for _ in 0..40 {
        assert_eq!(
            notifications.next().await.unwrap(),
            Notification::MaybeMissed
        );
    }
    let waits = api.platform().slept();
    assert_eq!(waits.len(), 19);
    assert!(
        waits.iter().any(|wait| *wait > backoff_ceiling(5)),
        "none waited longer than the fifth would: {waits:?}"
    );
}

#[tokio::test]
async fn a_refused_token_ends_the_stream_since_reconnecting_cannot_fix_one() {
    let sockets = FakeSockets::new([Script::Refuse(401), Script::Open(Vec::new())]);
    let api = client(&sockets);
    let mut notifications = api.notifications();

    let Err(Error::Status { status, .. }) = notifications.next().await else {
        panic!("a refused token was retried");
    };
    assert_eq!(status, 401);
    assert_eq!(sockets.connects().len(), 1);
    assert_eq!(api.platform().slept(), []);
}

#[tokio::test]
async fn a_connected_client_renews_a_refused_session_and_opens_again() {
    let sockets = FakeSockets::new([
        Script::Refuse(401),
        Script::Open(vec![Step::text(SYNC_COMPLETE)]),
    ]);
    let cloud = FakeCloud::default();
    let device = crate::auth::DeviceToken::parse(crate::fake::DEVICE_TOKEN).unwrap();
    let env = TestEnv::new(cloud.clone()).with_sockets(sockets.clone());
    let api = crate::fake::of_device(env, &device, &options());
    api.refresh().await.unwrap();
    cloud.answer_auth_with("a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.fresh");
    let mut notifications = api.notifications();

    next_sync(&mut notifications).await;
    let bearers: Vec<String> = sockets
        .connects()
        .into_iter()
        .map(|(_, headers)| headers[0].1.clone())
        .collect();
    assert_eq!(
        bearers,
        [
            format!("Bearer {}", crate::fake::SESSION),
            "Bearer a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.fresh".to_owned()
        ]
    );
    assert_eq!(api.platform().slept(), [], "a renewal is no failed open");
}

/// a client of the device token, before any request, with notifications over `sockets`
fn of_device(cloud: &FakeCloud, sockets: &FakeSockets) -> Client<TestEnv> {
    let device = crate::auth::DeviceToken::parse(crate::fake::DEVICE_TOKEN).unwrap();
    let env = TestEnv::new(cloud.clone()).with_sockets(sockets.clone());
    crate::fake::of_device(env, &device, &options())
}

#[tokio::test(start_paused = true)]
async fn a_busy_auth_host_is_a_failed_open_and_tried_again() {
    let sockets = FakeSockets::new([Script::Open(vec![Step::text(SYNC_COMPLETE)])]);
    let cloud = FakeCloud::default();
    cloud.busy_auth(2);
    let api = of_device(&cloud, &sockets);
    let mut notifications = api.notifications();

    next_sync(&mut notifications).await;
    assert_eq!(cloud.traffic().session_fetches, 3);
    assert_eq!(sockets.connects().len(), 1);
    assert_eq!(api.platform().slept().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_busy_auth_host_while_renewing_is_a_failed_open_and_renewed_again() {
    let sockets = FakeSockets::new([
        Script::Refuse(401),
        Script::Refuse(401),
        Script::Open(vec![Step::text(SYNC_COMPLETE)]),
    ]);
    let cloud = FakeCloud::default();
    let api = of_device(&cloud, &sockets);
    api.refresh().await.unwrap();
    cloud.busy_auth(1);
    let mut notifications = api.notifications();

    next_sync(&mut notifications).await;
    assert_eq!(cloud.traffic().session_fetches, 3);
    assert_eq!(sockets.connects().len(), 3);
    assert_eq!(api.platform().slept().len(), 1);
}

#[tokio::test]
async fn a_revoked_device_token_ends_the_stream() {
    let sockets = FakeSockets::new([Script::Open(Vec::new())]);
    let cloud = FakeCloud::default();
    cloud.revoke_device();
    let api = of_device(&cloud, &sockets);

    let error = api.notifications().next().await.unwrap_err();
    assert!(error.is_unauthorized(), "{error:?}");
    assert_eq!(sockets.connects().len(), 0);
    assert_eq!(api.platform().slept(), []);
}

#[tokio::test(start_paused = true)]
async fn a_socket_that_will_not_open_is_tried_again_waiting_longer_up_to_a_bound() {
    let mut scripts: Vec<Script> = std::iter::repeat_with(|| Script::Unreachable)
        .take(12)
        .collect();
    scripts.push(Script::Open(vec![Step::text(SYNC_COMPLETE)]));
    let sockets = FakeSockets::new(scripts);
    let api = client(&sockets);
    let mut notifications = api.notifications();

    assert_eq!(next_sync(&mut notifications).await, "RM02A004250117J");
    assert_eq!(sockets.connects().len(), 13);
    let waits = api.platform().slept();
    assert_eq!(waits.len(), 12);
    for (failures, wait) in (1..).zip(&waits) {
        assert!(*wait <= backoff_ceiling(failures), "{waits:?}");
        assert!(*wait <= MAX_BACKOFF, "{waits:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_busy_auth_host_is_waited_out_however_long_it_lasts() {
    let sockets = FakeSockets::new([Script::Open(vec![Step::text(SYNC_COMPLETE)])]);
    let cloud = FakeCloud::default();
    cloud.busy_auth(10);
    let api = of_device(&cloud, &sockets);

    assert!(api.notifications().next().await.is_ok());
    assert_eq!(cloud.traffic().session_fetches, 11);
}

#[tokio::test(start_paused = true)]
async fn a_busy_or_failing_host_is_retried_and_any_other_refusal_ends_the_stream() {
    let sockets = FakeSockets::new([
        Script::Refuse(502),
        Script::Refuse(429),
        Script::Open(vec![Step::text(SYNC_COMPLETE)]),
    ]);
    let api = client(&sockets);
    let mut notifications = api.notifications();
    next_sync(&mut notifications).await;
    assert_eq!(api.platform().slept().len(), 2);

    let sockets = FakeSockets::new([Script::Refuse(404), Script::Open(Vec::new())]);
    let api = client(&sockets);
    let mut notifications = api.notifications();
    let Err(Error::Status { status, body }) = notifications.next().await else {
        panic!("a refused open was not reported");
    };
    assert_eq!((status, &body[..]), (404, &b"refused"[..]));
    assert_eq!(sockets.connects().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn each_socket_opened_after_the_first_is_reported_as_a_reconnect() {
    let sockets = FakeSockets::new([
        Script::Unreachable,
        Script::Open(vec![Step::text(&from_device("RM01"))]),
        Script::Unreachable,
        Script::Open(vec![Step::text(&from_device("RM02"))]),
    ]);
    let api = client(&sockets);
    let mut notifications = api.notifications();

    let mut seen = Vec::new();
    for _ in 0..4 {
        seen.push(named(&notifications.next().await.unwrap()).to_owned());
    }
    assert_eq!(seen, ["maybe missed", "RM01", "maybe missed", "RM02"]);
    assert_eq!(sockets.connects().len(), 4);
}

#[tokio::test(start_paused = true)]
async fn asking_again_after_an_error_starts_over() {
    let sockets = FakeSockets::new([
        Script::Open(vec![Step::text(SYNC_COMPLETE)]),
        Script::Refuse(404),
        Script::Open(vec![Step::text(SYNC_COMPLETE)]),
    ]);
    let api = client(&sockets);
    let mut notifications = api.notifications();

    next_sync(&mut notifications).await;
    assert!(notifications.next().await.is_err());
    assert_eq!(
        notifications.next().await.unwrap(),
        Notification::MaybeMissed
    );
    next_sync(&mut notifications).await;
    assert_eq!(sockets.connects().len(), 3);
}

#[tokio::test(start_paused = true)]
async fn a_replaced_session_token_is_used_from_the_next_socket_on() {
    let sockets = FakeSockets::new([
        Script::Open(vec![Step::text(SYNC_COMPLETE)]),
        Script::Open(vec![Step::text(SYNC_COMPLETE)]),
    ]);
    let api = client(&sockets);
    let mut notifications = api.notifications();

    next_sync(&mut notifications).await;
    api.set_session(SessionToken::parse("a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.fresh").unwrap())
        .unwrap();
    assert_eq!(next_sync(&mut notifications).await, "RM02A004250117J");
    let bearers: Vec<String> = sockets
        .connects()
        .into_iter()
        .map(|(_, headers)| headers[0].1.clone())
        .collect();
    assert_eq!(
        bearers,
        [
            format!("Bearer {}", crate::fake::GIVEN_SESSION),
            "Bearer a.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.fresh".to_owned()
        ]
    );
}

#[tokio::test]
async fn closing_says_goodbye_to_the_open_socket_only() {
    let sockets = FakeSockets::new([Script::Open(vec![
        Step::text(SYNC_COMPLETE),
        Step::text(SYNC_COMPLETE),
    ])]);
    let api = client(&sockets);
    let mut notifications = api.notifications();

    notifications.close().await;
    assert_eq!(sockets.closes(), 0);
    next_sync(&mut notifications).await;
    notifications.close().await;
    assert_eq!(sockets.closes(), 1);
}

#[tokio::test]
async fn a_stream_can_own_its_client() {
    let sockets = FakeSockets::new([Script::Open(vec![Step::text(SYNC_COMPLETE)])]);
    let shared = Arc::new(client(&sockets));
    let mut notifications: Notifications<Arc<Client<_>>> = (&shared).notifications();
    drop(shared);

    next_sync(&mut notifications).await;
}

#[test]
fn the_stream_is_send_when_its_transport_and_sockets_are() {
    let sockets = FakeSockets::default();
    let api = client(&sockets);
    let mut notifications = api.notifications();
    assert_send(&notifications.next());
}

#[test]
fn an_event_and_an_item_ref_are_written_back_as_they_were_read() {
    for frame in [SYNC_COMPLETE, SYNC_COMPLETE_TRACED] {
        let event = parse_sync_event(frame).unwrap().unwrap();
        let written = serde_json::to_string(&event).unwrap();
        let back: super::SyncEvent = serde_json::from_str(&written).unwrap();
        assert_eq!(back, event, "{written}");
        let sent: serde_json::Value = serde_json::from_str(frame).unwrap();
        assert_eq!(serde_json::to_value(&event).unwrap(), sent["message"]);
    }
    let item = crate::entities::ItemRef::new(
        crate::entities::ItemId::parse("3f2504e0-4f89-41d3-9a0c-0305e82c3301").unwrap(),
        crate::entities::FileHash::of(b"item"),
    );
    let written = serde_json::to_value(item).unwrap();
    assert_eq!(written["id"], "3f2504e0-4f89-41d3-9a0c-0305e82c3301");
    assert_eq!(
        serde_json::from_value::<crate::entities::ItemRef>(written).unwrap(),
        item
    );
}

/// the longest wait after `failures` failed opens
fn backoff_ceiling(failures: u32) -> Duration {
    crate::backoff::ceiling(BASE_BACKOFF, MAX_BACKOFF, failures)
}

#[tokio::test(start_paused = true)]
async fn a_dropped_call_keeps_the_open_socket_and_loses_no_sync() {
    let sockets = FakeSockets::new([Script::Open(vec![
        Step::Quiet,
        Step::text(&from_device("RM01")),
    ])]);
    let api = client(&sockets);
    let mut notifications = api.notifications();
    assert_eq!(
        notifications.next().await.unwrap(),
        Notification::MaybeMissed
    );
    assert!(notifications.next().now_or_never().is_none());
    assert_eq!(named(&notifications.next().await.unwrap()), "RM01");
    assert_eq!(sockets.connects().len(), 1);
}
