//! `dlm tui`: a full-screen view of the queue.

pub mod app;
pub mod speed;
pub mod view;

use std::fs::File;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::Result;
use dlm_core::config::Config;
use dlm_core::error::Error;
use dlm_core::follow::changes;
use dlm_core::limit::RateLimiter;
use dlm_core::lock::{LockKind, lock_holder, take_lock};
use dlm_core::probe::{build_client, validate_url};
use dlm_core::progress::{ProgressEvent, QueueEvent};
use dlm_core::runner::{QueueSummary, RunOptions, run_queue};
use dlm_core::state::{AppState, DownloadStatus, ItemOptions, try_lock};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyEvent, KeyEventKind};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::commands::pause::pause;
use crate::commands::resume::resume;
use app::{Action, App};

/// How often the screen is redrawn and the state file reread.
const TICK: Duration = Duration::from_millis(250);

/// How often to check whether the daemon runs. Each check takes the lock for
/// an instant, so not on every tick.
const DAEMON_CHECK: Duration = Duration::from_secs(1);

/// Opens the TUI and runs it until the user quits. The terminal is put back
/// to normal on every way out: `ratatui::init` also installs a panic hook
/// that restores it before a panic message is printed.
pub async fn run(limit: Option<u64>, parallel: Option<u8>) -> Result<ExitCode> {
    let config = Config::load()?;
    let state_path = crate::commands::state_file()?;
    let lock_path = crate::commands::start_lock_path(&state_path);
    if lock_holder(&lock_path)? == Some(LockKind::Daemon) {
        crate::commands::reject_overrides(limit, parallel)?;
    }
    let mut session = Session::new(state_path, lock_path, config, limit, parallel)?;
    let mut terminal = ratatui::init();
    let result = event_loop(&mut terminal, &mut session).await;
    ratatui::restore();
    result.map(|()| ExitCode::SUCCESS)
}

async fn event_loop(terminal: &mut DefaultTerminal, session: &mut Session) -> Result<()> {
    let mut keys = read_keys();
    let mut tick = tokio::time::interval(TICK);
    loop {
        terminal.draw(|frame| view::draw(frame, &session.app))?;
        tokio::select! {
            key = keys.recv() => {
                // `None`: the terminal stopped sending input.
                let action = key.map_or(Action::Quit, |k| session.app.handle_key(k));
                if session.perform(action).await? {
                    return Ok(());
                }
            }
            event = next_event(&mut session.runner) => match event {
                Some(event) => session.app.apply(event, Instant::now()),
                None => session.finish_run().await?,
            },
            _ = tick.tick() => session.reload(),
        }
    }
}

/// The running queue's next event; `None` once the run has ended. Waits
/// forever when nothing runs, so `select!` simply never picks it.
async fn next_event(runner: &mut Option<Runner>) -> Option<QueueEvent> {
    match runner {
        Some(runner) => runner.events.recv().await,
        None => std::future::pending().await,
    }
}

/// A queue run in progress.
struct Runner {
    handle: JoinHandle<dlm_core::error::Result<QueueSummary>>,
    events: mpsc::UnboundedReceiver<QueueEvent>,
    /// Sending `true` pauses every running item.
    pause: watch::Sender<bool>,
    /// The same lock `dlm start` holds; released when the run ends.
    _lock: File,
}

/// The app plus everything needed to act on it. The terminal loop and the
/// tests both drive it through `perform`.
pub struct Session {
    pub app: App,
    state_path: PathBuf,
    lock_path: PathBuf,
    config: Config,
    parallel: u8,
    runner: Option<Runner>,
    /// The previous reading of the state file.
    last: Option<AppState>,
    last_daemon_check: Option<Instant>,
}

impl Session {
    /// `limit` and `parallel` override the config, as in `dlm start`.
    pub fn new(
        state_path: PathBuf,
        lock_path: PathBuf,
        config: Config,
        limit: Option<u64>,
        parallel: Option<u8>,
    ) -> Result<Session> {
        let mut session = Session {
            app: App {
                limit: limit.or(config.speed_limit_bytes()),
                ..App::default()
            },
            parallel: parallel.unwrap_or(config.parallel_downloads),
            state_path,
            lock_path,
            config,
            runner: None,
            last: None,
            last_daemon_check: None,
        };
        session.reload();
        Ok(session)
    }

