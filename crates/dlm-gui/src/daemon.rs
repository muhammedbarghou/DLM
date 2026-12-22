//! Makes sure something downloads the queue: finds `dlm`, starts its daemon,
//! and says when nothing downloads. The window never downloads itself.

use std::ffi::OsStr;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use dlm_core::config::config_path;
use dlm_core::control::{queue_is_running, queue_lock_path};
use dlm_core::error::Error;
use dlm_core::lock::{LockKind, daemon_info, lock_holder};
use dlm_core::state::{AppState, DownloadItem, DownloadStatus, state_path};
use serde::Serialize;

/// How long a daemon may take to start. One that quits is noticed sooner.
const PATIENCE: Duration = Duration::from_secs(3);

/// A new daemon writes `daemon.json` right after it took the lock. Only after
/// this long does a missing file mean that the daemon is an old one.
const GRACE: Duration = Duration::from_secs(1);

pub const NO_DLM: &str = "dlm wasn't found next to this window or in your PATH";

/// The files and programs involved. Tests put their own in place.
#[derive(Debug, Clone)]
pub struct Env {
    /// `None` if there is no `dlm` on this computer.
    pub dlm: Option<PathBuf>,
    pub systemctl: PathBuf,
    pub state_file: PathBuf,
    pub config_file: PathBuf,
    /// The systemd service from the README; it may not exist.
    pub service_file: PathBuf,
    pub patience: Duration,
}

impl Env {
    /// The real ones on this computer.
    pub fn of_this_computer() -> dlm_core::error::Result<Env> {
        let home = || Error::State("could not find your home folder".into());
        let config = config_path().ok_or_else(home)?;
        // `<config>/dlm/config.toml`
        let config_dir = config.ancestors().nth(2).ok_or_else(home)?;
        let own_exe = std::env::current_exe().unwrap_or_default();
        let path = std::env::var_os("PATH").unwrap_or_default();
        Ok(Env {
            dlm: find_dlm(&own_exe, &path),
            systemctl: "systemctl".into(),
            state_file: state_path().ok_or_else(home)?,
            config_file: config.clone(),
            service_file: config_dir.join("systemd/user/dlm.service"),
            patience: PATIENCE,
        })
    }
}

/// What the bar at the top of the window says.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind")]
pub enum Problem {
    /// Downloads wait, and nobody downloads them.
    Stopped,
    /// `dlm start` or `dlm tui` downloads the queue.
    InTerminal,
    OldDaemon {
        fix: Fix,
    },
    /// The queue's file can't be read.
    Unreadable {
        text: String,
    },
}

/// How to get from an old daemon to the current one.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "how")]
pub enum Fix {
    /// The service starts the right `dlm`; it only runs since before the update.
    Restart,
    /// The service starts another `dlm`, at this path.
    UseThisDlm { instead_of: String },
    /// It isn't the service: the user has to stop it.
    StopIt,
}

/// "Start with the computer".
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state")]
pub enum Autostart {
    On,
    Off,
    /// It is on, but the `dlm` it starts is gone.
    Broken {
        dlm: String,
    },
}

/// The `dlm` next to this program, else the first one in `path`.
pub fn find_dlm(own_exe: &Path, path: &OsStr) -> Option<PathBuf> {
    let next_to_us = own_exe.parent().map(Path::to_path_buf);
    next_to_us
        .into_iter()
        .chain(std::env::split_paths(path))
        .map(|folder| folder.join("dlm"))
        .find(|dlm| dlm.is_file())
}

/// Starts the daemon unless somebody already downloads the queue. The error
/// is the reason, for the user.
pub fn start(env: &Env) -> std::result::Result<(), String> {
    if somebody_downloads(env) {
        return Ok(());
    }
    if env.service_file.exists() {
        // Its answer says little: it reports success even if dlm quits at once.
        let _ = systemctl(env, &["start", "dlm"]);
        if wait_until_downloading(env, || false) {
            return Ok(());
        }
        // Or systemd tries again every few seconds, next to our own daemon.
        let _ = systemctl(env, &["stop", "dlm"]);
    }
    start_directly(env)
}

