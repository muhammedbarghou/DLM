//! `dlm start`: download everything in the queue, one item at a time.

use std::process::ExitCode;

use anyhow::{Context, Result};
use dlm_core::config::Config;
use dlm_core::downloader::{Outcome, download};
use dlm_core::probe::build_client;
use dlm_core::state::{AppState, try_lock};
use tokio::sync::mpsc;

use crate::ui;

pub async fn run() -> Result<ExitCode> {
    let config = Config::load()?;
    let path = super::state_file()?;
    // Held until this function returns; the OS releases it if dlm dies.
    let _running = try_lock(&super::start_lock_path(&path))?
        .context("another `dlm start` is already running")?;
    let state = AppState::load(&path)?;
    let ids = state.pending_ids();
    if ids.is_empty() {
        println!("Nothing to download");
        return Ok(ExitCode::SUCCESS);
    }
    let client = build_client(&config)?;
    let cancel = super::cancel_on_ctrl_c();
    let mut failed = 0;

    for (n, id) in ids.iter().enumerate() {
        // Re-read: `dlm add`/`remove`/`clear` may have changed the queue meanwhile.
        let (_, current) = super::load_state()?;
        let Some(index) = current.index_of(*id) else {
            continue; // removed while waiting its turn
        };
        let mut item = current.items[index].clone();
        let mut item_config = config.clone();
        if let Some(segments) = item.segment_count {
            item_config.segments = segments;
        }
        let (events, rx) = mpsc::unbounded_channel();
        let bar = ui::show_progress(rx, format!("[{}/{}] ", n + 1, ids.len()));

        let result = download(
            &client,
            &mut item,
            &item_config,
            &events,
            cancel.clone(),
            // Save only this item, so other commands' changes survive.
            &mut |progress| AppState::update_item(&path, progress).map(|_| ()),
        )
        .await;
        drop(events);
        bar.await?;
        AppState::update_item(&path, &item)?;

        match result {
            Ok(Outcome::Completed(_)) => {}
            Ok(Outcome::Paused) => {
                eprintln!("Paused. Progress saved. Run `dlm start` to resume.");
                return Ok(ExitCode::from(130));
            }
            Err(e) => {
                eprintln!("#{id} failed: {e}");
                failed += 1;
            }
        }
    }

    if failed > 0 {
        eprintln!(
            "{failed} of {} downloads failed. Run `dlm start` to retry, or `dlm remove <id>` to drop one.",
            ids.len()
        );
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}
