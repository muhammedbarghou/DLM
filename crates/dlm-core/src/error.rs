//! The error type for dlm-core.

/// Everything that can go wrong inside the download engine.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("network error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
    #[error("server answered with HTTP {0}")]
    Status(u16),
    #[error("invalid URL '{0}': only http:// and https:// URLs are supported")]
    InvalidUrl(String),
    #[error("invalid config: {0}")]
    Config(String),
    #[error("state file problem: {0}")]
    State(String),
    /// Another dlm process is using something this one needs.
    #[error("{0}")]
    Busy(String),
    #[error("no download with ID {0}")]
    NotFound(u32),
    #[error("server ignored the byte range request")]
    RangeIgnored,
}

pub type Result<T> = std::result::Result<T, Error>;
