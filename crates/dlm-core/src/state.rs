//! Download items and their progress.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadStatus {
    Queued,
    Downloading,
    Paused,
    Completed,
    Failed,
}

/// One byte range of a file. Resume point = `start + downloaded`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub index: u8,
    /// First byte, inclusive.
    pub start: u64,
    /// Last byte, inclusive.
    pub end: u64,
    pub downloaded: u64,
}

impl Segment {
    pub fn size(&self) -> u64 {
        self.end - self.start + 1
    }

    pub fn is_done(&self) -> bool {
        self.downloaded >= self.size()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DownloadItem {
    pub id: u32,
    pub url: String,
    /// `None` until a name is known (from `--name`, the URL, or the server).
    pub file_name: Option<String>,
    pub output_dir: PathBuf,
    pub total_size: Option<u64>,
    pub supports_ranges: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub segments: Vec<Segment>,
    pub status: DownloadStatus,
    /// Unix seconds.
    pub created_at: u64,
    pub error_message: Option<String>,
    /// Segment count requested with `--segments`; `None` means use the config.
    pub segment_count: Option<u8>,
}

impl DownloadItem {
    pub fn new(id: u32, url: String, file_name: Option<String>, output_dir: PathBuf) -> Self {
        let created_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Self {
            id,
            url,
            file_name,
            output_dir,
            total_size: None,
            supports_ranges: false,
            etag: None,
            last_modified: None,
            segments: Vec::new(),
            status: DownloadStatus::Queued,
            created_at,
            error_message: None,
            segment_count: None,
        }
    }

    /// Bytes on disk so far.
    pub fn downloaded(&self) -> u64 {
        self.segments.iter().map(|s| s.downloaded).sum()
    }
}
