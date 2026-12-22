//! `dlm resume [id]`: undo `dlm pause`, or try a failed download again.

use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
use dlm_core::control;
use dlm_core::state::AppState;

pub fn run(id: Option<u32>) -> Result<ExitCode> {
    let path = super::state_file()?;
    println!("{}", resume(&path, id)?);
    let waiting = !AppState::load(&path)?.pending_ids().is_empty();
    if waiting && !control::queue_is_running(&path)? {
        println!("Run `dlm start` to download.");
    }
    Ok(ExitCode::SUCCESS)
}

/// Resumes item `id`, or every paused and failed item without one, and says so.
pub fn resume(state_file: &Path, id: Option<u32>) -> dlm_core::error::Result<String> {
    let Some(id) = id else {
        let count = control::resume_all(state_file)?;
        return Ok(format!("Resumed {}", super::downloads(count)));
    };
    let change = control::resume(state_file, id)?;
    Ok(if change.changed {
        format!("Resumed #{id}  {}", change.name)
    } else {
        // Queued, downloading, or only interrupted: it needs no resume.
        format!("Nothing to resume: #{id} already downloads with the queue")
    })
}
