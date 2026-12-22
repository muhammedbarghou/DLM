//! Load `~/.config/dlm/config.toml`, fill defaults, validate.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use toml::Spanned;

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

    /// Changes one setting in the config file at `path` and returns the new
    /// settings. Everything else in the file stays, comments included. After
    /// an error, the file is as it was.
    pub fn change(path: &Path, setting: Setting) -> Result<Config> {
        // Of a symlink, the file it points to: renaming would replace the link.
        let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let path = real.as_path();
        let fail = |e: &dyn std::fmt::Display| Error::Config(format!("{}: {e}", path.display()));
        if path.is_symlink() {
            return Err(fail(&"links to a file that doesn't exist"));
        }
        let old = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(fail(&e)),
        };
        let (key, value) = setting.to_toml()?;
        let new = replace_value(&old, key, value).map_err(|e| fail(&e))?;
        // Checked before anything is written.
        let config = Self::parse(&new, path)?;
        write_atomically(path, &new).map_err(|e| fail(&e))?;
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

/// One setting and its new value, for [`Config::change`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Setting {
    /// Absolute, or starting with `~/`.
    DownloadDir(PathBuf),
    ParallelDownloads(u8),
    Segments(u8),
    /// Like `2M`; `None` takes the limit away.
    SpeedLimit(Option<String>),
}

impl Setting {
    /// Its key in the config file, and its value; `None` removes the key.
    fn to_toml(&self) -> Result<(&'static str, Option<toml::Value>)> {
        let number = |n: &u8| Some(toml::Value::from(i64::from(*n)));
        Ok(match self {
            Setting::DownloadDir(dir) => {
                let text = dir
                    .to_str()
                    .filter(|_| dir.is_absolute() || dir.starts_with("~"));
                let Some(text) = text else {
                    return Err(Error::Config(
                        "download_dir must be a full path, starting with / or ~/".into(),
                    ));
                };
                ("download_dir", Some(text.into()))
            }
            Setting::ParallelDownloads(n) => ("parallel_downloads", number(n)),
            Setting::Segments(n) => ("segments", number(n)),
            Setting::SpeedLimit(limit) => ("speed_limit", limit.as_deref().map(Into::into)),
        })
    }
}

/// `text` with the value of `key` replaced, added at the end, or, for `None`,
/// its line removed. Works on the text itself, so nothing else changes.
fn replace_value(
    text: &str,
    key: &str,
    value: Option<toml::Value>,
) -> std::result::Result<String, toml::de::Error> {
    // Where each key and each value is in `text`.
    let places: BTreeMap<Spanned<String>, Spanned<toml::Value>> = toml::from_str(text)?;
    let mut new = text.to_string();
    match (places.get_key_value(key), value) {
        (Some((_, old)), Some(value)) => new.replace_range(old.span(), &value.to_string()),
        (Some((key, old)), None) => {
            let start = text[..key.span().start].rfind('\n').map_or(0, |i| i + 1);
            let end = text[old.span().end..].find('\n');
            let end = end.map_or(text.len(), |i| old.span().end + i + 1);
            new.replace_range(start..end, "");
        }
        (None, Some(value)) => {
            if !new.is_empty() && !new.ends_with('\n') {
                new.push('\n');
            }
            new.push_str(&format!("{key} = {value}\n"));
        }
        (None, None) => {}
    }
    Ok(new)
}

