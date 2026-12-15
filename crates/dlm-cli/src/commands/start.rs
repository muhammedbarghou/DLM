//! `dlm start`: download everything in the queue, one item at a time.

use std::process::ExitCode;

use anyhow::{Context, Result};
use dlm_core::config::Config;
use dlm_core::downloader::{Outcome, download};
use dlm_core::probe::build_client;
use tokio::sync::mpsc;

use crate::ui;

pub async fn run() -> Result<ExitCode> {
    let config = Config::load()?;
    let (path, mut state) = super::load_state()?;
    let ids = state.pending_ids();
    if ids.is_empty() {
        println!("Nothing to download");
        return Ok(ExitCode::SUCCESS);
    }
    let client = build_client(&config)?;
    let cancel = super::cancel_on_ctrl_c();
    let mut failed = 0;

    for (n, id) in ids.iter().enumerate() {
        let index = state
            .index_of(*id)
            .context("queue changed while starting")?;
        let mut item = state.items[index].clone();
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
            &mut |progress| {
                state.items[index] = progress.clone();
                state.save(&path)
            },
        )
        .await;
        drop(events);
        bar.await?;
        state.items[index] = item;
        state.save(&path)?;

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
            "{failed} of {} downloads failed. See `dlm list`.",
            ids.len()
        );
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}
