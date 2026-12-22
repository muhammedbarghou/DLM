//! The download queue: add, list, remove, clear.

use std::path::PathBuf;

use crate::error::{Error, Result};
use crate::probe::validate_url;
use crate::state::{AppState, DownloadItem, DownloadStatus, ItemOptions};

impl AppState {
    /// Adds a URL as `Queued` and returns its new ID. Rejects invalid URLs
    /// before changing anything.
    pub fn add(
        &mut self,
        url: &str,
        file_name: Option<String>,
        output_dir: PathBuf,
        segments: Option<u8>,
    ) -> Result<u32> {
        let options = ItemOptions {
            file_name,
            segment_count: segments,
            ..ItemOptions::default()
        };
        self.add_item(url, output_dir, options)
    }

    /// Like [`AppState::add`], with every option `dlm add` accepts.
    pub fn add_item(
        &mut self,
        url: &str,
        output_dir: PathBuf,
        options: ItemOptions,
    ) -> Result<u32> {
        validate_url(url)?;
        let id = self.next_id;
        let mut item = DownloadItem::new(id, url.to_string(), options.file_name, output_dir);
        item.segment_count = options.segment_count;
        item.headers = options.headers;
        item.cookies = options.cookies;
        item.sha256 = options.sha256;
        item.expected = options.expected;
        self.items.push(item);
        self.next_id += 1;
        Ok(id)
    }

    /// Removes and returns the item with `id`. Files on disk are untouched.
    pub fn remove(&mut self, id: u32) -> Result<DownloadItem> {
        let index = self.index_of(id).ok_or(Error::NotFound(id))?;
        Ok(self.items.remove(index))
    }

    /// Removes all `Completed` items; returns how many.
    pub fn clear_completed(&mut self) -> usize {
        let before = self.items.len();
        self.items.retain(|i| i.status != DownloadStatus::Completed);
        before - self.items.len()
    }

    /// IDs `dlm start` should download, in ID order: everything not completed or held,
    /// including failed items (they resume) and items left `Downloading` by a crash.
    pub fn pending_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self
            .items
            .iter()
            .filter(|i| i.status != DownloadStatus::Completed && !i.held)
            .map(|i| i.id)
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Marks item `id` as paused by the user. `running` means some process is
    /// working on the queue: then an item that is `Downloading` keeps that
    /// status until it has really stopped. Returns `false` if already held.
    pub fn hold(&mut self, id: u32, running: bool) -> Result<bool> {
        Ok(hold_item(self.unfinished(id)?, running))
    }

    /// [`AppState::hold`] for every unfinished item; returns how many changed.
    pub fn hold_all(&mut self, running: bool) -> usize {
        let items = self.items.iter_mut();
        items
            .filter(|i| i.status != DownloadStatus::Completed)
            .map(|i| hold_item(i, running))
            .filter(|&changed| changed)
            .count()
    }

    /// Lets a held or failed item download again. An item that is still
    /// stopping (`Downloading`) keeps its status. Returns `false` if there
    /// was nothing to resume.
    pub fn release(&mut self, id: u32) -> Result<bool> {
        Ok(release_item(self.unfinished(id)?))
    }

    /// [`AppState::release`] for every unfinished item; returns how many changed.
    pub fn release_all(&mut self) -> usize {
        let items = self.items.iter_mut();
        items
            .filter(|i| i.status != DownloadStatus::Completed)
            .map(release_item)
            .filter(|&changed| changed)
            .count()
    }

    /// Item `id`, or an error if it is unknown or already completed.
    fn unfinished(&mut self, id: u32) -> Result<&mut DownloadItem> {
        let index = self.index_of(id).ok_or(Error::NotFound(id))?;
        let item = &mut self.items[index];
        if item.status == DownloadStatus::Completed {
            return Err(Error::AlreadyCompleted(id));
        }
        Ok(item)
    }

    pub fn index_of(&self, id: u32) -> Option<usize> {
        self.items.iter().position(|i| i.id == id)
    }
}

