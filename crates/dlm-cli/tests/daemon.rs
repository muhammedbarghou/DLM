//! `dlm daemon`, and `dlm start` as a view of it.

mod common;

use std::time::Duration;

use common::{Home, SLOW, data, file_server, wait_until};
use dlm_core::lock::{DaemonInfo, daemon_info};
use dlm_core::state::DownloadStatus;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test(flavor = "multi_thread")]
async fn add_downloads_right_away() {
    let (server, home) = (file_server().await, Home::new("add"));
    let _daemon = home.daemon(&[]).await;
    home.add(&format!("{}/f.bin", server.uri()));
    home.wait_for(DownloadStatus::Completed).await;
    home.assert_file_complete();
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_saves_and_exits_zero() {
    let (server, home) = (file_server().await, Home::new("sigterm"));
    home.add(&format!("{}/f.bin", server.uri()));
    let mut daemon = home.daemon(&SLOW).await;
    home.wait_until_partly_done().await;
    daemon.signal("-TERM");
    assert_eq!(daemon.wait().await.code(), Some(0));
    let item = home.item().unwrap();
    assert_eq!(item.status, DownloadStatus::Paused);
    assert!(!item.held, "only interrupted: it must resume by itself");
    assert!(item.downloaded() > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn sigint_exits_130() {
    let home = Home::new("sigint");
    let mut daemon = home.daemon(&[]).await;
    daemon.signal("-INT");
    assert_eq!(daemon.wait().await.code(), Some(130));
}

#[tokio::test(flavor = "multi_thread")]
async fn killed_daemon_recovers() {
    let (server, home) = (file_server().await, Home::new("killed"));
    home.add(&format!("{}/f.bin", server.uri()));
    let mut daemon = home.daemon(&SLOW).await;
    home.wait_until_partly_done().await;
    daemon.signal("-KILL");
    daemon.wait().await;
    assert_eq!(home.item().unwrap().status, DownloadStatus::Downloading);

    let _daemon = home.daemon(&[]).await;
    home.wait_for(DownloadStatus::Completed).await;
    home.assert_file_complete();
}

#[tokio::test(flavor = "multi_thread")]
async fn paused_item_stays_paused_after_restart() {
    let (server, home) = (file_server().await, Home::new("paused"));
    home.add(&format!("{}/f.bin", server.uri()));
    let mut daemon = home.daemon(&SLOW).await;
    home.wait_until_partly_done().await;
    assert!(home.dlm(&["pause", "1"]).status.success());
    home.wait_for(DownloadStatus::Paused).await;
    daemon.signal("-TERM");
    daemon.wait().await;

    let _daemon = home.daemon(&[]).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(home.item().unwrap().status, DownloadStatus::Paused);
    assert!(home.dlm(&["resume", "1"]).status.success());
    home.wait_for(DownloadStatus::Completed).await;
    home.assert_file_complete();
}

#[tokio::test(flavor = "multi_thread")]
async fn second_daemon_is_refused() {
    let home = Home::new("second");
    let _daemon = home.daemon(&[]).await;
    let output = home.dlm(&["daemon"]);
    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("daemon is already running"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn output_has_no_url() {
    let (server, home) = (file_server().await, Home::new("no-url"));
    home.add(&format!("{}/private.bin?token=secret", server.uri()));
    let daemon = home.daemon(&[]).await;
    wait_until("the failure", || {
        daemon.output().contains("#1 failed").then_some(())
    })
    .await;
    let output = daemon.output();
    assert!(!output.contains("secret"), "{output}");
    assert!(!output.contains("private"), "{output}");
}

// `dlm start` while the daemon runs: a view of its downloads.

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn start_shows_daemon_downloads() {
    let (server, home) = (file_server().await, Home::new("view"));
    let _daemon = home.daemon(&["--limit", "200K"]).await;
    home.add(&format!("{}/f.bin", server.uri()));
    let mut view = home.spawn(&["start"], "view.log");
    assert_eq!(view.wait().await.code(), Some(0), "{}", view.output());
    // It ended because the download did, not before.
    assert_eq!(home.item().unwrap().status, DownloadStatus::Completed);
    home.assert_file_complete();

    let again = home.dlm(&["start"]);
    assert_eq!(again.status.code(), Some(0));
    assert_eq!(text(&again.stdout), "Nothing to download\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn start_retries_failed_items() {
    let (server, home) = (MockServer::start().await, Home::new("view-retry"));
    let _daemon = home.daemon(&[]).await;
    home.add(&format!("{}/f.bin", server.uri())); // 404 for now
    home.wait_for(DownloadStatus::Failed).await;
    Mock::given(path("/f.bin"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(data()))
        .mount(&server)
        .await;
    let mut view = home.spawn(&["start"], "view.log");
    assert_eq!(view.wait().await.code(), Some(0), "{}", view.output());
    home.assert_file_complete();
}

#[tokio::test(flavor = "multi_thread")]
async fn start_exits_1_when_an_item_fails() {
    let (server, home) = (file_server().await, Home::new("view-fail"));
    let _daemon = home.daemon(&[]).await;
    home.add(&format!("{}/missing", server.uri()));
    let mut view = home.spawn(&["start"], "view.log");
    assert_eq!(view.wait().await.code(), Some(1));
    let output = view.output();
    assert!(output.contains("#1 failed: "), "{output}");
    assert!(output.contains("404"), "{output}");
    assert!(output.contains("1 of 1 downloads failed"), "{output}");
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_the_view_keeps_downloading() {
    let (server, home) = (file_server().await, Home::new("view-close"));
    let _daemon = home.daemon(&["--limit", "100K"]).await;
    home.add(&format!("{}/f.bin", server.uri()));
    home.wait_until_partly_done().await;
    let mut view = home.spawn(&["start"], "view.log");
    tokio::time::sleep(Duration::from_millis(700)).await;
    view.signal("-INT");
    assert_eq!(view.wait().await.code(), Some(130));
    assert!(view.output().contains("Downloads continue"));
    assert_eq!(home.item().unwrap().status, DownloadStatus::Downloading);
    home.wait_for(DownloadStatus::Completed).await;
    home.assert_file_complete();
}

#[tokio::test(flavor = "multi_thread")]
async fn view_ends_when_daemon_stops() {
    let (server, home) = (file_server().await, Home::new("view-stop"));
    home.add(&format!("{}/f.bin", server.uri()));
    let daemon = home.daemon(&SLOW).await;
    home.wait_until_partly_done().await;
    let mut view = home.spawn(&["start"], "view.log");
    tokio::time::sleep(Duration::from_millis(700)).await;
    daemon.signal("-TERM");
    assert_eq!(view.wait().await.code(), Some(1));
    let output = view.output();
    assert!(output.contains("The daemon stopped"), "{output}");
}

#[tokio::test(flavor = "multi_thread")]
async fn start_rejects_limit_with_daemon() {
    let home = Home::new("view-limit");
    let _daemon = home.daemon(&[]).await;
    for args in [["start", "--limit", "1M"], ["start", "--parallel", "2"]] {
        let output = home.dlm(&args);
        assert_eq!(output.status.code(), Some(1));
        let error = text(&output.stderr);
        assert!(error.contains("the daemon is running"), "{error}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn start_with_only_paused_items() {
    let home = Home::new("view-paused");
    home.add("https://x.test/a.iso");
    assert!(home.dlm(&["pause"]).status.success());
    let _daemon = home.daemon(&[]).await;
    let output = home.dlm(&["start"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(text(&output.stdout).contains("dlm resume"), "{output:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn daemon_follows_the_config_file() {
    let (server, home) = (file_server().await, Home::new("live"));
    let config = home.0.join("config/dlm/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "speed_limit = \"50K\"\n").unwrap();
    let daemon = home.daemon(&[]).await;
    home.add(&format!("{}/f.bin", server.uri()));
    home.wait_until_partly_done().await;

    std::fs::write(&config, "").unwrap();
    let start = std::time::Instant::now();
    home.wait_for(DownloadStatus::Completed).await;
    // At the old limit, it would take about 6 s more.
    assert!(start.elapsed() < Duration::from_secs(4));
    home.assert_file_complete();
    let output = daemon.output();
    assert!(output.contains("settings changed"), "{output}");
    assert!(!output.contains("50K"), "{output}");
}

#[tokio::test(flavor = "multi_thread")]
async fn daemon_says_what_it_runs_with() {
    let home = Home::new("info");
    let mut daemon = home.daemon(&["--limit", "2M"]).await;
    let info = daemon_info(&home.state_file()).unwrap();
    let expected = DaemonInfo {
        version: env!("CARGO_PKG_VERSION").into(),
        limit: Some(2 * 1024 * 1024),
        parallel: None,
        pid: Some(daemon.id()),
    };
    assert_eq!(info, Some(expected));

    daemon.signal("-TERM");
    daemon.wait().await;
    let file = home.state_file().with_file_name("daemon.json");
    assert!(!file.exists());
}
