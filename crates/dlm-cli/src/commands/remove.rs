//! `dlm remove <id>`: take a download out of the queue.

use std::process::ExitCode;

use anyhow::Result;
use dlm_core::control;

pub fn run(id: u32, delete_file: bool) -> Result<ExitCode> {
    let item = control::remove(&super::state_file()?, id, |_| delete_file)?;
    println!("Removed #{id}  {}", item.display_name());
    Ok(ExitCode::SUCCESS)
}
