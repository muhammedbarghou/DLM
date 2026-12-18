//! Runs the download queue: several items at once, one shared speed limit.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use reqwest::Client;
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::config::Config;
use crate::downloader::{Outcome, download};
use crate::error::{Error, Result};
use crate::limit::RateLimiter;
use crate::progress::{ItemResult, QueueEvent};
use crate::state::{AppState, DownloadItem};

/// How often a run with a free slot rereads the queue for new items.
const RECHECK: Duration = Duration::from_secs(1);

pub struct RunOptions {
    /// Items downloading at once (at least 1).
    pub parallel: u8,
    /// Shared by every item: the limit is the total speed.
    pub limiter: RateLimiter,
}

/// What happened in one run of the queue.
#[derive(Debug, Default, PartialEq)]
pub struct QueueSummary {
    pub completed: usize,
    pub failed: usize,
    /// The run was cancelled; unfinished items are saved as paused.
    pub paused: bool,
}

/// Downloads every pending item in the state file at `state_path`, up to
/// `options.parallel` at a time, lowest ID first, until none is left or
/// `cancel` becomes true. Items added while it runs are picked up too. Each
/// item is tried at most once per run, so a failing one can't loop forever.
pub async fn run_queue(
    client: Client,
    state_path: PathBuf,
    config: Config,
    options: RunOptions,
    events: UnboundedSender<QueueEvent>,
    cancel: watch::Receiver<bool>,
) -> Result<QueueSummary> {
    let parallel = usize::from(options.parallel.max(1));
    let mut tried: HashSet<u32> = HashSet::new();
    let mut tasks: JoinSet<(u32, ItemResult)> = JoinSet::new();
    let mut summary = QueueSummary::default();

    loop {
        while tasks.len() < parallel && !*cancel.borrow() {
            // Reloaded each time, so a `dlm add` made meanwhile is seen.
            let state = AppState::load(&state_path)?;
            let Some(id) = state
                .pending_ids()
                .into_iter()
                .find(|id| !tried.contains(id))
            else {
                break;
            };
            tried.insert(id);
            // `None`: removed since we loaded the state.
            let Some(item) = AppState::claim(&state_path, id)? else {
                continue;
            };
            let job = ItemJob {
                client: client.clone(),
                state_path: state_path.clone(),
                config: config.clone(),
                limiter: options.limiter.clone(),
                events: events.clone(),
                cancel: cancel.clone(),
            };
            tasks.spawn(job.run(item));
        }
        if tasks.is_empty() {
            break; // nothing running and nothing left to start
        }
        // With a slot free, look for newly added items now and then instead
        // of waiting for a running download to finish first.
        let joined = if tasks.len() < parallel && !*cancel.borrow() {
            tokio::select! {
                joined = tasks.join_next() => joined,
                () = tokio::time::sleep(RECHECK) => continue,
            }
        } else {
            tasks.join_next().await
        };
        let Some(joined) = joined else {
            break;
        };
        let (id, result) = joined.map_err(|e| Error::Io(e.into()))?;
        match &result {
            ItemResult::Completed(_) => summary.completed += 1,
            ItemResult::Failed(_) => summary.failed += 1,
            ItemResult::Paused => summary.paused = true,
        }
        let _ = events.send(QueueEvent::Finished { id, result });
    }
    summary.paused |= *cancel.borrow();
    Ok(summary)
}

/// Everything one item's task needs, owned, so the task can outlive the
/// loop iteration that spawned it.
struct ItemJob {
    client: Client,
    state_path: PathBuf,
    config: Config,
    limiter: RateLimiter,
    events: UnboundedSender<QueueEvent>,
    cancel: watch::Receiver<bool>,
}

impl ItemJob {
    async fn run(mut self, mut item: DownloadItem) -> (u32, ItemResult) {
        let id = item.id;
        if let Some(segments) = item.segment_count {
            self.config.segments = segments;
        }
        // The downloader sends plain ProgressEvents; tag each with the ID.
        let (progress, mut progress_rx) = mpsc::unbounded_channel();
        let events = self.events.clone();
        let forward = async move {
            while let Some(event) = progress_rx.recv().await {
                let _ = events.send(QueueEvent::Item { id, event });
            }
        };
        let state_path = &self.state_path;
        let work = async {
            let result = download(
                &self.client,
                &mut item,
                &self.config,
                &self.limiter,
                &progress,
                self.cancel.clone(),
                // Save only this item, so other commands' changes survive.
                &mut |p| AppState::update_item(state_path, p).map(|_| ()),
            )
            .await;
            drop(progress); // ends `forward` once the last event is through
            result
        };
        let (result, ()) = tokio::join!(work, forward);
        let saved = AppState::update_item(state_path, &item);
        let result = match (result, saved) {
            (Err(e), _) | (Ok(_), Err(e)) => ItemResult::Failed(e.to_string()),
            (Ok(Outcome::Completed(path)), Ok(_)) => ItemResult::Completed(path),
            (Ok(Outcome::Paused), Ok(_)) => ItemResult::Paused,
        };
        (id, result)
    }
}
