//! Download items and their progress, saved to `~/.local/share/dlm/state.json`.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::probe::Expected;

/// The state file format this version of dlm reads and writes.
pub const STATE_VERSION: u32 = 1;

/// How long a finished file stays in [`AppState::recent`]: two days, so
/// "today" is complete in every time zone.
const REMEMBER_SECS: u64 = 2 * 24 * 60 * 60;

/// Everything `dlm` remembers between runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppState {
    pub version: u32,
    pub next_id: u32,
    pub items: Vec<DownloadItem>,
    /// Files finished in the last two days, for "downloaded today". They stay
    /// when their item is cleared or removed.
    #[serde(default)]
    pub recent: Vec<Finished>,
}

/// A finished file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finished {
    /// Unix seconds.
    pub at: u64,
    /// The file's size.
    pub bytes: u64,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            next_id: 1,
            items: Vec::new(),
            recent: Vec::new(),
        }
    }
}

impl AppState {
    /// Reads `path`; a missing file gives an empty state.
    pub fn load(path: &Path) -> Result<AppState> {
        let fail = |e: &dyn std::fmt::Display| Error::State(format!("{}: {e}", path.display()));
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(AppState::default()),
            Err(e) => return Err(fail(&e)),
        };
        #[derive(Deserialize)]
        struct Header {
            version: u32,
        }
        let header: Header = serde_json::from_str(&text).map_err(|e| fail(&e))?;
        if header.version > STATE_VERSION {
            return Err(fail(&format!(
                "written by a newer dlm (state version {}); this dlm reads version {STATE_VERSION}",
                header.version
            )));
        }
        serde_json::from_str(&text).map_err(|e| fail(&e))
    }

    /// Loads `path`, applies `change`, and saves, while holding `state.lock`
    /// next to it, so commands running at the same time never lose each
    /// other's changes. Nothing is saved if `change` fails.
    pub fn modify<T>(path: &Path, change: impl FnOnce(&mut AppState) -> Result<T>) -> Result<T> {
        let lock_path = path.with_extension("lock");
        let lock = open_lock_file(&lock_path)?;
        // Released when `lock` is dropped, or if dlm dies.
        lock.lock().map_err(|e| lock_error(&lock_path, e))?;
        let mut state = AppState::load(path)?;
        let out = change(&mut state)?;
        state.save(path)?;
        Ok(out)
    }

    /// Marks item `id` as `Downloading` in the saved state and returns it, or
    /// `None` if it was removed or held. `dlm start` calls this before downloading,
    /// so `dlm remove` sees the item is busy from the very first moment.
    pub fn claim(path: &Path, id: u32) -> Result<Option<DownloadItem>> {
        Self::modify(path, |state| {
            let item = state.items.iter_mut().find(|i| i.id == id && !i.held);
            Ok(item.map(|item| {
                item.status = DownloadStatus::Downloading;
                item.notice = None;
                item.clone()
            }))
        })
    }

    /// Replaces the saved item with `item.id`, keeping every other change and
    /// the saved `held`: the user may have paused it since `item` was read.
    /// Returns `false` if the item was removed meanwhile. Also notes in
    /// `recent` when the item has just finished.
    pub fn update_item(path: &Path, item: &DownloadItem) -> Result<bool> {
        Self::modify(path, |state| match state.index_of(item.id) {
            Some(index) => {
                let saved = &state.items[index];
                let held = saved.held;
                let just_finished = saved.status != DownloadStatus::Completed
                    && item.status == DownloadStatus::Completed;
                state.items[index] = DownloadItem {
                    held,
                    ..item.clone()
                };
                if just_finished {
                    state.remember_finished(unix_now(), item.bytes_done());
                }
                Ok(true)
            }
            None => Ok(false),
        })
    }

    /// Notes that a file of `bytes` finished at `now`, and forgets old ones.
    fn remember_finished(&mut self, now: u64, bytes: u64) {
        let oldest = now.saturating_sub(REMEMBER_SECS);
        self.recent.retain(|finished| finished.at >= oldest);
        self.recent.push(Finished { at: now, bytes });
    }

    /// Writes to `<path>.tmp`, flushes it to disk, then renames it over `path`,
    /// so neither a crash nor a power cut leaves a half-written state file.
    pub fn save(&self, path: &Path) -> Result<()> {
        self.write_atomically(path)
            .map_err(|e| Error::State(format!("{}: {e}", path.display())))
    }

    fn write_atomically(&self, path: &Path) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let dir = path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_vec_pretty(self)?;
        // Owner-only (0600): items may hold cookies and tokens. `mode` only
        // applies to a new file, so fix an old leftover `.tmp` explicitly.
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.write_all(&text)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        // Make the rename itself durable.
        std::fs::File::open(dir)?.sync_all()
    }
}

