//! Follows downloads that run in another process, by comparing two readings
//! of the state file.

use crate::progress::{ItemResult, ProgressEvent, QueueEvent};
use crate::state::{AppState, DownloadItem, DownloadStatus};

/// What happened to the queue between the readings `old` and `new`, as the
/// events the runner would have sent. An item missing from `old` counts as
/// one that was waiting.
pub fn changes(old: &AppState, new: &AppState) -> Vec<QueueEvent> {
    let mut events = Vec::new();
    for item in &new.items {
        let before = old.items.iter().find(|i| i.id == item.id);
        let mut send = |event| events.push(QueueEvent::Item { id: item.id, event });
        item_changes(before, item, &mut send);
        if let Some(result) = ending(before, item) {
            events.push(QueueEvent::Finished {
                id: item.id,
                result,
            });
        }
    }
    let removed = old.items.iter().filter(|i| new.index_of(i.id).is_none());
    events.extend(
        removed
            .filter(|i| i.status == DownloadStatus::Downloading)
            .map(|i| QueueEvent::Finished {
                id: i.id,
                result: ItemResult::Paused,
            }),
    );
    events
}

/// Sends what changed while `item` is downloading, and any new notice.
fn item_changes(
    before: Option<&DownloadItem>,
    item: &DownloadItem,
    send: &mut impl FnMut(ProgressEvent),
) {
    if let Some(text) = &item.notice
        && before.and_then(|b| b.notice.as_ref()) != Some(text)
    {
        send(ProgressEvent::Notice(text.clone()));
    }
    if item.status != DownloadStatus::Downloading {
        return;
    }
    let before = before.filter(|b| b.status == DownloadStatus::Downloading);
    let continues = before.is_some_and(|b| {
        b.bytes_done() <= item.bytes_done()
            && b.total_size == item.total_size
            && b.display_name() == item.display_name()
    });
    if !continues {
        send(ProgressEvent::Started {
            file_name: item.display_name(),
            total: item.total_size,
        });
    }
    if !continues || before.is_some_and(|b| b.bytes_done() != item.bytes_done()) {
        send(ProgressEvent::Progress {
            downloaded: item.bytes_done(),
        });
    }
    if item.is_verifying() && !before.is_some_and(DownloadItem::is_verifying) {
        send(ProgressEvent::Verifying);
    }
}