fn hold_item(item: &mut DownloadItem, running: bool) -> bool {
    if item.held {
        return false;
    }
    item.held = true;
    // A running download is marked `Paused` by the runner, once it has stopped.
    if !(running && item.status == DownloadStatus::Downloading) {
        item.status = DownloadStatus::Paused;
    }
    true
}

fn release_item(item: &mut DownloadItem) -> bool {
    if !item.held && item.status != DownloadStatus::Failed {
        return false;
    }
    item.held = false;
    if item.status != DownloadStatus::Downloading {
        item.status = DownloadStatus::Queued;
        item.error_message = None;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(state: &mut AppState, url: &str) -> u32 {
        state.add(url, None, "/tmp".into(), None).unwrap()
    }

    #[test]
    fn add_assigns_incrementing_ids() {
        let mut state = AppState::default();
        assert_eq!(add(&mut state, "https://x.test/a"), 1);
        assert_eq!(add(&mut state, "https://x.test/b"), 2);
        assert_eq!(state.items[1].status, DownloadStatus::Queued);
        assert_eq!(state.next_id, 3);
    }

    #[test]
    fn add_item_stores_options() {
        let mut state = AppState::default();
        let options = ItemOptions {
            file_name: Some("a.iso".into()),
            segment_count: Some(2),
            headers: vec![("X-Token".into(), "abc".into())],
            cookies: vec!["a=1".into()],
            sha256: None,
            expected: None,
        };
        let id = state
            .add_item("https://x.test/a", "/tmp".into(), options)
            .unwrap();
        let item = &state.items[0];
        assert_eq!(item.id, id);
        assert_eq!(item.file_name.as_deref(), Some("a.iso"));
        assert_eq!(item.segment_count, Some(2));
        assert_eq!(
            item.headers,
            vec![("X-Token".to_string(), "abc".to_string())]
        );
        assert_eq!(item.cookies, vec!["a=1".to_string()]);
    }

    #[test]
    fn add_rejects_invalid_url() {
        let mut state = AppState::default();
        assert!(state.add("ftp://x/y", None, "/tmp".into(), None).is_err());
        assert_eq!(state, AppState::default());
    }

    #[test]
    fn remove_unknown_id_errors() {
        let mut state = AppState::default();
        assert!(matches!(state.remove(7), Err(Error::NotFound(7))));
    }

    #[test]
    fn ids_never_reused() {
        let mut state = AppState::default();
        add(&mut state, "https://x.test/a");
        let second = add(&mut state, "https://x.test/b");
        state.remove(second).unwrap();
        assert_eq!(add(&mut state, "https://x.test/c"), 3);
    }

    #[test]
    fn clear_removes_only_completed() {
        let mut state = AppState::default();
        for url in ["https://x.test/a", "https://x.test/b", "https://x.test/c"] {
            add(&mut state, url);
        }
        state.items[0].status = DownloadStatus::Completed;
        state.items[2].status = DownloadStatus::Completed;
        assert_eq!(state.clear_completed(), 2);
        assert_eq!(state.items.len(), 1);
        assert_eq!(state.items[0].id, 2);
    }

    #[test]
    fn pending_ids_in_order_skips_completed() {
        let mut state = AppState::default();
        for url in [
            "https://x.test/a",
            "https://x.test/b",
            "https://x.test/c",
            "https://x.test/d",
        ] {
            add(&mut state, url);
        }
        state.items[0].status = DownloadStatus::Completed;
        state.items[1].status = DownloadStatus::Failed;
        state.items[2].status = DownloadStatus::Paused;
        assert_eq!(state.pending_ids(), vec![2, 3, 4]);
        assert_eq!(state.index_of(3), Some(2));
    }

    #[test]
    fn pending_ids_skips_held() {
        let mut state = AppState::default();
        add(&mut state, "https://x.test/a");
        add(&mut state, "https://x.test/b");
        state.items[0].held = true;
        assert_eq!(state.pending_ids(), vec![2]);
    }

    /// A queue with one item (ID 1) in `status`.
    fn one_item(status: DownloadStatus) -> AppState {
        let mut state = AppState::default();
        add(&mut state, "https://x.test/a");
        state.items[0].status = status;
        state
    }

    #[test]
    fn hold_marks_and_pauses() {
        let mut state = one_item(DownloadStatus::Queued);
        assert!(state.hold(1, false).unwrap());
        assert!(state.items[0].held);
        assert_eq!(state.items[0].status, DownloadStatus::Paused);
        assert!(!state.hold(1, false).unwrap(), "already held");
    }

    #[test]
    fn hold_running_item_keeps_downloading_status() {
        let mut state = one_item(DownloadStatus::Downloading);
        assert!(state.hold(1, true).unwrap());
        assert!(state.items[0].held);
        assert_eq!(state.items[0].status, DownloadStatus::Downloading);
    }

    #[test]
    fn hold_crashed_item_becomes_paused() {
        // `Downloading`, but no process is working on the queue.
        let mut state = one_item(DownloadStatus::Downloading);
        assert!(state.hold(1, false).unwrap());
        assert_eq!(state.items[0].status, DownloadStatus::Paused);
    }

    #[test]
    fn release_requeues_paused_and_failed() {
        let mut paused = one_item(DownloadStatus::Paused);
        paused.items[0].held = true;
        let mut failed = one_item(DownloadStatus::Failed);
        failed.items[0].error_message = Some("HTTP 404".into());
        for mut state in [paused, failed] {
            assert!(state.release(1).unwrap());
            assert!(!state.items[0].held);
            assert_eq!(state.items[0].status, DownloadStatus::Queued);
            assert_eq!(state.items[0].error_message, None);
        }
    }

    #[test]
    fn release_stopping_item_keeps_downloading_status() {
        let mut state = one_item(DownloadStatus::Downloading);
        state.items[0].held = true;
        assert!(state.release(1).unwrap());
        assert!(!state.items[0].held);
        assert_eq!(state.items[0].status, DownloadStatus::Downloading);
    }

    #[test]
    fn release_interrupted_item_is_false() {
        // Stopped by Ctrl+C, not by the user's pause: it resumes by itself.
        let mut state = one_item(DownloadStatus::Paused);
        assert!(!state.release(1).unwrap());
        assert_eq!(state.items[0].status, DownloadStatus::Paused);
    }

    #[test]
    fn hold_all_and_release_all_skip_completed() {
        let mut state = AppState::default();
        for url in ["https://x.test/a", "https://x.test/b", "https://x.test/c"] {
            add(&mut state, url);
        }
        state.items[0].status = DownloadStatus::Completed;
        state.items[1].held = true;
        assert_eq!(state.hold_all(false), 1, "only #3 changes");
        assert!(!state.items[0].held);
        assert_eq!(state.pending_ids(), Vec::<u32>::new());
        assert_eq!(state.release_all(), 2);
        assert_eq!(state.pending_ids(), vec![2, 3]);
        assert_eq!(state.items[0].status, DownloadStatus::Completed);
    }

    #[test]
    fn hold_and_release_reject_completed_and_unknown() {
        let mut state = one_item(DownloadStatus::Completed);
        assert!(matches!(
            state.hold(1, false),
            Err(Error::AlreadyCompleted(1))
        ));
        assert!(matches!(state.release(1), Err(Error::AlreadyCompleted(1))));
        assert!(matches!(state.hold(9, false), Err(Error::NotFound(9))));
        assert!(matches!(state.release(9), Err(Error::NotFound(9))));
    }

    #[test]
    fn remove_delete_file_missing_is_ok() {
        let mut state = AppState::default();
        let dir = std::env::temp_dir().join(format!("dlm-queue-{}", std::process::id()));
        let id = state.add("https://x.test/a.iso", None, dir, None).unwrap();
        state.items[0].file_name = Some("a.iso".into());
        let item = state.remove(id).unwrap();
        item.delete_files().unwrap();
    }
}
