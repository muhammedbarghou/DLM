//! `dlm clear`: forget completed downloads (files stay on disk).

use std::process::ExitCode;

use anyhow::Result;
use dlm_core::control;

pub fn run() -> Result<ExitCode> {
    let cleared = control::clear(&super::state_file()?)?;
    let plural = if cleared == 1 { "" } else { "s" };
    println!("Cleared {cleared} completed download{plural}");
    Ok(ExitCode::SUCCESS)
}