/// Starts `dlm daemon` in a session of its own, so it outlives the window.
fn start_directly(env: &Env) -> std::result::Result<(), String> {
    let dlm = env.dlm.as_ref().ok_or(NO_DLM)?;
    let log_path = env.state_file.with_file_name("daemon.log");
    let failed = |e: std::io::Error| format!("could not start {}: {e}", dlm.display());
    if let Some(folder) = log_path.parent() {
        std::fs::create_dir_all(folder).map_err(failed)?;
    }
    let log = File::create(&log_path).map_err(failed)?;
    let mut daemon = Command::new("setsid")
        .arg(dlm)
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(failed)?)
        .stderr(log)
        .spawn()
        .map_err(failed)?;
    let started = wait_until_downloading(env, || matches!(daemon.try_wait(), Ok(Some(_))));
    let quit = matches!(daemon.try_wait(), Ok(Some(_)));
    // Somebody has to wait for its end, or it stays in the process list.
    std::thread::spawn(move || daemon.wait());
    if started {
        return Ok(());
    }
    let log = std::fs::read_to_string(&log_path).unwrap_or_default();
    let last_line = log.lines().rfind(|line| !line.trim().is_empty());
    Err(match last_line {
        Some(line) if quit => line.trim_start_matches("error: ").to_string(),
        _ => format!("the daemon didn't start within {:?}", env.patience),
    })
}

fn somebody_downloads(env: &Env) -> bool {
    queue_is_running(&env.state_file).unwrap_or(false)
}

