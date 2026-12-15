pub mod add;
pub mod clear;
pub mod config;
pub mod get;
pub mod list;
pub mod remove;

use std::path::PathBuf;

use anyhow::{Context, Result};
use dlm_core::probe::sanitize_file_name;
use dlm_core::state::{AppState, state_path};

/// The state file's path and its contents (empty if it doesn't exist yet).
pub fn load_state() -> Result<(PathBuf, AppState)> {
    let path = state_path().context("could not find your home folder")?;
    let state = AppState::load(&path)?;
    Ok((path, state))
}

/// `--name`, made safe; an error if nothing usable is left.
pub fn checked_name(name: Option<String>) -> Result<Option<String>> {
    name.map(|n| sanitize_file_name(&n).with_context(|| format!("invalid file name '{n}'")))
        .transpose()
}
