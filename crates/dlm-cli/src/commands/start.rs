//! `dlm start`: download everything in the queue, several items at once.

use std::process::ExitCode;

use anyhow::{Context, Result};
use dlm_core::config::Config;
use dlm_core::limit::RateLimiter;
use dlm_core::probe::build_client;
use dlm_core::runner::{RunOptions, run_queue};
use dlm_core::state::{AppState, try_lock};
use tokio::sync::mpsc;

use crate::StartArgs;
use crate::ui;

pub async fn run(args: StartArgs) -> Result<ExitCode> {
    let config = Config::load()?;
    let path = super::state_file()?;
    // Held until this function returns; the OS releases it if dlm dies.
    let _running = try_lock(&super::start_lock_path(&path))?
        .context("another `dlm start` is already running")?;
    let state = AppState::load(&path)?;
    if state.pending_ids().is_empty() {
        let text = super::held_message(&state);
        println!("{}", text.as_deref().unwrap_or("Nothing to download"));
        return Ok(ExitCode::SUCCESS);
    }
    let client = build_client(&config)?;
    let options = RunOptions {
        parallel: args.parallel.unwrap_or(config.parallel_downloads),
        // One limiter for the whole run: the limit is the total speed.
        limiter: RateLimiter::new(args.limit.or(config.speed_limit_bytes())),
        keep_running: None,
    };
    let (events, rx) = mpsc::unbounded_channel();
    let bars = ui::show_queue_progress(rx);
    let cancel = super::cancel_on_ctrl_c();
    // `events` moves in and is dropped when the run ends, which stops the bars.
    let summary = run_queue(client, path.clone(), config, options, events, cancel).await;
    bars.await?;
    let summary = summary?;

    if summary.failed > 0 {
        eprintln!(
            "{} of {} downloads failed. Run `dlm start` to retry, or `dlm remove <id>` to drop one.",
            summary.failed,
            summary.completed + summary.failed
        );
    }
    // Ctrl+C wins over failures: exit 130 even if something also failed.
    if summary.paused {
        eprintln!("Paused. Progress saved. Run `dlm start` to resume.");
        return Ok(ExitCode::from(130));
    }
    if let Some(text) = super::held_message(&AppState::load(&path)?) {
        eprintln!("{text}");
    }
    if summary.failed > 0 {
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}
