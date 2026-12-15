//! `dlm remove <id>`: take a download out of the queue.

use std::process::ExitCode;

use anyhow::Result;

pub fn run(id: u32, delete_file: bool) -> Result<ExitCode> {
    let (path, mut state) = super::load_state()?;
    let item = state.remove(id)?;
    // Delete first: if that fails, the queue is left unchanged.
    if delete_file {
        item.delete_files()?;
    }
    state.save(&path)?;
    println!("Removed #{id}  {}", item.display_name());
    Ok(ExitCode::SUCCESS)
}
