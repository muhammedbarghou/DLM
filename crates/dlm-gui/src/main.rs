//! dlm's desktop window. The page in `ui/` is what you see; this is the part
//! behind it. It never downloads anything itself: the daemon does.

mod commands;
mod view;

use tauri::{AppHandle, Manager};

fn main() -> anyhow::Result<()> {
    tauri::Builder::default()
        // Must be the first plugin: a second start ends here.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _dir| {
            show_window(app);
        }))
        .invoke_handler(tauri::generate_handler![commands::queue])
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
