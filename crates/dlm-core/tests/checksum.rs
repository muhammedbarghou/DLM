use std::path::PathBuf;

use dlm_core::config::Config;
use dlm_core::downloader::{Outcome, download};
use dlm_core::error::Error;
use dlm_core::limit::RateLimiter;
use dlm_core::probe::build_client;
use dlm_core::progress::ProgressEvent;
use dlm_core::state::{DownloadItem, DownloadStatus};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const SIZE: usize = 8 * 1024;

fn data() -> Vec<u8> {
    (0..SIZE).map(|i| (i % 251) as u8).collect()
}

fn right_hash() -> String {
    Sha256::digest(data())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Serves `data()`, answering `Range: bytes=a-b` with 206.
struct Ranges;

impl Respond for Ranges {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let range = request.headers.get("range").and_then(|v| v.to_str().ok());
        let Some(range) = range else {
            return ResponseTemplate::new(200)
                .insert_header("accept-ranges", "bytes")
                .set_body_bytes(data());
        };
        let (from, to) = range.trim_start_matches("bytes=").split_once('-').unwrap();
        let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
        ResponseTemplate::new(206)
            .insert_header(
                "content-range",
                format!("bytes {from}-{to}/{SIZE}").as_str(),
            )
            .set_body_bytes(data()[from..=to].to_vec())
    }
}

async fn setup(name: &str, sha256: Option<String>) -> (MockServer, DownloadItem) {
    let server = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(Ranges)
        .mount(&server)
        .await;
    let dir: PathBuf =
        std::env::temp_dir().join(format!("dlm-checksum-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut item = DownloadItem::new(1, format!("{}/f.bin", server.uri()), None, dir);
    item.sha256 = sha256;
    (server, item)
}

async fn run(item: &mut DownloadItem) -> (Result<Outcome, Error>, Vec<ProgressEvent>) {
    let config = Config {
        segments: 4,
        min_segment_size: 1024,
        ..Config::default()
    };
    let client = build_client(&config).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let result = download(
        &client,
        item,
        &config,
        &RateLimiter::unlimited(),
        &tx,
        cancel_rx,
        &mut |_| Ok(()),
    )
    .await;
    drop(tx);
    let mut events = Vec::new();
    while let Some(e) = rx.recv().await {
        events.push(e);
    }
    (result, events)
}

#[tokio::test]
async fn matching_checksum_completes() {
    let (_server, mut item) = setup("match", Some(right_hash())).await;
    let (result, events) = run(&mut item).await;
    let Ok(Outcome::Completed(path)) = result else {
        panic!("expected Completed, got {result:?}")
    };
    assert_eq!(std::fs::read(path).unwrap(), data());
    assert!(events.contains(&ProgressEvent::Verifying));
}

#[tokio::test]
async fn mismatch_fails_deletes_part_and_restarts_next_time() {
    let (server, mut item) = setup("mismatch", Some("0".repeat(64))).await;
    let (result, _) = run(&mut item).await;
    assert!(
        matches!(result, Err(Error::ChecksumMismatch { .. })),
        "{result:?}"
    );
    assert_eq!(item.status, DownloadStatus::Failed);
    assert!(!item.part_path().unwrap().exists());
    assert!(item.segments.is_empty());
    assert_eq!(item.bytes_done(), 0, "viewers would show it as done");
    assert!(item.file_path().is_some_and(|p| !p.exists()));

    server.reset().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(Ranges)
        .mount(&server)
        .await;
    item.sha256 = Some(right_hash());
    let (result, _) = run(&mut item).await;
    assert!(matches!(result, Ok(Outcome::Completed(_))), "{result:?}");
    // Started over: some segment request begins at byte 0.
    let requests = server.received_requests().await.unwrap();
    assert!(requests.iter().any(|r| {
        r.headers
            .get("range")
            .is_some_and(|v| v.to_str().unwrap().starts_with("bytes=0-"))
    }));
}

#[tokio::test]
async fn no_checksum_skips_verify() {
    let (_server, mut item) = setup("none", None).await;
    let (result, events) = run(&mut item).await;
    assert!(matches!(result, Ok(Outcome::Completed(_))), "{result:?}");
    assert!(!events.contains(&ProgressEvent::Verifying));
}

#[tokio::test]
async fn saves_before_verifying() {
    let (_server, mut item) = setup("save-first", Some(right_hash())).await;
    let config = Config::default();
    let client = build_client(&config).unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel) = watch::channel(false);
    let mut last_saved = None;
    download(
        &client,
        &mut item,
        &config,
        &RateLimiter::unlimited(),
        &tx,
        cancel,
        &mut |item| {
            last_saved = Some(item.clone());
            Ok(())
        },
    )
    .await
    .unwrap();
    // Checking a big file takes a while: viewers must see why it isn't done.
    assert!(last_saved.unwrap().is_verifying());
    assert!(!item.is_verifying(), "completed by now");
}
