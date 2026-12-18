use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use dlm_core::config::Config;
use dlm_core::downloader::{Outcome, download};
use dlm_core::error::Error;
use dlm_core::limit::RateLimiter;
use dlm_core::probe::build_client;
use dlm_core::state::{DownloadItem, DownloadStatus, Segment};
use tokio::sync::{mpsc, watch};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const SIZE: usize = 400_000;

fn data() -> Vec<u8> {
    (0..SIZE).map(|i| (i % 251) as u8).collect()
}

fn config() -> Config {
    Config {
        segments: 4,
        min_segment_size: 1024,
        retries: 2,
        ..Config::default()
    }
}

/// Serves `data()`, answering any `Range: bytes=a-b` with 206 when `ranges`
/// is on. A request starting at a `fail_at` offset gets that status, as many
/// times as listed.
/// Records every request's Range header (`None` for plain GETs).
struct RangeServer {
    ranges: bool,
    fail_at: Mutex<Vec<(u64, usize, u16)>>,
    seen: Mutex<Vec<Option<String>>>,
}

#[derive(Clone)]
struct Shared(Arc<RangeServer>);

impl Respond for Shared {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let range = request
            .headers
            .get("range")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        self.0.seen.lock().unwrap().push(range.clone());
        let Some(range) = range.filter(|_| self.0.ranges) else {
            let accept = if self.0.ranges { "bytes" } else { "none" };
            return ResponseTemplate::new(200)
                .insert_header("accept-ranges", accept)
                .set_body_bytes(data());
        };
        let (from, to) = range.trim_start_matches("bytes=").split_once('-').unwrap();
        let (from, to): (u64, u64) = (from.parse().unwrap(), to.parse().unwrap());
        if let Some((_, left, status)) = self
            .0
            .fail_at
            .lock()
            .unwrap()
            .iter_mut()
            .find(|(at, left, _)| *at == from && *left > 0)
        {
            *left -= 1;
            return ResponseTemplate::new(*status);
        }
        ResponseTemplate::new(206)
            .insert_header(
                "content-range",
                format!("bytes {from}-{to}/{SIZE}").as_str(),
            )
            .set_body_bytes(data()[from as usize..=to as usize].to_vec())
    }
}

