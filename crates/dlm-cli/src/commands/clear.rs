//! `dlm clear`: forget completed downloads (files stay on disk).

use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
use dlm_core::state::AppState;

pub fn run() -> Result<ExitCode> {
    let cleared = clear(&super::state_file()?)?;
    let plural = if cleared == 1 { "" } else { "s" };
    println!("Cleared {cleared} completed download{plural}");
    Ok(ExitCode::SUCCESS)
}

/// Forgets completed downloads; returns how many.
pub fn clear(state_file: &Path) -> dlm_core::error::Result<usize> {
    AppState::modify(state_file, |state| Ok(state.clear_completed()))
}
