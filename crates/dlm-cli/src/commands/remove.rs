//! `dlm remove <id>`: take a download out of the queue.

use std::process::ExitCode;

use anyhow::Result;
use dlm_core::error::Error;
use dlm_core::state::{AppState, DownloadStatus, try_lock};

pub fn run(id: u32, delete_file: bool) -> Result<ExitCode> {
    let path = super::state_file()?;
    let start_lock = super::start_lock_path(&path);
    let item = AppState::modify(&path, |state| {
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
        if delete_file {
            item.delete_files()?;
        }
        Ok(item)
    })?;
    println!("Removed #{id}  {}", item.display_name());
    Ok(ExitCode::SUCCESS)
}
