pub mod add;
pub mod clear;
pub mod config;
pub mod daemon;
pub mod follow;
pub mod get;
pub mod list;
pub mod pause;
pub mod remove;
pub mod resume;
pub mod start;

use std::fs::File;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use dlm_core::lock::{LockKind, lock_holder, take_lock};
use dlm_core::probe::sanitize_file_name;
use dlm_core::request::{parse_cookie, parse_header};
use dlm_core::state::{AppState, DownloadStatus, state_path, try_lock};
use tokio::sync::watch;

/// Where the state file lives.
pub fn state_file() -> Result<PathBuf> {
    state_path().context("could not find your home folder")
}

/// The state file's path and its contents (empty if it doesn't exist yet).
pub fn load_state() -> Result<(PathBuf, AppState)> {
    let path = state_file()?;
    let state = AppState::load(&path)?;
    Ok((path, state))
}

/// Held by `dlm start`, `dlm tui` or `dlm daemon` for its whole run, so only one downloads at a time.
pub fn start_lock_path(state_file: &Path) -> PathBuf {
    state_file.with_file_name("dlm.lock")
}

/// Takes the queue lock for this process, or says which dlm has it. Keep the
/// returned file open for as long as the queue runs.
pub async fn take_queue_lock(state_file: &Path, kind: LockKind) -> Result<File> {
    let path = start_lock_path(state_file);
    if let Some(lock) = take_lock(&path, kind).await? {
        return Ok(lock);
    }
    match lock_holder(&path)? {
        Some(LockKind::Daemon) => bail!("the dlm daemon is already running"),
        Some(LockKind::Tui) => bail!("`dlm tui` is downloading the queue; close it first"),
        Some(LockKind::Start) | None => bail!("another `dlm start` is already running"),
    }
}

/// `--limit` and `--parallel` would do nothing while the daemon downloads.
pub fn reject_overrides(limit: Option<u64>, parallel: Option<u8>) -> Result<()> {
    ensure!(
        limit.is_none() && parallel.is_none(),
        "the daemon is running: set speed_limit or parallel_downloads in the config file and restart it"
    );
    Ok(())
}

/// Whether a `dlm start`, `dlm tui` or `dlm daemon` is downloading the queue right now.
pub fn queue_is_running(state_file: &Path) -> dlm_core::error::Result<bool> {
    Ok(try_lock(&start_lock_path(state_file))?.is_none())
}

/// `1 download`, `2 downloads`.
pub fn downloads(count: usize) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} download{plural}")
}

/// The name to show for item `id`; empty if it doesn't exist.
pub fn name_of(state: &AppState, id: u32) -> String {
    state
        .index_of(id)
        .map(|index| state.items[index].display_name())
        .unwrap_or_default()
}

/// Says how many unfinished items the user has paused; `None` if none.
pub fn held_message(state: &AppState) -> Option<String> {
    let held = state
        .items
        .iter()
        .filter(|i| i.held && i.status != DownloadStatus::Completed)
        .count();
    let (verb, them) = if held == 1 {
        ("is", "it")
    } else {
        ("are", "them")
    };
    (held > 0).then(|| {
        format!(
            "{} {verb} paused. Run `dlm resume` to continue {them}.",
            downloads(held)
        )
    })
}

/// The summary line when `failed` of `total` downloads failed.
pub fn failed_message(failed: usize, total: usize) -> String {
    format!(
        "{failed} of {total} downloads failed. Run `dlm start` to retry, or `dlm remove <id>` to drop one."
    )
}

/// `--name`, made safe; an error if nothing usable is left.
pub fn checked_name(name: Option<String>) -> Result<Option<String>> {
    name.map(|n| sanitize_file_name(&n).with_context(|| format!("invalid file name '{n}'")))
        .transpose()
}

/// A header as `(name, value)`.
type Header = (String, String);

/// `--header` and `--cookie` values, checked. Errors never show a value.
pub fn checked_request(
    headers: &[String],
    cookies: &[String],
) -> Result<(Vec<Header>, Vec<String>)> {
    let headers = headers
        .iter()
        .map(|h| parse_header(h))
        .collect::<Result<_, _>>()?;
    let cookies = cookies
        .iter()
        .map(|c| parse_cookie(c))
        .collect::<Result<_, _>>()?;
    Ok((headers, cookies))
}

/// A flag that turns true when the user presses Ctrl+C.
pub fn cancel_on_ctrl_c() -> watch::Receiver<bool> {
    let (tx, rx) = watch::channel(false);
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = tx.send(true);
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_message_counts_unfinished_items() {
        let mut state = AppState::default();
        for url in ["https://x.test/a", "https://x.test/b", "https://x.test/c"] {
            state.add(url, None, "/tmp".into(), None).unwrap();
        }
        assert_eq!(held_message(&state), None);
        state.items[0].held = true;
        // Finished just before the pause could stop it.
        state.items[2].held = true;
        state.items[2].status = DownloadStatus::Completed;
        assert_eq!(
            held_message(&state).as_deref(),
            Some("1 download is paused. Run `dlm resume` to continue it.")
        );
        state.items[1].held = true;
        assert_eq!(
            held_message(&state).as_deref(),
            Some("2 downloads are paused. Run `dlm resume` to continue them.")
        );
    }
}
