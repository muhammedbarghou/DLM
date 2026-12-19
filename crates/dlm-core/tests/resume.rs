use std::path::{Path, PathBuf};

use dlm_core::config::Config;
use dlm_core::downloader::{Outcome, download};
use dlm_core::limit::RateLimiter;
use dlm_core::probe::build_client;
use dlm_core::progress::ProgressEvent;
use dlm_core::state::{DownloadItem, DownloadStatus, Segment};
use tokio::sync::{mpsc, watch};
use wiremock::matchers::{header, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SIZE: usize = 300 * 1024;
const DONE: usize = 100_000;

fn data() -> Vec<u8> {
    (0..SIZE).map(|i| (i % 251) as u8).collect()
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dlm-resume-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An item paused after DONE bytes, as `dlm start` would have saved it,
/// with its `.part` file holding `part` bytes.
fn paused_item(server: &MockServer, dir: &Path, etag: &str, part: Option<&[u8]>) -> DownloadItem {
    let mut item = DownloadItem::new(
        1,
        format!("{}/f.bin", server.uri()),
        Some("f.bin".into()),
        dir.to_path_buf(),
    );
    item.total_size = Some(SIZE as u64);
    item.supports_ranges = true;
    item.etag = Some(etag.into());
    item.status = DownloadStatus::Paused;
    item.segments = vec![Segment {
        index: 0,
        start: 0,
        end: SIZE as u64 - 1,
        downloaded: DONE as u64,
    }];
    if let Some(part) = part {
        std::fs::write(item.part_path().unwrap(), part).unwrap();
    }
    item
}

/// Plain GET: the whole file, with range support advertised.
async fn mount_full(server: &MockServer, etag: &str, expect: u64) {
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("accept-ranges", "bytes")
                .insert_header("etag", etag)
                .set_body_bytes(data()),
        )
        .expect(expect)
        .mount(server)
        .await;
}

/// GET with `Range: bytes=DONE-END`, answered with `body` and `content_range`.
async fn mount_range(server: &MockServer, content_range: &str, body: Vec<u8>) {
    Mock::given(method("GET"))
        .and(header(
            "range",
            format!("bytes={DONE}-{}", SIZE - 1).as_str(),
        ))
        // If-Range makes a server whose file changed send the whole new file
        // (200) instead of splicing new bytes onto old ones.
        .and(header("if-range", "\"a\""))
        .respond_with(
            ResponseTemplate::new(206)
                .insert_header("content-range", content_range)
                .set_body_bytes(body),
        )
        .with_priority(1)
        .expect(1)
        .mount(server)
        .await;
}

async fn run(item: &mut DownloadItem) -> (Outcome, Vec<ProgressEvent>) {
    let client = build_client(&Config::default()).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let outcome = download(
        &client,
        item,
        &Config::default(),
        &RateLimiter::unlimited(),
        &tx,
        cancel_rx,
        &mut |_| Ok(()),
    )
    .await
    .unwrap();
    drop(tx);
    let mut events = Vec::new();
    while let Some(e) = rx.recv().await {
        events.push(e);
    }
    (outcome, events)
}

fn notices(events: &[ProgressEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            ProgressEvent::Notice(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn right_range() -> String {
    format!("bytes {DONE}-{}/{SIZE}", SIZE - 1)
}

#[tokio::test]
async fn resume_continues_from_saved_offset() {
    let server = MockServer::start().await;
    mount_full(&server, "\"a\"", 1).await; // the probe only
    mount_range(&server, &right_range(), data()[DONE..].to_vec()).await;
    let dir = temp_dir("continue");
    let mut item = paused_item(&server, &dir, "\"a\"", Some(&data()[..DONE]));

    let (outcome, events) = run(&mut item).await;

    assert_eq!(outcome, Outcome::Completed(dir.join("f.bin")));
    assert_eq!(std::fs::read(dir.join("f.bin")).unwrap(), data());
    assert!(notices(&events).is_empty(), "{events:?}");
}

#[tokio::test]
async fn resume_restarts_when_etag_changed() {
    let server = MockServer::start().await;
    mount_full(&server, "\"new\"", 2).await; // probe + full download
    let dir = temp_dir("etag");
    let mut item = paused_item(&server, &dir, "\"old\"", Some(&[0xFF; DONE]));

    let (_, events) = run(&mut item).await;

    assert_eq!(std::fs::read(dir.join("f.bin")).unwrap(), data());
    assert!(
        notices(&events).iter().any(|n| n.contains("changed")),
        "{events:?}"
    );
    assert_eq!(item.etag.as_deref(), Some("\"new\""));
    // Saved too, for a viewer in another process.
    assert!(item.notice.unwrap().contains("remote file changed"));
}

#[tokio::test]
async fn resume_restarts_when_part_missing() {
    let server = MockServer::start().await;
    mount_full(&server, "\"a\"", 2).await;
    let dir = temp_dir("missing");
    let mut item = paused_item(&server, &dir, "\"a\"", None);

    let (_, events) = run(&mut item).await;

    assert_eq!(std::fs::read(dir.join("f.bin")).unwrap(), data());
    assert!(
        notices(&events).iter().any(|n| n.contains("missing")),
        "{events:?}"
    );
}

#[tokio::test]
async fn range_ignored_falls_back_to_full_download() {
    let server = MockServer::start().await;
    // Advertises ranges but answers every GET, ranged or not, with 200.
    mount_full(&server, "\"a\"", 4).await; // probe, ignored range, probe, full
    let dir = temp_dir("ignored");
    let mut item = paused_item(&server, &dir, "\"a\"", Some(&data()[..DONE]));

    let (outcome, events) = run(&mut item).await;

    assert_eq!(outcome, Outcome::Completed(dir.join("f.bin")));
    assert_eq!(std::fs::read(dir.join("f.bin")).unwrap(), data());
    assert!(
        !notices(&events).is_empty(),
        "expected a notice: {events:?}"
    );
    assert!(!item.supports_ranges);
    assert!(item.notice.unwrap().contains("starting over"));
}

#[tokio::test]
async fn wrong_content_range_falls_back() {
    let server = MockServer::start().await;
    mount_full(&server, "\"a\"", 3).await; // probe, fallback probe, full download
    // Claims 206 but sends the file from byte 0.
    mount_range(&server, &format!("bytes 0-{}/{SIZE}", SIZE - 1), data()).await;
    let dir = temp_dir("wrong-range");
    let mut item = paused_item(&server, &dir, "\"a\"", Some(&data()[..DONE]));

    run(&mut item).await;

    assert_eq!(std::fs::read(dir.join("f.bin")).unwrap(), data());
}

#[tokio::test]
async fn extra_bytes_after_range_are_ignored() {
    let server = MockServer::start().await;
    mount_full(&server, "\"a\"", 1).await;
    let mut body = data()[DONE..].to_vec();
    body.extend_from_slice(&[0xEE; 500]);
    mount_range(&server, &right_range(), body).await;
    let dir = temp_dir("extra");
    let mut item = paused_item(&server, &dir, "\"a\"", Some(&data()[..DONE]));

    run(&mut item).await;

    assert_eq!(std::fs::read(dir.join("f.bin")).unwrap(), data());
}
