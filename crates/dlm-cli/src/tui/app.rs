//! What the TUI shows, without any drawing.

use std::collections::HashMap;
use std::time::Instant;

use dlm_core::progress::{ItemResult, ProgressEvent, QueueEvent};
use dlm_core::state::{AppState, DownloadStatus};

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

/// The TUI's whole state. Drawing reads it; keys and queue events change it.
#[derive(Debug, Default)]
pub struct App {
    /// In ID order.
    pub rows: Vec<Row>,
    /// Index into `rows`.
    pub selected: usize,
    /// The queue runner is working.
    pub running: bool,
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
                    downloaded: item.downloaded(),
                    total: item.total_size,
                    verifying: false,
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
    use std::time::Instant;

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
}
