use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use dlm_core::config::Config;
use dlm_core::limit::RateLimiter;
use dlm_core::probe::build_client;
use dlm_core::progress::{ItemResult, ProgressEvent, QueueEvent};
use dlm_core::runner::{QueueSummary, RunOptions, run_queue};
use dlm_core::state::{AppState, DownloadStatus, ItemOptions};
use tokio::sync::{mpsc, watch};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

const DELAY: Duration = Duration::from_millis(300);

fn body(seed: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| (i as u8).wrapping_mul(seed)).collect()
}

async fn serve(server: &MockServer, at: &str, status: u16, data: Vec<u8>, delay: Duration) {
    Mock::given(path(at))
        .respond_with(
            ResponseTemplate::new(status)
                .set_body_bytes(data)
                .set_delay(delay),
        )
        .mount(server)
        .await;
}

/// A fresh folder with an empty state file inside.
fn temp_dir(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("dlm-runner-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("state.json");
    AppState::default().save(&state).unwrap();
    (dir, state)
}

fn add(state: &Path, url: String, dir: &Path, name: Option<&str>) -> u32 {
    AppState::modify(state, |s| {
        let options = ItemOptions {
            file_name: name.map(str::to_string),
            ..ItemOptions::default()
        };
        s.add_item(&url, dir.to_path_buf(), options)
    })
    .unwrap()
}

async fn run(
    state: &Path,
    parallel: u8,
    limiter: RateLimiter,
    cancel: watch::Receiver<bool>,
) -> (QueueSummary, Vec<QueueEvent>) {
    let config = Config {
        retries: 0,
        ..Config::default()
    };
    let client = build_client(&config).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let options = RunOptions { parallel, limiter };
    let summary = tokio::time::timeout(
        Duration::from_secs(20),
        run_queue(client, state.to_path_buf(), config, options, tx, cancel),
    )
    .await
    .expect("run_queue should finish")
    .unwrap();
    let mut events = Vec::new();
    while let Some(e) = rx.recv().await {
        events.push(e);
    }
    (summary, events)
}

async fn run_simple(state: &Path, parallel: u8) -> (QueueSummary, Vec<QueueEvent>) {
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    run(state, parallel, RateLimiter::unlimited(), cancel_rx).await
}

fn status_of(state: &Path, id: u32) -> DownloadStatus {
    let state = AppState::load(state).unwrap();
    state.items[state.index_of(id).unwrap()].status
}

#[tokio::test]
async fn runs_items_in_parallel() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("parallel");
    for n in 1..=3u8 {
        serve(&server, &format!("/{n}.bin"), 200, body(n, 1000), DELAY).await;
        add(&state, format!("{}/{n}.bin", server.uri()), &dir, None);
    }
    let start = Instant::now();
    let (summary, _) = run_simple(&state, 3).await;
    let elapsed = start.elapsed();
    assert_eq!(
        summary,
        QueueSummary {
            completed: 3,
            failed: 0,
            paused: false
        }
    );
    // One item takes at least 2 × DELAY (probe + download); three in a row
    // would take at least 6 × DELAY.
    assert!(elapsed < DELAY * 4, "{elapsed:?}");
    for id in 1..=3 {
        assert_eq!(status_of(&state, id), DownloadStatus::Completed);
    }
}

#[tokio::test]
async fn parallel_one_is_sequential() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("sequential");
    for n in 1..=2u8 {
        serve(&server, &format!("/{n}.bin"), 200, body(n, 1000), DELAY).await;
        add(&state, format!("{}/{n}.bin", server.uri()), &dir, None);
    }
    let (summary, events) = run_simple(&state, 1).await;
    assert_eq!(summary.completed, 2);
    let first_done = events
        .iter()
        .position(|e| matches!(e, QueueEvent::Finished { id: 1, .. }))
        .unwrap();
    let second_started = events
        .iter()
        .position(|e| {
            matches!(
                e,
                QueueEvent::Item {
                    id: 2,
                    event: ProgressEvent::Started { .. }
                }
            )
        })
        .unwrap();
    assert!(first_done < second_started);
}

#[tokio::test]
async fn failure_does_not_stop_others() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("failure");
    serve(&server, "/missing", 404, Vec::new(), Duration::ZERO).await;
    add(
        &state,
        format!("{}/missing", server.uri()),
        &dir,
        Some("m.bin"),
    );
    for n in 2..=3u8 {
        serve(
            &server,
            &format!("/{n}.bin"),
            200,
            body(n, 1000),
            Duration::ZERO,
        )
        .await;
        add(&state, format!("{}/{n}.bin", server.uri()), &dir, None);
    }
    let (summary, events) = run_simple(&state, 2).await;
    assert_eq!(
        summary,
        QueueSummary {
            completed: 2,
            failed: 1,
            paused: false
        }
    );
    assert!(events.iter().any(|e| matches!(
        e,
        QueueEvent::Finished {
            id: 1,
            result: ItemResult::Failed(_)
        }
    )));
    assert_eq!(status_of(&state, 1), DownloadStatus::Failed);
}

