//! tests that writes, like reads, go to a platform no more at a time than it says it takes

use super::pdf_name;
use crate::client::Client;
use crate::entities::FileHash;
use crate::fake::{FakeCloud, TestEnv, id, options};

fn capped(cloud: &FakeCloud, max_batch: usize) -> Client<TestEnv> {
    crate::fake::from_session(
        TestEnv::new(cloud.clone()).with_max_batch(max_batch),
        crate::fake::given_session(),
        &options(),
    )
}

#[tokio::test]
async fn blobs_sent_together_go_no_more_in_a_call_than_the_platform_says_it_takes() {
    let cloud = FakeCloud::default();
    let api = capped(&cloud, 100);
    let texts: Vec<String> = (0..250).map(|index| format!("blob {index}")).collect();
    let staged: Vec<_> = texts
        .iter()
        .map(|text| api.raw().stage_text(id("doc"), pdf_name(), text.clone()))
        .collect();

    let before = cloud.traffic();
    let batches_before = cloud.calls().batches.len();
    api.raw().upload_many(staged).await.unwrap();
    let after = cloud.traffic();
    let batches_after = cloud.calls().batches.len();
    assert_eq!(cloud.calls().batches[batches_before..], [100, 100, 50]);
    assert_eq!(after.blob_writes - before.blob_writes, 250);

    let held: Vec<_> = texts
        .iter()
        .map(|text| {
            crate::entities::ItemFile::new(id("doc"), pdf_name(), FileHash::of(text.as_bytes()), 0)
        })
        .collect();
    let lost = api.raw().missing(&held).await.unwrap();
    assert!(lost.is_empty(), "every blob is held");
    let asked = cloud.calls().batches[batches_after..].to_vec();
    assert_eq!(asked, [100, 100, 50], "and asking after them is capped too");
}

#[tokio::test]
async fn a_cap_of_one_sends_each_request_alone() {
    let cloud = FakeCloud::default();
    let api = capped(&cloud, 1);
    let staged: Vec<_> = (0..7)
        .map(|index| {
            api.raw()
                .stage_text(id("doc"), pdf_name(), format!("blob {index}"))
        })
        .collect();
    let before = cloud.calls().batches.len();
    api.raw().upload_many(staged).await.unwrap();
    assert_eq!(cloud.calls().batches[before..], [1; 7]);
}

#[tokio::test]
async fn files_with_the_same_bytes_are_sent_once() {
    let cloud = FakeCloud::default();
    let api = capped(&cloud, 100);
    let staged: Vec<_> =
        std::iter::repeat_with(|| api.raw().stage_text(id("doc"), pdf_name(), "the same page"))
            .take(73)
            .chain([api.raw().stage_text(id("doc"), pdf_name(), "another page")])
            .collect();
    let before = cloud.traffic().blob_writes;
    api.raw().upload_many(staged).await.unwrap();
    assert_eq!(cloud.traffic().blob_writes - before, 2);
}
