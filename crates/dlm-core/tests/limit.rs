use std::path::PathBuf;
use std::time::{Duration, Instant};

use dlm_core::config::Config;
use dlm_core::downloader::{Outcome, download};
use dlm_core::limit::RateLimiter;
use dlm_core::probe::build_client;
use dlm_core::progress::ProgressEvent;
use dlm_core::state::DownloadItem;
use tokio::sync::{mpsc, watch};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const SIZE: usize = 300 * 1024;

fn data() -> Vec<u8> {
    (0..SIZE).map(|i| (i % 251) as u8).collect()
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

async fn setup(name: &str) -> (MockServer, DownloadItem, Config) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(Ranges)
        .mount(&server)
        .await;
    let dir: PathBuf =
        std::env::temp_dir().join(format!("dlm-limit-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let item = DownloadItem::new(1, format!("{}/f.bin", server.uri()), None, dir);
    let config = Config {
        segments: 4,
        min_segment_size: 1024,
        ..Config::default()
    };
    (server, item, config)
}

#[tokio::test]
async fn limited_download_takes_expected_time() {
    let (_server, mut item, config) = setup("time").await;
    let client = build_client(&config).unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let limiter = RateLimiter::new(Some(100 * 1024));
    let start = Instant::now();
    let outcome = download(
        &client,
        &mut item,
        &config,
        &limiter,
        &tx,
        cancel_rx,
        &mut |_| Ok(()),
    )
    .await
    .unwrap();
    let elapsed = start.elapsed();
    // First 100 KiB are free, the other 200 KiB take 2 s.
    assert!(elapsed >= Duration::from_millis(1800), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(4), "{elapsed:?}");
    let Outcome::Completed(path) = outcome else {
        panic!("expected Completed")
    };
    assert_eq!(std::fs::read(path).unwrap(), data());
}

#[tokio::test]
async fn cancel_while_limited_pauses_quickly() {
    let (_server, mut item, config) = setup("cancel").await;
    let client = build_client(&config).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let limiter = RateLimiter::new(Some(10 * 1024));
    let canceller = tokio::spawn(async move {
        // Not after a fixed time: on a busy computer nothing may be there yet.
        while let Some(event) = rx.recv().await {
            if matches!(event, ProgressEvent::Progress { downloaded } if downloaded > 0) {
                break;
            }
        }
        cancel_tx.send(true).unwrap();
        Instant::now()
    });
    let outcome = download(
        &client,
        &mut item,
        &config,
        &limiter,
        &tx,
        cancel_rx,
        &mut |_| Ok(()),
    )
    .await
    .unwrap();
    let elapsed = canceller.await.unwrap().elapsed();
    assert_eq!(outcome, Outcome::Paused);
    assert!(item.downloaded() > 0);
    // At 10 KiB/s the file needs ~20 s; cancelling must stop it within 1 s.
    assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
}

#[tokio::test]
async fn limit_changes_during_a_download() {
    let (_server, mut item, config) = setup("change").await;
    let client = build_client(&config).unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let limiter = RateLimiter::new(Some(20 * 1024)); // ~14 s for the whole file
    let faster = limiter.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        faster.set_rate(None);
    });
    let mut checkpoint = |_: &DownloadItem| Ok(());
    let work = download(
        &client,
        &mut item,
        &config,
        &limiter,
        &tx,
        cancel_rx,
        &mut checkpoint,
    );
    let outcome = tokio::time::timeout(Duration::from_secs(5), work)
        .await
        .expect("it should speed up")
        .unwrap();
    let Outcome::Completed(path) = outcome else {
        panic!("expected Completed")
    };
    assert_eq!(std::fs::read(path).unwrap(), data());
}
