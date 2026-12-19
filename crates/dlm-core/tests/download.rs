use std::path::PathBuf;

use dlm_core::config::Config;
use dlm_core::downloader::{Outcome, download};
use dlm_core::error::Error;
use dlm_core::limit::RateLimiter;
use dlm_core::probe::build_client;
use dlm_core::progress::ProgressEvent;
use dlm_core::state::{DownloadItem, DownloadStatus};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dlm-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn body(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// Runs a download with no cancellation and returns the result plus every event.
async fn run(item: &mut DownloadItem) -> (Result<Outcome, Error>, Vec<ProgressEvent>) {
    let client = build_client(&Config::default()).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let result = download(
        &client,
        item,
        &Config::default(),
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

fn files_in(dir: &PathBuf) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn get_downloads_byte_identical() {
    let server = MockServer::start().await;
    let data = body(300 * 1024);
    Mock::given(method("GET"))
        .and(path("/data.bin"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(data.clone()))
        .mount(&server)
        .await;
    let dir = temp_dir("identical");
    let mut item = DownloadItem::new(1, format!("{}/data.bin", server.uri()), None, dir.clone());

    let (result, events) = run(&mut item).await;

    assert_eq!(result.unwrap(), Outcome::Completed(dir.join("data.bin")));
    assert_eq!(std::fs::read(dir.join("data.bin")).unwrap(), data);
    assert_eq!(files_in(&dir), vec!["data.bin"]);
    assert_eq!(item.status, DownloadStatus::Completed);
    assert_eq!(item.file_name.as_deref(), Some("data.bin"));
    assert!(events.contains(&ProgressEvent::Started {
        file_name: "data.bin".into(),
        total: Some(300 * 1024)
    }));
    assert_eq!(
        events.last(),
        Some(&ProgressEvent::Progress {
            downloaded: 300 * 1024
        })
    );
}

#[tokio::test]
async fn get_404_fails_without_file() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let dir = temp_dir("404");
    let mut item = DownloadItem::new(1, format!("{}/nope.bin", server.uri()), None, dir.clone());

    let (result, _) = run(&mut item).await;

    assert!(matches!(result, Err(Error::Status(404))), "{result:?}");
    assert!(files_in(&dir).is_empty());
    assert_eq!(item.status, DownloadStatus::Failed);
    assert!(item.error_message.as_deref().unwrap().contains("404"));
}

#[tokio::test]
async fn uses_content_disposition_name() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-disposition", "attachment; filename=\"report.pdf\"")
                .set_body_bytes(body(10)),
        )
        .mount(&server)
        .await;
    let dir = temp_dir("cd");
    let mut item = DownloadItem::new(1, format!("{}/", server.uri()), None, dir.clone());

    run(&mut item).await.0.unwrap();

    assert_eq!(files_in(&dir), vec!["report.pdf"]);
}

#[tokio::test]
async fn existing_file_is_not_overwritten() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body(10)))
        .mount(&server)
        .await;
    let dir = temp_dir("exists");
    std::fs::write(dir.join("a.txt"), b"keep me").unwrap();
    let mut item = DownloadItem::new(1, format!("{}/a.txt", server.uri()), None, dir.clone());

    run(&mut item).await.0.unwrap();

    assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"keep me");
    assert_eq!(std::fs::read(dir.join("a (1).txt")).unwrap(), body(10));
    assert_eq!(item.file_name.as_deref(), Some("a (1).txt"));
}

/// A server that sends a body with no Content-Length and closes the connection,
/// which wiremock can't do.
async fn serve_without_length(data: Vec<u8>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let data = data.clone();
            tokio::spawn(async move {
                let mut request = [0u8; 4096];
                let _ = socket.read(&mut request).await;
                let _ = socket.write_all(b"HTTP/1.0 200 OK\r\n\r\n").await;
                if request.starts_with(b"GET") {
                    let _ = socket.write_all(&data).await;
                }
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn downloads_without_content_length() {
    let data = body(50_000);
    let base = serve_without_length(data.clone()).await;
    let dir = temp_dir("nolength");
    let mut item = DownloadItem::new(1, format!("{base}/stream.bin"), None, dir.clone());

    let (result, events) = run(&mut item).await;

    result.unwrap();
    assert_eq!(std::fs::read(dir.join("stream.bin")).unwrap(), data);
    assert!(events.contains(&ProgressEvent::Started {
        file_name: "stream.bin".into(),
        total: None
    }));
    assert_eq!(item.bytes_done(), 50_000);
}

#[tokio::test]
async fn downloads_inside_spawned_task() {
    // tokio::spawn needs a Send future; this fails to compile if download() isn't.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body(10)))
        .mount(&server)
        .await;
    let dir = temp_dir("spawned");
    let mut item = DownloadItem::new(1, format!("{}/s.bin", server.uri()), None, dir.clone());
    let handle = tokio::spawn(async move {
        let client = build_client(&Config::default()).unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        download(
            &client,
            &mut item,
            &Config::default(),
            &RateLimiter::unlimited(),
            &tx,
            cancel_rx,
            &mut |_| Ok(()),
        )
        .await
    });
    handle.await.unwrap().unwrap();
    assert_eq!(files_in(&dir), vec!["s.bin"]);
}

#[tokio::test]
async fn cancel_during_probe_returns_paused_without_files() {
    let server = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(body(10))
                .set_delay(std::time::Duration::from_secs(10)),
        )
        .mount(&server)
        .await;
    let dir = temp_dir("cancel-probe");
    let mut item = DownloadItem::new(1, format!("{}/slow.bin", server.uri()), None, dir.clone());
    let client = build_client(&Config::default()).unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let (cancel_tx, cancel_rx) = watch::channel(false);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        cancel_tx.send(true).unwrap();
        // Keep the sender alive so the receiver doesn't see it dropped.
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    });

    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        download(
            &client,
            &mut item,
            &Config::default(),
            &RateLimiter::unlimited(),
            &tx,
            cancel_rx,
            &mut |_| Ok(()),
        ),
    )
    .await
    .expect("cancel should stop the probe quickly");

    assert_eq!(result.unwrap(), Outcome::Paused);
    assert_eq!(item.status, DownloadStatus::Paused);
    assert!(files_in(&dir).is_empty());
}

#[tokio::test]
async fn same_name_items_do_not_share_part_file() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body(10)))
        .mount(&server)
        .await;
    let dir = temp_dir("same-name");
    // Item 1 was paused earlier and still has its partial file.
    let mut paused = DownloadItem::new(1, format!("{}/a.bin", server.uri()), None, dir.clone());
    paused.file_name = Some("a.bin".into());
    let paused_part = paused.part_path().unwrap();
    std::fs::write(&paused_part, b"item 1 progress").unwrap();

    let mut item = DownloadItem::new(2, format!("{}/a.bin", server.uri()), None, dir.clone());
    run(&mut item).await.0.unwrap();

    assert_eq!(std::fs::read(&paused_part).unwrap(), b"item 1 progress");
    assert_eq!(std::fs::read(dir.join("a.bin")).unwrap(), body(10));
}
