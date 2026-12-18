//! Terminal output: progress bars and readable sizes.

use std::collections::HashMap;

pub use dlm_core::progress::human_bytes;
use dlm_core::progress::{ItemResult, ProgressEvent, QueueEvent};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinHandle;

/// Draws a progress bar from the engine's events until the sender is dropped.
/// `prefix` goes before the file name, e.g. `[1/3]`.
pub fn show_progress(
    mut events: UnboundedReceiver<ProgressEvent>,
    prefix: String,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut bar = ProgressBar::hidden();
        while let Some(event) = events.recv().await {
            match event {
                ProgressEvent::Started { file_name, total } => {
                    bar = new_bar(total);
                    bar.set_message(format!("{prefix}{file_name}").trim().to_string());
                }
                ProgressEvent::Progress { downloaded } => bar.set_position(downloaded),
                ProgressEvent::Verifying => {
                    bar.set_message(format!("{}  verifying SHA-256…", bar.message()));
                }
                // A hidden bar (not started yet, or stderr isn't a terminal)
                // drops println, so print the notice directly.
                ProgressEvent::Notice(text) if bar.is_hidden() => eprintln!("{text}"),
                ProgressEvent::Notice(text) => bar.println(text),
            }
        }
        bar.abandon();
    })
}

/// Draws one bar per running queue item until the sender is dropped. A
/// failed item's error is printed above the bars as soon as it happens.
pub fn show_queue_progress(mut events: UnboundedReceiver<QueueEvent>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let bars = MultiProgress::new();
        let mut running: HashMap<u32, ProgressBar> = HashMap::new();
        // Like `show_progress`: a hidden target (not a terminal) drops println.
        let say = |text: String| {
            if bars.is_hidden() {
                eprintln!("{text}");
            } else {
                let _ = bars.println(text);
            }
        };
        while let Some(event) = events.recv().await {
            match event {
                QueueEvent::Item { id, event } => match event {
                    ProgressEvent::Started { file_name, total } => {
                        let bar = bars.add(new_bar(total));
                        bar.set_message(format!("#{id} {file_name}"));
                        // A restart sends Started again: the new bar replaces the old.
                        if let Some(old) = running.insert(id, bar) {
                            bars.remove(&old);
                        }
                    }
                    ProgressEvent::Progress { downloaded } => {
                        if let Some(bar) = running.get(&id) {
                            bar.set_position(downloaded);
                        }
                    }
                    ProgressEvent::Verifying => {
                        if let Some(bar) = running.get(&id) {
                            bar.set_message(format!("{}  verifying SHA-256…", bar.message()));
                        }
                    }
                    ProgressEvent::Notice(text) => say(text),
                },
                QueueEvent::Finished { id, result } => {
                    let bar = running.remove(&id);
                    match result {
                        ItemResult::Completed(_) => bar.iter().for_each(ProgressBar::finish),
                        ItemResult::Paused => bar.iter().for_each(ProgressBar::abandon),
                        ItemResult::Failed(error) => {
                            bar.iter().for_each(ProgressBar::abandon);
                            say(format!("#{id} failed: {error}"));
                        }
                    }
                }
            }
        }
    })
}

fn new_bar(total: Option<u64>) -> ProgressBar {
    let (bar, template) = match total {
        Some(total) => (
            ProgressBar::new(total),
            "{msg}  {wide_bar}  {percent}%  {binary_bytes}/{binary_total_bytes}  {binary_bytes_per_sec}  ETA {eta}",
        ),
        None => (
            ProgressBar::new_spinner(),
            "{msg}  {spinner}  {binary_bytes}  {binary_bytes_per_sec}",
        ),
    };
    let style =
        ProgressStyle::with_template(template).unwrap_or_else(|_| ProgressStyle::default_bar());
    bar.set_style(style.progress_chars("█░ "));
    bar.enable_steady_tick(std::time::Duration::from_millis(200));
    bar
}
