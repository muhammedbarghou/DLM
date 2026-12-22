//! dlm as the browser extension's helper. The browser starts `dlm` and sends
//! it one request; both sides talk through stdin and stdout.
//!
//! Nothing else may be written to stdout: it would break the connection.

pub mod install;
mod messages;
mod take;

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use dlm_core::control;
use dlm_core::state::{AppState, DownloadStatus};
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::time::sleep;

use crate::commands::state_file;
use messages::{Reply, Request, list, read_message, write_message};

/// The extension's ID. It follows from `key` in `extension/manifest.json`.
pub const EXTENSION_ID: &str = "jfejlnlkbdniiflamdknedcmoblefnmj";

/// Whether the browser started dlm for our extension: it passes the
/// extension's address as the first argument.
pub fn started_by_browser(first_arg: Option<&str>) -> bool {
    first_arg
        .and_then(|arg| arg.strip_prefix("chrome-extension://"))
        .and_then(|rest| rest.strip_suffix('/'))
        == Some(EXTENSION_ID)
}

/// How often `watch` looks for changes in the queue.
const WATCH_EVERY: Duration = Duration::from_millis(500);

/// Requests from the browser; closed once the browser closes the connection.
type Requests = UnboundedReceiver<Result<Request>>;

/// Answers one request, then ends.
pub async fn run() -> Result<ExitCode> {
    let mut requests = requests();
    let Some(request) = requests.recv().await else {
        return Ok(ExitCode::SUCCESS);
    };
    let path = state_file()?;
    let result = match request {
        Ok(Request::Watch) => watch(&path, requests).await,
        Ok(Request::Download(offer)) => take::download(&path, offer, requests).await,
        Ok(request) => act(&path, request).await.and_then(|()| send(&Reply::Ok)),
        Err(e) => Err(e),
    };
    if let Err(e) = result {
        send(&Reply::Error {
            message: format!("{e:#}"),
        })?;
    }
    Ok(ExitCode::SUCCESS)
}

/// Reads requests in a thread of its own. Not with tokio's stdin: dlm
/// couldn't exit while that waits for the browser to send more.
fn requests() -> Requests {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let mut input = std::io::stdin();
        while let Some(request) = read_message(&mut input).transpose() {
            let broken = request.is_err();
            if tx.send(request).is_err() || broken {
                break;
            }
        }
    });
    rx
}

fn send(reply: &Reply) -> Result<()> {
    write_message(&mut std::io::stdout(), reply)
}

/// Sends the queue now and after each change, until the browser closes the
/// connection.
async fn watch(state_file: &Path, mut requests: Requests) -> Result<()> {
    let mut last = None;
    loop {
        let items = list(&AppState::load(state_file)?);
        if last.as_ref() != Some(&items) {
            send(&Reply::List {
                items: items.clone(),
            })?;
            last = Some(items);
        }
        tokio::select! {
            request = requests.recv() => if request.is_none() { return Ok(()) },
            () = sleep(WATCH_EVERY) => {}
        }
    }
}

/// Carries out a request that changes something.
async fn act(state_file: &Path, request: Request) -> Result<()> {
    match request {
        // `run` handles these: they have no single answer.
        Request::Watch | Request::Download(_) => {}
        Request::Pause { id } => drop(control::pause(state_file, id)?),
        Request::Resume { id } => drop(control::resume(state_file, id)?),
        Request::PauseAll => drop(control::pause_all(state_file)?),
        Request::ResumeAll => drop(control::resume_all(state_file)?),
        Request::Clear => drop(control::clear(state_file)?),
        Request::Remove { id } => {
            // The partial file goes too, but never a finished one.
            control::stop_and_remove(state_file, id, |i| i.status != DownloadStatus::Completed)
                .await?;
        }
        Request::ShowFolder { id } => control::show_folder(state_file, id)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_extension_is_recognised() {
        let ours = format!("chrome-extension://{EXTENSION_ID}/");
        assert!(started_by_browser(Some(&ours)));
        let other = format!("chrome-extension://{}/", "a".repeat(32));
        for arg in [other.as_str(), ours.trim_end_matches('/'), "add", ""] {
            assert!(!started_by_browser(Some(arg)), "{arg}");
        }
        assert!(!started_by_browser(None));
    }
}
