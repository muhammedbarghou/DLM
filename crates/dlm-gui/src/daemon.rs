//! Makes sure something downloads the queue: finds `dlm`, starts its daemon,
//! and says when nothing downloads. The window never downloads itself.

use std::cmp::Ordering;
use std::ffi::OsStr;
use std::fs::File;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use dlm_core::config::config_path;
use dlm_core::control::{queue_is_running, queue_lock_path};
use dlm_core::error::Error;
use dlm_core::files;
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
    /// Held while a daemon is started or stopped: only one at a time.
    pub busy: Arc<Mutex<()>>,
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
            busy: Arc::default(),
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
    /// dlm was updated while this window was open.
    NewerDaemon,
    /// The queue's file can't be read.
    Unreadable {
        text: String,
    },
}

/// How to get from an old daemon to the current one.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "how")]
pub enum Fix {
    /// The right `dlm` would start; the daemon only runs since before the update.
    Restart,
    /// The service starts another `dlm`, at this path.
    UseThisDlm { instead_of: String },
    /// The service file is written by hand in a way we don't change.
    EditService { file: String },
    /// It isn't the service and too old to say its process ID: the user has
    /// to stop it.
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
    let _busy = busy(env);
    start_unless_running(env)
}

/// The lock is only a queue: a panic leaves nothing half-done in it.
fn busy(env: &Env) -> MutexGuard<'_, ()> {
    env.busy.lock().unwrap_or_else(|e| e.into_inner())
}

fn start_unless_running(env: &Env) -> std::result::Result<(), String> {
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
    Err(reason(&log)
        .filter(|_| quit)
        .unwrap_or_else(|| format!("the daemon didn't start within {:?}", env.patience)))
}

