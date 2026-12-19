use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dlm_core::config::Config;
use dlm_core::limit::RateLimiter;
use dlm_core::probe::build_client;
use dlm_core::progress::{ItemResult, ProgressEvent, QueueEvent};
use dlm_core::runner::{QueueSummary, RunOptions, run_queue};
use dlm_core::state::{AppState, DownloadStatus, ItemOptions};
use tokio::sync::{mpsc, watch};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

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
    let options = RunOptions {
        parallel,
        limiter,
        keep_running: None,
    };
    run_with(state, options, cancel).await
}

async fn run_with(
    state: &Path,
    options: RunOptions,
    cancel: watch::Receiver<bool>,
) -> (QueueSummary, Vec<QueueEvent>) {
    let config = Config {
        retries: 0,
        ..Config::default()
    };
    let client = build_client(&config).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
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

/// Like `serve`, but answers `Range: bytes=a-b` with just those bytes, so a
/// stopped download can continue.
async fn serve_ranges(server: &MockServer, at: &str, data: Vec<u8>) {
    Mock::given(path(at))
        .respond_with(move |request: &Request| {
            let Some(range) = request.headers.get("range") else {
                return ResponseTemplate::new(200)
                    .insert_header("accept-ranges", "bytes")
                    .set_body_bytes(data.clone());
            };
            let range = range.to_str().unwrap().trim_start_matches("bytes=");
            let (from, to) = range.split_once('-').unwrap();
            let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
            ResponseTemplate::new(206)
                .insert_header(
                    "content-range",
                    format!("bytes {from}-{to}/{}", data.len()).as_str(),
                )
                .set_body_bytes(&data[from..=to])
        })
        .mount(server)
        .await;
}

fn hold(state: &Path, id: u32) {
    AppState::modify(state, |s| s.hold(id, true)).unwrap();
}

/// Waits until item `id` is saved with `status`.
async fn wait_for(state: &Path, id: u32, status: DownloadStatus) {
    for _ in 0..500 {
        if status_of(state, id) == status {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("#{id} never became {status:?}");
}

#[tokio::test]
async fn holding_one_item_leaves_the_other() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("hold-one");
    let slow = Duration::from_secs(10);
    serve(&server, "/1.bin", 200, body(1, 1000), slow).await;
    serve(
        &server,
        "/2.bin",
        200,
        body(2, 1000),
        Duration::from_secs(1),
    )
    .await;
    for n in 1..=2 {
        add(&state, format!("{}/{n}.bin", server.uri()), &dir, None);
    }
    let user = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        hold(&state, 1);
    };
    let start = Instant::now();
    let ((summary, _), ()) = tokio::join!(run_simple(&state, 2), user);
    assert!(start.elapsed() < Duration::from_secs(6));
    assert_eq!(
        summary,
        QueueSummary {
            completed: 1,
            failed: 0,
            paused: false
        }
    );
    let saved = AppState::load(&state).unwrap();
    assert!(saved.items[0].held);
    assert_eq!(saved.items[0].status, DownloadStatus::Paused);
    assert_eq!(saved.items[1].status, DownloadStatus::Completed);
}

#[tokio::test]
async fn hold_noticed_when_slots_are_full() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("hold-full");
    let slow = Duration::from_secs(10);
    serve(&server, "/1.bin", 200, body(1, 1000), slow).await;
    add(&state, format!("{}/1.bin", server.uri()), &dir, None);
    let user = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        hold(&state, 1);
    };
    let start = Instant::now();
    tokio::join!(run_simple(&state, 1), user);
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_eq!(status_of(&state, 1), DownloadStatus::Paused);
}

/// Pauses item 1 partway, lets `resume` change the state file, and checks
/// that item 1 continues in the same run from the bytes it already had.
async fn pause_then(name: &str, resume: fn(&mut AppState)) {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir(name);
    let data = body(3, 400 * 1024);
    serve_ranges(&server, "/1.bin", data.clone()).await;
    // Keeps the run going while item 1 is paused.
    serve(
        &server,
        "/2.bin",
        200,
        body(2, 1000),
        Duration::from_secs(2),
    )
    .await;
    for n in 1..=2 {
        add(&state, format!("{}/{n}.bin", server.uri()), &dir, None);
    }
    let user = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        hold(&state, 1);
        wait_for(&state, 1, DownloadStatus::Paused).await;
        AppState::modify(&state, |s| {
            resume(s);
            Ok(())
        })
        .unwrap();
    };
    let (_cancel_tx, cancel) = watch::channel(false);
    let limiter = RateLimiter::new(Some(100 * 1024));
    let ((summary, _), ()) = tokio::join!(run(&state, 2, limiter, cancel), user);
    assert_eq!((summary.completed, summary.failed), (2, 0));
    assert_eq!(std::fs::read(dir.join("1.bin")).unwrap(), data);
    let continued = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter_map(|r| r.headers.get("range")?.to_str().ok().map(str::to_string))
        .any(|range| !range.starts_with("bytes=0-"));
    assert!(continued, "item 1 started over");
}

