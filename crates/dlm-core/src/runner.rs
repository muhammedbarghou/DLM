//! Runs the download queue: several items at once, one shared speed limit.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::Client;
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::config::Config;
use crate::downloader::{Outcome, cancelled, download};
use crate::error::{Error, Result};
use crate::limit::RateLimiter;
use crate::probe::build_client;
use crate::progress::{ItemResult, QueueEvent};
use crate::state::{AppState, DownloadItem, DownloadStatus};

/// How often a run rereads the queue for new items and for `dlm pause`, and
/// the config file if it follows one.
const RECHECK: Duration = Duration::from_secs(1);

/// How long a run that should keep running puts up with a state file it
/// can't read or write, e.g. while the disk is full, before it gives up.
const STATE_PATIENCE: Duration = Duration::from_secs(30);

pub struct RunOptions {
    /// Items downloading at once (at least 1).
    pub parallel: u8,
    /// Shared by every item: the limit is the total speed.
    pub limiter: RateLimiter,
    /// `None`: return once the queue is done. `Some(delay)`: never do, wait
    /// for new items, and try items with a temporary error again after `delay`.
    pub keep_running: Option<Duration>,
    /// `None`: the settings stay as they are for the whole run.
    pub live: Option<LiveConfig>,
}

/// A config file to follow while the queue runs.
pub struct LiveConfig {
    pub path: PathBuf,
    /// The speed limit was given on the command line, which wins.
    pub fixed_limit: bool,
    /// Like `fixed_limit`, for the number of downloads at once.
    pub fixed_parallel: bool,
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
/// `options.keep_running`, only `cancel` ends the run, or a state file that
/// stays unusable.
///
/// The caller must hold the queue lock: only one run may use a state file.
pub async fn run_queue(
    client: Client,
    state_path: PathBuf,
    config: Config,
    options: RunOptions,
    events: UnboundedSender<QueueEvent>,
    cancel: watch::Receiver<bool>,
) -> Result<QueueSummary> {
    reset_leftovers(&state_path)?;
    let keep_running = options.keep_running.is_some();
    let mut run = Run {
        client,
        state_path,
        config,
        options,
        events,
        tasks: JoinSet::new(),
        stops: HashMap::new(),
        held: HashSet::new(),
        tried: HashSet::new(),
        retry_at: HashMap::new(),
        unsaved: Vec::new(),
        failed: HashSet::new(),
        completed: 0,
        last_config: None,
        config_broken: false,
    };
    let mut paused = false;
    let mut failing_since: Option<Instant> = None;
    let cancelled = cancelled(cancel.clone());
    tokio::pin!(cancelled);

    loop {
        if *cancel.borrow() && !paused {
            paused = true;
            run.stop_all();
        }
        if !paused {
            match run.refresh() {
                Ok(()) => failing_since = None,
                Err(e) => {
                    let since = *failing_since.get_or_insert_with(Instant::now);
                    if !keep_running || since.elapsed() >= STATE_PATIENCE {
                        return Err(e);
                    }
                }
            }
        }
        if run.tasks.is_empty() && (paused || !keep_running) {
            break; // nothing running and nothing left to start
        }
        tokio::select! {
            Some(joined) = run.tasks.join_next() => {
                run.finish(joined.map_err(|e| Error::Io(e.into()))?);
            }
            () = tokio::time::sleep(RECHECK), if !paused => {}
            () = &mut cancelled, if !paused => {}
        }
    }
    // A last try; if it fails, the next run's `reset_leftovers` tidies up.
    let _ = run.save_unsaved();
    Ok(QueueSummary {
        completed: run.completed,
        failed: run.failed.len(),
        paused,
    })
}

/// Marks items that a crash left `Downloading` as paused. Nobody works on
/// them, so `dlm remove` would refuse, and a held one would never stop.
fn reset_leftovers(state_path: &Path) -> Result<()> {
    let is_leftover = |i: &DownloadItem| i.status == DownloadStatus::Downloading;
    if !AppState::load(state_path)?.items.iter().any(is_leftover) {
        return Ok(());
    }
    AppState::modify(state_path, |state| {
        for item in state.items.iter_mut().filter(|i| is_leftover(i)) {
            item.status = DownloadStatus::Paused;
        }
        Ok(())
    })
}

/// One run of the queue: its settings, and what it knows about each item.
struct Run {
    client: Client,
    state_path: PathBuf,
    config: Config,
    options: RunOptions,
    events: UnboundedSender<QueueEvent>,
    tasks: JoinSet<Ended>,
    /// Stops each running item on its own; kept until its task has ended.
    stops: HashMap<u32, watch::Sender<bool>>,
    /// Running items the user paused: they may start again in this run.
    held: HashSet<u32>,
    tried: HashSet<u32>,
    /// When to try items with a temporary error again.
    retry_at: HashMap<u32, Instant>,
    /// Ended items whose last state couldn't be saved yet, e.g. on a full disk.
    unsaved: Vec<DownloadItem>,
    /// Items whose latest try failed.
    failed: HashSet<u32>,
    completed: usize,
    /// What reading the config file gave last time.
    last_config: Option<ConfigText>,
    /// The config file had a mistake last time.
    config_broken: bool,
}

/// The config file's text; `None` if there is no file.
type ConfigText = std::result::Result<Option<String>, std::io::ErrorKind>;

impl Run {
    /// Takes over the config file's settings if it changed since last time.
    fn follow_config(&mut self) {
        let Some(live) = &self.options.live else {
            return;
        };
        let text = match std::fs::read_to_string(&live.path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.kind()),
        };
        if self.last_config.as_ref() == Some(&text) {
            return;
        }
        let config = match &text {
            Ok(Some(text)) => Config::parse(text, &live.path),
            Ok(None) => Ok(Config::default()),
            Err(kind) => Err(std::io::Error::from(*kind).into()),
        };
        self.last_config = Some(text);
        let was_broken = std::mem::replace(&mut self.config_broken, false);
        let applied = match config {
            Ok(config) if config == self.config && !was_broken => return,
            Ok(config) => self.use_config(config).is_ok(),
            Err(_) => false,
        };
        self.config_broken = !applied;
        let _ = self.events.send(QueueEvent::Settings { applied });
    }

