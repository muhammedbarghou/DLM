//! `dlm remove <id>`: take a download out of the queue.

use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
use dlm_core::error::Error;
use dlm_core::state::{AppState, DownloadItem, DownloadStatus, try_lock};

pub fn run(id: u32, delete_file: bool) -> Result<ExitCode> {
    let item = remove(&super::state_file()?, id, |_| delete_file)?;
    println!("Removed #{id}  {}", item.display_name());
    Ok(ExitCode::SUCCESS)
}

/// Removes item `id`, and its files if `delete` says so. Refused with
/// `Error::Busy` while it is downloading.
pub fn remove(
    state_file: &Path,
    id: u32,
    delete: impl Fn(&DownloadItem) -> bool,
) -> dlm_core::error::Result<DownloadItem> {
    let start_lock = super::start_lock_path(state_file);
    AppState::modify(state_file, |state| {
        let index = state.index_of(id).ok_or(Error::NotFound(id))?;
        // A `Downloading` item with no `dlm start` running was left by a crash.
        if state.items[index].status == DownloadStatus::Downloading
            && try_lock(&start_lock)?.is_none()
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
