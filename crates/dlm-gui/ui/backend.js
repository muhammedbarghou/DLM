// The only file that talks to Rust. The page tests replace it.

const tauri = window.__TAURI__;

/** Runs a command from `commands.rs`; fails with its error text. */
export const call = (command, args) => tauri.core.invoke(command, args);

/** Calls `handler` each time Rust sends `event`. */
export const on = (event, handler) => tauri.event.listen(event, ({ payload }) => handler(payload));

/** Asks the user for a folder; `null` if they cancel. */
export const chooseFolder = () => tauri.dialog.open({ directory: true, title: "Folder for this download" });

export const appWindow = tauri.window.getCurrentWindow();
