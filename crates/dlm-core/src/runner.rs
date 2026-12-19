//! Runs the download queue: several items at once, one shared speed limit.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use reqwest::Client;
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::config::Config;
use crate::downloader::{Outcome, cancelled, download};
use crate::error::{Error, Result};
use crate::limit::RateLimiter;
use crate::progress::{ItemResult, QueueEvent};
use crate::state::{AppState, DownloadItem, DownloadStatus};

/// How often a run rereads the queue for new items and for `dlm pause`.
const RECHECK: Duration = Duration::from_secs(1);

pub struct RunOptions {
    /// Items downloading at once (at least 1).
    pub parallel: u8,
    /// Shared by every item: the limit is the total speed.
    pub limiter: RateLimiter,
    /// `None`: return once the queue is done. `Some(delay)`: never do, wait
    /// for new items, and try items with a temporary error again after `delay`.
    pub keep_running: Option<Duration>,
}

/// What happened in one run of the queue.
#[derive(Debug, Default, PartialEq)]
pub struct QueueSummary {
    pub completed: usize,
    pub failed: usize,
    /// The whole run was cancelled; unfinished items are saved as paused.
    /// Items the user paused one by one don't count.
    pub paused: bool,
}

/// Downloads every pending item in the state file at `state_path`, up to
/// `options.parallel` at a time, lowest ID first, until none is left or
/// `cancel` becomes true. Items added while it runs are picked up too, and
/// items the user holds are stopped. Each item is tried once per run, so a
/// failing one can't loop forever, unless the user resumes it. With
/// `options.keep_running`, only `cancel` ends the run.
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
    // Stops each running item on its own; kept until its task has ended.
    let mut stops: HashMap<u32, watch::Sender<bool>> = HashMap::new();
    // Running items the user paused: they may start again in this run.
    let mut held: HashSet<u32> = HashSet::new();
    // When to try items with a temporary error again.
    let mut retry_at: HashMap<u32, Instant> = HashMap::new();
    let mut tasks: JoinSet<(u32, ItemResult, bool)> = JoinSet::new();
    let mut summary = QueueSummary::default();
    let cancelled = cancelled(cancel.clone());
    tokio::pin!(cancelled);

    loop {
        if *cancel.borrow() && !summary.paused {
            summary.paused = true;
            for stop in stops.values() {
                let _ = stop.send(true);
            }
        }
        if !summary.paused {
            let now = Instant::now();
            retry_at.retain(|id, at| {
                let due = *at <= now;
                if due {
                    tried.remove(id);
                }
                !due
            });
            loop {
                // Reloaded each time, so commands run meanwhile are seen.
                let state = AppState::load(&state_path)?;
                for item in state.items.iter().filter(|i| i.held) {
                    if let Some(stop) = stops.get(&item.id) {
                        let _ = stop.send(true);
                        held.insert(item.id);
                    }
                }
                if tasks.len() >= parallel {
                    break;
                }
                let Some(id) = next_id(&state, &stops, &tried) else {
                    break;
                };
                tried.insert(id);
                retry_at.remove(&id);
                // `None`: removed or held since we loaded the state.
                let Some(item) = AppState::claim(&state_path, id)? else {
                    continue;
                };
                let (stop, stopped) = watch::channel(false);
                stops.insert(id, stop);
                let job = ItemJob {
                    client: client.clone(),
                    state_path: state_path.clone(),
                    config: config.clone(),
                    limiter: options.limiter.clone(),
                    events: events.clone(),
                    cancel: stopped,
                };
                tasks.spawn(job.run(item));
            }
        }
        if tasks.is_empty() && (summary.paused || options.keep_running.is_none()) {
            break; // nothing running and nothing left to start
        }
        let joined = tokio::select! {
            Some(joined) = tasks.join_next() => joined,
            () = tokio::time::sleep(RECHECK), if !summary.paused => continue,
            () = &mut cancelled, if !summary.paused => continue,
        };
        let (id, result, temporary) = joined.map_err(|e| Error::Io(e.into()))?;
        stops.remove(&id);
        let was_held = held.remove(&id);
        match &result {
            ItemResult::Completed(_) => summary.completed += 1,
            ItemResult::Failed(_) => {
                summary.failed += 1;
                if let Some(delay) = options.keep_running.filter(|_| temporary) {
                    retry_at.insert(id, Instant::now() + delay);
                }
            }
            // `dlm resume` may already have come while it was stopping.
            ItemResult::Paused if was_held => {
                tried.remove(&id);
            }
            ItemResult::Paused => {}
        }
        let _ = events.send(QueueEvent::Finished { id, result });
    }
    Ok(summary)
}

/// The item to start next: the lowest pending ID that isn't running and
/// wasn't tried yet. `Queued` again after a try means the user resumed it.
fn next_id(
    state: &AppState,
    running: &HashMap<u32, watch::Sender<bool>>,
    tried: &HashSet<u32>,
) -> Option<u32> {
    state.pending_ids().into_iter().find(|id| {
        let queued = state
            .index_of(*id)
            .is_some_and(|i| state.items[i].status == DownloadStatus::Queued);
        !running.contains_key(id) && (queued || !tried.contains(id))
    })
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
    /// Returns the item's ID, how it ended, and whether a failure was
    /// temporary (see [`Error::is_temporary`]).
    async fn run(mut self, mut item: DownloadItem) -> (u32, ItemResult, bool) {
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
        let temporary = matches!(&result, Err(e) if e.is_temporary());
        let result = match (result, saved) {
            (Err(e), _) | (Ok(_), Err(e)) => ItemResult::Failed(e.to_string()),
            (Ok(Outcome::Completed(path)), Ok(_)) => ItemResult::Completed(path),
            (Ok(Outcome::Paused), Ok(_)) => ItemResult::Paused,
        };
        (id, result, temporary)
    }
}
