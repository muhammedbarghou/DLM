//! Runs the real `dlm` program, each test with its own home folder.

use std::fs::File;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::Duration;

use dlm_core::state::{AppState, DownloadItem, DownloadStatus};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const SIZE: usize = 400 * 1024;

/// Slow enough to act while `/f.bin` is still downloading.
const SLOW: [&str; 2] = ["--limit", "50K"];

fn data() -> Vec<u8> {
    (0..SIZE).map(|i| (i % 251) as u8).collect()
}

/// Serves `data()` at `/f.bin`, and 404 everywhere else.
async fn file_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(path("/f.bin"))
        .respond_with(|request: &Request| {
            let Some(range) = request.headers.get("range") else {
                return ResponseTemplate::new(200)
                    .insert_header("accept-ranges", "bytes")
                    .set_body_bytes(data());
            };
            let range = range.to_str().unwrap().trim_start_matches("bytes=");
            let (from, to) = range.split_once('-').unwrap();
            let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
            ResponseTemplate::new(206)
                .insert_header(
                    "content-range",
                    format!("bytes {from}-{to}/{SIZE}").as_str(),
                )
                .set_body_bytes(&data()[from..=to])
        })
        .mount(&server)
        .await;
    server
}

/// Polls `check` until it gives a value; fails the test after 10 s.
async fn wait_until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    for _ in 0..500 {
        if let Some(value) = check() {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

/// An empty home folder for `dlm` to keep its state in.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!("dlm-daemon-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out")).unwrap();
        Home(dir)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dlm"));
        command
            .args(args)
            .env("XDG_DATA_HOME", self.0.join("data"))
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .stdin(Stdio::null());
        command
    }

    /// Runs `dlm <args>` to its end.
    fn dlm(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn add(&self, url: &str) {
        let out = self.out().display().to_string();
        let output = self.dlm(&["add", url, "--output", &out]);
        assert!(output.status.success(), "{output:?}");
    }

    fn out(&self) -> PathBuf {
        self.0.join("out")
    }

    /// Starts `dlm <args>` in the background, its output going to `log`.
    fn spawn(&self, args: &[&str], log: &str) -> Background {
        let log = self.0.join(log);
        let file = File::create(&log).unwrap();
        let child = self
            .command(args)
            .stdout(file.try_clone().unwrap())
            .stderr(file)
            .spawn()
            .unwrap();
        Background { child, log }
    }

    /// Starts `dlm daemon <args>` and waits until it runs.
    async fn daemon(&self, args: &[&str]) -> Background {
        let args = [&["daemon"], args].concat();
        let daemon = self.spawn(&args, "daemon.log");
        wait_until("the daemon to start", || {
            daemon.output().contains("daemon running").then_some(())
        })
        .await;
        daemon
    }

    fn item(&self) -> Option<DownloadItem> {
        let state = AppState::load(&self.0.join("data/dlm/state.json")).unwrap();
        state.items.first().cloned()
    }

    async fn wait_for(&self, status: DownloadStatus) {
        wait_until(&format!("{status:?}"), || {
            self.item().filter(|i| i.status == status)
        })
        .await;
    }

    /// Waits until some of item 1, but not all of it, is saved.
    async fn wait_until_partly_done(&self) {
        wait_until("some progress", || {
            self.item()
                .filter(|i| i.status == DownloadStatus::Downloading && i.downloaded() > 0)
        })
        .await;
    }

    fn assert_file_complete(&self) {
        assert!(std::fs::read(self.out().join("f.bin")).unwrap() == data());
    }
}

/// A running `dlm`, killed when the test ends.
struct Background {
    child: Child,
    log: PathBuf,
}

impl Background {
    fn output(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap()
    }

    fn signal(&self, name: &str) {
        let pid = self.child.id().to_string();
        let sent = Command::new("kill").args([name, &pid]).status().unwrap();
        assert!(sent.success());
    }

    async fn wait(&mut self) -> ExitStatus {
        wait_until("dlm to exit", || self.child.try_wait().unwrap()).await
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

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
