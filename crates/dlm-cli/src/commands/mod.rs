pub mod add;
pub mod clear;
pub mod config;
pub mod get;
pub mod list;
pub mod remove;
pub mod start;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use dlm_core::probe::sanitize_file_name;
use dlm_core::request::{parse_cookie, parse_header};
use dlm_core::state::{AppState, state_path};
use tokio::sync::watch;

/// Where the state file lives.
pub fn state_file() -> Result<PathBuf> {
    state_path().context("could not find your home folder")
}

/// The state file's path and its contents (empty if it doesn't exist yet).
pub fn load_state() -> Result<(PathBuf, AppState)> {
    let path = state_file()?;
    let state = AppState::load(&path)?;
    Ok((path, state))
}

/// Held by `dlm start` for its whole run, so only one downloads at a time.
pub fn start_lock_path(state_file: &Path) -> PathBuf {
    state_file.with_file_name("dlm.lock")
}

/// `--name`, made safe; an error if nothing usable is left.
pub fn checked_name(name: Option<String>) -> Result<Option<String>> {
    name.map(|n| sanitize_file_name(&n).with_context(|| format!("invalid file name '{n}'")))
        .transpose()
}

/// A header as `(name, value)`.
type Header = (String, String);

/// `--header` and `--cookie` values, checked. Errors never show a value.
pub fn checked_request(
    headers: &[String],
    cookies: &[String],
) -> Result<(Vec<Header>, Vec<String>)> {
    let headers = headers
        .iter()
        .map(|h| parse_header(h))
        .collect::<Result<_, _>>()?;
    let cookies = cookies
        .iter()
        .map(|c| parse_cookie(c))
        .collect::<Result<_, _>>()?;
    Ok((headers, cookies))
}

/// A flag that turns true when the user presses Ctrl+C.
pub fn cancel_on_ctrl_c() -> watch::Receiver<bool> {
    let (tx, rx) = watch::channel(false);
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = tx.send(true);
        }
    });
    rx
}
