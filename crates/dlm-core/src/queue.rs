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

    pub fn index_of(&self, id: u32) -> Option<usize> {
        self.items.iter().position(|i| i.id == id)
    }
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
