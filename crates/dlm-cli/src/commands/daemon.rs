//! `dlm daemon`: download the queue, and keep going when it is empty.

use std::collections::HashSet;
use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use dlm_core::config::{Config, config_path};
use dlm_core::limit::RateLimiter;
use dlm_core::lock::{DaemonInfo, LockKind, remove_daemon_info, write_daemon_info};
use dlm_core::probe::build_client;
use dlm_core::progress::{ItemResult, ProgressEvent, QueueEvent};
use dlm_core::runner::{LiveConfig, RunOptions, run_queue};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, watch};

use crate::StartArgs;

/// Wait this long before trying again after a network problem, so a daemon
/// started before the Wi-Fi is up still gets its downloads done.
const RETRY_AFTER: Duration = Duration::from_secs(60);

pub async fn run(args: StartArgs) -> Result<ExitCode> {
    let config = Config::load()?;
    let path = super::state_file()?;
    // Held until this function returns; the OS releases it if dlm dies.
    let _running = super::take_queue_lock(&path, LockKind::Daemon).await?;
    let client = build_client(&config)?;
    let options = RunOptions {
        parallel: args.parallel.unwrap_or(config.parallel_downloads),
        limiter: RateLimiter::new(args.limit.or(config.speed_limit_bytes())),
        keep_running: Some(RETRY_AFTER),
        live: config_path().map(|path| LiveConfig {
            path,
            fixed_limit: args.limit.is_some(),
            fixed_parallel: args.parallel.is_some(),
        }),
    };

    // SIGTERM is how systemd stops a service; SIGINT is Ctrl+C.
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let (stop, stopped) = watch::channel(false);
    let exit_code = tokio::spawn(async move {
        let code = tokio::select! {
            _ = terminate.recv() => ExitCode::SUCCESS,
            _ = interrupt.recv() => ExitCode::from(130),
        };
        let _ = stop.send(true);
        code
    });

    let info = DaemonInfo {
        version: env!("CARGO_PKG_VERSION").into(),
        limit: args.limit,
        parallel: args.parallel,
        pid: Some(std::process::id()),
    };
    // Only the window reads this: without it, downloads work all the same.
    let _ = write_daemon_info(&path, &info);
    let (events, mut rx) = mpsc::unbounded_channel();
    log("dlm daemon running");
    let logger = tokio::spawn(async move {
        let mut started = HashSet::new();
        while let Some(event) = rx.recv().await {
            if let Some(line) = log_line(&event, &mut started) {
                log(&line);
            }
        }
    });
    // Only a signal ends the run; `events` is dropped then, ending `logger`.
    let summary = run_queue(client, path.clone(), config, options, events, stopped).await;
    remove_daemon_info(&path);
    logger.await?;
    summary?;
    Ok(exit_code.await?)
}

/// Unlike `println!`, doesn't panic if nobody reads the output any more.
fn log(line: &str) {
    let _ = writeln!(std::io::stdout(), "{line}");
}

/// What to log for `event`, if anything. IDs only: the output usually ends up
/// in the system log, and URLs, names and error texts can contain secrets.
/// `started` remembers the running items: a download that starts over sends
/// `Started` again.
fn log_line(event: &QueueEvent, started: &mut HashSet<u32>) -> Option<String> {
    match event {
        QueueEvent::Item {
            id,
            event: ProgressEvent::Started { .. },
        } => started.insert(*id).then(|| format!("#{id} started")),
        QueueEvent::Item { .. } => None,
        QueueEvent::Settings { applied: true } => Some("settings changed".into()),
        QueueEvent::Settings { applied: false } => {
            Some("the config file has a mistake; keeping the previous settings".into())
        }
        QueueEvent::Finished { id, result } => {
            started.remove(id);
            Some(match result {
                ItemResult::Completed(_) => format!("#{id} completed"),
                ItemResult::Paused => format!("#{id} paused"),
                ItemResult::Failed(_) => format!("#{id} failed (see `dlm tui`)"),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_each_attempt_once() {
        let mut running = HashSet::new();
        let started = QueueEvent::Item {
            id: 1,
            event: ProgressEvent::Started {
                file_name: "a.iso".into(),
                total: None,
            },
        };
        let failed = QueueEvent::Finished {
            id: 1,
            result: ItemResult::Failed("secret".into()),
        };
        let lines: Vec<_> = [&started, &started, &failed, &started]
            .into_iter()
            .filter_map(|e| log_line(e, &mut running))
            .collect();
        assert_eq!(
            lines,
            ["#1 started", "#1 failed (see `dlm tui`)", "#1 started"]
        );
    }
}
