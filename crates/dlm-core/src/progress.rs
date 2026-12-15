//! Progress events sent to front ends.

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
    /// Something the user should know, e.g. "remote file changed, restarting".
    Notice(String),
}
