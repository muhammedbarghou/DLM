//! The Settings page: facts from several places in one answer, and changes.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use anyhow::{Context, Result, ensure};
use dlm_core::config::{Config, Setting};
use dlm_core::limit::parse_rate;
use dlm_core::lock::daemon_info;
use serde::{Deserialize, Serialize};

use crate::daemon::{Autostart, Env, NO_DLM, autostart};

#[derive(Debug, PartialEq, Serialize)]
pub struct Settings {
    pub folder: String,
    pub parallel: u8,
    pub segments: u8,
    /// Like `2M`; `None` = unlimited.
    pub limit: Option<String>,
    /// The daemon was started with `--parallel`, which wins over the file.
    pub fixed_parallel: bool,
    /// Like `fixed_parallel`, for `--limit`.
    pub fixed_limit: bool,
    pub autostart: Autostart,
    pub browsers: Vec<Browser>,
    /// The folder to load the browser extension from.
    pub extension: String,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Browser {
    pub name: String,
    pub setup: Setup,
}

#[derive(Debug, PartialEq, Serialize)]
pub enum Setup {
    /// It starts the `dlm` this window uses.
    Done,
    /// It starts another `dlm`, or one that is gone.
    Again,
    Missing,
}

pub fn read(env: &Env) -> Result<Settings> {
    let config = Config::load_from(&env.config_file)?;
    let daemon = daemon_info(&env.state_file)?;
    // An older dlm doesn't know this command: then no browser is shown.
    let status = browser_status(env).unwrap_or_default();
    let ours = env.dlm.as_deref().and_then(real_path);
    let setup = |dlm: Option<String>| match dlm {
        None => Setup::Missing,
        Some(dlm) if ours.is_some() && real_path(Path::new(&dlm)) == ours => Setup::Done,
        Some(_) => Setup::Again,
    };
    Ok(Settings {
        folder: config.download_dir.display().to_string(),
        parallel: config.parallel_downloads,
        segments: config.segments,
        limit: config.speed_limit,
        fixed_parallel: daemon.as_ref().is_some_and(|d| d.parallel.is_some()),
        fixed_limit: daemon.as_ref().is_some_and(|d| d.limit.is_some()),
        autostart: autostart(env),
        browsers: status
            .browsers
            .into_iter()
            .map(|b| Browser {
                name: b.name,
                setup: setup(b.dlm),
            })
            .collect(),
        extension: status.extension,
    })
}

/// What `dlm browser status --json` prints.
#[derive(Debug, Default, Deserialize)]
struct BrowserStatus {
    extension: String,
    browsers: Vec<BrowserEntry>,
}

#[derive(Debug, Deserialize)]
struct BrowserEntry {
    name: String,
    dlm: Option<String>,
}

fn browser_status(env: &Env) -> Result<BrowserStatus> {
    Ok(serde_json::from_str(&dlm(
        env,
        &["browser", "status", "--json"],
    )?)?)
}

/// `path` with every symlink resolved; `None` if there is nothing.
fn real_path(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok()
}

/// Runs `dlm` and returns what it prints; an error carries its message.
fn dlm(env: &Env, args: &[&str]) -> Result<String> {
    let dlm = env.dlm.as_ref().context(NO_DLM)?;
    let output = Command::new(dlm)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("could not run {}", dlm.display()))?;
    let message = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success(),
        "{}",
        message.trim().trim_start_matches("error: ")
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Changes one setting; the error is for the user.
pub fn change(config_file: &Path, setting: Setting) -> std::result::Result<(), String> {
    // Shorter than the errors for the config file, which name file and key.
    let hint = match &setting {
        Setting::ParallelDownloads(n) if !(1..=8).contains(n) => Some("1 to 8"),
        Setting::Segments(n) if !(1..=16).contains(n) => Some("1 to 16"),
        Setting::DownloadDir(dir) if !dir.is_absolute() && !dir.starts_with("~") => {
            Some("Use a full path, starting with / or ~/")
        }
        Setting::SpeedLimit(Some(limit)) if parse_rate(limit).is_err() => {
            Some("Use a whole number like 5, or one with a unit like 500K")
        }
        _ => None,
    };
    if let Some(hint) = hint {
        return Err(hint.into());
    }
    // It reads the file, then writes it: another change must not come between.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    Config::change(config_file, setting)
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Connects dlm to every browser found, with `dlm browser install`.
pub fn set_up_browsers(env: &Env) -> Result<()> {
    dlm(env, &["browser", "install"]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::tests::Home;
    use dlm_core::control::queue_lock_path;
    use dlm_core::lock::{DaemonInfo, LockKind, take_lock, write_daemon_info};
    use std::fs;

    /// A home whose `dlm browser status` answers with `browsers`.
    fn home(name: &str, browsers: &str) -> Home {
        let home = Home::new(&format!("settings-{name}"));
        let status = format!(r#"{{"extension": "/data/extension", "browsers": [{browsers}]}}"#);
        fs::write(home.dir.join("status.json"), status).unwrap();
        home.program("dlm", "echo \"$*\" >> DIR/dlm.log\ncat DIR/status.json");
        home
    }

    fn write_config(home: &Home, text: &str) {
        fs::write(&home.env.config_file, text).unwrap();
    }

    #[test]
    fn settings_combine_all_sources() {
        let home = home("all", "");
        write_config(
            &home,
            "download_dir = \"/data/dl\"\nparallel_downloads = 2\nsegments = 8\nspeed_limit = \"500K\"\n",
        );
        let settings = read(&home.env).unwrap();
        assert_eq!(
            settings,
            Settings {
                folder: "/data/dl".into(),
                parallel: 2,
                segments: 8,
                limit: Some("500K".into()),
                fixed_parallel: false,
                fixed_limit: false,
                autostart: Autostart::Off,
                browsers: vec![],
                extension: "/data/extension".into(),
            }
        );
        let log = fs::read_to_string(home.dir.join("dlm.log")).unwrap();
        assert_eq!(log, "browser status --json\n");
    }

    #[tokio::test]
    async fn fixed_options_are_marked() {
        let home = home("fixed", "");
        let lock = queue_lock_path(&home.env.state_file);
        let _lock = take_lock(&lock, LockKind::Daemon).await.unwrap().unwrap();
        let info = DaemonInfo {
            version: "1".into(),
            limit: Some(5),
            parallel: None,
            pid: None,
        };
        write_daemon_info(&home.env.state_file, &info).unwrap();
        let settings = read(&home.env).unwrap();
        assert!(settings.fixed_limit);
        assert!(!settings.fixed_parallel);
    }

    #[test]
    fn a_new_dlm_path_means_again() {
        let ours = std::env::temp_dir().join(format!(
            "dlm-gui-{}-settings-browsers/dlm",
            std::process::id()
        ));
        let home = home(
            "browsers",
            &format!(
                r#"{{"name": "A", "dlm": "{}"}}, {{"name": "B", "dlm": "/old/dlm"}}, {{"name": "C", "dlm": null}}"#,
                ours.display()
            ),
        );
        assert_eq!(home.env.dlm.as_deref(), Some(ours.as_path()));
        let setups: Vec<_> = read(&home.env)
            .unwrap()
            .browsers
            .into_iter()
            .map(|b| (b.name, b.setup))
            .collect();
        let expected = [
            ("A".to_string(), Setup::Done),
            ("B".to_string(), Setup::Again),
            ("C".to_string(), Setup::Missing),
        ];
        assert_eq!(setups, expected);
    }

    #[test]
    fn works_without_a_dlm_that_knows_browsers() {
        // Before 0.6.0 there was no `browser status`.
        let home = home("old-dlm", "");
        home.program("dlm", "echo 'unknown command' >&2; exit 2");
        assert_eq!(read(&home.env).unwrap().browsers, []);
    }

    #[test]
    fn a_broken_config_is_an_error() {
        let home = home("broken", "");
        write_config(&home, "segments = = 4");
        let error = format!("{:#}", read(&home.env).unwrap_err());
        assert!(error.contains("config.toml"), "{error}");
    }

    #[test]
    fn change_saves_and_explains() {
        let home = home("change", "");
        let file = &home.env.config_file;
        write_config(&home, "# mine\nsegments = 4\n");
        assert_eq!(change(file, Setting::Segments(8)), Ok(()));
        let saved = "# mine\nsegments = 8\n";
        assert_eq!(fs::read_to_string(file).unwrap(), saved);
        for (setting, hint) in [
            (Setting::Segments(0), "1 to 16"),
            (Setting::ParallelDownloads(9), "1 to 8"),
            (Setting::DownloadDir("x".into()), "full path"),
            (Setting::SpeedLimit(Some("fast".into())), "number"),
        ] {
            let error = change(file, setting).unwrap_err();
            assert!(error.contains(hint), "{hint}: {error}");
        }
        assert_eq!(fs::read_to_string(file).unwrap(), saved);
    }

    #[test]
    fn changes_at_the_same_time_are_all_kept() {
        let home = home("race", "");
        let file = &home.env.config_file;
        for round in 1..=20 {
            write_config(&home, "segments = 1\nparallel_downloads = 1\n");
            std::thread::scope(|scope| {
                scope.spawn(|| assert_eq!(change(file, Setting::Segments(9)), Ok(())));
                scope.spawn(|| assert_eq!(change(file, Setting::ParallelDownloads(5)), Ok(())));
            });
            let config = Config::load_from(file).unwrap();
            let both = (config.segments, config.parallel_downloads);
            assert_eq!(both, (9, 5), "round {round}");
        }
    }

    #[test]
    fn unknown_setting_is_refused() {
        let parse = |json| serde_json::from_str::<Setting>(json);
        assert_eq!(
            parse(r#"{"speed_limit": "2M"}"#).unwrap(),
            Setting::SpeedLimit(Some("2M".into()))
        );
        assert_eq!(
            parse(r#"{"speed_limit": null}"#).unwrap(),
            Setting::SpeedLimit(None)
        );
        assert_eq!(
            parse(r#"{"parallel_downloads": 2}"#).unwrap(),
            Setting::ParallelDownloads(2)
        );
        for bad in [r#"{"user_agent": "x"}"#, r#"{"segments": "x"}"#, "{}"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn setting_up_runs_dlm_and_passes_its_error_on() {
        let home = home("set-up", "");
        set_up_browsers(&home.env).unwrap();
        let log = fs::read_to_string(home.dir.join("dlm.log")).unwrap();
        assert_eq!(log, "browser install\n");
        home.program("dlm", "echo 'error: found no Brave' >&2; exit 1");
        let error = set_up_browsers(&home.env).unwrap_err().to_string();
        assert_eq!(error, "found no Brave");
    }
}