/// Seconds since 1970.
fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Takes an exclusive lock on `path` without waiting. `None` if another
/// process holds it. The lock lasts as long as the returned file is open.
pub fn try_lock(path: &Path) -> Result<Option<std::fs::File>> {
    let file = open_lock_file(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(lock_error(path, e)),
    }
}

fn open_lock_file(path: &Path) -> Result<std::fs::File> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| lock_error(path, e))?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(|e| lock_error(path, e))
}

pub(crate) fn lock_error(path: &Path, error: std::io::Error) -> Error {
    Error::State(format!(
        "{}: {error} (check that the folder exists and you can write to it)",
        path.display()
    ))
}

/// `<XDG data dir>/dlm/state.json`, usually `~/.local/share/dlm/state.json`.
pub fn state_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "dlm").map(|d| d.data_dir().join("state.json"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadStatus {
    Queued,
    Downloading,
    Paused,
    Completed,
    Failed,
}

/// One byte range of a file. Resume point = `start + downloaded`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub index: u8,
    /// First byte, inclusive.
    pub start: u64,
    /// Last byte, inclusive.
    pub end: u64,
    pub downloaded: u64,
}

impl Segment {
    pub fn size(&self) -> u64 {
        self.end - self.start + 1
    }

    pub fn is_done(&self) -> bool {
        self.downloaded >= self.size()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadItem {
    pub id: u32,
    pub url: String,
    /// `None` until a name is known (from `--name`, the URL, or the server).
    pub file_name: Option<String>,
    pub output_dir: PathBuf,
    pub total_size: Option<u64>,
    pub supports_ranges: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub segments: Vec<Segment>,
    pub status: DownloadStatus,
    /// Unix seconds.
    pub created_at: u64,
    pub error_message: Option<String>,
    /// Segment count requested with `--segments`; `None` means use the config.
    #[serde(default)]
    pub segment_count: Option<u8>,
    /// Extra request headers, `(name, value)`, from `--header`.
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// Cookies, each `name=value`, from `--cookie`.
    #[serde(default)]
    pub cookies: Vec<String>,
    /// Expected SHA-256 (64 lower-case hex digits), from `--sha256`.
    #[serde(default)]
    pub sha256: Option<String>,
    /// The user paused this with `dlm pause`: it stays paused until
    /// `dlm resume`. Only commands change it, never the queue runner.
    #[serde(default)]
    pub held: bool,
    /// Bytes so far, for showing only. Unlike `segments`, it is known even
    /// when the size isn't; resuming never relies on it.
    #[serde(default)]
    pub received: u64,
    /// The last thing the user should know about this download, like "the
    /// remote file changed; starting over".
    #[serde(default)]
    pub notice: Option<String>,
    /// Set for a download taken over from the browser: what it must get, now
    /// and whenever it continues.
    #[serde(default)]
    pub expected: Option<Expected>,
}

/// What `dlm add` can set on a new item besides its URL and folder.
#[derive(Debug, Clone, Default)]
pub struct ItemOptions {
    pub file_name: Option<String>,
    pub segment_count: Option<u8>,
    pub headers: Vec<(String, String)>,
    pub cookies: Vec<String>,
    pub sha256: Option<String>,
    pub expected: Option<Expected>,
}

impl DownloadItem {
    pub fn new(id: u32, url: String, file_name: Option<String>, output_dir: PathBuf) -> Self {
        Self {
            id,
            url,
            file_name,
            output_dir,
            total_size: None,
            supports_ranges: false,
            etag: None,
            last_modified: None,
            segments: Vec::new(),
            status: DownloadStatus::Queued,
            created_at: unix_now(),
            error_message: None,
            segment_count: None,
            headers: Vec::new(),
            cookies: Vec::new(),
            sha256: None,
            held: false,
            received: 0,
            notice: None,
            expected: None,
        }
    }

    /// The name to show: the known file name, else one from the URL.
    pub fn display_name(&self) -> String {
        self.file_name
            .clone()
            .or_else(|| {
                url::Url::parse(&self.url)
                    .ok()
                    .and_then(|u| crate::probe::file_name_from_url(&u))
            })
            .unwrap_or_else(|| format!("download-{}", self.id))
    }

    /// Where the finished file is (or will be).
    pub fn file_path(&self) -> Option<PathBuf> {
        Some(self.output_dir.join(self.file_name.as_ref()?))
    }

    /// Where the unfinished file is written: `<name>.<id>.part`. The ID keeps
    /// two queued downloads with the same name from sharing one file.
    pub fn part_path(&self) -> Option<PathBuf> {
        let name = self.file_name.as_ref()?;
        Some(self.output_dir.join(format!("{name}.{}.part", self.id)))
    }

    /// Deletes the finished file (if completed) or the `.part` file. A file
    /// that doesn't exist is not an error.
    pub fn delete_files(&self) -> Result<()> {
        let path = match self.status {
            DownloadStatus::Completed => self.file_path(),
            _ => self.part_path(),
        };
        match path.map(std::fs::remove_file) {
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Bytes so far, also when the size is unknown. Use this for showing.
    pub fn bytes_done(&self) -> u64 {
        if self.segments.is_empty() {
            self.received
        } else {
            self.downloaded()
        }
    }

    /// All bytes are in and the SHA-256 is being checked.
    pub fn is_verifying(&self) -> bool {
        self.status == DownloadStatus::Downloading
            && self.sha256.is_some()
            && self.total_size == Some(self.bytes_done())
    }

    /// Bytes on disk so far, counted by segment: what a resume can rely on.
    pub fn downloaded(&self) -> u64 {
        self.segments.iter().map(|s| s.downloaded).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dlm-state-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("state.json")
    }

    fn sample() -> AppState {
        let mut item = DownloadItem::new(1, "https://x.test/a.iso".into(), None, "/tmp".into());
        item.segments.push(Segment {
            index: 0,
            start: 0,
            end: 99,
            downloaded: 40,
        });
        item.status = DownloadStatus::Paused;
        AppState {
            version: 1,
            next_id: 2,
            items: vec![item],
            recent: Vec::new(),
        }
    }

    #[test]
    fn state_missing_file_is_empty() {
        let state = AppState::load(&temp_file("missing")).unwrap();
        assert_eq!(state, AppState::default());
        assert_eq!((state.version, state.next_id), (1, 1));
    }

    #[test]
    fn state_round_trip() {
        let path = temp_file("round");
        sample().save(&path).unwrap();
        assert_eq!(AppState::load(&path).unwrap(), sample());
    }

    #[test]
    fn state_save_is_atomic() {
        let path = temp_file("atomic");
        AppState::default().save(&path).unwrap();
        sample().save(&path).unwrap();
        assert_eq!(AppState::load(&path).unwrap(), sample());
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec!["state.json"]);
    }

    #[test]
    fn old_state_file_loads_with_empty_headers() {
        let path = temp_file("v010");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // An item exactly as dlm v0.1.0 wrote it.
        let text = r#"{"version":1,"next_id":2,"items":[{"id":1,
            "url":"https://x.test/a.iso","file_name":null,"output_dir":"/tmp",
            "total_size":null,"supports_ranges":false,"etag":null,
            "last_modified":null,"segments":[],"status":"Queued",
            "created_at":0,"error_message":null,"segment_count":null}]}"#;
        std::fs::write(&path, text).unwrap();
        let state = AppState::load(&path).unwrap();
        assert!(state.items[0].headers.is_empty());
        assert!(state.items[0].cookies.is_empty());
        assert!(state.recent.is_empty());
    }

    #[test]
    fn old_state_file_loads_not_held() {
        let path = temp_file("v031");
        sample().save(&path).unwrap();
        // The same file as an older dlm wrote it: no `held` at all.
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let item = json["items"][0].as_object_mut().unwrap();
        assert!(item.remove("held").is_some(), "held should be saved");
        std::fs::write(&path, json.to_string()).unwrap();
        assert!(!AppState::load(&path).unwrap().items[0].held);
    }

    #[test]
    fn state_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let path = temp_file("private");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Both files left behind by an older dlm, readable by everyone.
        for file in [path.clone(), path.with_extension("json.tmp")] {
            std::fs::write(&file, "{}").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        sample().save(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn state_rejects_newer_version() {
        let path = temp_file("newer");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = r#"{"version":2,"next_id":1,"items":[]}"#;
        std::fs::write(&path, text).unwrap();
        let err = AppState::load(&path).unwrap_err();
        assert!(err.to_string().contains("version 2"), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn state_save_error_names_the_file() {
        let blocker = temp_file("blocker");
        std::fs::create_dir_all(blocker.parent().unwrap()).unwrap();
        std::fs::write(&blocker, "a file, not a folder").unwrap();
        let path = blocker.join("state.json");
        let err = AppState::default().save(&path).unwrap_err();
        assert!(
            err.to_string().contains(&path.display().to_string()),
            "{err}"
        );
    }

    #[test]
    fn update_item_keeps_changes_made_by_others() {
        let path = temp_file("update");
        sample().save(&path).unwrap();
        // Meanwhile another dlm command adds an item.
        let mut other = AppState::load(&path).unwrap();
        other
            .add("https://x.test/b.iso", None, "/tmp".into(), None)
            .unwrap();
        other.save(&path).unwrap();

        let mut progress = sample().items[0].clone();
        progress.segments[0].downloaded = 90;
        assert!(AppState::update_item(&path, &progress).unwrap());

        let state = AppState::load(&path).unwrap();
        assert_eq!(state.items.len(), 2);
        assert_eq!(state.items[0].segments[0].downloaded, 90);
        assert_eq!(state.next_id, 3);
    }

    #[test]
    fn update_item_does_not_bring_back_removed_items() {
        let path = temp_file("update-removed");
        sample().save(&path).unwrap();
        AppState::default().save(&path).unwrap();
        assert!(!AppState::update_item(&path, &sample().items[0]).unwrap());
        assert!(AppState::load(&path).unwrap().items.is_empty());
    }

    #[test]
    fn update_item_keeps_hold_made_meanwhile() {
        let path = temp_file("update-held");
        sample().save(&path).unwrap();
        // The runner's copy, taken before the user paused the item.
        let mut progress = AppState::load(&path).unwrap().items[0].clone();
        AppState::modify(&path, |state| {
            state.items[0].held = true;
            Ok(())
        })
        .unwrap();

        progress.segments[0].downloaded = 90;
        assert!(AppState::update_item(&path, &progress).unwrap());

        let saved = &AppState::load(&path).unwrap().items[0];
        assert!(saved.held, "saving progress erased the pause");
        assert_eq!(saved.segments[0].downloaded, 90);
    }

    /// Saves `sample()` at a new path and finishes its item, 100 bytes long.
    fn finish_sample(name: &str) -> (PathBuf, DownloadItem) {
        let path = temp_file(name);
        sample().save(&path).unwrap();
        let mut item = sample().items[0].clone();
        item.segments[0].downloaded = 100;
        item.status = DownloadStatus::Completed;
        assert!(AppState::update_item(&path, &item).unwrap());
        (path, item)
    }

    #[test]
    fn finishing_is_remembered() {
        let before = unix_now();
        let (path, _) = finish_sample("finished");
        let recent = AppState::load(&path).unwrap().recent;
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].bytes, 100);
        assert!((before..=unix_now()).contains(&recent[0].at));
    }

    #[test]
    fn progress_is_not_remembered() {
        let path = temp_file("unfinished");
        sample().save(&path).unwrap();
        AppState::update_item(&path, &sample().items[0]).unwrap();
        assert!(AppState::load(&path).unwrap().recent.is_empty());
    }

    #[test]
    fn counted_once_when_saved_twice() {
        let (path, item) = finish_sample("finished-twice");
        AppState::update_item(&path, &item).unwrap();
        assert_eq!(AppState::load(&path).unwrap().recent.len(), 1);
    }

    #[test]
    fn recent_survives_clear_and_remove() {
        let (path, _) = finish_sample("finished-clear");
        let mut state = AppState::load(&path).unwrap();
        assert_eq!(state.clear_completed(), 1);
        assert_eq!(state.recent.len(), 1);
        let mut state = AppState::load(&path).unwrap();
        state.remove(1).unwrap();
        assert_eq!(state.recent.len(), 1);
    }

    #[test]
    fn old_entries_are_dropped() {
        const DAY: u64 = 24 * 60 * 60;
        let now = 100 * DAY;
        let entry = |at| Finished { at, bytes: 1 };
        let mut state = AppState {
            recent: vec![entry(now - 3 * DAY), entry(now - DAY)],
            ..AppState::default()
        };
        state.remember_finished(now, 1);
        assert_eq!(state.recent, [entry(now - DAY), entry(now)]);
    }

    #[test]
    fn a_clock_near_zero_is_no_problem() {
        let mut state = AppState::default();
        state.remember_finished(5, 1);
        assert_eq!(state.recent.len(), 1);
    }

    #[test]
    fn claim_clears_notice() {
        let path = temp_file("claim-notice");
        let mut state = sample();
        state.items[0].notice = Some("from the last attempt".into());
        state.save(&path).unwrap();
        assert_eq!(AppState::claim(&path, 1).unwrap().unwrap().notice, None);
    }

    #[test]
    fn claim_skips_held() {
        let path = temp_file("claim-held");
        let mut state = sample();
        state.items[0].held = true;
        state.save(&path).unwrap();
        assert!(AppState::claim(&path, 1).unwrap().is_none());
        assert_eq!(AppState::load(&path).unwrap(), state);
    }

    #[test]
    fn part_path_is_unique_per_item() {
        let mut a = DownloadItem::new(
            1,
            "https://x.test/a.iso".into(),
            Some("a.iso".into()),
            "/d".into(),
        );
        let b = DownloadItem { id: 2, ..a.clone() };
        assert_ne!(a.part_path(), b.part_path());
        a.file_name = None;
        assert_eq!(a.part_path(), None);
    }

    #[test]
    fn modify_keeps_concurrent_changes() {
        let path = temp_file("concurrent");
        AppState::default().save(&path).unwrap();
        let threads: Vec<_> = (0..8)
            .map(|n| {
                let path = path.clone();
                std::thread::spawn(move || {
                    AppState::modify(&path, |state| {
                        let id =
                            state.add(&format!("https://x.test/{n}"), None, "/tmp".into(), None)?;
                        // Widen the window between load and save.
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        Ok(id)
                    })
                    .unwrap()
                })
            })
            .collect();
        let mut ids: Vec<u32> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        ids.sort_unstable();
        assert_eq!(ids, (1..=8).collect::<Vec<_>>());
        assert_eq!(AppState::load(&path).unwrap().items.len(), 8);
    }

    #[test]
    fn claim_marks_downloading_on_disk() {
        let path = temp_file("claim");
        sample().save(&path).unwrap();
        let item = AppState::claim(&path, 1).unwrap().unwrap();
        assert_eq!(item.status, DownloadStatus::Downloading);
        assert_eq!(
            AppState::load(&path).unwrap().items[0].status,
            DownloadStatus::Downloading
        );
        assert!(AppState::claim(&path, 99).unwrap().is_none());
    }

    #[test]
    fn lock_error_names_the_file() {
        let blocker = temp_file("lock-blocker");
        std::fs::create_dir_all(blocker.parent().unwrap()).unwrap();
        std::fs::write(&blocker, "a file, not a folder").unwrap();
        let path = blocker.join("dlm.lock");
        let err = try_lock(&path).unwrap_err();
        assert!(
            err.to_string().contains(&path.display().to_string()),
            "{err}"
        );
    }

    #[test]
    fn try_lock_is_exclusive() {
        let path = temp_file("lock").with_file_name("dlm.lock");
        let first = try_lock(&path).unwrap();
        assert!(first.is_some());
        assert!(try_lock(&path).unwrap().is_none());
        drop(first);
        assert!(try_lock(&path).unwrap().is_some());
    }

    #[test]
    fn state_reports_corrupt_file() {
        let path = temp_file("corrupt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ not json").unwrap();
        let err = AppState::load(&path).unwrap_err();
        assert!(
            err.to_string().contains(&path.display().to_string()),
            "{err}"
        );
    }
}