    /// Carries out `action`. Returns `true` when the TUI should close.
    pub async fn perform(&mut self, action: Action) -> Result<bool> {
        match action {
            Action::None => {}
            Action::Start => self.start().await?,
            Action::Pause => self.pause(),
            Action::Quit if self.runner.is_none() => return Ok(true),
            Action::Quit | Action::QuitAfterPause => {
                self.pause();
                self.wait_until_idle().await?;
                return Ok(true);
            }
            Action::Add(url) => self.add(&url),
            Action::Remove(id) => self.remove(id),
            Action::Clear => self.clear(),
            Action::Hold(id) => self.report(pause(&self.state_path, Some(id))),
            Action::Release(id) => self.report(resume(&self.state_path, Some(id))),
            Action::HoldAll => self.report(pause(&self.state_path, None)),
            Action::ReleaseAll => self.report(resume(&self.state_path, None)),
        }
        Ok(false)
    }

    async fn start(&mut self) -> Result<()> {
        if self.runner.is_some() {
            return Ok(());
        }
        let Some(lock) = take_lock(&self.lock_path, LockKind::Tui).await? else {
            let text = match lock_holder(&self.lock_path)? {
                Some(LockKind::Daemon) => "the daemon is running the queue",
                Some(LockKind::Tui) => "another dlm tui is running",
                Some(LockKind::Start) | None => "another dlm start is running",
            };
            self.app.status_line = Some(text.into());
            return Ok(());
        };
        let (events_tx, events) = mpsc::unbounded_channel();
        let (pause, pause_rx) = watch::channel(false);
        let options = RunOptions {
            parallel: self.parallel,
            limiter: RateLimiter::new(self.app.limit),
            keep_running: None,
        };
        let handle = tokio::spawn(run_queue(
            build_client(&self.config)?,
            self.state_path.clone(),
            self.config.clone(),
            options,
            events_tx,
            pause_rx,
        ));
        self.runner = Some(Runner {
            handle,
            events,
            pause,
            _lock: lock,
        });
        self.app.running = true;
        self.app.daemon = false;
        self.app.status_line = None;
        Ok(())
    }

    /// Queues `url` into the configured download folder. A bad URL is
    /// reported in the status line and nothing is saved.
    fn add(&mut self, url: &str) {
        if let Err(e) = validate_url(url) {
            self.app.status_line = Some(e.to_string());
            return;
        }
        let output = crate::commands::add::resolve_output(None, &self.config.download_dir);
        let added = AppState::modify(&self.state_path, |state| {
            state.add_item(url, output, ItemOptions::default())
        });
        self.report(added.map(|id| format!("Added #{id}")));
    }

    /// Takes item `id` out of the queue; its files stay on disk. Refused
    /// while it downloads, here or in a `dlm start` elsewhere.
    fn remove(&mut self, id: u32) {
        let lock_path = &self.lock_path;
        let removed = AppState::modify(&self.state_path, |state| {
            let index = state.index_of(id).ok_or(Error::NotFound(id))?;
            // A `Downloading` item with nobody holding the lock was left by a crash.
            if state.items[index].status == DownloadStatus::Downloading
                && try_lock(lock_path)?.is_none()
            {
                return Err(Error::Busy(format!("#{id} is downloading; pause first")));
            }
            state.remove(id)
        });
        self.report(removed.map(|item| format!("Removed #{id}  {}", item.display_name())));
    }

    fn clear(&mut self) {
        let cleared = AppState::modify(&self.state_path, |state| Ok(state.clear_completed()));
        self.report(cleared.map(|n| format!("Removed {n} completed")));
    }

    /// Shows how a change went, and the queue as it is now.
    fn report(&mut self, result: dlm_core::error::Result<String>) {
        self.app.status_line = Some(result.unwrap_or_else(|e| e.to_string()));
        self.reload();
    }

    fn pause(&mut self) {
        if let Some(runner) = &self.runner {
            let _ = runner.pause.send(true);
            self.app.status_line = Some("Pausing…".into());
        }
    }

    /// Takes in the running queue's remaining events until it ends, then
    /// finishes the run. Returns at once when nothing runs.
    pub async fn wait_until_idle(&mut self) -> Result<()> {
        while let Some(event) = next_event_if_running(&mut self.runner).await {
            self.app.apply(event, Instant::now());
        }
        self.finish_run().await
    }

