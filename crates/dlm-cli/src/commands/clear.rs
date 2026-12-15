//! `dlm clear`: forget completed downloads (files stay on disk).

use std::process::ExitCode;

use anyhow::Result;
use dlm_core::state::AppState;

pub fn run() -> Result<ExitCode> {
    let cleared = AppState::modify(&super::state_file()?, |state| Ok(state.clear_completed()))?;
    let plural = if cleared == 1 { "" } else { "s" };
    println!("Cleared {cleared} completed download{plural}");
    Ok(ExitCode::SUCCESS)
}
