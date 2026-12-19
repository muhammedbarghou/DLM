//! `dlm resume [id]`: undo `dlm pause`, or try a failed download again.

use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
use dlm_core::state::AppState;

pub fn run(id: Option<u32>) -> Result<ExitCode> {
    let path = super::state_file()?;
    println!("{}", resume(&path, id)?);
    let waiting = !AppState::load(&path)?.pending_ids().is_empty();
    if waiting && !super::queue_is_running(&path)? {
        println!("Run `dlm start` to download.");
    }
    Ok(ExitCode::SUCCESS)
}

/// Resumes item `id`, or every paused and failed item without one, and says so.
pub fn resume(state_file: &Path, id: Option<u32>) -> dlm_core::error::Result<String> {
    AppState::modify(state_file, |state| {
        Ok(match id {
            None => format!("Resumed {}", super::downloads(state.release_all())),
            Some(id) if state.release(id)? => {
                format!("Resumed #{id}  {}", super::name_of(state, id))
            }
            // Queued, downloading, or only interrupted: it needs no resume.
            Some(id) => format!("Nothing to resume: #{id} already downloads with the queue"),
        })
    })
}
