//! `dlm start`: download everything in the queue, one item at a time.

use std::process::ExitCode;

use anyhow::{Context, Result};
use dlm_core::config::Config;
use dlm_core::downloader::{Outcome, download};
use dlm_core::limit::RateLimiter;
use dlm_core::probe::build_client;
use dlm_core::state::{AppState, try_lock};
use tokio::sync::mpsc;

use crate::StartArgs;
use crate::ui;

pub async fn run(args: StartArgs) -> Result<ExitCode> {
    // shortcut: --parallel is parsed but items still run one at a time until the queue runner lands (v1.x Task 5).
    let StartArgs { limit, parallel: _ } = args;
    let config = Config::load()?;
    // One limiter for the whole run: the limit is the total speed.
    let limiter = RateLimiter::new(limit.or(config.speed_limit_bytes()));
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
        // Mark it Downloading on disk first, so `dlm remove` refuses it from
        // now on. `None`: it was removed while waiting its turn.
        let Some(mut item) = AppState::claim(&path, *id)? else {
            continue;
        };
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
            &limiter,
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
