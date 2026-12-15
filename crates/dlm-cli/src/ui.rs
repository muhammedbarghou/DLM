//! Terminal output: progress bars and readable sizes.

use dlm_core::progress::ProgressEvent;
use indicatif::{ProgressBar, ProgressStyle};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinHandle;

/// `1536` → `1.5 KiB`. Binary units, one decimal.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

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
                // A hidden bar (not started yet, or stderr isn't a terminal)
                // drops println, so print the notice directly.
                ProgressEvent::Notice(text) if bar.is_hidden() => eprintln!("{text}"),
                ProgressEvent::Notice(text) => bar.println(text),
            }
        }
        bar.abandon();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_bytes_formats() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(1023), "1023 B");
        assert_eq!(human_bytes(1536), "1.5 KiB");
        assert_eq!(human_bytes(1024 * 1024), "1.0 MiB");
        assert_eq!(human_bytes(6_120_328_396), "5.7 GiB");
    }
}
