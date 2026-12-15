//! `dlm clear`: forget completed downloads (files stay on disk).

use std::process::ExitCode;

use anyhow::Result;

pub fn run() -> Result<ExitCode> {
    let (path, mut state) = super::load_state()?;
    let cleared = state.clear_completed();
    state.save(&path)?;
    let plural = if cleared == 1 { "" } else { "s" };
    println!("Cleared {cleared} completed download{plural}");
    Ok(ExitCode::SUCCESS)
}
