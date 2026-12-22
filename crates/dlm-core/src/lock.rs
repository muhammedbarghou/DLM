//! `dlm.lock`: only one process downloads the queue, and others can see which.
//! `daemon.json`: what the daemon runs with.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::control::queue_lock_path;
use crate::error::Result;
use crate::state::{lock_error, try_lock};

/// Asking who holds the lock takes it for an instant, so one refusal doesn't
/// mean it is really in use: try this often, this far apart.
const ATTEMPTS: u32 = 20;
const RETRY_EVERY: Duration = Duration::from_millis(50);

/// Which command is downloading the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockKind {
    Daemon,
    Start,
    Tui,
}

impl LockKind {
    fn name(self) -> &'static str {
        match self {
            LockKind::Daemon => "daemon",
            LockKind::Start => "start",
            LockKind::Tui => "tui",
        }
    }
}

/// Takes the lock at `path` and writes `kind` into it. `None` if another
/// process still holds it after about a second. The lock lasts as long as
/// the returned file is open.
pub async fn take_lock(path: &Path, kind: LockKind) -> Result<Option<File>> {
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(RETRY_EVERY).await;
        }
        if let Some(mut file) = try_lock(path)? {
            file.set_len(0)
                .and_then(|()| file.write_all(kind.name().as_bytes()))
                .map_err(|e| lock_error(path, e))?;
            return Ok(Some(file));
        }
    }
    Ok(None)
}

/// Who is downloading the queue right now; `None` if nobody is.
pub fn lock_holder(path: &Path) -> Result<Option<LockKind>> {
    if let Some(free) = try_lock(path)? {
        // Forget who had it: an older dlm that takes it next writes nothing.
        free.set_len(0).map_err(|e| lock_error(path, e))?;
        return Ok(None);
    }
    let text = std::fs::read_to_string(path).map_err(|e| lock_error(path, e))?;
    Ok(Some(match text.as_str() {
        "daemon" => LockKind::Daemon,
        "tui" => LockKind::Tui,
        // Older versions write nothing.
        _ => LockKind::Start,
    }))
}

/// What a running daemon was started with. Not in `dlm.lock`, whose exact text
/// older versions compare.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonInfo {
    pub version: String,
    /// `--limit` in bytes per second, if given: it wins over the config file.
    pub limit: Option<u64>,
    /// `--parallel`, if given.
    pub parallel: Option<u8>,
    /// The daemon's process.
    #[serde(default)]
    pub pid: Option<u32>,
}

/// Written by the daemon once it holds the queue lock.
pub fn write_daemon_info(state_file: &Path, info: &DaemonInfo) -> Result<()> {
    let json = serde_json::to_vec(info).map_err(std::io::Error::from)?;
    Ok(std::fs::write(daemon_info_path(state_file), json)?)
}

/// The daemon calls this when it stops. After a crash the file stays, which
/// is no problem: `daemon_info` believes it only while the daemon runs.
pub fn remove_daemon_info(state_file: &Path) {
    let _ = std::fs::remove_file(daemon_info_path(state_file));
}

fn daemon_info_path(state_file: &Path) -> PathBuf {
    state_file.with_file_name("daemon.json")
}

