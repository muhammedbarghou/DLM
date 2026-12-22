//! Progress events sent to front ends.

use std::path::PathBuf;

/// What the engine reports while it works. Front ends decide how to show it.
#[derive(Debug, Clone, PartialEq)]
pub enum ProgressEvent {
    /// A download began (or resumed). `total` is `None` when the size is unknown.
    Started {
        file_name: String,
        total: Option<u64>,
    },
    /// Total bytes on disk so far, across all segments.
    Progress { downloaded: u64 },
    /// All bytes are in; checking the file's SHA-256.
    Verifying,
    /// Something the user should know, e.g. "remote file changed, restarting".
    Notice(String),
}

/// What the queue runner reports: each item's own events, tagged with its ID,
/// and how each item ended.
#[derive(Debug, Clone, PartialEq)]
pub enum QueueEvent {
    Item {
        id: u32,
        event: ProgressEvent,
    },
    /// Sent after the item's last `Item` event.
    Finished {
        id: u32,
        result: ItemResult,
    },
    /// The config file changed. `applied: false`: it has a mistake, and the
    /// previous settings stay.
    Settings {
        applied: bool,
    },
}

/// How one queue item ended in this run.
#[derive(Debug, Clone, PartialEq)]
pub enum ItemResult {
    /// The file is at this path.
    Completed(PathBuf),
    Paused,
    /// The error, as text.
    Failed(String),
}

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