#[tokio::test]
async fn released_item_resumes_in_same_run() {
    pause_then("released", |s| assert!(s.release(1).unwrap())).await;
}

#[tokio::test]
async fn resume_while_stopping_continues() {
    // `dlm resume` came while item 1 was still stopping: it cleared `held`
    // but left the status alone, and then the runner saved `Paused`.
    pause_then("resume-stopping", |s| s.items[0].held = false).await;
}

#[tokio::test]
async fn held_item_is_not_started() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("held");
    serve(&server, "/1.bin", 200, body(1, 1000), Duration::ZERO).await;
    add(&state, format!("{}/1.bin", server.uri()), &dir, None);
    hold(&state, 1);
    let (summary, _) = run_simple(&state, 1).await;
    assert_eq!(summary, QueueSummary::default());
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn dropped_cancel_sender_is_harmless() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("dropped-cancel");
    for n in 1..=2u8 {
        serve(&server, &format!("/{n}.bin"), 200, body(n, 1000), DELAY).await;
        add(&state, format!("{}/{n}.bin", server.uri()), &dir, None);
    }
    let (cancel_tx, cancel_rx) = watch::channel(false);
    drop(cancel_tx);
    let (summary, _) = run(&state, 1, RateLimiter::unlimited(), cancel_rx).await;
    assert_eq!(summary.completed, 2);
}

#[tokio::test]
async fn cancelled_run_starts_nothing() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("pre-cancelled");
    serve(&server, "/1.bin", 200, body(1, 1000), Duration::ZERO).await;
    add(&state, format!("{}/1.bin", server.uri()), &dir, None);
    let (_cancel_tx, cancel) = watch::channel(true);
    let (summary, _) = run(&state, 1, RateLimiter::unlimited(), cancel).await;
    assert!(summary.paused);
    assert_eq!(status_of(&state, 1), DownloadStatus::Queued);
    assert!(server.received_requests().await.unwrap().is_empty());
}

/// Runs the queue like the daemon does while `user` acts, then cancels it.
async fn run_daemon(state: &Path, user: impl Future<Output = ()>) -> Vec<QueueEvent> {
    let (cancel_tx, cancel) = watch::channel(false);
    let options = RunOptions {
        parallel: 1,
        limiter: RateLimiter::unlimited(),
        keep_running: Some(Duration::from_millis(100)),
    };
    let user = async {
        user.await;
        cancel_tx.send(true).unwrap();
    };
    let ((summary, events), ()) = tokio::join!(run_with(state, options, cancel), user);
    assert!(summary.paused, "only cancelling ends it");
    events
}

#[tokio::test]
async fn keep_running_downloads_item_added_to_empty_queue() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("keep-add");
    serve(&server, "/1.bin", 200, body(1, 1000), Duration::ZERO).await;
    run_daemon(&state, async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        add(&state, format!("{}/1.bin", server.uri()), &dir, None);
        wait_for(&state, 1, DownloadStatus::Completed).await;
    })
    .await;
    assert_eq!(std::fs::read(dir.join("1.bin")).unwrap(), body(1, 1000));
}

#[tokio::test]
async fn keep_running_idle_cancel_returns_quickly() {
    let (_dir, state) = temp_dir("keep-idle");
    let start = Instant::now();
    run_daemon(&state, tokio::time::sleep(Duration::from_millis(200))).await;
    assert!(start.elapsed() < Duration::from_secs(1));
}

/// Answers 503 until `up` is true, then serves the file.
async fn serve_when_up(server: &MockServer, at: &str, up: Arc<AtomicBool>) {
    Mock::given(path(at))
        .respond_with(move |_: &Request| {
            if up.load(Ordering::Relaxed) {
                ResponseTemplate::new(200).set_body_bytes(body(1, 1000))
            } else {
                ResponseTemplate::new(503)
            }
        })
        .mount(server)
        .await;
}

#[tokio::test]
async fn keep_running_retries_temporary_failure() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("keep-retry");
    let up = Arc::new(AtomicBool::new(false));
    serve_when_up(&server, "/1.bin", up.clone()).await;
    add(&state, format!("{}/1.bin", server.uri()), &dir, None);
    run_daemon(&state, async {
        wait_for(&state, 1, DownloadStatus::Failed).await;
        up.store(true, Ordering::Relaxed);
        wait_for(&state, 1, DownloadStatus::Completed).await;
    })
    .await;
}

fn finished_count(events: &[QueueEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, QueueEvent::Finished { .. }))
        .count()
}