/// Writes next to `path`, then renames, so a crash can't leave half a file.
/// Keeps the permissions of an existing file.
fn write_atomically(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("toml.tmp");
    let mut file = std::fs::File::create(&tmp)?;
    if let Ok(old) = std::fs::metadata(path) {
        file.set_permissions(old.permissions())?;
    }
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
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

    /// A config as a person writes it.
    const COMMENTED: &str = r#"# My settings
download_dir = "/data/dl" # the big disk

# Not more: the router is old.
segments   =   4   # was 8
speed_limit = '2M' # evenings
# the end
"#;

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn change_touches_only_its_value() {
        let path = write_config("change", COMMENTED);
        let config = Config::change(&path, Setting::Segments(16)).unwrap();
        assert_eq!(config.segments, 16);
        assert_eq!(config, Config::load_from(&path).unwrap());
        assert_eq!(read(&path), COMMENTED.replace("=   4 ", "=   16 "));
        Config::change(&path, Setting::DownloadDir("~/a \"b\"".into())).unwrap();
        let home = directories::BaseDirs::new().unwrap();
        assert_eq!(
            Config::load_from(&path).unwrap().download_dir,
            home.home_dir().join("a \"b\"")
        );
        assert!(read(&path).contains("# the big disk"));
    }

    #[test]
    fn change_adds_a_missing_setting() {
        // Without a line break at the end.
        let path = write_config("change-add", "segments = 4 # four");
        Config::change(&path, Setting::ParallelDownloads(2)).unwrap();
        assert_eq!(read(&path), "segments = 4 # four\nparallel_downloads = 2\n");
    }

    #[test]
    fn change_removes_only_the_limits_line() {
        let path = write_config("change-remove", COMMENTED);
        let config = Config::change(&path, Setting::SpeedLimit(None)).unwrap();
        assert_eq!(config.speed_limit, None);
        assert_eq!(
            read(&path),
            COMMENTED.replace("speed_limit = '2M' # evenings\n", "")
        );
        // Removing it again is fine.
        Config::change(&path, Setting::SpeedLimit(None)).unwrap();
    }

    #[test]
    fn change_creates_the_file() {
        let dir = std::env::temp_dir().join(format!("dlm-config-{}-new", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("dlm/config.toml");
        Config::change(&path, Setting::SpeedLimit(Some("500K".into()))).unwrap();
        assert_eq!(read(&path), "speed_limit = \"500K\"\n");
        let files = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(files, 1, "no temporary file is left");
    }

    #[test]
    fn invalid_change_leaves_the_file() {
        let path = write_config("change-invalid", COMMENTED);
        for (setting, key) in [
            (Setting::Segments(0), "segments"),
            (Setting::ParallelDownloads(9), "parallel_downloads"),
            (Setting::SpeedLimit(Some("fast".into())), "speed_limit"),
            (Setting::DownloadDir("dl".into()), "download_dir"),
        ] {
            let error = Config::change(&path, setting).unwrap_err().to_string();
            assert!(error.contains(key), "{key}: {error}");
            assert_eq!(read(&path), COMMENTED, "{key}");
        }
    }

    #[test]
    fn change_does_not_overwrite_a_broken_file() {
        let broken = "segments = = 4\n";
        let path = write_config("change-broken", broken);
        assert!(Config::change(&path, Setting::Segments(8)).is_err());
        assert_eq!(read(&path), broken);
    }

    #[test]
    fn change_repairs_the_value_it_changes() {
        let path = write_config("change-repair", "segments = 99\n");
        Config::change(&path, Setting::Segments(8)).unwrap();
        assert_eq!(read(&path), "segments = 8\n");
    }

    #[test]
    fn change_keeps_links_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let real = write_config("change-real", "segments = 4\n");
        std::fs::set_permissions(&real, PermissionsExt::from_mode(0o600)).unwrap();
        let link = write_config("change-link", "");
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        Config::change(&link, Setting::Segments(8)).unwrap();
        assert!(link.is_symlink());
        assert_eq!(read(&real), "segments = 8\n");
        let mode = std::fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn change_refuses_a_link_to_nowhere() {
        let link = write_config("change-dangling", "");
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("/no/such/config.toml", &link).unwrap();
        let error = Config::change(&link, Setting::Segments(8)).unwrap_err();
        assert!(error.to_string().contains("doesn't exist"), "{error}");
        assert!(link.is_symlink());
    }
}
