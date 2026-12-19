//! `dlm.lock`: only one process downloads the queue, and others can see which.

use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::try_lock;
    use std::path::PathBuf;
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
