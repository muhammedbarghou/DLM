//! `dlm pause [id]`: stop downloads until `dlm resume`.

use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
use dlm_core::control;

pub fn run(id: Option<u32>) -> Result<ExitCode> {
    println!("{}", pause(&super::state_file()?, id)?);
    Ok(ExitCode::SUCCESS)
}

/// Pauses item `id`, or every unfinished item without one, and says so.
pub fn pause(state_file: &Path, id: Option<u32>) -> dlm_core::error::Result<String> {
    let Some(id) = id else {
        let count = control::pause_all(state_file)?;
        return Ok(format!("Paused {}", super::downloads(count)));
    };
    let change = control::pause(state_file, id)?;
    Ok(if change.changed {
        format!("Paused #{id}  {}", change.name)
    } else {
        format!("#{id} is already paused")
    })
}
