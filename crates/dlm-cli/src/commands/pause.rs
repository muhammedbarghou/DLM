//! `dlm pause [id]`: stop downloads until `dlm resume`.

use std::process::ExitCode;

use anyhow::Result;
use dlm_core::state::AppState;

/// Pauses item `id`, or every unfinished item without one.
pub fn run(id: Option<u32>) -> Result<ExitCode> {
    let path = super::state_file()?;
    let text = AppState::modify(&path, |state| {
        let running = super::queue_is_running(&path)?;
        Ok(match id {
            None => format!("Paused {}", super::downloads(state.hold_all(running))),
            Some(id) if state.hold(id, running)? => {
                format!("Paused #{id}  {}", super::name_of(state, id))
            }
            Some(id) => format!("#{id} is already paused"),
        })
    })?;
    println!("{text}");
    Ok(ExitCode::SUCCESS)
}