#[tokio::test]
async fn keep_running_does_not_retry_404() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("keep-404");
    serve(&server, "/1.bin", 404, Vec::new(), Duration::ZERO).await;
    add(&state, format!("{}/1.bin", server.uri()), &dir, None);
    let events = run_daemon(&state, tokio::time::sleep(Duration::from_millis(2500))).await;
    assert_eq!(finished_count(&events), 1);
}

#[tokio::test]
async fn without_keep_running_no_retry() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("no-retry");
    serve_when_up(&server, "/1.bin", Arc::default()).await;
    add(&state, format!("{}/1.bin", server.uri()), &dir, None);
    let (summary, events) = run_simple(&state, 1).await;
    assert_eq!((summary.failed, finished_count(&events)), (1, 1));
}

fn set_status(state: &Path, id: u32, status: DownloadStatus) {
    AppState::modify(state, |s| {
        let index = s.index_of(id).unwrap();
        s.items[index].status = status;
        Ok(())
    })
    .unwrap();
}

#[tokio::test]
async fn items_left_downloading_by_a_crash_are_reset() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("crash-leftovers");
    let slow = Duration::from_secs(10);
    serve(&server, "/1.bin", 200, body(1, 1000), slow).await;
    for n in 1..=3 {
        add(&state, format!("{}/{n}.bin", server.uri()), &dir, None);
        set_status(&state, n, DownloadStatus::Downloading);
    }
    hold(&state, 2);
    // Item 1 takes the only slot; nobody works on the other two.
    run_daemon(&state, async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(status_of(&state, 1), DownloadStatus::Downloading);
        assert_eq!(status_of(&state, 2), DownloadStatus::Paused);
        assert_eq!(status_of(&state, 3), DownloadStatus::Paused);
    })
    .await;
}

#[tokio::test]
async fn keep_running_survives_a_state_file_it_cannot_write() {
    use std::os::unix::fs::PermissionsExt;
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("unwritable");
    let out = dir.join("out");
    for n in 1..=2u8 {
        serve(&server, &format!("/{n}.bin"), 200, body(n, 1000), DELAY).await;
        add(&state, format!("{}/{n}.bin", server.uri()), &out, None);
    }
    let writable = |yes: bool| {
        let mode = if yes { 0o755 } else { 0o555 };
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    std::fs::create_dir(&out).unwrap();
    run_daemon(&state, async {
        wait_for(&state, 1, DownloadStatus::Downloading).await;
        writable(false); // like a full disk: nothing can be saved
        tokio::time::sleep(Duration::from_millis(2000)).await;
        writable(true);
        // How item 1 ended is saved after all, and the queue goes on.
        wait_for(&state, 1, DownloadStatus::Failed).await;
        wait_for(&state, 2, DownloadStatus::Completed).await;
        AppState::modify(&state, |s| s.release(1)).unwrap();
        wait_for(&state, 1, DownloadStatus::Completed).await;
    })
    .await;
}

/// The clock is simulated: waiting takes no real time.
#[tokio::test(start_paused = true)]
async fn keep_running_gives_up_on_a_broken_state_file() {
    let (_dir, state) = temp_dir("broken-state");
    let config = Config::default();
    let client = build_client(&config).unwrap();
    let options = RunOptions {
        parallel: 1,
        limiter: RateLimiter::unlimited(),
        keep_running: Some(Duration::from_secs(60)),
    };
    let (events, _rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel) = watch::channel(false);
    let breaking = async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        std::fs::write(&state, "{ not json").unwrap();
    };
    let start = tokio::time::Instant::now();
    let run = run_queue(client, state.clone(), config, options, events, cancel);
    let (result, ()) = tokio::join!(run, breaking);
    assert!(result.unwrap_err().to_string().contains("state file"));
    let waited = start.elapsed();
    assert!(waited > Duration::from_secs(20), "{waited:?}");
    assert!(waited < Duration::from_secs(60), "{waited:?}");
}

#[tokio::test]
async fn failure_fixed_by_resume_is_not_counted() {
    let server = MockServer::start().await;
    let (dir, state) = temp_dir("fixed-failure");
    let up = Arc::new(AtomicBool::new(false));
    serve_when_up(&server, "/1.bin", up.clone()).await;
    let slow = Duration::from_millis(1500);
    serve(&server, "/2.bin", 200, body(2, 1000), slow).await;
    for n in 1..=2 {
        add(&state, format!("{}/{n}.bin", server.uri()), &dir, None);
    }
    let user = async {
        wait_for(&state, 1, DownloadStatus::Failed).await;
        up.store(true, Ordering::Relaxed);
        AppState::modify(&state, |s| s.release(1)).unwrap();
    };
    let ((summary, _), ()) = tokio::join!(run_simple(&state, 2), user);
    assert_eq!((summary.completed, summary.failed), (2, 0));
}
