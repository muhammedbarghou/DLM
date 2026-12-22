//! What the TUI shows, without any drawing.

use std::collections::HashMap;
use std::time::Instant;

use dlm_core::progress::{ItemResult, ProgressEvent, QueueEvent};
use dlm_core::state::{AppState, DownloadStatus};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::speed::SpeedMeter;

/// One line of the queue table.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: u32,
    pub name: String,
    pub status: DownloadStatus,
    pub downloaded: u64,
    pub total: Option<u64>,
    /// Checking the SHA-256 after the last byte.
    pub verifying: bool,
    /// Paused by the user, until they resume it.
    pub held: bool,
    pub error: Option<String>,
}

/// What the keyboard is doing.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Mode {
    #[default]
    Normal,
    /// Typing a URL to add; holds the text so far.
    AddUrl(String),
}

/// What a key asks for. The model decides; the session carries it out.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    None,
    Start,
    Pause,
    Quit,
    /// Quit, but first pause the running queue and wait until it is saved.
    QuitAfterPause,
    Add(String),
    Remove(u32),
    Clear,
    /// Pause one item, or let it download again.
    Hold(u32),
    Release(u32),
    /// The same for the whole queue, while the daemon runs it.
    HoldAll,
    ReleaseAll,
}

/// The TUI's whole state. Drawing reads it; keys and queue events change it.
#[derive(Debug, Default)]
pub struct App {
    /// In ID order.
    pub rows: Vec<Row>,
    /// Index into `rows`.
    pub selected: usize,
    /// The queue runner is working.
    pub running: bool,
    /// The daemon runs the queue; this TUI only shows it.
    pub daemon: bool,
    /// A message for the user, shown above the key list.
    pub status_line: Option<String>,
    pub mode: Mode,
    /// Total speed limit in bytes per second, shown in the title.
    pub limit: Option<u64>,
    /// Speed of each running item, by ID.
    pub speeds: HashMap<u32, SpeedMeter>,
}

impl App {
    /// Rebuilds the rows from the state file's contents, keeping the same
    /// item selected if it still exists. While the queue runs, items that are
    /// downloading keep their live numbers: the file is saved less often.
    pub fn reload(&mut self, state: &AppState) {
        let selected_id = self.rows.get(self.selected).map(|r| r.id);
        let mut items: Vec<_> = state.items.iter().collect();
        items.sort_by_key(|i| i.id);
        let rows = items
            .into_iter()
            .map(|item| {
                let mut row = Row {
                    id: item.id,
                    name: item.display_name(),
                    status: item.status,
                    downloaded: item.bytes_done(),
                    total: item.total_size,
                    verifying: item.is_verifying(),
                    held: item.held,
                    error: item.error_message.clone(),
                };
                let live = self
                    .rows
                    .iter()
                    .find(|r| r.id == item.id && r.status == DownloadStatus::Downloading);
                if let Some(live) = live.filter(|_| self.running) {
                    row.downloaded = live.downloaded;
                    row.total = live.total;
                    row.verifying = live.verifying;
                }
                row
            })
            .collect();
        self.rows = rows;
        self.selected = selected_id
            .and_then(|id| self.rows.iter().position(|r| r.id == id))
            .unwrap_or_else(|| self.selected.min(self.rows.len().saturating_sub(1)));
    }

    /// Measures the speed of items another process downloads, from the rows
    /// as reloaded at time `at`. Unchanged rows count too: a stalled
    /// download's speed must drop.
    pub fn follow(&mut self, at: Instant) {
        let rows = self.rows.iter();
        let running: HashMap<u32, u64> = rows
            .filter(|r| r.status == DownloadStatus::Downloading)
            .map(|r| (r.id, r.downloaded))
            .collect();
        self.speeds.retain(|id, _| running.contains_key(id));
        for (id, downloaded) in running {
            self.speeds.entry(id).or_default().record(at, downloaded);
        }
    }

