//! Runs before the crate is compiled: checks `tauri.conf.json` and the
//! permissions, and prepares them for `generate_context!`.

fn main() {
    tauri_build::build();
}
