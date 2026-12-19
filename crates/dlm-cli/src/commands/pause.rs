//! `dlm pause [id]`: stop downloads until `dlm resume`.

use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
use dlm_core::state::AppState;

pub fn run(id: Option<u32>) -> Result<ExitCode> {
    println!("{}", pause(&super::state_file()?, id)?);
    Ok(ExitCode::SUCCESS)
}

/// Pauses item `id`, or every unfinished item without one, and says so.
pub fn pause(state_file: &Path, id: Option<u32>) -> dlm_core::error::Result<String> {
    AppState::modify(state_file, |state| {
        let running = super::queue_is_running(state_file)?;
        Ok(match id {
            None => format!("Paused {}", super::downloads(state.hold_all(running))),
            Some(id) if state.hold(id, running)? => {
                format!("Paused #{id}  {}", super::name_of(state, id))
            }
            Some(id) => format!("#{id} is already paused"),
        })
    })
}
