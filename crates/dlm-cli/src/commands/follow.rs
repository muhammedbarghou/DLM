//! `dlm start` while the daemon runs: show its downloads until they are done.

use std::collections::HashSet;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Result, ensure};
use dlm_core::follow::changes;
use dlm_core::lock::{LockKind, lock_holder};
use dlm_core::state::{AppState, DownloadItem, DownloadStatus};
use tokio::sync::mpsc;

use crate::StartArgs;
use crate::ui;

/// How often the state file is read; the daemon saves progress as often.
const TICK: Duration = Duration::from_millis(500);

/// Why the view closed.
enum End {
    Done,
    Closed,
    DaemonStopped,
}

pub async fn run(args: StartArgs) -> Result<ExitCode> {
    ensure!(
        args.limit.is_none() && args.parallel.is_none(),
        "the daemon is running: set speed_limit or parallel_downloads in the config file and restart it"
    );
    let path = super::state_file()?;
    let lock_path = super::start_lock_path(&path);
    // As without the daemon, `dlm start` gives failed items another try.
    let mut old = AppState::modify(&path, |state| {
        let failed: Vec<u32> = state
            .items
            .iter()
            .filter(|i| i.status == DownloadStatus::Failed && !i.held)
            .map(|i| i.id)
            .collect();
        for id in failed {
            state.release(id)?;
        }
        Ok(state.clone())
    })?;
    if !old.items.iter().any(is_active) {
        let text = super::held_message(&old);
        println!("{}", text.as_deref().unwrap_or("Nothing to download"));
        return Ok(ExitCode::SUCCESS);
    }

    let (events, rx) = mpsc::unbounded_channel();
    let bars = ui::show_queue_progress(rx);
    let mut cancel = super::cancel_on_ctrl_c();
    // Items this view has seen unfinished: only they count in the summary.
    let mut watched: HashSet<u32> = HashSet::new();
    let mut tick = tokio::time::interval(TICK);
    let mut new = old.clone();
    // Already running items get a bar too: compare as if they just started.
    for item in &mut old.items {
        if item.status == DownloadStatus::Downloading {
            item.status = DownloadStatus::Queued;
        }
    }
    let end = loop {
        for event in changes(&old, &new) {
            let _ = events.send(event);
        }
        watched.extend(new.items.iter().filter(|i| is_active(i)).map(|i| i.id));
        if !new.items.iter().any(is_active) {
            break End::Done;
        }
        tokio::select! {
            _ = tick.tick() => {}
            Ok(_) = cancel.wait_for(|&c| c) => break End::Closed,
        }
        // Asked before reading, so its last changes are never missed.
        let running = lock_holder(&lock_path)? == Some(LockKind::Daemon);
        old = std::mem::replace(&mut new, AppState::load(&path)?);
        if !running && new.items.iter().any(is_active) {
            break End::DaemonStopped;
        }
    };
    drop(events); // ends the bars
    bars.await?;

    match end {
        End::Closed => {
            eprintln!("View closed. Downloads continue in the background.");
            return Ok(ExitCode::from(130));
        }
        End::DaemonStopped => {
            eprintln!("The daemon stopped. Progress is saved; run `dlm start` to continue.");
            return Ok(ExitCode::FAILURE);
        }
        End::Done => {}
    }
    let failed = new
        .items
        .iter()
        .filter(|i| i.status == DownloadStatus::Failed && watched.contains(&i.id))
        .count();
    if let Some(text) = super::held_message(&new) {
        eprintln!("{text}");
    }
    if failed > 0 {
        eprintln!("{}", super::failed_message(failed, watched.len()));
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

/// Downloading, or waiting for the daemon to start it. A held item counts
/// until it has really stopped.
fn is_active(item: &DownloadItem) -> bool {
    match item.status {
        DownloadStatus::Downloading => true,
        DownloadStatus::Queued | DownloadStatus::Paused => !item.held,
        DownloadStatus::Completed | DownloadStatus::Failed => false,
    }
}
