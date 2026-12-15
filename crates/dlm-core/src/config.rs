//! Settings: defaults now, `~/.config/dlm/config.toml` in M2.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub download_dir: PathBuf,
    /// Parallel parts per download, 1–16.
    pub segments: u8,
    /// Files smaller than twice this download in one piece.
    pub min_segment_size: u64,
    pub retries: u8,
    pub timeout_secs: u64,
    pub user_agent: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            download_dir: default_download_dir(),
            segments: 4,
            min_segment_size: 1024 * 1024,
            retries: 3,
            timeout_secs: 30,
            user_agent: format!("dlm/{}", env!("CARGO_PKG_VERSION")),
        }
    }
}

fn default_download_dir() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|d| d.download_dir().map(PathBuf::from))
        .or_else(|| directories::BaseDirs::new().map(|d| d.home_dir().join("Downloads")))
        .unwrap_or_else(|| PathBuf::from("."))
}
