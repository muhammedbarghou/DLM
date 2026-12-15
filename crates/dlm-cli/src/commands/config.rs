//! `dlm config path`: show where the config file lives.

use std::process::ExitCode;

use anyhow::{Context, Result};

pub fn path() -> Result<ExitCode> {
    let path = dlm_core::config::config_path().context("could not find your home folder")?;
    println!("{}", path.display());
    Ok(ExitCode::SUCCESS)
}
