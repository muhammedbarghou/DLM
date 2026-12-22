use std::path::PathBuf;

use dlm_core::config::Config;
use dlm_core::downloader::{Outcome, download};
use dlm_core::limit::RateLimiter;
use dlm_core::probe::build_client;
use dlm_core::state::DownloadItem;
use tokio::sync::{mpsc, watch};
use wiremock::matchers::header;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const SIZE: usize = 8 * 1024;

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

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dlm-request-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn run(item: &mut DownloadItem) -> Outcome {
    try_run(item).await.unwrap()
}

async fn try_run(item: &mut DownloadItem) -> dlm_core::error::Result<Outcome> {
    let config = Config {
        segments: 4,
        min_segment_size: 1024,
        ..Config::default()
    };
    let client = build_client(&config).unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    download(
        &client,
        item,
        &config,
        &RateLimiter::unlimited(),
        &tx,
        cancel_rx,
        &mut |_| Ok(()),
    )
    .await
}

/// An item with one header and one cookie, both secret.
fn item_with_secrets(server: &MockServer, name: &str) -> DownloadItem {
    let url = format!("{}/f.bin", server.uri());
    let mut item = DownloadItem::new(1, url, None, temp_dir(name));
    item.headers = vec![("X-Token".into(), "abc".into())];
    item.cookies = vec!["sid=secret".into()];
    item
}

#[tokio::test]
async fn secrets_are_deleted_on_completion() {
    let server = MockServer::start().await;
    // Without both secrets the server answers 404, so completing proves they were sent.
    Mock::given(header("x-token", "abc"))
        .and(header("cookie", "sid=secret"))
        .respond_with(Ranges)
        .mount(&server)
        .await;
    let mut item = item_with_secrets(&server, "forget");

    run(&mut item).await;
    assert!(item.headers.is_empty(), "{:?}", item.headers);
    assert!(item.cookies.is_empty(), "{:?}", item.cookies);
}

#[tokio::test]
async fn secrets_are_kept_on_failure() {
    let server = MockServer::start().await; // answers 404 to everything
    let mut item = item_with_secrets(&server, "keep");

    assert!(try_run(&mut item).await.is_err());
    assert_eq!(item.headers.len(), 1);
    assert_eq!(item.cookies, ["sid=secret"]);
}

#[tokio::test]
async fn headers_and_cookies_sent_on_probe_and_download() {
    let server = MockServer::start().await;
    Mock::given(header("x-token", "abc"))
        .and(header("cookie", "a=1; b=2"))
        .respond_with(Ranges)
        .mount(&server)
        .await;
    let mut item = DownloadItem::new(1, format!("{}/f.bin", server.uri()), None, temp_dir("sent"));
    item.headers = vec![("X-Token".into(), "abc".into())];
    item.cookies = vec!["a=1".into(), "b=2".into()];

    let Outcome::Completed(path) = run(&mut item).await else {
        panic!("expected Completed")
    };
    assert_eq!(std::fs::read(path).unwrap(), data());
    let requests = server.received_requests().await.unwrap();
    // The probe plus 4 segments, every one with both headers.
    assert!(requests.len() >= 5, "{}", requests.len());
    for r in &requests {
        assert_eq!(r.headers["x-token"], "abc", "{} {}", r.method, r.url);
        assert_eq!(r.headers["cookie"], "a=1; b=2", "{} {}", r.method, r.url);
    }
}

#[tokio::test]
async fn cookie_not_sent_to_other_host_after_redirect() {
    let b = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(Ranges)
        .mount(&b)
        .await;
    let a = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", format!("{}/f.bin", b.uri()).as_str()),
        )
        .mount(&a)
        .await;
    let mut item = DownloadItem::new(1, format!("{}/f.bin", a.uri()), None, temp_dir("redirect"));
    item.cookies = vec!["sid=secret".into()];

    let Outcome::Completed(path) = run(&mut item).await else {
        panic!("expected Completed")
    };
    assert_eq!(std::fs::read(path).unwrap(), data());
    let to_a = a.received_requests().await.unwrap();
    assert!(to_a.iter().all(|r| r.headers.contains_key("cookie")));
    let to_b = b.received_requests().await.unwrap();
    assert!(!to_b.is_empty());
    for r in &to_b {
        assert!(!r.headers.contains_key("cookie"), "{} {}", r.method, r.url);
    }
}