    /// Items that already run keep their settings, except the speed limit.
    fn use_config(&mut self, config: Config) -> Result<()> {
        if config.timeout_secs != self.config.timeout_secs
            || config.user_agent != self.config.user_agent
        {
            self.client = build_client(&config)?;
        }
        let fixed =
            |is_fixed: fn(&LiveConfig) -> bool| self.options.live.as_ref().is_some_and(is_fixed);
        if !fixed(|live| live.fixed_limit) {
            self.options.limiter.set_rate(config.speed_limit_bytes());
        }
        if !fixed(|live| live.fixed_parallel) {
            self.options.parallel = config.parallel_downloads;
        }
        self.config = config;
        Ok(())
    }

    /// Brings the run up to date with the config and the state file: stops
    /// items the user holds, then starts waiting ones while a slot is free.
    fn refresh(&mut self) -> Result<()> {
        self.follow_config();
        let saved = self.save_unsaved();
        if self.options.keep_running.is_some() {
            saved?;
        }
        let now = Instant::now();
        self.retry_at.retain(|id, at| {
            let due = *at <= now;
            if due {
                self.tried.remove(id);
            }
            !due
        });
        loop {
            // Reloaded each time, so commands run meanwhile are seen.
            let state = AppState::load(&self.state_path)?;
            for item in state.items.iter().filter(|i| i.held) {
                if let Some(stop) = self.stops.get(&item.id) {
                    let _ = stop.send(true);
                    self.held.insert(item.id);
                }
            }
            if self.tasks.len() >= usize::from(self.options.parallel.max(1)) {
                return Ok(());
            }
            let Some(id) = next_id(&state, &self.stops, &self.tried) else {
                return Ok(());
            };
            // `None`: removed or held since we loaded the state.
            let item = AppState::claim(&self.state_path, id)?;
            self.tried.insert(id);
            if let Some(item) = item {
                self.start(item);
            }
        }
    }

    fn start(&mut self, item: DownloadItem) {
        self.retry_at.remove(&item.id);
        self.failed.remove(&item.id);
        let (stop, stopped) = watch::channel(false);
        self.stops.insert(item.id, stop);
        let job = ItemJob {
            client: self.client.clone(),
            state_path: self.state_path.clone(),
            config: self.config.clone(),
            limiter: self.options.limiter.clone(),
            events: self.events.clone(),
            cancel: stopped,
        };
        self.tasks.spawn(job.run(item));
    }

    fn stop_all(&self) {
        for stop in self.stops.values() {
            let _ = stop.send(true);
        }
    }

    /// Takes note of how an item's task ended and reports it.
    fn finish(&mut self, ended: Ended) {
        let id = ended.id;
        self.stops.remove(&id);
        self.unsaved.extend(ended.unsaved);
        let was_held = self.held.remove(&id);
        match &ended.result {
            ItemResult::Completed(_) => self.completed += 1,
            ItemResult::Failed(_) => {
                self.failed.insert(id);
                if let Some(delay) = self.options.keep_running.filter(|_| ended.temporary) {
                    self.retry_at.insert(id, Instant::now() + delay);
                }
            }
            // `dlm resume` may already have come while it was stopping.
            ItemResult::Paused if was_held => {
                self.tried.remove(&id);
            }
            ItemResult::Paused => {}
        }
        let _ = self.events.send(QueueEvent::Finished {
            id,
            result: ended.result,
        });
    }

    /// Writes how items ended if that failed before.
    fn save_unsaved(&mut self) -> Result<()> {
        while let Some(item) = self.unsaved.last() {
            AppState::update_item(&self.state_path, item)?;
            self.unsaved.pop();
        }
        Ok(())
    }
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

/// How one item's task ended.
struct Ended {
    id: u32,
    result: ItemResult,
    /// Whether a failure was temporary (see [`Error::is_temporary`]).
    temporary: bool,
    /// The item as it should be saved, if saving it failed.
    unsaved: Option<DownloadItem>,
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
    async fn run(mut self, mut item: DownloadItem) -> Ended {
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
        let save_failed = saved.is_err();
        let temporary = matches!(&result, Err(e) if e.is_temporary());
        let result = match (result, saved) {
            (Err(e), _) | (Ok(_), Err(e)) => ItemResult::Failed(e.to_string()),
            (Ok(Outcome::Completed(path)), Ok(_)) => ItemResult::Completed(path),
            (Ok(Outcome::Paused), Ok(_)) => ItemResult::Paused,
        };
        Ended {
            id,
            result,
            temporary,
            unsaved: save_failed.then_some(item),
        }
    }
}