    /// Takes in one event from the queue runner; `at` is when it arrived.
    pub fn apply(&mut self, event: QueueEvent, at: Instant) {
        match event {
            QueueEvent::Item { id, event } => {
                if let ProgressEvent::Notice(text) = event {
                    self.status_line = Some(text);
                    return;
                }
                let Some(row) = self.rows.iter_mut().find(|r| r.id == id) else {
                    return; // removed meanwhile; the next reload settles it
                };
                match event {
                    ProgressEvent::Started { file_name, total } => {
                        row.name = file_name;
                        row.total = total;
                        row.downloaded = 0;
                        row.status = DownloadStatus::Downloading;
                        row.verifying = false;
                        row.error = None;
                        self.speeds.insert(id, SpeedMeter::new());
                    }
                    ProgressEvent::Progress { downloaded } => {
                        row.downloaded = downloaded;
                        self.speeds.entry(id).or_default().record(at, downloaded);
                    }
                    ProgressEvent::Verifying => row.verifying = true,
                    ProgressEvent::Notice(_) => {}
                }
            }
            QueueEvent::Settings { .. } => {} // only the daemon follows the config
            QueueEvent::Finished { id, result } => {
                self.speeds.remove(&id);
                let Some(row) = self.rows.iter_mut().find(|r| r.id == id) else {
                    return;
                };
                row.verifying = false;
                row.status = match result {
                    ItemResult::Completed(_) => DownloadStatus::Completed,
                    ItemResult::Paused => DownloadStatus::Paused,
                    ItemResult::Failed(error) => {
                        row.error = Some(error);
                        DownloadStatus::Failed
                    }
                };
            }
        }
    }

    /// Turns a key press into an action, moving the selection itself.
    pub fn handle_key(&mut self, key: KeyEvent) -> Action {
        let ctrl_c =
            key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl_c {
            return self.quit();
        }
        if let Mode::AddUrl(url) = &mut self.mode {
            return match key.code {
                KeyCode::Char(c) => {
                    url.push(c);
                    Action::None
                }
                KeyCode::Backspace => {
                    url.pop();
                    Action::None
                }
                KeyCode::Enter => {
                    let url = url.trim().to_string();
                    self.mode = Mode::Normal;
                    if url.is_empty() {
                        Action::None
                    } else {
                        Action::Add(url)
                    }
                }
                KeyCode::Esc => {
                    self.mode = Mode::Normal;
                    Action::None
                }
                _ => Action::None,
            };
        }
        match key.code {
            KeyCode::Char('q') => self.quit(),
            KeyCode::Char('a') => {
                self.mode = Mode::AddUrl(String::new());
                Action::None
            }
            KeyCode::Char('d') => self
                .rows
                .get(self.selected)
                .map_or(Action::None, |row| Action::Remove(row.id)),
            KeyCode::Char('c') => Action::Clear,
            KeyCode::Char('p') => self.toggle_selected(),
            KeyCode::Char('s') if self.daemon => self.toggle_all(),
            KeyCode::Char('s') if self.running => Action::Pause,
            KeyCode::Char('s') => Action::Start,
            KeyCode::Up | KeyCode::Char('k') => {
                self.select_prev();
                Action::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.select_next();
                Action::None
            }
            _ => Action::None,
        }
    }

    /// Pauses the selected item, or resumes it if it is paused or failed.
    fn toggle_selected(&self) -> Action {
        match self.rows.get(self.selected) {
            Some(row) if row.status == DownloadStatus::Completed => Action::None,
            Some(row) if row.held || row.status == DownloadStatus::Failed => {
                Action::Release(row.id)
            }
            Some(row) => Action::Hold(row.id),
            None => Action::None,
        }
    }

    /// Pauses the daemon's whole queue, or resumes it if all of it is paused.
    fn toggle_all(&self) -> Action {
        let mut unfinished = self
            .rows
            .iter()
            .filter(|r| r.status != DownloadStatus::Completed)
            .peekable();
        if unfinished.peek().is_none() {
            Action::None
        } else if unfinished.all(|r| r.held) {
            Action::ReleaseAll
        } else {
            Action::HoldAll
        }
    }

    /// Quitting while downloads run here pauses them first, so nothing is lost.
    fn quit(&self) -> Action {
        if self.running {
            Action::QuitAfterPause
        } else {
            Action::Quit
        }
    }

    pub fn select_next(&mut self) {
        if self.selected + 1 < self.rows.len() {
            self.selected += 1;
        }
    }