    /// The run's events have ended: collect its summary, release the lock,
    /// and show the saved state.
    async fn finish_run(&mut self) -> Result<()> {
        let Some(runner) = self.runner.take() else {
            return Ok(());
        };
        let summary = runner.handle.await?;
        self.app.running = false;
        self.app.speeds.clear();
        self.app.status_line = Some(match summary {
            Ok(s) => summary_text(&s),
            Err(e) => format!("error: {e}"),
        });
        self.reload();
        Ok(())
    }

    /// Rereads the state file, so changes from other dlm commands show up.
    fn reload(&mut self) {
        let now = Instant::now();
        if let Err(e) = self.check_daemon(now) {
            self.app.status_line = Some(e.to_string());
        }
        let state = match AppState::load(&self.state_path) {
            Ok(state) => state,
            Err(e) => {
                self.app.status_line = Some(e.to_string());
                return;
            }
        };
        self.app.reload(&state);
        if self.app.daemon {
            self.app.follow(now);
            // The rows already show the rest.
            let events = self.last.iter().flat_map(|last| changes(last, &state));
            for event in events {
                if let QueueEvent::Item {
                    event: ProgressEvent::Notice(_),
                    ..
                } = event
                {
                    self.app.apply(event, now);
                }
            }
        }
        self.last = Some(state);
    }

    /// Finds out, at most once per [`DAEMON_CHECK`], whether the daemon runs
    /// the queue. It can't while this TUI does.
    fn check_daemon(&mut self, now: Instant) -> dlm_core::error::Result<()> {
        let recent = |at: Instant| now.duration_since(at) < DAEMON_CHECK;
        if self.runner.is_some() || self.last_daemon_check.is_some_and(recent) {
            return Ok(());
        }
        self.last_daemon_check = Some(now);
        let daemon = lock_holder(&self.lock_path)? == Some(LockKind::Daemon);
        if self.app.daemon && !daemon {
            self.app.speeds.clear();
        }
        self.app.daemon = daemon;
        Ok(())
    }
}

/// Like `next_event`, but `None` instead of waiting when nothing runs.
async fn next_event_if_running(runner: &mut Option<Runner>) -> Option<QueueEvent> {
    runner.as_mut()?.events.recv().await
}

/// `2 done, 1 failed`, plus `paused` when the run was paused.
fn summary_text(summary: &QueueSummary) -> String {
    let mut text = format!("{} done", summary.completed);
    if summary.failed > 0 {
        text.push_str(&format!(", {} failed", summary.failed));
    }
    if summary.paused {
        text.push_str(", paused");
    }
    text
}

