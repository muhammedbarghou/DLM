//! What a user can do to the queue. The terminal commands, the TUI and the
//! browser extension all go through here, so the rules can't differ.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use tokio::time::{Instant, sleep};

use crate::error::{Error, Result};
use crate::state::{AppState, DownloadItem, DownloadStatus, try_lock};

/// How long to wait for a running download to stop before removing it.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// What pausing or resuming one item did.
#[derive(Debug, PartialEq)]
pub struct Change {
    /// `false`: it already was that way.
    pub changed: bool,
    /// The item's name, for telling the user.
    pub name: String,
}

/// Held by whoever downloads the queue, for its whole run, so only one does.
pub fn queue_lock_path(state_file: &Path) -> PathBuf {
    state_file.with_file_name("dlm.lock")
}

/// Whether a `dlm start`, `dlm tui` or `dlm daemon` is downloading the queue right now.
pub fn queue_is_running(state_file: &Path) -> Result<bool> {
    Ok(try_lock(&queue_lock_path(state_file))?.is_none())
}

/// Pauses item `id` until it is resumed.
pub fn pause(state_file: &Path, id: u32) -> Result<Change> {
    AppState::modify(state_file, |state| {
        let running = queue_is_running(state_file)?;
        let changed = state.hold(id, running)?;
        Ok(change(state, id, changed))
    })
}

/// Pauses every unfinished item; returns how many changed.
pub fn pause_all(state_file: &Path) -> Result<usize> {
    AppState::modify(state_file, |state| {
        Ok(state.hold_all(queue_is_running(state_file)?))
    })
}

/// Lets a paused item continue, or tries a failed one again.
pub fn resume(state_file: &Path, id: u32) -> Result<Change> {
    AppState::modify(state_file, |state| {
        let changed = state.release(id)?;
        Ok(change(state, id, changed))
    })
}

/// Resumes every paused and failed item; returns how many changed.
pub fn resume_all(state_file: &Path) -> Result<usize> {
    AppState::modify(state_file, |state| Ok(state.release_all()))
}

fn change(state: &AppState, id: u32, changed: bool) -> Change {
    let item = state.items.iter().find(|i| i.id == id);
    Change {
        changed,
        name: item.map(DownloadItem::display_name).unwrap_or_default(),
    }
}

/// Removes item `id`, and its files if `delete` says so. Refused with
/// `Error::Busy` while it is downloading.
pub fn remove(
    state_file: &Path,
    id: u32,
    delete: impl Fn(&DownloadItem) -> bool,
) -> Result<DownloadItem> {
    AppState::modify(state_file, |state| {
        let index = state.index_of(id).ok_or(Error::NotFound(id))?;
        // A `Downloading` item while nobody runs the queue was left by a crash.
        if state.items[index].status == DownloadStatus::Downloading && queue_is_running(state_file)?
        {
            return Err(Error::Busy(if state.items[index].held {
                format!("#{id} is still stopping; try again in a moment")
            } else {
                format!("#{id} is downloading now; run `dlm pause {id}` first")
            }));
        }
        let item = state.remove(id)?;
        // Delete before saving: if that fails, the queue is left unchanged.
        if delete(&item) {
            item.delete_files()?;
        }
        Ok(item)
    })
}

/// Takes item `id` out of the queue, stopping it first if it is downloading.
/// Deletes its partial or finished file if `delete` says so.
pub async fn stop_and_remove(
    state_file: &Path,
    id: u32,
    delete: impl Fn(&DownloadItem) -> bool,
) -> Result<()> {
    // Held, the queue can't start it meanwhile. An error means it is already
    // completed or gone, which `remove` below handles.
    let _ = pause(state_file, id);
    let deadline = Instant::now() + STOP_TIMEOUT;
    loop {
        match remove(state_file, id, &delete) {
            Err(Error::Busy(_)) if Instant::now() < deadline => {
                sleep(Duration::from_millis(100)).await;
            }
            result => return result.map(drop),
        }
    }
}

/// Forgets completed downloads; returns how many. Their files stay.
pub fn clear(state_file: &Path) -> Result<usize> {
    AppState::modify(state_file, |state| Ok(state.clear_completed()))
}

