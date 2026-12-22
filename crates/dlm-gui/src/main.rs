//! dlm's desktop window. The page in `ui/` is what you see; this is the part
//! behind it. It never downloads anything itself: the daemon does.

mod actions;
mod commands;
mod daemon;
mod settings;
mod view;

use std::sync::Mutex;
use std::time::Duration;

use dlm_core::control::queue_is_running;
use dlm_core::state::AppState;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use commands::{Seen, lock};
use daemon::{Env, Watcher};

/// How often to look whether the queue changed.
const WATCH_EVERY: Duration = Duration::from_millis(500);

fn main() -> anyhow::Result<()> {
    let env = Env::of_this_computer()?;
    tauri::Builder::default()
        // Must be the first plugin: a second start ends here.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _dir| {
            show_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .manage(Seen::default())
        .manage(env.clone())
        .invoke_handler(tauri::generate_handler![
            commands::queue,
            commands::problem,
            commands::version,
            commands::start_queue,
            commands::restart_daemon,
            commands::use_this_dlm,
            commands::settings,
            commands::change_setting,
            commands::repair_service,
            commands::set_up_browsers,
            commands::set_autostart,
            commands::add,
            commands::pause,
            commands::resume,
            commands::pause_all,
            commands::resume_all,
            commands::clear,
            commands::remove,
            commands::show_folder,
        ])
        .setup(|app| {
            let app = app.handle().clone();
            std::thread::spawn(move || watch(&app, env));
            Ok(())
        })
        .run(tauri::generate_context!())?;
    Ok(())
}

/// Brings the open window to the front.
fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        // If one of these fails, the window is still there to click on.
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Tells the page about every change in the queue, and when something is
/// wrong with the downloading, for as long as the window is open.
fn watch(app: &AppHandle, env: Env) {
    let seen = app.state::<Seen>();
    let state_file = env.state_file.clone();
    let mut watcher = Watcher::new(env);
    let mut problem = None;
    let mut running = false;
    let mut look_who_runs = true;
    loop {
        let state = AppState::load(&state_file);
        // Asking takes the lock for an instant, so not on every round.
        if look_who_runs {
            running = queue_is_running(&state_file).unwrap_or(running);
            problem = watcher.check(&state);
        }
        look_who_runs = !look_who_runs;
        // Unreadable: the page keeps what it has, and the bar says why.
        if let Ok(state) = &state {
            tell(app, "queue", &seen.queue, Some(view::queue(state, running)));
        }
        tell(app, "problem", &seen.problem, problem.clone());
        std::thread::sleep(WATCH_EVERY);
    }
}

/// Remembers `new` in `last`, and sends it to the page if it differs.
fn tell<T: PartialEq + Serialize + Clone>(
    app: &AppHandle,
    event: &str,
    last: &Mutex<Option<T>>,
    new: Option<T>,
) {
    let mut last = lock(last);
    if *last != new {
        last.clone_from(&new);
        drop(last);
        // An error means the window is closing.
        let _ = app.emit(event, new);
    }
}