/// Waits until somebody downloads the queue, for as long as `env` allows or
/// until `gave_up` says there is no hope. Returns whether somebody does.
fn wait_until_downloading(env: &Env, mut gave_up: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    loop {
        if somebody_downloads(env) {
            return true;
        }
        if gave_up() || began.elapsed() >= env.patience {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Runs `systemctl --user` with `args`; an error carries its message.
fn systemctl(env: &Env, args: &[&str]) -> Result<()> {
    let output = Command::new(&env.systemctl)
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("could not run systemctl")?;
    let message = String::from_utf8_lossy(&output.stderr);
    ensure!(output.status.success(), "systemctl: {}", message.trim());
    Ok(())
}

/// Restarts the service, for example after an update.
pub fn restart(env: &Env) -> std::result::Result<(), String> {
    systemctl(env, &["restart", "dlm"]).map_err(|e| e.to_string())?;
    if wait_until_downloading(env, || false) {
        Ok(())
    } else {
        start(env)
    }
}

pub fn autostart(env: &Env) -> Autostart {
    let Some(dlm) = service_dlm(env) else {
        return Autostart::Off;
    };
    if systemctl(env, &["is-enabled", "dlm"]).is_err() {
        Autostart::Off
    } else if Path::new(&dlm).is_file() {
        Autostart::On
    } else {
        Autostart::Broken { dlm }
    }
}

/// Switches "start with the computer" on or off. A running daemon keeps
/// running, and an existing service file is never changed.
pub fn set_autostart(env: &Env, on: bool) -> Result<()> {
    if !on {
        return systemctl(env, &["disable", "dlm"]);
    }
    if !env.service_file.exists() {
        let dlm = env.dlm.as_ref().context(NO_DLM)?;
        let text = SERVICE.replace("DLM", &quoted(dlm)?);
        write_service(env, &text)?;
        systemctl(env, &["daemon-reload"])?;
    }
    systemctl(env, &["enable", "dlm"])
}

/// Makes the service start this window's `dlm`. Changes only that line.
pub fn repair_service(env: &Env) -> Result<()> {
    let dlm = quoted(env.dlm.as_ref().context(NO_DLM)?)?;
    let text = std::fs::read_to_string(&env.service_file)
        .with_context(|| format!("could not read {}", env.service_file.display()))?;
    let mut new = String::new();
    for line in text.split_inclusive('\n') {
        match line.strip_prefix(EXEC_START) {
            Some(command) => {
                let (_, arguments) = split_program(command);
                new.push_str(&format!("{EXEC_START}{dlm}{arguments}"));
            }
            None => new.push_str(line),
        }
    }
    write_service(env, &new)?;
    systemctl(env, &["daemon-reload"])
}

const EXEC_START: &str = "ExecStart=";

/// As in the README.
const SERVICE: &str = "\
[Unit]
Description=dlm download daemon

[Service]
ExecStart=DLM daemon
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
";

fn write_service(env: &Env, text: &str) -> Result<()> {
    let path = &env.service_file;
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(path, text));
    written.with_context(|| format!("could not write {}", path.display()))
}

/// The program the service starts; `None` without a service.
fn service_dlm(env: &Env) -> Option<String> {
    let text = std::fs::read_to_string(&env.service_file).ok()?;
    let command = text.lines().find_map(|l| l.strip_prefix(EXEC_START))?;
    Some(split_program(command).0.to_string())
}

/// Splits `"/a b/dlm" daemon` or `/a/dlm daemon` after the program. The
/// quotes are left out, and the rest keeps its space.
fn split_program(command: &str) -> (&str, &str) {
    if let Some(quoted) = command.strip_prefix('"') {
        quoted.split_once('"').unwrap_or((quoted, ""))
    } else {
        let end = command.find(char::is_whitespace).unwrap_or(command.len());
        command.split_at(end)
    }
}

/// `path` for a service file, where some characters have a meaning.
fn quoted(path: &Path) -> Result<String> {
    let text = path.to_str().context("dlm's path isn't valid text")?;
    ensure!(
        !text.contains(['"', '\\', '%', '$', '\n']),
        "{text} contains a character that systemd doesn't take"
    );
    Ok(format!("\"{text}\""))
}

/// Watches who downloads the queue.
pub struct Watcher {
    env: Env,
    /// Since when a daemon runs.
    daemon_since: Option<Instant>,
    /// What to do about the running daemon, once it is known to be old.
    old: Option<Fix>,
}

impl Watcher {
    pub fn new(env: Env) -> Watcher {
        Watcher {
            env,
            daemon_since: None,
            old: None,
        }
    }

    /// What is wrong now, if anything.
    pub fn check(&mut self, state: &dlm_core::error::Result<AppState>) -> Option<Problem> {
        let state = match state {
            Ok(state) => state,
            Err(e) => {
                return Some(Problem::Unreadable {
                    text: e.to_string(),
                });
            }
        };
        let holder = lock_holder(&queue_lock_path(&self.env.state_file)).ok()?;
        if holder != Some(LockKind::Daemon) {
            self.daemon_since = None;
            self.old = None;
        }
        match holder {
            Some(LockKind::Daemon) => self.check_daemon(),
            Some(LockKind::Start | LockKind::Tui) => Some(Problem::InTerminal),
            None => state.items.iter().any(waits).then_some(Problem::Stopped),
        }
    }

    fn check_daemon(&mut self) -> Option<Problem> {
        let since = *self.daemon_since.get_or_insert_with(Instant::now);
        let is_old = match daemon_info(&self.env.state_file).ok()? {
            Some(info) => info.version != env!("CARGO_PKG_VERSION"),
            None => since.elapsed() >= GRACE,
        };
        if !is_old {
            self.old = None;
            return None;
        }
        // Found out only once: it asks systemctl.
        let env = &self.env;
        let fix = self.old.get_or_insert_with(|| how_to_replace(env)).clone();
        Some(Problem::OldDaemon { fix })
    }
}

/// Whether `item` would download by itself if the queue ran.
fn waits(item: &DownloadItem) -> bool {
    !item.held
        && !matches!(
            item.status,
            DownloadStatus::Completed | DownloadStatus::Failed
        )
}

fn how_to_replace(env: &Env) -> Fix {
    let service_dlm = service_dlm(env).filter(|_| systemctl(env, &["is-active", "dlm"]).is_ok());
    let Some(service_dlm) = service_dlm else {
        return Fix::StopIt;
    };
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    let ours = env.dlm.as_deref().and_then(real);
    if ours.is_some() && real(Path::new(&service_dlm)) == ours {
        Fix::Restart
    } else {
        Fix::UseThisDlm {
            instead_of: service_dlm,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use dlm_core::lock::{DaemonInfo, take_lock, write_daemon_info};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    /// A temporary home with a `dlm` and a `systemctl` that only pretend.
    pub(crate) struct Home {
        pub dir: PathBuf,
        pub env: Env,
    }

    /// Holds the queue lock for a while, like a real daemon.
    const GOOD_DLM: &str = r#"echo $$ >> DIR/pids
printf daemon > DIR/data/dlm.lock
exec flock -n -F DIR/data/dlm.lock sleep 20"#;

    /// `start` runs what the service file says, as systemd would.
    const SYSTEMCTL: &str = r#"echo "$*" >> DIR/systemctl.log
case "$2" in
start) sh -c "$(sed -n 's/^ExecStart=//p' DIR/dlm.service)" > /dev/null 2>&1 & ;;
is-enabled) test -e DIR/enabled ;;
is-active) test -e DIR/active ;;
esac"#;

    impl Home {
        pub fn new(name: &str) -> Home {
            let dir = std::env::temp_dir().join(format!("dlm-gui-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("data")).unwrap();
            let home = Home {
                env: Env {
                    dlm: Some(dir.join("dlm")),
                    systemctl: dir.join("systemctl"),
                    state_file: dir.join("data/state.json"),
                    config_file: dir.join("config.toml"),
                    service_file: dir.join("dlm.service"),
                    patience: Duration::from_millis(1500),
                },
                dir,
            };
            home.program("dlm", GOOD_DLM);
            home.program("systemctl", SYSTEMCTL);
            home
        }

        pub fn program(&self, name: &str, script: &str) -> PathBuf {
            let path = self.dir.join(name);
            let script = script.replace("DIR", self.dir.to_str().unwrap());
            fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
            path
        }

        fn service(&self, dlm: &Path) {
            let text = format!("[Service]\nExecStart={} daemon\n", dlm.display());
            fs::write(&self.env.service_file, text).unwrap();
        }

        fn mark(&self, name: &str) {
            fs::write(self.dir.join(name), "").unwrap();
        }

        fn systemctl_log(&self) -> String {
            fs::read_to_string(self.dir.join("systemctl.log")).unwrap_or_default()
        }

        /// The process IDs of all pretended daemons so far.
        fn pids(&self) -> Vec<String> {
            let text = fs::read_to_string(self.dir.join("pids")).unwrap_or_default();
            text.lines().map(String::from).collect()
        }

        fn is_running(&self) -> bool {
            queue_is_running(&self.env.state_file).unwrap()
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            for pid in self.pids() {
                let _ = Command::new("kill").arg(pid).output();
            }
        }
    }

    // Finding and starting.

    #[test]
    fn finds_dlm_next_to_the_window_first() {
        let home = Home::new("find");
        let other = home.dir.join("bin");
        fs::create_dir_all(&other).unwrap();
        fs::copy(home.dir.join("dlm"), other.join("dlm")).unwrap();
        let path = std::env::join_paths(["/no/such/folder".as_ref(), other.as_path()]).unwrap();

        let own = home.dir.join("dlm-gui");
        assert_eq!(find_dlm(&own, &path), Some(home.dir.join("dlm")));
        let alone = home.dir.join("data/dlm-gui");
        assert_eq!(find_dlm(&alone, &path), Some(other.join("dlm")));
        assert_eq!(find_dlm(&alone, "/no/such/folder".as_ref()), None);
    }

    #[test]
    fn starts_through_the_service() {
        let home = Home::new("service");
        home.service(&home.dir.join("dlm"));
        assert_eq!(start(&home.env), Ok(()));
        assert!(home.is_running());
        assert_eq!(home.systemctl_log(), "--user start dlm\n");
        assert_eq!(home.pids().len(), 1);
    }

    #[test]
    fn starts_without_a_service() {
        let home = Home::new("direct");
        assert_eq!(start(&home.env), Ok(()));
        assert!(home.is_running());
        assert_eq!(home.systemctl_log(), "");
    }

    #[test]
    fn broken_service_falls_back() {
        let home = Home::new("broken");
        home.service(Path::new("/no/such/dlm"));
        assert_eq!(start(&home.env), Ok(()));
        assert!(home.is_running());
        // systemd would otherwise try the missing program again and again.
        assert_eq!(home.systemctl_log(), "--user start dlm\n--user stop dlm\n");
    }

    #[test]
    fn starts_nothing_if_the_queue_runs() {
        let home = Home::new("already");
        assert_eq!(start(&home.env), Ok(()));
        assert_eq!(start(&home.env), Ok(()));
        assert_eq!(home.pids().len(), 1);
    }

    #[test]
    fn reason_is_the_last_line() {
        let home = Home::new("reason");
        home.program("dlm", "echo starting\necho 'error: bad config' >&2\nexit 1");
        let began = Instant::now();
        assert_eq!(start(&home.env), Err("bad config".into()));
        assert!(began.elapsed() < home.env.patience, "it quit at once");
    }

    #[test]
    fn a_silent_daemon_is_reported_too() {
        let home = Home::new("silent");
        home.program("dlm", "echo $$ >> DIR/pids\nexec sleep 20");
        let reason = start(&home.env).unwrap_err();
        assert!(reason.contains("didn't start"), "{reason}");
    }

    #[test]
    fn no_dlm_is_a_clear_reason() {
        let mut home = Home::new("none");
        home.env.dlm = None;
        let reason = start(&home.env).unwrap_err();
        assert!(reason.contains("dlm wasn't found"), "{reason}");
    }

    #[test]
    fn daemon_gets_its_own_session() {
        let home = Home::new("session");
        start(&home.env).unwrap();
        let pid = &home.pids()[0];
        let ps = Command::new("ps").args(["-o", "sid=", "-p", pid]).output();
        let session = String::from_utf8(ps.unwrap().stdout).unwrap();
        assert_eq!(session.trim(), pid, "so it outlives the window");
    }

    #[test]
    fn restart_goes_through_the_service() {
        let home = Home::new("restart");
        home.program(
            "systemctl",
            "echo \"$*\" >> DIR/systemctl.log\nDIR/dlm > /dev/null 2>&1 &",
        );
        assert_eq!(restart(&home.env), Ok(()));
        assert_eq!(home.systemctl_log(), "--user restart dlm\n");
    }

    // The service.

    #[test]
    fn autostart_on_writes_the_service() {
        let home = Home::new("auto-on");
        assert_eq!(autostart(&home.env), Autostart::Off);
        set_autostart(&home.env, true).unwrap();
        let text = fs::read_to_string(&home.env.service_file).unwrap();
        let start = format!("ExecStart=\"{}\" daemon\n", home.dir.join("dlm").display());
        assert!(text.contains(&start), "{text}");
        for line in ["Restart=on-failure", "WantedBy=default.target"] {
            assert!(text.contains(line), "{text}");
        }
        assert_eq!(
            home.systemctl_log().lines().collect::<Vec<_>>(),
            ["--user daemon-reload", "--user enable dlm"],
            "enabled for the next login, but not started a second time"
        );
        home.mark("enabled");
        assert_eq!(autostart(&home.env), Autostart::On);
    }

    #[test]
    fn existing_service_is_not_changed() {
        let home = Home::new("auto-existing");
        home.service(Path::new("/other/dlm"));
        let before = fs::read_to_string(&home.env.service_file).unwrap();
        set_autostart(&home.env, true).unwrap();
        assert_eq!(fs::read_to_string(&home.env.service_file).unwrap(), before);
        home.mark("enabled");
        let broken = Autostart::Broken {
            dlm: "/other/dlm".into(),
        };
        assert_eq!(autostart(&home.env), broken);
    }

    #[test]
    fn off_disables_without_stopping() {
        let home = Home::new("auto-off");
        home.service(&home.dir.join("dlm"));
        set_autostart(&home.env, false).unwrap();
        assert_eq!(home.systemctl_log(), "--user disable dlm\n");
    }

    #[test]
    fn a_failing_systemctl_is_an_error() {
        let home = Home::new("auto-fail");
        home.program("systemctl", "echo 'no bus' >&2; exit 1");
        let error = set_autostart(&home.env, true).unwrap_err().to_string();
        assert!(error.contains("no bus"), "{error}");
    }

    #[test]
    fn repair_changes_only_execstart() {
        let home = Home::new("repair");
        let text = "# mine\n[Service]\nExecStart=/old/dlm daemon --limit 2M\nNice=5\n";
        fs::write(&home.env.service_file, text).unwrap();
        repair_service(&home.env).unwrap();
        let new = format!("\"{}\" daemon --limit 2M", home.dir.join("dlm").display());
        assert_eq!(
            fs::read_to_string(&home.env.service_file).unwrap(),
            text.replace("/old/dlm daemon --limit 2M", &new)
        );
        assert_eq!(home.systemctl_log(), "--user daemon-reload\n");
    }

    // The bar.

    fn state(status: DownloadStatus, held: bool) -> dlm_core::error::Result<AppState> {
        let mut state = AppState::default();
        state.add("https://x.test/a", None, "/tmp".into(), None)?;
        state.items[0].status = status;
        state.items[0].held = held;
        Ok(state)
    }

    #[test]
    fn stopped_only_while_something_waits() {
        use DownloadStatus::{Completed, Downloading, Failed, Paused, Queued};
        let mut watcher = Watcher::new(Home::new("bar-stopped").env.clone());
        for (status, held, waits) in [
            (Queued, false, true),
            (Paused, false, true),
            (Downloading, false, true), // left by a crash
            (Paused, true, false),
            (Completed, false, false),
            (Failed, false, false),
        ] {
            let expected = waits.then_some(Problem::Stopped);
            let problem = watcher.check(&state(status, held));
            assert_eq!(problem, expected, "{status:?} held {held}");
        }
        assert_eq!(watcher.check(&Ok(AppState::default())), None);
    }

    #[test]
    fn unreadable_queue_says_why() {
        let mut watcher = Watcher::new(Home::new("bar-unreadable").env.clone());
        let error = Err(Error::State("/x/state.json: broken".into()));
        let text = Error::State("/x/state.json: broken".into()).to_string();
        assert_eq!(watcher.check(&error), Some(Problem::Unreadable { text }));
    }

    #[tokio::test]
    async fn terminal_is_named() {
        let home = Home::new("bar-terminal");
        let lock = queue_lock_path(&home.env.state_file);
        let _lock = take_lock(&lock, LockKind::Start).await.unwrap().unwrap();
        let mut watcher = Watcher::new(home.env.clone());
        let problem = watcher.check(&Ok(AppState::default()));
        assert_eq!(problem, Some(Problem::InTerminal));
    }

    /// The problem with a daemon that wrote `version`, or nothing at all.
    async fn with_daemon(home: &Home, version: Option<&str>) -> Option<Problem> {
        let lock = queue_lock_path(&home.env.state_file);
        let _lock = take_lock(&lock, LockKind::Daemon).await.unwrap().unwrap();
        if let Some(version) = version {
            let info = DaemonInfo {
                version: version.into(),
                limit: None,
                parallel: None,
            };
            write_daemon_info(&home.env.state_file, &info).unwrap();
        }
        let mut watcher = Watcher::new(home.env.clone());
        let first = watcher.check(&Ok(AppState::default()));
        if version.is_none() {
            assert_eq!(first, None, "it may have only just started");
        }
        tokio::time::sleep(GRACE + Duration::from_millis(50)).await;
        watcher.check(&Ok(AppState::default()))
    }

    #[tokio::test]
    async fn current_daemon_is_no_problem() {
        let home = Home::new("bar-current");
        let problem = with_daemon(&home, Some(env!("CARGO_PKG_VERSION"))).await;
        assert_eq!(problem, None);
    }

    #[tokio::test]
    async fn old_daemon_and_how_to_fix_it() {
        let old = |fix| Some(Problem::OldDaemon { fix });
        // Not the service.
        let home = Home::new("bar-old");
        assert_eq!(with_daemon(&home, None).await, old(Fix::StopIt));
        // The service, with this window's dlm.
        home.service(&home.dir.join("dlm"));
        home.mark("active");
        assert_eq!(with_daemon(&home, Some("0.1.0")).await, old(Fix::Restart));
        // The service, with another dlm: a restart would start the old one.
        home.service(Path::new("/old/dlm"));
        let instead_of = "/old/dlm".into();
        assert_eq!(
            with_daemon(&home, None).await,
            old(Fix::UseThisDlm { instead_of })
        );
    }
}
