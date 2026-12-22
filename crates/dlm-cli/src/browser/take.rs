//! The extension's `download` request: dlm takes the download over, or
//! refuses it, and then the browser downloads the file itself.

use std::path::Path;
use std::time::Duration;

use anyhow::{Error, Result, anyhow, bail};
use dlm_core::config::Config;
use dlm_core::probe::{RemoteInfo, build_client, probe, sanitize_file_name, validate_url};
use dlm_core::request::build_headers;
use dlm_core::state::{AppState, DownloadItem, DownloadStatus, ItemOptions};
use tokio::time::error::Elapsed;
use tokio::time::{Instant, sleep, timeout_at};

use super::messages::{Candidate, Offer, Reply};
use super::{Requests, send, stop_and_remove};
use crate::commands::add::resolve_output;
use crate::commands::{checked_request, queue_is_running};

/// Time for the whole decision. The browser stops waiting for the extension
/// after 15 seconds and downloads the file itself.
const LIMIT: Duration = Duration::from_secs(10);

/// An item still waiting after this long waits for a free slot: the queue
/// looks for new items every second.
const QUEUED_IS_ENOUGH: Duration = Duration::from_secs(3);

const NOT_RUNNING: &str = "dlm isn't running. Start it with `dlm daemon`.";
const DIFFERENT_FILE: &str = "The site gave dlm a different file than your browser.";
const TOO_SLOW: &str = "The site didn't send dlm anything within 10 seconds.";

/// Answers `offer`. If dlm can't take the download, or the browser closes the
/// connection first, the queue ends up as it was before.
pub async fn download(state_file: &Path, offer: Offer, mut requests: Requests) -> Result<()> {
    let deadline = Instant::now() + LIMIT;
    // The extension sends nothing more, so this waits for it to disconnect.
    let closed = async { while requests.recv().await.is_some() {} };
    tokio::pin!(closed);

    let added = tokio::select! {
        added = timeout_at(deadline, add(state_file, &offer)) => added.unwrap_or_else(too_slow),
        () = &mut closed => return Ok(()),
    };
    let id = match added {
        Ok(id) => id,
        Err(reason) => return refuse(&reason),
    };
    let (started, mut connected) = tokio::select! {
        started = timeout_at(deadline, wait_for_start(state_file, id, offer.size)) => {
            (started.unwrap_or_else(too_slow), true)
        }
        () = &mut closed => (Err(anyhow!("the browser disconnected")), false),
    };
    let reason = match started {
        Ok(()) => match send(&Reply::Taken { id }) {
            Ok(()) => return Ok(()),
            Err(e) => {
                connected = false;
                e
            }
        },
        Err(reason) => reason,
    };

    // Look once more while nothing else can change the queue: it may have
    // started at the last moment. If not, it is held, so it can't start now.
    let started = AppState::modify(state_file, |state| {
        let running = queue_is_running(state_file)?;
        let item = state.items.iter().find(|i| i.id == id);
        let started = item.is_some_and(|i| {
            matches!(progress(i, offer.size), Some(Ok(())))
                // Nobody else may have it now, so keep a finished file.
                && (connected || i.status == DownloadStatus::Completed)
        });
        if !started {
            // An error means it is completed or gone; `stop_and_remove` copes.
            let _ = state.hold(id, running);
        }
        Ok(started)
    })?;
    if started {
        return send(&Reply::Taken { id });
    }
    // Answer first, so the browser goes on at once. Then clean up, even if
    // nobody is listening any more. The browser has its own copy, so all of
    // dlm's goes.
    let answered = refuse(&reason);
    if AppState::load(state_file)?.index_of(id).is_some() {
        stop_and_remove(state_file, id, |_| true).await?;
    }
    if connected { answered } else { Ok(()) }
}

/// The error when `LIMIT` is over, for a step that would have given a `T`.
fn too_slow<T>(_: Elapsed) -> Result<T> {
    Err(anyhow!(TOO_SLOW))
}

fn refuse(reason: &Error) -> Result<()> {
    send(&Reply::Refused {
        reason: format!("{reason:#}"),
    })
}

/// Checks the offer and puts it in the queue; returns the new ID.
async fn add(state_file: &Path, offer: &Offer) -> Result<u32> {
    if !queue_is_running(state_file)? {
        bail!(NOT_RUNNING);
    }
    let config = Config::load()?;
    let mut last_error = anyhow!("The browser sent no address.");
    for candidate in &offer.candidates {
        match check(&config, offer, candidate).await {
            Ok(options) => {
                let folder = resolve_output(None, &config.download_dir);
                return Ok(AppState::modify(state_file, |state| {
                    state.add_item(&candidate.url, folder, options)
                })?);
            }
            Err(e) => last_error = e,
        }
    }
    Err(last_error)
}

