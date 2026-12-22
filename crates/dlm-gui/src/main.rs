//! dlm's desktop window. The page in `ui/` is what you see; this is the part
//! behind it. It never downloads anything itself: the daemon does.

mod commands;
mod view;

use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};

/// How often to look whether the queue changed.
const WATCH_EVERY: Duration = Duration::from_millis(500);

fn main() -> anyhow::Result<()> {
    tauri::Builder::default()
        // Must be the first plugin: a second start ends here.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _dir| {
            show_window(app);
        }))
        .invoke_handler(tauri::generate_handler![commands::queue, commands::version])
        .setup(|app| {
            let app = app.handle().clone();
            std::thread::spawn(move || watch(&app));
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

/// Tells the page about every change in the queue, for as long as dlm runs.
fn watch(app: &AppHandle) {
    let mut last = None;
    loop {
        // Unreadable for a moment, for example while the disk is full: the
        // page keeps what it has.
        if let Ok(queue) = commands::queue()
            && last.as_ref() != Some(&queue)
        {
            // An error means the window is closing.
            let _ = app.emit("queue", &queue);
            last = Some(queue);
        }
        std::thread::sleep(WATCH_EVERY);
    }
}