/// What the running daemon was started with. `None` if no daemon runs, or if
/// it is older than this file or has only just started.
pub fn daemon_info(state_file: &Path) -> Result<Option<DaemonInfo>> {
    let lock = queue_lock_path(state_file);
    let info = daemon_info_path(state_file);
    if lock_holder(&lock)? != Some(LockKind::Daemon) {
        return Ok(None);
    }
    // The daemon writes the lock first. An older file is left over from an
    // earlier daemon, and the running one doesn't know this file.
    let changed = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
    if changed(&info) < changed(&lock) {
        return Ok(None);
    }
    let text = std::fs::read_to_string(info).ok();
    Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> DaemonInfo {
        DaemonInfo {
            version: "1.2.3".into(),
            limit: Some(2048),
            parallel: None,
            pid: None,
        }
    }

    /// Writes `info()` and takes the lock as `kind`.
    async fn running(name: &str, kind: LockKind) -> (PathBuf, File) {
        let state = lock_path(name).with_file_name("state.json");
        let lock = take_lock(&queue_lock_path(&state), kind).await.unwrap();
        write_daemon_info(&state, &info()).unwrap();
        (state, lock.unwrap())
    }

    #[tokio::test]
    async fn info_round_trip() {
        let (state, _lock) = running("info", LockKind::Daemon).await;
        assert_eq!(daemon_info(&state).unwrap(), Some(info()));
        remove_daemon_info(&state);
        assert_eq!(daemon_info(&state).unwrap(), None);
        remove_daemon_info(&state); // already gone is fine
    }

    #[tokio::test]
    async fn leftover_info_is_ignored() {
        let (state, lock) = running("info-left", LockKind::Daemon).await;
        drop(lock); // killed: nothing removed the file
        assert_eq!(daemon_info(&state).unwrap(), None);
        let (state, _lock) = running("info-start", LockKind::Start).await;
        assert_eq!(daemon_info(&state).unwrap(), None);
    }

    #[tokio::test]
    async fn info_of_an_earlier_daemon_is_ignored() {
        let (state, lock) = running("info-older", LockKind::Daemon).await;
        drop(lock); // killed
        tokio::time::sleep(Duration::from_millis(50)).await;
        // dlm 0.5.0 starts its daemon: it knows nothing about daemon.json.
        let lock = take_lock(&queue_lock_path(&state), LockKind::Daemon).await;
        assert!(lock.as_ref().unwrap().is_some());
        assert_eq!(daemon_info(&state).unwrap(), None);
    }

    #[tokio::test]
    async fn broken_info_is_none() {
        let (state, _lock) = running("info-broken", LockKind::Daemon).await;
        std::fs::write(state.with_file_name("daemon.json"), "{ not").unwrap();
        assert_eq!(daemon_info(&state).unwrap(), None);
    }
    use crate::state::try_lock;
    use std::time::{Duration, Instant};

    fn lock_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dlm-lock-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("dlm.lock")
    }

    #[tokio::test]
    async fn holder_reports_kind() {
        let path = lock_path("kind");
        // The shortest name last: nothing of a longer one may remain.
        for kind in [LockKind::Daemon, LockKind::Start, LockKind::Tui] {
            let lock = take_lock(&path, kind).await.unwrap();
            assert!(lock.is_some());
            assert_eq!(lock_holder(&path).unwrap(), Some(kind));
        }
    }

    #[tokio::test]
    async fn free_lock_has_no_holder() {
        let path = lock_path("free");
        assert_eq!(lock_holder(&path).unwrap(), None);
        drop(take_lock(&path, LockKind::Daemon).await.unwrap());
        assert_eq!(lock_holder(&path).unwrap(), None);
    }

    #[test]
    fn lock_without_kind_is_start() {
        // dlm 0.3.1 and older write nothing into the file.
        let path = lock_path("old");
        let _lock = try_lock(&path).unwrap().unwrap();
        assert_eq!(lock_holder(&path).unwrap(), Some(LockKind::Start));
    }

    #[tokio::test]
    async fn kind_of_an_earlier_holder_is_forgotten() {
        let path = lock_path("stale");
        drop(take_lock(&path, LockKind::Daemon).await.unwrap());
        assert_eq!(lock_holder(&path).unwrap(), None);
        // An older dlm takes it now and writes nothing.
        let _lock = try_lock(&path).unwrap().unwrap();
        assert_eq!(lock_holder(&path).unwrap(), Some(LockKind::Start));
    }

    #[tokio::test]
    async fn take_lock_waits_out_a_short_probe() {
        let path = lock_path("probe");
        let probe = try_lock(&path).unwrap().unwrap();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            drop(probe);
        });
        assert!(take_lock(&path, LockKind::Start).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn take_lock_gives_up() {
        let path = lock_path("busy");
        let _lock = try_lock(&path).unwrap().unwrap();
        let start = Instant::now();
        assert!(take_lock(&path, LockKind::Start).await.unwrap().is_none());
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