/// Asks the server whether dlm gets the same file from `candidate`; returns
/// how to download it.
async fn check(config: &Config, offer: &Offer, candidate: &Candidate) -> Result<ItemOptions> {
    // Not the error itself: it would show the address.
    let url = validate_url(&candidate.url)
        .map_err(|_| anyhow!("dlm downloads only http and https addresses."))?;
    let header =
        |name: &str, value: &Option<String>| value.as_ref().map(|v| format!("{name}: {v}"));
    let headers: Vec<String> = [
        header("Referer", &offer.referrer),
        header("User-Agent", &offer.user_agent),
    ]
    .into_iter()
    .flatten()
    .collect();
    let (headers, cookies) = checked_request(&headers, &candidate.cookies)?;
    let remote = probe(
        &build_client(config)?,
        &url,
        &build_headers(&headers, &cookies)?,
    )
    .await?;
    if !same_file(offer.size, offer.mime.as_deref(), &remote) {
        bail!(DIFFERENT_FILE);
    }
    Ok(ItemOptions {
        file_name: offer.file_name.as_deref().and_then(sanitize_file_name),
        headers,
        cookies,
        ..ItemOptions::default()
    })
}

/// Waits until item `id` really downloads, or is sure to later. An error
/// says why it won't.
async fn wait_for_start(state_file: &Path, id: u32, size: Option<u64>) -> Result<()> {
    let added = Instant::now();
    loop {
        let state = AppState::load(state_file)?;
        let Some(index) = state.index_of(id) else {
            bail!("The download was removed in dlm.");
        };
        let item = &state.items[index];
        if let Some(result) = progress(item, size) {
            return result;
        }
        if item.status != DownloadStatus::Downloading {
            if !queue_is_running(state_file)? {
                bail!(NOT_RUNNING);
            }
            if item.status == DownloadStatus::Queued && added.elapsed() >= QUEUED_IS_ENOUGH {
                return Ok(());
            }
        }
        sleep(Duration::from_millis(100)).await;
    }
}

/// Whether `item` got its first bytes, or why it never will; `None` if that
/// is still open. `size` is what the browser saw.
fn progress(item: &DownloadItem, size: Option<u64>) -> Option<Result<()>> {
    if let (Some(size), Some(total)) = (size, item.total_size)
        && size != total
    {
        return Some(Err(anyhow!(DIFFERENT_FILE)));
    }
    match item.status {
        DownloadStatus::Completed => Some(Ok(())),
        DownloadStatus::Failed => {
            let text = item.error_message.clone().unwrap_or_default();
            Some(Err(anyhow!(text)))
        }
        _ => (item.bytes_done() > 0).then_some(Ok(())),
    }
}

/// Whether the server gives dlm the file the browser got: `size` and `mime`
/// are what the browser saw, `remote` is what dlm sees. A login or error page
/// must not be saved as the file, so in doubt the answer is no.
pub fn same_file(size: Option<u64>, mime: Option<&str>, remote: &RemoteInfo) -> bool {
    if let (Some(ours), Some(theirs)) = (size, remote.total_size) {
        return ours == theirs;
    }
    match (mime, remote.content_type.as_deref()) {
        (Some(ours), Some(theirs)) => ours.eq_ignore_ascii_case(theirs),
        (None, Some("text/html")) => false,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_file_rules() {
        const PDF: Option<&str> = Some("application/pdf");
        const HTML: Option<&str> = Some("text/html");
        const JSON: Option<&str> = Some("application/json");
        // The browser's size and type, the server's size and type, the answer.
        let cases = [
            // Both sizes known: only they count.
            (Some(9), PDF, Some(9), PDF, true),
            (Some(9), PDF, Some(9), JSON, true),
            (Some(9), PDF, Some(8), PDF, false),
            // A size missing: the types must match.
            (None, PDF, Some(9), PDF, true),
            (Some(9), PDF, None, PDF, true),
            (None, Some("Application/PDF"), None, PDF, true),
            (None, HTML, None, HTML, true),
            (None, PDF, Some(9), HTML, false),
            // A form download: dlm's plain request gets an error instead.
            (None, PDF, Some(9), JSON, false),
            // A type missing: only a web page is suspicious.
            (None, None, None, HTML, false),
            (None, None, None, PDF, true),
            (None, PDF, None, None, true),
            (None, None, None, None, true),
        ];
        for (size, mime, total_size, content_type, expected) in cases {
            let remote = RemoteInfo {
                total_size,
                supports_ranges: false,
                etag: None,
                last_modified: None,
                file_name: None,
                content_type: content_type.map(String::from),
            };
            assert_eq!(
                same_file(size, mime, &remote),
                expected,
                "browser {size:?} {mime:?}, server {total_size:?} {content_type:?}"
            );
        }
    }
}
