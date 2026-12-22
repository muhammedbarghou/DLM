//! Load `~/.config/dlm/config.toml`, fill defaults, validate.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::limit::parse_rate;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub download_dir: PathBuf,
    /// Parallel parts per download, 1–16.
    pub segments: u8,
    /// Files smaller than twice this download in one piece.
    pub min_segment_size: u64,
    pub retries: u8,
    pub timeout_secs: u64,
    pub user_agent: String,
    /// Total speed for all downloads, like `"2M"`; `None` = unlimited.
    pub speed_limit: Option<String>,
    /// Queue items downloading at once, 1–8.
    pub parallel_downloads: u8,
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
            speed_limit: None,
            parallel_downloads: 3,
        }
    }
}

impl Config {
    /// Loads the config from its standard location (see [`config_path`]).
    pub fn load() -> Result<Config> {
        match config_path() {
            Some(path) => Self::load_from(&path),
            None => Ok(Config::default()),
        }
    }

    /// Loads `path`. A missing file gives the defaults; missing fields take
    /// their default value; unknown fields and invalid values are errors.
    pub fn load_from(path: &Path) -> Result<Config> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
            Err(e) => return Err(Error::Config(format!("{}: {e}", path.display()))),
        };
        Self::parse(&text, path)
    }

    /// The settings in `text`, the contents of the config file at `path`.
    pub(crate) fn parse(text: &str, path: &Path) -> Result<Config> {
        let mut config: Config =
            toml::from_str(text).map_err(|e| Error::Config(format!("{}: {e}", path.display())))?;
        if let Ok(rest) = config.download_dir.strip_prefix("~")
            && let Some(dirs) = directories::BaseDirs::new()
        {
            config.download_dir = dirs.home_dir().join(rest);
        }
        config
            .validate()
            .map_err(|e| Error::Config(format!("{}: {e}", path.display())))?;
        Ok(config)
    }

    /// Checks value ranges; the error names the bad field.
    pub fn validate(&self) -> std::result::Result<(), String> {
        if !(1..=16).contains(&self.segments) {
            return Err(format!(
                "segments = {} is out of range (1-16)",
                self.segments
            ));
        }
        if self.timeout_secs == 0 {
            return Err("timeout_secs must be at least 1".into());
        }
        if self.min_segment_size == 0 {
            return Err("min_segment_size must be at least 1".into());
        }
        if let Some(limit) = &self.speed_limit {
            parse_rate(limit).map_err(|e| format!("speed_limit: {e}"))?;
        }
        if !(1..=8).contains(&self.parallel_downloads) {
            return Err(format!(
                "parallel_downloads = {} is out of range (1-8)",
                self.parallel_downloads
            ));
        }
        Ok(())
    }

    /// The speed limit in bytes per second; `None` = unlimited.
    /// Only meaningful after [`Config::validate`] passed.
    pub fn speed_limit_bytes(&self) -> Option<u64> {
        self.speed_limit.as_deref().and_then(|s| parse_rate(s).ok())
    }
}

/// `<XDG config dir>/dlm/config.toml`, usually `~/.config/dlm/config.toml`.
pub fn config_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "dlm").map(|d| d.config_dir().join("config.toml"))
}

fn default_download_dir() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|d| d.download_dir().map(PathBuf::from))
        .or_else(|| directories::BaseDirs::new().map(|d| d.home_dir().join("Downloads")))
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_config(name: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dlm-config-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn config_missing_file_gives_defaults() {
        let path = std::env::temp_dir().join("dlm-config-does-not-exist/config.toml");
        assert_eq!(Config::load_from(&path).unwrap(), Config::default());
    }

    #[test]
    fn default_parallel_is_three() {
        assert_eq!(Config::default().parallel_downloads, 3);
    }

    #[test]
    fn config_partial_file_fills_defaults() {
        let config = Config::load_from(&write_config("partial", "segments = 8\n")).unwrap();
        assert_eq!(config.segments, 8);
        assert_eq!(config.retries, Config::default().retries);
    }

    #[test]
    fn config_rejects_segments_out_of_range() {
        for bad in [
            "segments = 50",
            "segments = 0",
            "timeout_secs = 0",
            "min_segment_size = 0",
        ] {
            let err = Config::load_from(&write_config("range", bad)).unwrap_err();
            let field = bad.split(' ').next().unwrap();
            assert!(err.to_string().contains(field), "{bad}: {err}");
        }
    }

    #[test]
    fn config_accepts_speed_limit() {
        let config = Config::load_from(&write_config("limit", "speed_limit = \"2M\"\n")).unwrap();
        assert_eq!(config.speed_limit_bytes(), Some(2 * 1024 * 1024));
        assert_eq!(Config::default().speed_limit_bytes(), None);
    }

    #[test]
    fn config_rejects_bad_speed_limit() {
        let err =
            Config::load_from(&write_config("bad-limit", "speed_limit = \"fast\"\n")).unwrap_err();
        assert!(err.to_string().contains("speed_limit"), "{err}");
    }

    #[test]
    fn config_rejects_parallel_out_of_range() {
        for bad in ["parallel_downloads = 0", "parallel_downloads = 9"] {
            let err = Config::load_from(&write_config("parallel", bad)).unwrap_err();
            assert!(
                err.to_string().contains("parallel_downloads"),
                "{bad}: {err}"
            );
        }
    }

    #[test]
    fn config_rejects_unknown_field() {
        let err = Config::load_from(&write_config("unknown", "segment = 8\n")).unwrap_err();
        assert!(err.to_string().contains("segment"), "{err}");
    }

    #[test]
    fn config_reports_syntax_error_with_path() {
        let path = write_config("syntax", "segments = = 4\n");
        let err = Config::load_from(&path).unwrap_err();
        assert!(
            err.to_string().contains(&path.display().to_string()),
            "{err}"
        );
    }

    #[test]
    fn config_expands_tilde() {
        let config =
            Config::load_from(&write_config("tilde", "download_dir = \"~/dl\"\n")).unwrap();
        let home = directories::BaseDirs::new()
            .unwrap()
            .home_dir()
            .to_path_buf();
        assert_eq!(config.download_dir, home.join("dl"));
    }
}