/// Opens the folder of item `id` in the file manager. Never the file itself.
pub fn show_folder(state_file: &Path, id: u32) -> Result<()> {
    let state = AppState::load(state_file)?;
    let index = state.index_of(id).ok_or(Error::NotFound(id))?;
    let folder = &state.items[index].output_dir;
    if !folder.is_dir() {
        return Err(Error::ShowFolder(format!(
            "{} doesn't exist",
            folder.display()
        )));
    }
    // Silent: for the browser extension, stdout carries only messages.
    let mut opener = Command::new("xdg-open")
        .arg(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            Error::ShowFolder(format!("could not start xdg-open to show the folder: {e}"))
        })?;
    // Somebody has to wait for its end, or it stays in the process list for as
    // long as this program runs.
    std::thread::spawn(move || opener.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder with a queue of `count` items named `1.iso`, `2.iso`, …
    fn queue(name: &str, count: u32) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dlm-control-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = AppState::default();
        for n in 1..=count {
            let file = Some(format!("{n}.iso"));
            state
                .add("https://x.test/f", file, dir.clone(), None)
                .unwrap();
        }
        let path = dir.join("state.json");
        state.save(&path).unwrap();
        path
    }

    fn set_status(path: &Path, id: u32, status: DownloadStatus) {
        AppState::modify(path, |state| {
            let index = state.index_of(id).unwrap();
            state.items[index].status = status;
            Ok(())
        })
        .unwrap();
    }

    fn load(path: &Path) -> AppState {
        AppState::load(path).unwrap()
    }

    #[test]
    fn pause_and_resume_say_what_changed() {
        let path = queue("pause", 1);
        let change = |changed| Change {
            changed,
            name: "1.iso".into(),
        };
        assert_eq!(pause(&path, 1).unwrap(), change(true));
        assert!(load(&path).items[0].held);
        assert_eq!(pause(&path, 1).unwrap(), change(false));
        assert_eq!(resume(&path, 1).unwrap(), change(true));
        assert_eq!(load(&path).items[0].status, DownloadStatus::Queued);
        assert_eq!(resume(&path, 1).unwrap(), change(false));
        assert!(matches!(pause(&path, 9), Err(Error::NotFound(9))));
        assert!(matches!(resume(&path, 9), Err(Error::NotFound(9))));
    }

    #[test]
    fn pause_all_and_resume_all_count() {
        let path = queue("all", 3);
        set_status(&path, 2, DownloadStatus::Completed);
        assert_eq!(pause_all(&path).unwrap(), 2);
        assert_eq!(resume_all(&path).unwrap(), 2);
    }

    #[test]
    fn remove_refuses_a_running_item() {
        let path = queue("busy", 1);
        set_status(&path, 1, DownloadStatus::Downloading);
        let lock = try_lock(&queue_lock_path(&path)).unwrap().unwrap();
        assert!(queue_is_running(&path).unwrap());
        assert!(matches!(remove(&path, 1, |_| false), Err(Error::Busy(_))));
        assert_eq!(load(&path).items.len(), 1);

        drop(lock); // now it was only left behind by a crash
        assert!(!queue_is_running(&path).unwrap());
        assert_eq!(remove(&path, 1, |_| false).unwrap().id, 1);
        assert!(load(&path).items.is_empty());
    }

    #[test]
    fn remove_deletes_only_if_asked() {
        let path = queue("delete", 2);
        let parts: Vec<_> = load(&path)
            .items
            .iter()
            .map(|i| i.part_path().unwrap())
            .collect();
        for part in &parts {
            std::fs::write(part, "x").unwrap();
        }
        remove(&path, 1, |_| false).unwrap();
        remove(&path, 2, |_| true).unwrap();
        assert!(parts[0].exists());
        assert!(!parts[1].exists());
    }

    #[test]
    fn show_folder_needs_a_folder() {
        let path = queue("folder", 1);
        AppState::modify(&path, |state| {
            state.items[0].output_dir = "/no/such/folder".into();
            Ok(())
        })
        .unwrap();
        let error = show_folder(&path, 1).unwrap_err().to_string();
        assert_eq!(error, "/no/such/folder doesn't exist");
    }
}