#[tokio::test]
async fn cancel_pauses_all_running() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("cancel");
    for n in 1..=2u8 {
        serve(
            &server,
            &format!("/{n}.bin"),
            200,
            body(n, 1000),
            Duration::from_secs(10),
        )
        .await;
        add(&state, format!("{}/{n}.bin", server.uri()), &dir, None);
    }
    let (cancel_tx, cancel_rx) = watch::channel(false);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        cancel_tx.send(true).unwrap();
        // Keep the sender alive so the receivers don't see it dropped.
        tokio::time::sleep(Duration::from_secs(30)).await;
    });
    let start = Instant::now();
    let (summary, _) = run(&state, 2, RateLimiter::unlimited(), cancel_rx).await;
    assert!(start.elapsed() < Duration::from_secs(3));
    assert!(summary.paused);
    assert_eq!((summary.completed, summary.failed), (0, 0));
    for id in 1..=2 {
        assert_eq!(status_of(&state, id), DownloadStatus::Paused);
    }
}

#[tokio::test]
async fn item_added_during_run_is_downloaded() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("added");
    for n in 1..=2u8 {
        serve(&server, &format!("/{n}.bin"), 200, body(n, 1000), DELAY).await;
    }
    add(&state, format!("{}/1.bin", server.uri()), &dir, None);
    let (late_state, late_dir, late_url) = (
        state.clone(),
        dir.clone(),
        format!("{}/2.bin", server.uri()),
    );
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        add(&late_state, late_url, &late_dir, None);
    });
    let (summary, _) = run_simple(&state, 1).await;
    assert_eq!(summary.completed, 2);
    assert_eq!(status_of(&state, 2), DownloadStatus::Completed);
}

#[tokio::test]
async fn item_added_during_run_uses_a_free_slot() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("free-slot");
    serve(
        &server,
        "/slow.bin",
        200,
        body(1, 1000),
        Duration::from_secs(3),
    )
    .await;
    serve(&server, "/quick.bin", 200, body(2, 1000), Duration::ZERO).await;
    add(&state, format!("{}/slow.bin", server.uri()), &dir, None);
    let (late_state, late_dir, late_url) = (
        state.clone(),
        dir.clone(),
        format!("{}/quick.bin", server.uri()),
    );
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        add(&late_state, late_url, &late_dir, None);
    });
    // Two slots, one busy with a slow item: the new one must not wait for it.
    let (summary, events) = run_simple(&state, 2).await;
    assert_eq!(summary.completed, 2);
    let finished = |id| {
        events
            .iter()
            .position(|e| matches!(e, QueueEvent::Finished { id: i, .. } if *i == id))
            .unwrap()
    };
    assert!(
        finished(2) < finished(1),
        "the quick item waited for the slow one"
    );
}

#[tokio::test]
async fn failed_item_not_retried_in_same_run() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("not-retried");
    serve(&server, "/missing", 404, Vec::new(), Duration::ZERO).await;
    add(
        &state,
        format!("{}/missing", server.uri()),
        &dir,
        Some("m.bin"),
    );
    let (summary, events) = run_simple(&state, 1).await;
    assert_eq!(
        summary,
        QueueSummary {
            completed: 0,
            failed: 1,
            paused: false
        }
    );
    let finished = events
        .iter()
        .filter(|e| matches!(e, QueueEvent::Finished { id: 1, .. }))
        .count();
    assert_eq!(finished, 1);
}

#[tokio::test]
async fn same_name_parallel_items_both_survive() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("same-name");
    let (a, b) = (body(3, 5000), body(7, 6000));
    serve(&server, "/x/a.iso", 200, a.clone(), DELAY).await;
    serve(&server, "/y/a.iso", 200, b.clone(), DELAY).await;
    add(&state, format!("{}/x/a.iso", server.uri()), &dir, None);
    add(&state, format!("{}/y/a.iso", server.uri()), &dir, None);
    let (summary, _) = run_simple(&state, 2).await;
    assert_eq!(summary.completed, 2);
    let found: HashSet<Vec<u8>> = ["a.iso", "a (1).iso"]
        .iter()
        .map(|name| std::fs::read(dir.join(name)).unwrap())
        .collect();
    assert_eq!(found, HashSet::from([a, b]));
}

#[tokio::test]
async fn shared_limit_covers_all_items() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("limit");
    for n in 1..=2u8 {
        serve(
            &server,
            &format!("/{n}.bin"),
            200,
            body(n, 100 * 1024),
            Duration::ZERO,
        )
        .await;
        add(&state, format!("{}/{n}.bin", server.uri()), &dir, None);
    }
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let start = Instant::now();
    let (summary, _) = run(&state, 2, RateLimiter::new(Some(100 * 1024)), cancel_rx).await;
    let elapsed = start.elapsed();
    assert_eq!(summary.completed, 2);
    // 200 KiB at 100 KiB/s with the first 100 KiB free: about 1 s. Separate
    // limits per item would finish almost at once.
    assert!(elapsed >= Duration::from_millis(900), "{elapsed:?}");
}
