//! What the page can ask for. The work is done elsewhere; these only pass it
//! on, and turn errors into text for the page.
//!
//! `async`: Tauri runs these beside the window, so it doesn't freeze while
//! they wait for something.

use std::sync::Mutex;

use dlm_core::config::{Config, Setting};
use dlm_core::control;
use dlm_core::state::{DownloadItem, DownloadStatus};
use tauri::State;

use crate::actions::{self, FieldError, NewDownload};
use crate::daemon::{self, Env, Problem};
use crate::settings::{self, Settings};
use crate::view::Queue;

/// What the watcher in `main.rs` saw last.
#[derive(Default)]
pub struct Seen {
    pub queue: Mutex<Option<Queue>>,
    pub problem: Mutex<Option<Problem>>,
}

/// Takes `mutex`, also if another thread panicked with it: what is inside is
/// replaced as a whole, so it is never half-written.
pub fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The queue as it is now.
#[tauri::command]
pub fn queue(seen: State<Seen>) -> Queue {
    lock(&seen.queue).clone().unwrap_or_default()
}

#[tauri::command]
pub fn problem(seen: State<Seen>) -> Option<Problem> {
    lock(&seen.problem).clone()
}

#[tauri::command]
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Starts the daemon if nobody downloads the queue.
#[tauri::command(async)]
pub fn start_queue(env: State<Env>) -> Result<(), String> {
    daemon::start(&env)
}

#[tauri::command(async)]
pub fn restart_daemon(env: State<Env>) -> Result<(), String> {
    daemon::restart(&env)
}

/// Lets the service start this window's `dlm` from now on.
#[tauri::command(async)]
pub fn use_this_dlm(env: State<Env>) -> Result<(), String> {
    daemon::repair_service(&env).map_err(|e| format!("{e:#}"))?;
    daemon::restart(&env)
}

#[tauri::command(async)]
pub fn set_autostart(env: State<Env>, on: bool) -> Result<(), String> {
    daemon::set_autostart(&env, on).map_err(|e| format!("{e:#}"))
}

/// Errors name the field they belong to.
#[tauri::command(async)]
pub fn add(env: State<Env>, new: NewDownload) -> Result<u32, Vec<FieldError>> {
    let config = Config::load().map_err(|e| {
        vec![FieldError {
            field: "link",
            text: e.to_string(),
        }]
    })?;
    actions::add(&env.state_file, &config, &new)
}

/// What an action in `control.rs` gave, for the page: only errors matter.
fn done<T>(result: dlm_core::error::Result<T>) -> Result<(), String> {
    result.map(drop).map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn pause(env: State<Env>, id: u32) -> Result<(), String> {
    done(control::pause(&env.state_file, id))
}

#[tauri::command(async)]
pub fn resume(env: State<Env>, id: u32) -> Result<(), String> {
    done(control::resume(&env.state_file, id))
}

#[tauri::command(async)]
pub fn pause_all(env: State<Env>) -> Result<(), String> {
    done(control::pause_all(&env.state_file))
}

#[tauri::command(async)]
pub fn resume_all(env: State<Env>) -> Result<(), String> {
    done(control::resume_all(&env.state_file))
}

#[tauri::command(async)]
pub fn clear(env: State<Env>) -> Result<(), String> {
    done(control::clear(&env.state_file))
}

/// Stops a running download first. Deletes a partial file, never a finished one.
#[tauri::command]
pub async fn remove(env: State<'_, Env>, id: u32) -> Result<(), String> {
    let is_partial = |item: &DownloadItem| item.status != DownloadStatus::Completed;
    done(control::stop_and_remove(&env.state_file, id, is_partial).await)
}

#[tauri::command(async)]
pub fn show_folder(env: State<Env>, id: u32) -> Result<(), String> {
    done(control::show_folder(&env.state_file, id))
}

/// Everything on the Settings page.
#[tauri::command(async)]
pub fn settings(env: State<Env>) -> Result<Settings, String> {
    settings::read(&env).map_err(|e| format!("{e:#}"))
}

#[tauri::command(async)]
pub fn change_setting(env: State<Env>, setting: Setting) -> Result<(), String> {
    settings::change(&env.config_file, setting)
}

/// Lets the service start this window's `dlm`, from the next login on.
#[tauri::command(async)]
pub fn repair_service(env: State<Env>) -> Result<(), String> {
    daemon::repair_service(&env).map_err(|e| format!("{e:#}"))
}

#[tauri::command(async)]
pub fn set_up_browsers(env: State<Env>) -> Result<(), String> {
    settings::set_up_browsers(&env).map_err(|e| format!("{e:#}"))
}