async fn server(ranges: bool, fail_at: Vec<(u64, usize, u16)>) -> (MockServer, Arc<RangeServer>) {
    let state = Arc::new(RangeServer {
        ranges,
        fail_at: Mutex::new(fail_at),
        seen: Mutex::new(Vec::new()),
    });
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(Shared(state.clone()))
        .mount(&server)
        .await;
    (server, state)
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dlm-segments-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn run(item: &mut DownloadItem, config: &Config) -> Result<Outcome, Error> {
    let client = build_client(config).unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    download(
        &client,
        item,
        config,
        &RateLimiter::unlimited(),
        &tx,
        cancel_rx,
        &mut |_| Ok(()),
    )
    .await
}

/// The Range headers of all requests after the probe (the first, plain GET).
fn range_requests(state: &RangeServer) -> Vec<String> {
    let mut ranges: Vec<String> = state
        .seen
        .lock()
        .unwrap()
        .iter()
        .skip(1)
        .flatten()
        .cloned()
        .collect();
    ranges.sort();
    ranges
}

#[tokio::test]
async fn segmented_download_is_byte_identical() {
    let (server, state) = server(true, vec![]).await;
    let dir = temp_dir("identical");
    let mut item = DownloadItem::new(1, format!("{}/f.bin", server.uri()), None, dir.clone());

    run(&mut item, &config()).await.unwrap();

    assert_eq!(std::fs::read(dir.join("f.bin")).unwrap(), data());
    assert_eq!(
        range_requests(&state),
        [
            "bytes=0-99999",
            "bytes=100000-199999",
            "bytes=200000-299999",
            "bytes=300000-399999"
        ]
    );
    assert_eq!(item.segments.len(), 4);
}

#[tokio::test]
async fn segments_one_forces_single_stream() {
    let (server, state) = server(true, vec![]).await;
    let dir = temp_dir("one");
    let mut item = DownloadItem::new(1, format!("{}/f.bin", server.uri()), None, dir.clone());
    let config = Config {
        segments: 1,
        ..config()
    };

    run(&mut item, &config).await.unwrap();

    assert_eq!(std::fs::read(dir.join("f.bin")).unwrap(), data());
    assert!(range_requests(&state).is_empty());
}

#[tokio::test]
async fn no_range_support_uses_one_stream() {
    let (server, state) = server(false, vec![]).await;
    let dir = temp_dir("no-ranges");
    let mut item = DownloadItem::new(1, format!("{}/f.bin", server.uri()), None, dir.clone());

    run(&mut item, &config()).await.unwrap();

    assert_eq!(std::fs::read(dir.join("f.bin")).unwrap(), data());
    assert!(range_requests(&state).is_empty());
}

#[tokio::test]
async fn failed_segment_retries_and_completes() {
    let (server, state) = server(true, vec![(100_000, 1, 500)]).await;
    let dir = temp_dir("retry");
    let mut item = DownloadItem::new(1, format!("{}/f.bin", server.uri()), None, dir.clone());

    run(&mut item, &config()).await.unwrap();

    assert_eq!(std::fs::read(dir.join("f.bin")).unwrap(), data());
    let second: Vec<_> = range_requests(&state)
        .into_iter()
        .filter(|r| r.starts_with("bytes=100000-"))
        .collect();
    assert_eq!(second.len(), 2, "one failure + one retry");
}

#[tokio::test]
async fn segment_failure_keeps_progress() {
    let (server, _state) = server(true, vec![(100_000, usize::MAX, 500)]).await;
    let dir = temp_dir("fail");
    let mut item = DownloadItem::new(1, format!("{}/f.bin", server.uri()), None, dir.clone());
    let config = Config {
        retries: 1,
        ..config()
    };

    let result = run(&mut item, &config).await;

    assert!(matches!(result, Err(Error::Status(500))), "{result:?}");
    assert_eq!(item.status, DownloadStatus::Failed);
    let done: Vec<u64> = item.segments.iter().map(|s| s.downloaded).collect();
    assert_eq!(done, [100_000, 0, 100_000, 100_000]);
    assert!(item.part_path().unwrap().exists());
}

#[tokio::test]
async fn resume_multi_segment_requests_only_missing_bytes() {
    let (server, state) = server(true, vec![]).await;
    let dir = temp_dir("resume");
    let mut item = DownloadItem::new(
        1,
        format!("{}/f.bin", server.uri()),
        Some("f.bin".into()),
        dir.clone(),
    );
    item.total_size = Some(SIZE as u64);
    item.supports_ranges = true;
    item.status = DownloadStatus::Paused;
    let done = [100_000, 50_000, 0, 100_000];
    item.segments = (0..4)
        .map(|i| Segment {
            index: i as u8,
            start: i * 100_000,
            end: i * 100_000 + 99_999,
            downloaded: done[i as usize],
        })
        .collect();
    // The .part holds the finished bytes; the missing ones are zeros.
    let mut part = data();
    part[150_000..300_000].fill(0);
    std::fs::write(item.part_path().unwrap(), part).unwrap();

    run(&mut item, &config()).await.unwrap();

    assert_eq!(std::fs::read(dir.join("f.bin")).unwrap(), data());
    assert_eq!(
        range_requests(&state),
        ["bytes=150000-199999", "bytes=200000-299999"]
    );
}

#[tokio::test]
async fn busy_segments_wait_for_a_free_slot() {
    // Like a server that allows 2 connections: the 3rd and 4th get "busy" once.
    let (server, _state) = server(true, vec![(200_000, 1, 503), (300_000, 1, 429)]).await;
    let dir = temp_dir("busy");
    let mut item = DownloadItem::new(1, format!("{}/f.bin", server.uri()), None, dir.clone());
    let config = Config {
        retries: 0,
        ..config()
    };

    run(&mut item, &config).await.unwrap();

    assert_eq!(std::fs::read(dir.join("f.bin")).unwrap(), data());
}

#[tokio::test]
async fn always_busy_server_still_fails() {
    let busy = (0..4).map(|i| (i * 100_000, usize::MAX, 503)).collect();
    let (server, _state) = server(true, busy).await;
    let dir = temp_dir("always-busy");
    let mut item = DownloadItem::new(1, format!("{}/f.bin", server.uri()), None, dir.clone());
    let config = Config {
        retries: 1,
        ..config()
    };

    let result = tokio::time::timeout(std::time::Duration::from_secs(10), run(&mut item, &config))
        .await
        .expect("must give up, not wait forever");

    assert!(matches!(result, Err(Error::Status(503))), "{result:?}");
    assert_eq!(item.status, DownloadStatus::Failed);
}