/// Reads key presses on a plain thread, because `event::read` blocks, and
/// hands them to the async loop through a channel.
fn read_keys() -> mpsc::Receiver<KeyEvent> {
    let (tx, rx) = mpsc::channel(32);
    std::thread::spawn(move || {
        while let Ok(event) = event::read() {
            // Some terminals also report key releases; act on presses only.
            if let Event::Key(key) = event
                && key.kind == KeyEventKind::Press
                && tx.blocking_send(key).is_err()
            {
                break; // the TUI has closed
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use dlm_core::state::{AppState, DownloadStatus, ItemOptions, try_lock};
    use std::path::{Path, PathBuf};
    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// A temp folder with a state file holding two items on a server that
    /// answers only after 10 s, so they are still running when paused.
    async fn slow_queue(name: &str) -> (MockServer, PathBuf, PathBuf) {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_bytes(vec![7u8; 1000])
                    .set_delay(Duration::from_secs(10)),
            )
            .mount(&server)
            .await;
        let dir = std::env::temp_dir().join(format!("dlm-tui-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("state.json");
        for n in 1..=2 {
            AppState::modify(&state, |s| {
                s.add_item(
                    &format!("{}/{n}.bin", server.uri()),
                    dir.clone(),
                    ItemOptions::default(),
                )
            })
            .unwrap();
        }
        (server, dir, state)
    }

    fn session(dir: &Path, state: &Path) -> Session {
        let config = Config {
            retries: 0,
            ..Config::default()
        };
        Session::new(
            state.to_path_buf(),
            dir.join("dlm.lock"),
            config,
            None,
            Some(2),
        )
        .unwrap()
    }

    fn statuses(state: &Path) -> Vec<DownloadStatus> {
        AppState::load(state)
            .unwrap()
            .items
            .iter()
            .map(|i| i.status)
            .collect()
    }

    #[tokio::test]
    async fn start_then_pause_saves_progress() {
        let (_server, dir, state) = slow_queue("pause").await;
        let mut session = session(&dir, &state);
        assert!(!session.perform(Action::Start).await.unwrap());
        assert!(session.app.running);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!session.perform(Action::Pause).await.unwrap());
        tokio::time::timeout(Duration::from_secs(5), session.wait_until_idle())
            .await
            .expect("pause should stop the queue quickly")
            .unwrap();
        assert!(!session.app.running);
        assert_eq!(statuses(&state), vec![DownloadStatus::Paused; 2]);
        assert!(
            session
                .app
                .rows
                .iter()
                .all(|r| r.status == DownloadStatus::Paused)
        );
    }

    #[tokio::test]
    async fn quit_while_running_pauses_then_exits() {
        let (_server, dir, state) = slow_queue("quit").await;
        let mut session = session(&dir, &state);
        session.perform(Action::Start).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let exit = tokio::time::timeout(
            Duration::from_secs(5),
            session.perform(Action::QuitAfterPause),
        )
        .await
        .expect("quit should not hang")
        .unwrap();
        assert!(exit);
        // Returns only after both items are saved as paused.
        assert_eq!(statuses(&state), vec![DownloadStatus::Paused; 2]);
    }

    #[tokio::test]
    async fn start_refused_while_another_start_runs() {
        let (_server, dir, state) = slow_queue("locked").await;
        let _other = try_lock(&dir.join("dlm.lock")).unwrap().unwrap();
        let mut session = session(&dir, &state);
        session.perform(Action::Start).await.unwrap();
        assert!(!session.app.running);
        let status = session.app.status_line.clone().unwrap_or_default();
        assert!(status.contains("another dlm start is running"), "{status}");
        assert_eq!(statuses(&state), vec![DownloadStatus::Queued; 2]);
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
    async fn add_invalid_url_shows_message_and_saves_nothing() {
        let (_server, dir, state) = slow_queue("add-bad").await;
        let mut session = session(&dir, &state);
        session
            .perform(Action::Add("ftp://x.test/a".into()))
            .await
            .unwrap();
        let status = session.app.status_line.clone().unwrap_or_default();
        assert!(status.contains("invalid URL"), "{status}");
        assert_eq!(AppState::load(&state).unwrap().items.len(), 2);
    }

    #[tokio::test]
    async fn add_valid_url_appears_in_rows() {
        let (_server, dir, state) = slow_queue("add-ok").await;
        let mut session = session(&dir, &state);
        session
            .perform(Action::Add("https://x.test/new.iso".into()))
            .await
            .unwrap();
        let saved = AppState::load(&state).unwrap();
        assert_eq!(saved.items.len(), 3);
        assert_eq!(saved.items[2].output_dir, Config::default().download_dir);
        assert_eq!(session.app.rows.len(), 3);
        assert_eq!(session.app.rows[2].name, "new.iso");
        assert!(
            session
                .app
                .status_line
                .as_deref()
                .unwrap_or("")
                .contains("Added #3")
        );
    }

    #[tokio::test]
    async fn remove_refused_while_downloading() {
        let (_server, dir, state) = slow_queue("remove-busy").await;
        set_status(&state, 2, DownloadStatus::Downloading);
        // Another `dlm start` is downloading it.
        let _other = try_lock(&dir.join("dlm.lock")).unwrap().unwrap();
        let mut session = session(&dir, &state);
        session.perform(Action::Remove(2)).await.unwrap();
        let status = session.app.status_line.clone().unwrap_or_default();
        assert!(
            status.contains("#2 is downloading; pause first"),
            "{status}"
        );
        assert_eq!(AppState::load(&state).unwrap().items.len(), 2);

        // Idle items go, and their files are never touched.
        session.perform(Action::Remove(1)).await.unwrap();
        let saved = AppState::load(&state).unwrap();
        assert_eq!(
            saved.items.iter().map(|i| i.id).collect::<Vec<_>>(),
            vec![2]
        );
        assert_eq!(session.app.rows.len(), 1);
    }

    #[tokio::test]
    async fn clear_removes_completed_only() {
        let (_server, dir, state) = slow_queue("clear").await;
        set_status(&state, 1, DownloadStatus::Completed);
        let mut session = session(&dir, &state);
        session.perform(Action::Clear).await.unwrap();
        let saved = AppState::load(&state).unwrap();
        assert_eq!(
            saved.items.iter().map(|i| i.id).collect::<Vec<_>>(),
            vec![2]
        );
        assert_eq!(
            session.app.status_line.as_deref(),
            Some("Removed 1 completed")
        );
        assert_eq!(session.app.rows.len(), 1);
    }

    #[tokio::test]
    async fn quit_when_idle_exits_at_once() {
        let (_server, dir, state) = slow_queue("idle").await;
        let mut session = session(&dir, &state);
        assert!(session.perform(Action::Quit).await.unwrap());
    }

    #[tokio::test]
    async fn daemon_detected_from_lock() {
        let (_server, dir, state) = slow_queue("daemon").await;
        let lock = take_lock(&dir.join("dlm.lock"), LockKind::Daemon)
            .await
            .unwrap();
        let mut session = session(&dir, &state);
        assert!(session.app.daemon);
        // It stops: noticed within about a second.
        drop(lock);
        tokio::time::sleep(Duration::from_millis(1100)).await;
        session.reload();
        assert!(!session.app.daemon);
    }

    #[tokio::test]
    async fn hold_and_release_change_the_file() {
        let (_server, dir, state) = slow_queue("hold").await;
        let mut session = session(&dir, &state);
        let held = || -> Vec<bool> {
            let items = AppState::load(&state).unwrap().items;
            items.iter().map(|i| i.held).collect()
        };
        session.perform(Action::Hold(1)).await.unwrap();
        assert_eq!(held(), [true, false]);
        assert!(session.app.rows[0].held);
        let status = session.app.status_line.clone().unwrap_or_default();
        assert_eq!(status, "Paused #1  1.bin");
        session.perform(Action::HoldAll).await.unwrap();
        assert_eq!(held(), [true, true]);
        session.perform(Action::Release(1)).await.unwrap();
        assert_eq!(held(), [false, true]);
        session.perform(Action::ReleaseAll).await.unwrap();
        assert_eq!(held(), [false, false]);
        assert_eq!(statuses(&state), vec![DownloadStatus::Queued; 2]);
    }

    #[tokio::test]
    async fn quit_with_daemon_leaves_items_downloading() {
        let (_server, dir, state) = slow_queue("daemon-quit").await;
        let _daemon = take_lock(&dir.join("dlm.lock"), LockKind::Daemon)
            .await
            .unwrap();
        set_status(&state, 1, DownloadStatus::Downloading);
        let mut session = session(&dir, &state);
        let q = KeyEvent::from(event::KeyCode::Char('q'));
        let action = session.app.handle_key(q);
        assert!(session.perform(action).await.unwrap());
        assert_eq!(
            statuses(&state),
            [DownloadStatus::Downloading, DownloadStatus::Queued]
        );
    }

    #[tokio::test]
    async fn start_refused_message_names_the_holder() {
        for (kind, expected) in [
            (LockKind::Daemon, "the daemon is running the queue"),
            (LockKind::Tui, "another dlm tui is running"),
            (LockKind::Start, "another dlm start is running"),
        ] {
            let (_server, dir, state) = slow_queue("holder").await;
            let _other = take_lock(&dir.join("dlm.lock"), kind).await.unwrap();
            let mut session = session(&dir, &state);
            session.perform(Action::Start).await.unwrap();
            assert_eq!(session.app.status_line.as_deref(), Some(expected));
        }
    }

    #[tokio::test]
    async fn daemon_notice_is_shown_once() {
        let (_server, dir, state) = slow_queue("notice").await;
        let _daemon = take_lock(&dir.join("dlm.lock"), LockKind::Daemon)
            .await
            .unwrap();
        let mut session = session(&dir, &state);
        AppState::modify(&state, |s| {
            s.items[0].notice = Some("1.bin: starting over".into());
            Ok(())
        })
        .unwrap();
        session.reload();
        assert_eq!(
            session.app.status_line.take().as_deref(),
            Some("1.bin: starting over")
        );
        session.reload();
        assert_eq!(session.app.status_line, None);
    }
}
