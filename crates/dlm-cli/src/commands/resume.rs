//! `dlm resume [id]`: undo `dlm pause`, or try a failed download again.

use std::process::ExitCode;

use anyhow::Result;
use dlm_core::state::AppState;

/// Resumes item `id`, or every paused and failed item without one.
pub fn run(id: Option<u32>) -> Result<ExitCode> {
    let path = super::state_file()?;
    let (text, needs_start) = AppState::modify(&path, |state| {
        let text = match id {
            None => format!("Resumed {}", super::downloads(state.release_all())),
            Some(id) if state.release(id)? => {
                format!("Resumed #{id}  {}", super::name_of(state, id))
            }
            // Queued, downloading, or only interrupted: it needs no resume.
            Some(id) => format!("Nothing to resume: #{id} already downloads with the queue"),
        };
        let waiting = !state.pending_ids().is_empty();
        Ok((text, waiting && !super::queue_is_running(&path)?))
    })?;
    println!("{text}");
    if needs_start {
        println!("Run `dlm start` to download.");
    }
    Ok(ExitCode::SUCCESS)
}
