//! What the page can ask for. The work is done elsewhere; these only pass it
//! on, and turn errors into text for the page.
//!
//! `async`: Tauri runs these beside the window, so it doesn't freeze while
//! they wait for something.

use std::sync::Mutex;

use tauri::State;

use crate::daemon::{self, Autostart, Env, Problem};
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
pub fn autostart(env: State<Env>) -> Autostart {
    daemon::autostart(&env)
}

#[tauri::command(async)]
pub fn set_autostart(env: State<Env>, on: bool) -> Result<(), String> {
    daemon::set_autostart(&env, on).map_err(|e| format!("{e:#}"))
}
