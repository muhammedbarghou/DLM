use std::path::PathBuf;

use dlm_core::config::Config;
use dlm_core::downloader::{Outcome, download};
use dlm_core::error::Error;
use dlm_core::limit::RateLimiter;
use dlm_core::probe::{Expected, build_client};
use dlm_core::state::{DownloadItem, DownloadStatus, Segment};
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

/// What a browser saw that got `data()`.
fn expected() -> Option<Expected> {
    Some(Expected {
        size: Some(SIZE as u64),
        content_type: Some("application/octet-stream".into()),
    })
}

#[tokio::test]
async fn expired_login_keeps_the_partial_file() {
    let server = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200).set_body_raw("please log in", "text/html"))
        .mount(&server)
        .await;
    // Paused halfway while the login still worked.
    let mut item = item_with_secrets(&server, "expired");
    item.expected = expected();
    item.file_name = Some("f.bin".into());
    item.total_size = Some(SIZE as u64);
    item.segments = vec![Segment {
        index: 0,
        start: 0,
        end: SIZE as u64 - 1,
        downloaded: 4096,
    }];
    let part = item.part_path().unwrap();
    std::fs::write(&part, &data()[..4096]).unwrap();

    let error = try_run(&mut item).await.unwrap_err();
    assert!(matches!(error, Error::DifferentFile), "{error}");
    assert!(!error.is_temporary());
    assert_eq!(item.status, DownloadStatus::Failed);
    assert_eq!(item.downloaded(), 4096);
    assert_eq!(item.cookies, ["sid=secret"]);
    assert!(std::fs::read(&part).unwrap() == data()[..4096]);
    assert!(!item.file_path().unwrap().exists());
}

#[tokio::test]
async fn wrong_length_is_noticed_at_the_end() {
    // Answers without saying how long the file is.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut socket, _)) = listener.accept().await {
            let _ = socket.read(&mut [0; 4096]).await;
            let answer = "HTTP/1.1 200 OK\r\nconnection: close\r\n\r\nsomething else";
            let _ = socket.write_all(answer.as_bytes()).await;
        }
    });
    let dir = temp_dir("wrong-length");
    let mut item = DownloadItem::new(1, format!("http://{addr}/f.bin"), None, dir.clone());
    item.expected = expected();

    let error = try_run(&mut item).await.unwrap_err();
    assert!(matches!(error, Error::DifferentFile), "{error}");
    assert_eq!(item.bytes_done(), 0, "nothing to continue from");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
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
