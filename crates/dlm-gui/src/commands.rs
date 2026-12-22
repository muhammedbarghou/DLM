//! What the page can ask for. The work is done elsewhere; these only pass it
//! on, and turn errors into text for the page.

use dlm_core::control::queue_is_running;
use dlm_core::error::{Error, Result};
use dlm_core::state::{AppState, state_path};

use crate::view;

/// The queue as it is now.
#[tauri::command]
pub fn queue() -> std::result::Result<view::Queue, String> {
    read_queue().map_err(|e| e.to_string())
}

fn read_queue() -> Result<view::Queue> {
    let path =
        state_path().ok_or_else(|| Error::State("could not find your home folder".into()))?;
    Ok(view::queue(
        &AppState::load(&path)?,
        queue_is_running(&path)?,
    ))
}

#[tauri::command]
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
