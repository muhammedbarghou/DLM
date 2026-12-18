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
use dlm_core::limit::RateLimiter;
use dlm_core::probe::build_client;
use dlm_core::progress::QueueEvent;
use dlm_core::runner::{QueueSummary, RunOptions, run_queue};
use dlm_core::state::{AppState, try_lock};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyEvent, KeyEventKind};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use app::{Action, App};

/// How often the screen is redrawn and the state file reread.
const TICK: Duration = Duration::from_millis(250);

/// Opens the TUI and runs it until the user quits. The terminal is put back
/// to normal on every way out: `ratatui::init` also installs a panic hook
/// that restores it before a panic message is printed.
pub async fn run(limit: Option<u64>, parallel: Option<u8>) -> Result<ExitCode> {
    let config = Config::load()?;
    let state_path = crate::commands::state_file()?;
    let lock_path = crate::commands::start_lock_path(&state_path);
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
        };
        session.reload();
        Ok(session)
    }

    /// Carries out `action`. Returns `true` when the TUI should close.
    pub async fn perform(&mut self, action: Action) -> Result<bool> {
        match action {
            Action::None => {}
            Action::Start => self.start()?,
            Action::Pause => self.pause(),
            Action::Quit if self.runner.is_none() => return Ok(true),
            Action::Quit | Action::QuitAfterPause => {
                self.pause();
                self.wait_until_idle().await?;
                return Ok(true);
            }
            // shortcut: add, remove and clear arrive with the TUI plan's Task 5.
            Action::Add(_) | Action::Remove(_) | Action::Clear => {}
        }
        Ok(false)
    }

    fn start(&mut self) -> Result<()> {
        if self.runner.is_some() {
            return Ok(());
        }
        let Some(lock) = try_lock(&self.lock_path)? else {
            self.app.status_line = Some("another dlm start is running".into());
            return Ok(());
        };
        let (events_tx, events) = mpsc::unbounded_channel();
        let (pause, pause_rx) = watch::channel(false);
        let options = RunOptions {
            parallel: self.parallel,
            limiter: RateLimiter::new(self.app.limit),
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
        self.app.status_line = None;
        Ok(())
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
        match AppState::load(&self.state_path) {
            Ok(state) => self.app.reload(&state),
            Err(e) => self.app.status_line = Some(e.to_string()),
        }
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

    #[tokio::test]
    async fn quit_when_idle_exits_at_once() {
        let (_server, dir, state) = slow_queue("idle").await;
        let mut session = session(&dir, &state);
        assert!(session.perform(Action::Quit).await.unwrap());
    }
}