/// How `item` ended since `before`, if it did.
fn ending(before: Option<&DownloadItem>, item: &DownloadItem) -> Option<ItemResult> {
    let was = before.map_or(DownloadStatus::Queued, |b| b.status);
    if was == item.status {
        return None;
    }
    match item.status {
        DownloadStatus::Completed => Some(ItemResult::Completed(
            item.file_path().unwrap_or_else(|| item.output_dir.clone()),
        )),
        DownloadStatus::Failed => Some(ItemResult::Failed(
            item.error_message.clone().unwrap_or_default(),
        )),
        DownloadStatus::Paused | DownloadStatus::Queued => {
            (was == DownloadStatus::Downloading).then_some(ItemResult::Paused)
        }
        DownloadStatus::Downloading => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::progress::{ItemResult, ProgressEvent};
    use crate::state::{DownloadItem, DownloadStatus, Segment};
    use DownloadStatus::{Completed, Downloading, Failed, Paused, Queued};

    /// Item 1, `a.iso`, 100 bytes, `downloaded` of them done.
    fn item(status: DownloadStatus, downloaded: u64) -> DownloadItem {
        let url = "https://x.test/a.iso".into();
        let mut item = DownloadItem::new(1, url, Some("a.iso".into()), "/d".into());
        item.total_size = Some(100);
        item.segments.push(Segment {
            index: 0,
            start: 0,
            end: 99,
            downloaded,
        });
        item.status = status;
        item
    }

    fn state(items: Vec<DownloadItem>) -> AppState {
        AppState {
            items,
            ..AppState::default()
        }
    }

    /// The changes when item 1 goes from `old` to `new`.
    fn between(old: DownloadItem, new: DownloadItem) -> Vec<QueueEvent> {
        changes(&state(vec![old]), &state(vec![new]))
    }

    fn event(event: ProgressEvent) -> QueueEvent {
        QueueEvent::Item { id: 1, event }
    }

    fn started(total: Option<u64>) -> QueueEvent {
        event(ProgressEvent::Started {
            file_name: "a.iso".into(),
            total,
        })
    }

    fn progress(downloaded: u64) -> QueueEvent {
        event(ProgressEvent::Progress { downloaded })
    }

    fn finished(result: ItemResult) -> QueueEvent {
        QueueEvent::Finished { id: 1, result }
    }

    #[test]
    fn no_change_no_events() {
        for status in [Queued, Downloading, Paused, Completed, Failed] {
            let item = item(status, 40);
            assert_eq!(between(item.clone(), item), vec![], "{status:?}");
        }
    }

    #[test]
    fn starting_sends_started_and_progress() {
        let expected = vec![started(Some(100)), progress(40)];
        assert_eq!(
            between(item(Paused, 40), item(Downloading, 40)),
            expected,
            "a resumed item starts at the bytes it has"
        );
        // Added and started since the last reading.
        let new = state(vec![item(Downloading, 40)]);
        assert_eq!(changes(&AppState::default(), &new), expected);
    }

    #[test]
    fn more_bytes_send_progress() {
        assert_eq!(
            between(item(Downloading, 40), item(Downloading, 60)),
            vec![progress(60)]
        );
    }

    #[test]
    fn unknown_size_sends_progress() {
        let mut old = item(Downloading, 0);
        old.total_size = None;
        old.segments.clear();
        let mut new = old.clone();
        new.received = 70;
        assert_eq!(between(old, new), vec![progress(70)]);
    }

    #[test]
    fn learning_the_size_sends_started_again() {
        let mut old = item(Downloading, 0);
        old.total_size = None;
        assert_eq!(
            between(old, item(Downloading, 0)),
            vec![started(Some(100)), progress(0)]
        );
    }

    #[test]
    fn restart_sends_started_again() {
        let mut new = item(Downloading, 5);
        new.notice = Some("starting over".into());
        assert_eq!(
            between(item(Downloading, 60), new),
            vec![
                event(ProgressEvent::Notice("starting over".into())),
                started(Some(100)),
                progress(5)
            ]
        );
    }

    #[test]
    fn verifying_is_sent_once() {
        let mut old = item(Downloading, 60);
        old.sha256 = Some("00".into());
        let mut new = item(Downloading, 100);
        new.sha256 = old.sha256.clone();
        assert_eq!(
            between(old, new.clone()),
            vec![progress(100), event(ProgressEvent::Verifying)]
        );
        assert_eq!(between(new.clone(), new), vec![]);
    }

    #[test]
    fn ending_sends_finished() {
        let running = || item(Downloading, 60);
        assert_eq!(
            between(running(), item(Completed, 100)),
            vec![finished(ItemResult::Completed("/d/a.iso".into()))]
        );
        let mut failed = item(Failed, 60);
        failed.error_message = Some("HTTP 404".into());
        assert_eq!(
            between(running(), failed),
            vec![finished(ItemResult::Failed("HTTP 404".into()))]
        );
        for stopped in [Paused, Queued] {
            assert_eq!(
                between(running(), item(stopped, 60)),
                vec![finished(ItemResult::Paused)]
            );
        }
    }

    #[test]
    fn quick_item_still_reports_finished() {
        assert_eq!(
            between(item(Queued, 0), item(Completed, 100)),
            vec![finished(ItemResult::Completed("/d/a.iso".into()))]
        );
    }

    #[test]
    fn pausing_a_waiting_item_is_silent() {
        assert_eq!(between(item(Queued, 0), item(Paused, 0)), vec![]);
    }

    #[test]
    fn removed_while_running_is_finished() {
        let old = state(vec![item(Downloading, 60)]);
        assert_eq!(
            changes(&old, &AppState::default()),
            vec![finished(ItemResult::Paused)]
        );
        let old = state(vec![item(Completed, 100)]);
        assert_eq!(changes(&old, &AppState::default()), vec![]);
    }
}
