//! Runs the real `dlm` program, each test with its own home folder.

// Each test file uses only some of these.
#![allow(dead_code)]

use std::fs::File;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::Duration;

use dlm_core::state::{AppState, DownloadItem, DownloadStatus};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

pub const SIZE: usize = 400 * 1024;

/// Slow enough to act while `/f.bin` is still downloading.
pub const SLOW: [&str; 2] = ["--limit", "50K"];

pub fn data() -> Vec<u8> {
    (0..SIZE).map(|i| (i % 251) as u8).collect()
}

/// Serves `data()` at `/f.bin`, and 404 everywhere else.
pub async fn file_server() -> MockServer {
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
pub async fn wait_until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    for _ in 0..500 {
        if let Some(value) = check() {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

/// An empty home folder for `dlm` to keep its state in.
pub struct Home(pub PathBuf);

impl Home {
    pub fn new(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!("dlm-daemon-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out")).unwrap();
        Home(dir)
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dlm"));
        command
            .args(args)
            .env("XDG_DATA_HOME", self.0.join("data"))
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .stdin(Stdio::null());
        command
    }

    /// Runs `dlm <args>` to its end.
    pub fn dlm(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    pub fn add(&self, url: &str) {
        let out = self.out().display().to_string();
        let output = self.dlm(&["add", url, "--output", &out]);
        assert!(output.status.success(), "{output:?}");
    }

    pub fn out(&self) -> PathBuf {
        self.0.join("out")
    }

    /// Starts `dlm <args>` in the background, its output going to `log`.
    pub fn spawn(&self, args: &[&str], log: &str) -> Background {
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
    pub async fn daemon(&self, args: &[&str]) -> Background {
        let args = [&["daemon"], args].concat();
        let daemon = self.spawn(&args, "daemon.log");
        wait_until("the daemon to start", || {
            daemon.output().contains("daemon running").then_some(())
        })
        .await;
        daemon
    }

    pub fn state_file(&self) -> PathBuf {
        self.0.join("data/dlm/state.json")
    }

    pub fn state(&self) -> AppState {
        AppState::load(&self.state_file()).unwrap()
    }

    pub fn item(&self) -> Option<DownloadItem> {
        self.state().items.first().cloned()
    }

    pub async fn wait_for(&self, status: DownloadStatus) {
        wait_until(&format!("{status:?}"), || {
            self.item().filter(|i| i.status == status)
        })
        .await;
    }

    /// Waits until some of item 1, but not all of it, is saved.
    pub async fn wait_until_partly_done(&self) {
        wait_until("some progress", || {
            self.item()
                .filter(|i| i.status == DownloadStatus::Downloading && i.downloaded() > 0)
        })
        .await;
    }

    pub fn assert_file_complete(&self) {
        assert!(std::fs::read(self.out().join("f.bin")).unwrap() == data());
    }
}

/// A running `dlm`, killed when the test ends.
pub struct Background {
    child: Child,
    log: PathBuf,
}

impl Background {
    pub fn output(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap()
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn signal(&self, name: &str) {
        let pid = self.child.id().to_string();
        let sent = Command::new("kill").args([name, &pid]).status().unwrap();
        assert!(sent.success());
    }

    pub async fn wait(&mut self) -> ExitStatus {
        wait_until("dlm to exit", || self.child.try_wait().unwrap()).await
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