    pub fn select_prev(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dlm_core::progress::{ItemResult, ProgressEvent, QueueEvent};
    use dlm_core::state::{AppState, DownloadItem, DownloadStatus, Segment};
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::time::{Duration, Instant};

    fn item(id: u32, name: &str, downloaded: u64, status: DownloadStatus) -> DownloadItem {
        let mut item = DownloadItem::new(
            id,
            format!("https://x.test/{name}"),
            Some(name.into()),
            "/tmp".into(),
        );
        item.total_size = Some(1000);
        item.segments.push(Segment {
            index: 0,
            start: 0,
            end: 999,
            downloaded,
        });
        item.status = status;
        item
    }

    fn state(items: Vec<DownloadItem>) -> AppState {
        AppState {
            next_id: 100,
            items,
            ..AppState::default()
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn two_rows() -> App {
        let mut app = App::default();
        app.reload(&state(vec![
            item(1, "a", 0, DownloadStatus::Queued),
            item(2, "b", 0, DownloadStatus::Queued),
        ]));
        app
    }

    #[test]
    fn s_starts_when_idle_and_pauses_when_running() {
        let mut app = App::default();
        assert_eq!(app.handle_key(key(KeyCode::Char('s'))), Action::Start);
        app.running = true;
        assert_eq!(app.handle_key(key(KeyCode::Char('s'))), Action::Pause);
    }

    #[test]
    fn q_quits_or_pauses_first() {
        let mut app = App::default();
        assert_eq!(app.handle_key(key(KeyCode::Char('q'))), Action::Quit);
        app.running = true;
        assert_eq!(
            app.handle_key(key(KeyCode::Char('q'))),
            Action::QuitAfterPause
        );
    }

    #[test]
    fn ctrl_c_behaves_like_q() {
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let mut app = App::default();
        assert_eq!(app.handle_key(ctrl_c), Action::Quit);
        app.running = true;
        assert_eq!(app.handle_key(ctrl_c), Action::QuitAfterPause);
    }

    #[test]
    fn arrows_and_jk_move_selection() {
        let mut app = two_rows();
        assert_eq!(app.handle_key(key(KeyCode::Down)), Action::None);
        assert_eq!(app.selected, 1);
        app.handle_key(key(KeyCode::Up));
        assert_eq!(app.selected, 0);
        app.handle_key(key(KeyCode::Char('j')));
        assert_eq!(app.selected, 1);
        app.handle_key(key(KeyCode::Char('k')));
        assert_eq!(app.selected, 0);
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            assert_eq!(app.handle_key(key(KeyCode::Char(c))), Action::None);
        }
    }

    #[test]
    fn add_mode_typing_and_enter() {
        let mut app = App::default();
        assert_eq!(app.handle_key(key(KeyCode::Char('a'))), Action::None);
        assert_eq!(app.mode, Mode::AddUrl(String::new()));
        // Letters that are keys in normal mode are just text here.
        type_text(&mut app, "https://x.test/qsadjk");
        assert_eq!(app.mode, Mode::AddUrl("https://x.test/qsadjk".into()));
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Action::Add("https://x.test/qsadjk".into())
        );
        assert_eq!(app.mode, Mode::Normal);
    }

    #[test]
    fn esc_cancels_add() {
        let mut app = App::default();
        app.handle_key(key(KeyCode::Char('a')));
        type_text(&mut app, "https://x");
        assert_eq!(app.handle_key(key(KeyCode::Esc)), Action::None);
        assert_eq!(app.mode, Mode::Normal);
        // Enter on an empty line adds nothing.
        app.handle_key(key(KeyCode::Char('a')));
        assert_eq!(app.handle_key(key(KeyCode::Enter)), Action::None);
        assert_eq!(app.mode, Mode::Normal);
    }

    #[test]
    fn backspace_edits_url() {
        let mut app = App::default();
        app.handle_key(key(KeyCode::Char('a')));
        type_text(&mut app, "abcd");
        app.handle_key(key(KeyCode::Backspace));
        app.handle_key(key(KeyCode::Backspace));
        assert_eq!(app.mode, Mode::AddUrl("ab".into()));
    }

    #[test]
    fn d_and_c_return_actions() {
        let mut app = two_rows();
        app.select_next();
        assert_eq!(app.handle_key(key(KeyCode::Char('d'))), Action::Remove(2));
        assert_eq!(app.handle_key(key(KeyCode::Char('c'))), Action::Clear);
        // Nothing to remove in an empty queue.
        assert_eq!(
            App::default().handle_key(key(KeyCode::Char('d'))),
            Action::None
        );
    }

    fn item_event(id: u32, event: ProgressEvent) -> QueueEvent {
        QueueEvent::Item { id, event }
    }

    #[test]
    fn reload_orders_by_id_and_keeps_selection() {
        let mut app = App::default();
        app.reload(&state(vec![
            item(3, "c", 0, DownloadStatus::Queued),
            item(1, "a", 0, DownloadStatus::Queued),
        ]));
        assert_eq!(
            app.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![1, 3]
        );
        app.select_next(); // #3
        app.reload(&state(vec![
            item(3, "c", 0, DownloadStatus::Queued),
            item(2, "b", 0, DownloadStatus::Queued),
            item(1, "a", 0, DownloadStatus::Queued),
        ]));
        assert_eq!(app.rows[app.selected].id, 3);
        assert_eq!(app.rows[0].name, "a");
        assert_eq!(app.rows[0].total, Some(1000));
    }

    #[test]
    fn reload_shows_external_add() {
        let mut app = App::default();
        app.reload(&state(vec![item(1, "a", 0, DownloadStatus::Queued)]));
        app.reload(&state(vec![
            item(1, "a", 0, DownloadStatus::Queued),
            item(2, "b", 0, DownloadStatus::Queued),
        ]));
        assert_eq!(app.rows.len(), 2);
        assert_eq!(app.rows[1].name, "b");
    }

    #[test]
    fn apply_progress_updates_row() {
        let mut app = App::default();
        app.reload(&state(vec![item(1, "a", 0, DownloadStatus::Queued)]));
        let t0 = Instant::now();
        app.apply(
            item_event(
                1,
                ProgressEvent::Started {
                    file_name: "a".into(),
                    total: Some(1000),
                },
            ),
            t0,
        );
        app.apply(
            item_event(1, ProgressEvent::Progress { downloaded: 400 }),
            t0,
        );
        let row = &app.rows[0];
        assert_eq!(row.downloaded, 400);
        assert_eq!(row.status, DownloadStatus::Downloading);
        assert!(app.speeds.contains_key(&1));
    }

    #[test]
    fn apply_verifying_sets_flag() {
        let mut app = App::default();
        app.reload(&state(vec![item(
            1,
            "a",
            1000,
            DownloadStatus::Downloading,
        )]));
        app.apply(item_event(1, ProgressEvent::Verifying), Instant::now());
        assert!(app.rows[0].verifying);
    }

    #[test]
    fn apply_finished_failed_stores_error() {
        let mut app = App::default();
        app.reload(&state(vec![item(1, "a", 0, DownloadStatus::Downloading)]));
        app.apply(
            QueueEvent::Finished {
                id: 1,
                result: ItemResult::Failed("HTTP 404".into()),
            },
            Instant::now(),
        );
        assert_eq!(app.rows[0].status, DownloadStatus::Failed);
        assert_eq!(app.rows[0].error.as_deref(), Some("HTTP 404"));
        assert!(!app.speeds.contains_key(&1));
    }

    #[test]
    fn selection_clamps() {
        let mut app = App::default();
        app.select_prev();
        app.select_next();
        assert_eq!(app.selected, 0);
        app.reload(&state(vec![
            item(1, "a", 0, DownloadStatus::Queued),
            item(2, "b", 0, DownloadStatus::Queued),
        ]));
        app.select_next();
        app.select_next();
        assert_eq!(app.selected, 1);
        app.select_prev();
        app.select_prev();
        assert_eq!(app.selected, 0);
        // The selected row disappears: selection moves to a row that exists.
        app.select_next();
        app.reload(&state(vec![item(1, "a", 0, DownloadStatus::Queued)]));
        assert_eq!(app.selected, 0);
    }

    #[test]
    fn reload_keeps_live_progress_while_running() {
        let mut app = App::default();
        app.reload(&state(vec![item(1, "a", 0, DownloadStatus::Downloading)]));
        app.running = true;
        let t0 = Instant::now();
        app.apply(
            item_event(
                1,
                ProgressEvent::Started {
                    file_name: "a".into(),
                    total: Some(1000),
                },
            ),
            t0,
        );
        app.apply(
            item_event(1, ProgressEvent::Progress { downloaded: 500 }),
            t0,
        );
        // The state file was saved a moment earlier and is behind.
        app.reload(&state(vec![item(1, "a", 100, DownloadStatus::Downloading)]));
        assert_eq!(app.rows[0].downloaded, 500);
    }

    #[test]
    fn p_holds_then_releases_selected() {
        let mut app = App::default();
        let p = key(KeyCode::Char('p'));
        assert_eq!(app.handle_key(p), Action::None, "empty queue");
        for (status, held, expected) in [
            (DownloadStatus::Queued, false, Action::Hold(1)),
            (DownloadStatus::Downloading, false, Action::Hold(1)),
            (DownloadStatus::Paused, false, Action::Hold(1)),
            (DownloadStatus::Paused, true, Action::Release(1)),
            (DownloadStatus::Downloading, true, Action::Release(1)),
            (DownloadStatus::Failed, false, Action::Release(1)),
            (DownloadStatus::Completed, false, Action::None),
            (DownloadStatus::Completed, true, Action::None),
        ] {
            let mut item = item(1, "a", 0, status);
            item.held = held;
            app.reload(&state(vec![item]));
            assert_eq!(app.handle_key(p), expected, "{status:?}, held: {held}");
        }
    }

    #[test]
    fn s_with_daemon_pauses_all_then_resumes_all() {
        let mut items = vec![
            item(1, "a", 100, DownloadStatus::Completed),
            item(2, "b", 0, DownloadStatus::Paused),
            item(3, "c", 0, DownloadStatus::Queued),
        ];
        items[1].held = true;
        let mut app = App {
            daemon: true,
            ..App::default()
        };
        let s = key(KeyCode::Char('s'));
        assert_eq!(app.handle_key(s), Action::None, "empty queue");
        app.reload(&state(items.clone()));
        assert_eq!(app.handle_key(s), Action::HoldAll, "#3 still runs");
        items[2].held = true;
        app.reload(&state(items));
        assert_eq!(app.handle_key(s), Action::ReleaseAll);
    }

    #[test]
    fn q_with_daemon_just_quits() {
        let mut app = App {
            daemon: true,
            ..App::default()
        };
        app.reload(&state(vec![item(1, "a", 10, DownloadStatus::Downloading)]));
        assert_eq!(app.handle_key(key(KeyCode::Char('q'))), Action::Quit);
    }

    #[test]
    fn reload_shows_received_bytes_and_verifying() {
        let mut unknown_size = item(1, "a", 0, DownloadStatus::Downloading);
        unknown_size.total_size = None;
        unknown_size.segments.clear();
        unknown_size.received = 70;
        let mut checking = item(2, "b", 1000, DownloadStatus::Downloading);
        checking.sha256 = Some("00".into());
        let mut app = App::default();
        app.reload(&state(vec![unknown_size, checking]));
        assert_eq!(app.rows[0].downloaded, 70);
        assert!(!app.rows[0].verifying);
        assert!(app.rows[1].verifying);
    }

    /// Shows item 1 at `downloaded` bytes, read `ms` after `start`.
    fn follow_at(app: &mut App, start: Instant, ms: u64, downloaded: u64) {
        app.reload(&state(vec![item(
            1,
            "a",
            downloaded,
            DownloadStatus::Downloading,
        )]));
        app.follow(start + Duration::from_millis(ms));
    }

    #[test]
    fn follow_measures_speed() {
        let (mut app, start) = (App::default(), Instant::now());
        follow_at(&mut app, start, 0, 100);
        follow_at(&mut app, start, 1000, 300);
        assert_eq!(app.speeds[&1].bytes_per_sec(), Some(200));
        app.reload(&state(vec![item(1, "a", 300, DownloadStatus::Paused)]));
        app.follow(start + Duration::from_millis(1250));
        assert!(app.speeds.is_empty(), "paused items have no speed");
    }

    #[test]
    fn follow_speed_drops_when_stalled() {
        let (mut app, start) = (App::default(), Instant::now());
        follow_at(&mut app, start, 0, 100);
        for n in 1..=20 {
            follow_at(&mut app, start, n * 250, 300);
        }
        assert_eq!(app.speeds[&1].bytes_per_sec(), Some(0));
    }
}