/// Why dlm quit, from what it printed. A mistake in the config comes in
/// several lines: the first names the file, the last says what is wrong, and
/// between them is a drawing that needs a fixed-width font.
fn reason(log: &str) -> Option<String> {
    let lines: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).collect();
    let last = *lines.last()?;
    let first = lines.iter().rev().find_map(|l| l.strip_prefix("error: "));
    Some(match first {
        Some(first) if !last.starts_with("error: ") => format!("{first}: {last}"),
        Some(first) => first.to_string(),
        None => last.to_string(),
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

/// Replaces the running daemon by a new one, for example after an update.
/// Its downloads are saved and continue.
pub fn restart(env: &Env) -> std::result::Result<(), String> {
    let _busy = busy(env);
    if systemctl(env, &["is-active", "dlm"]).is_ok() {
        systemctl(env, &["restart", "dlm"]).map_err(|e| e.to_string())?;
        wait_until_downloading(env, || false);
    } else if let Some(pid) = daemon_pid(env) {
        // SIGTERM: it saves its progress before it stops.
        let sent = Command::new("kill").arg(pid.to_string()).status();
        sent.map_err(|e| format!("could not stop the daemon: {e}"))?;
        let began = Instant::now();
        while somebody_downloads(env) {
            if began.elapsed() >= 3 * env.patience {
                return Err("the old daemon doesn't stop".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    start_unless_running(env)
}

/// The process of the running daemon, if it is new enough to say so.
fn daemon_pid(env: &Env) -> Option<u32> {
    daemon_info(&env.state_file).ok()??.pid
}

pub fn autostart(env: &Env) -> Autostart {
    let service = Service::read(env);
    if service == Service::Missing || systemctl(env, &["is-enabled", "dlm"]).is_err() {
        return Autostart::Off;
    }
    match service {
        Service::Starts { dlm, .. } if !Path::new(&dlm).is_file() => Autostart::Broken { dlm },
        _ => Autostart::On,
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

/// Makes the service start this window's `dlm`. Changes only the program's
/// name, and nothing at all in a file it doesn't fully understand.
pub fn repair_service(env: &Env) -> Result<()> {
    let ours = quoted(env.dlm.as_ref().context(NO_DLM)?)?;
    let Service::Starts { at, .. } = Service::read(env) else {
        bail!(
            "this service is written by hand; change its ExecStart yourself: {}",
            env.service_file.display()
        );
    };
    let mut text = std::fs::read_to_string(&env.service_file)?;
    text.replace_range(at, &ours);
    write_service(env, &text)?;
    systemctl(env, &["daemon-reload"])
}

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
    files::replace(path, text).with_context(|| format!("could not write {}", path.display()))
}

/// What the service file starts.
#[derive(Debug, PartialEq)]
enum Service {
    Missing,
    /// `dlm`, at this path; `at` is where it stands in the file, with quotes.
    Starts {
        dlm: String,
        at: Range<usize>,
    },
    /// Anything else, such as `/usr/bin/env dlm daemon`.
    ByHand,
}

impl Service {
    fn read(env: &Env) -> Service {
        let Ok(text) = std::fs::read_to_string(&env.service_file) else {
            return Service::Missing;
        };
        // systemd adds the files in this folder to the service.
        let mut additions = env.service_file.clone().into_os_string();
        additions.push(".d");
        if Path::new(&additions).exists() {
            return Service::ByHand;
        }
        Service::parse(&text)
    }

    /// Understands exactly one plain `ExecStart` line whose program is `dlm`.
    fn parse(text: &str) -> Service {
        let mut commands = Vec::new();
        let mut start = 0;
        for line in text.split_inclusive('\n') {
            if let Some((key, value)) = line.split_once('=')
                && key.trim() == "ExecStart"
            {
                commands.push((start + key.len() + 1, value));
            }
            start += line.len();
        }
        let [(start, command)] = commands[..] else {
            return if commands.is_empty() {
                Service::Missing
            } else {
                Service::ByHand
            };
        };
        // `-`, `:`, `+` and `!` before the program only change how it is run.
        let program = command
            .trim_start()
            .trim_start_matches(['-', ':', '+', '!']);
        let start = start + command.len() - program.len();
        let (name, length) = match program.strip_prefix('"') {
            Some(quoted) => match quoted.split_once('"') {
                Some((name, _)) => (name, name.len() + 2),
                None => return Service::ByHand,
            },
            None => {
                let end = program.find(char::is_whitespace).unwrap_or(program.len());
                (&program[..end], end)
            }
        };
        let home = std::env::home_dir().unwrap_or_default();
        let dlm = match name.strip_prefix("%h/") {
            Some(rest) => home.join(rest).display().to_string(),
            None => name.to_string(),
        };
        let is_plain = dlm.starts_with('/')
            && !dlm.contains(['%', '$', '\\'])
            && !command.trim_end().ends_with('\\')
            && Path::new(&dlm).file_name() == Some(OsStr::new("dlm"));
        if is_plain {
            Service::Starts {
                dlm,
                at: start..start + length,
            }
        } else {
            Service::ByHand
        }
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
            Some(info) => match numbers(&info.version).cmp(&numbers(env!("CARGO_PKG_VERSION"))) {
                Ordering::Less => true,
                Ordering::Equal => false,
                Ordering::Greater => return Some(Problem::NewerDaemon),
            },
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

/// `0.10.2` as `[0, 10, 2]`, which compares as versions do.
fn numbers(version: &str) -> Vec<u64> {
    version.split('.').map(|n| n.parse().unwrap_or(0)).collect()
}

fn how_to_replace(env: &Env) -> Fix {
    if systemctl(env, &["is-active", "dlm"]).is_err() {
        return match daemon_pid(env) {
            Some(_) => Fix::Restart,
            None => Fix::StopIt,
        };
    }
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    let ours = env.dlm.as_deref().and_then(real);
    match Service::read(env) {
        Service::Starts { dlm, .. } if ours.is_some() && real(Path::new(&dlm)) == ours => {
            Fix::Restart
        }
        Service::Starts { dlm, .. } => Fix::UseThisDlm { instead_of: dlm },
        Service::ByHand | Service::Missing => Fix::EditService {
            file: env.service_file.display().to_string(),
        },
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
                    busy: Arc::default(),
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
    fn a_config_mistake_names_the_file() {
        let home = Home::new("toml");
        // What dlm really prints for `segments = = 4`.
        home.program(
            "dlm",
            "cat >&2 <<'END'
error: invalid config: /x/config.toml: TOML parse error at line 1, column 12
  |
1 | segments = = 4
  |            ^
extra `=`, expected nothing

END
exit 1",
        );
        let expected = "invalid config: /x/config.toml: TOML parse error at line 1, column 12: \
                        extra `=`, expected nothing";
        assert_eq!(start(&home.env), Err(expected.into()));
    }

    #[test]
    fn two_starts_at_once_start_one_daemon() {
        let home = Home::new("twice");
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| assert_eq!(start(&home.env), Ok(())));
            }
        });
        assert_eq!(home.pids().len(), 1);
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
        assert_eq!(
            home.systemctl_log(),
            "--user is-active dlm\n--user restart dlm\n"
        );
    }

    #[test]
    fn restart_without_a_service_stops_the_old_daemon() {
        let home = Home::new("restart-direct");
        // Not the service.
        home.program("systemctl", "exit 3");
        start(&home.env).unwrap();
        let old = home.pids()[0].clone();
        let info = DaemonInfo {
            version: "0.1.0".into(),
            limit: None,
            parallel: None,
            pid: old.parse().ok(),
        };
        write_daemon_info(&home.env.state_file, &info).unwrap();
        assert_eq!(restart(&home.env), Ok(()));
        assert!(home.is_running());
        assert_eq!(home.pids().len(), 2);
        assert!(!Path::new("/proc").join(&old).join("fd/1").exists());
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

    /// What the window makes of a service with this file, once it is enabled,
    /// and what `repair_service` leaves in it.
    fn judge(name: &str, text: &str) -> (Autostart, std::result::Result<String, String>) {
        let home = Home::new(name);
        fs::write(&home.env.service_file, text).unwrap();
        home.mark("enabled");
        let autostart = autostart(&home.env);
        let repaired = repair_service(&home.env)
            .map(|()| fs::read_to_string(&home.env.service_file).unwrap())
            .map_err(|e| e.to_string());
        if repaired.is_err() {
            let now = fs::read_to_string(&home.env.service_file).unwrap();
            assert_eq!(now, text, "a refused repair changes nothing");
        }
        (autostart, repaired)
    }

    #[test]
    fn hand_written_services_are_left_alone() {
        for (i, line) in [
            "ExecStart=/usr/bin/env dlm daemon",
            "ExecStart=/usr/bin/nice -n 10 /x/dlm daemon",
            "ExecStart=/bin/sh -c 'exec dlm daemon'",
            "ExecStart=@/x/dlm dlm daemon",
            "ExecStart=%t/dlm daemon",
            "ExecStart=$HOME/dlm daemon",
            "ExecStart=\nExecStart=/x/dlm daemon",
            "ExecStart=/x/dlm daemon\nExecStart=/y/dlm daemon",
        ]
        .into_iter()
        .enumerate()
        {
            let text = format!("[Service]\n{line}\n");
            let (autostart, repaired) = judge(&format!("hand-{i}"), &text);
            assert_eq!(autostart, Autostart::On, "{line}: we can't say it's broken");
            let error = repaired.unwrap_err();
            assert!(error.contains("dlm.service"), "{line}: {error}");
        }
    }

    #[test]
    fn unusual_but_clear_services_are_repaired() {
        let home = std::env::home_dir().unwrap();
        for (i, (before, program, after)) in [
            ("ExecStart=-", "/x/dlm", " daemon"),
            ("ExecStart = ", "/x/dlm", " daemon --limit 2M"),
            ("# ExecStart=/old\nExecStart=", "\"/x y/dlm\"", " daemon"),
            ("ExecStart=", "%h/no-such-folder/dlm", " daemon"),
        ]
        .into_iter()
        .enumerate()
        {
            let name = format!("clear-{i}");
            let text = format!("[Service]\n{before}{program}{after}\nNice=5\n");
            let (autostart, repaired) = judge(&name, &text);
            let missing = program
                .trim_matches('"')
                .replace("%h", home.to_str().unwrap());
            assert_eq!(autostart, Autostart::Broken { dlm: missing }, "{text}");
            let ours = Home::new(&name).dir.join("dlm");
            let expected = format!("[Service]\n{before}\"{}\"{after}\nNice=5\n", ours.display());
            assert_eq!(repaired, Ok(expected));
        }
    }

    #[test]
    fn a_service_with_additions_is_left_alone() {
        let home = Home::new("drop-in");
        home.service(Path::new("/x/dlm"));
        let additions = home.dir.join("dlm.service.d");
        fs::create_dir_all(&additions).unwrap();
        fs::write(
            additions.join("own.conf"),
            "[Service]\nExecStart=\nExecStart=/y\n",
        )
        .unwrap();
        assert!(repair_service(&home.env).is_err());
    }

    #[test]
    fn repair_keeps_a_link_to_the_service() {
        let home = Home::new("service-link");
        let real = home.dir.join("real.service");
        fs::write(&real, "[Service]\nExecStart=/x/dlm daemon\n").unwrap();
        std::os::unix::fs::symlink(&real, &home.env.service_file).unwrap();
        repair_service(&home.env).unwrap();
        assert!(home.env.service_file.is_symlink());
        assert!(!fs::read_to_string(&real).unwrap().contains("/x/dlm"));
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
                pid: None,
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
        // The service, but written in a way we don't change.
        let text = "[Service]\nExecStart=/usr/bin/env dlm daemon\n";
        fs::write(&home.env.service_file, text).unwrap();
        let file = home.env.service_file.display().to_string();
        assert_eq!(
            with_daemon(&home, None).await,
            old(Fix::EditService { file })
        );
    }

    #[tokio::test]
    async fn a_newer_daemon_means_that_the_window_is_old() {
        let home = Home::new("bar-newer");
        for version in ["99.0.0", "0.100.0"] {
            let problem = with_daemon(&home, Some(version)).await;
            assert_eq!(problem, Some(Problem::NewerDaemon), "{version}");
        }
    }
}
