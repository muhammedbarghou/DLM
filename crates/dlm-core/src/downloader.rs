//! Single-stream and segmented downloads.

use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures::StreamExt;
use reqwest::header::RANGE;
use reqwest::{Client, StatusCode};
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;
use tokio::task::JoinSet;
use url::Url;

use crate::config::Config;
use crate::error::{Error, Result};
use crate::probe::{check_status, file_name_from_url, probe, validate_url};
use crate::progress::ProgressEvent;
use crate::state::{DownloadItem, DownloadStatus, Segment};

/// How often progress is reported and saved.
const TICK: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Finished; the file is at this path.
    Completed(PathBuf),
    /// Stopped because `cancel` became true; progress is in `item.segments`.
    Paused,
}

/// Downloads `item` into `item.output_dir`.
///
/// Sends progress through `events`, calls `checkpoint` about twice a second so
/// the caller can save state, and stops when `cancel` becomes true. Updates
/// `item` as it goes; on error, `item.status` is `Failed`.
pub async fn download(
    client: &Client,
    item: &mut DownloadItem,
    config: &Config,
    events: &UnboundedSender<ProgressEvent>,
    cancel: watch::Receiver<bool>,
    checkpoint: &mut (dyn FnMut(&DownloadItem) -> Result<()> + Send),
) -> Result<Outcome> {
    let result = run(client, item, config, events, cancel, checkpoint).await;
    if let Err(e) = &result {
        item.status = DownloadStatus::Failed;
        item.error_message = Some(e.to_string());
    }
    result
}

async fn run(
    client: &Client,
    item: &mut DownloadItem,
    _config: &Config,
    events: &UnboundedSender<ProgressEvent>,
    mut cancel: watch::Receiver<bool>,
    checkpoint: &mut (dyn FnMut(&DownloadItem) -> Result<()> + Send),
) -> Result<Outcome> {
    let url = validate_url(&item.url)?;
    // Disabled if the sender is dropped: then nothing can cancel.
    let cancelled = async move { cancel.wait_for(|&c| c).await.is_ok() };
    tokio::pin!(cancelled);
    let info = tokio::select! {
        info = probe(client, &url) => info?,
        true = &mut cancelled => {
            item.status = DownloadStatus::Paused;
            checkpoint(item)?;
            return Ok(Outcome::Paused);
        }
    };

    let name = item
        .file_name
        .clone()
        .or_else(|| file_name_from_url(&url))
        .or_else(|| info.file_name.clone())
        .unwrap_or_else(|| format!("download-{}", item.id));
    item.file_name = Some(name.clone());
    item.total_size = info.total_size;
    item.supports_ranges = info.supports_ranges;
    item.etag = info.etag;
    item.last_modified = info.last_modified;
    item.status = DownloadStatus::Downloading;
    item.error_message = None;
    // Unknown or zero size: no segments, one plain stream.
    item.segments = match info.total_size {
        Some(total) if total > 0 => vec![Segment {
            index: 0,
            start: 0,
            end: total - 1,
            downloaded: 0,
        }],
        _ => Vec::new(),
    };

    tokio::fs::create_dir_all(&item.output_dir).await?;
    let part = item
        .part_path()
        .ok_or_else(|| Error::State("download has no file name".into()))?;
    File::create(&part).await?;
    let _ = events.send(ProgressEvent::Started {
        file_name: name.clone(),
        total: item.total_size,
    });

    let (counters, mut tasks) = start_tasks(client, &url, item, &part);
    let sync = |item: &mut DownloadItem| {
        for (segment, counter) in item.segments.iter_mut().zip(&counters) {
            segment.downloaded = counter.load(Ordering::Relaxed);
        }
    };
    let downloaded = || {
        counters
            .iter()
            .map(|c| c.load(Ordering::Relaxed))
            .sum::<u64>()
    };

    let mut ticker = tokio::time::interval(TICK);
    loop {
        tokio::select! {
            joined = tasks.join_next() => match joined {
                None => break,
                Some(Ok(Ok(()))) => {}
                Some(Ok(Err(e))) => return Err(stop(&mut tasks, e).await),
                Some(Err(join_error)) => {
                    return Err(stop(&mut tasks, Error::Io(join_error.into())).await);
                }
            },
            _ = ticker.tick() => {
                sync(item);
                let _ = events.send(ProgressEvent::Progress { downloaded: downloaded() });
                checkpoint(item)?;
            }
            true = &mut cancelled => {
                tasks.abort_all();
                while tasks.join_next().await.is_some() {}
                sync(item);
                item.status = DownloadStatus::Paused;
                checkpoint(item)?;
                return Ok(Outcome::Paused);
            }
        }
    }

    sync(item);
    let total = downloaded();
    if item.total_size.is_some_and(|t| t != total) {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "the server closed the connection before the file was complete",
        )));
    }
    let target = unique_path(&item.output_dir, &name);
    tokio::fs::rename(&part, &target).await?;
    item.file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string);
    item.status = DownloadStatus::Completed;
    let _ = events.send(ProgressEvent::Progress { downloaded: total });
    Ok(Outcome::Completed(target))
}

/// Spawns one task per unfinished segment (or one plain stream when there are
/// no segments). Returns each task's shared byte counter and the task set.
fn start_tasks(
    client: &Client,
    url: &Url,
    item: &DownloadItem,
    part: &Path,
) -> (Vec<Arc<AtomicU64>>, JoinSet<Result<()>>) {
    let mut tasks = JoinSet::new();
    if item.segments.is_empty() {
        let counter = Arc::new(AtomicU64::new(0));
        tasks.spawn(fetch(
            client.clone(),
            url.clone(),
            None,
            part.to_path_buf(),
            0,
            counter.clone(),
        ));
        return (vec![counter], tasks);
    }
    let single_fresh = item.segments.len() == 1 && item.segments[0].downloaded == 0;
    let mut counters = Vec::new();
    for segment in &item.segments {
        let counter = Arc::new(AtomicU64::new(segment.downloaded));
        counters.push(counter.clone());
        if segment.is_done() {
            continue;
        }
        let offset = segment.start + segment.downloaded;
        // A whole file from byte 0 needs no Range header.
        let range = (!single_fresh).then_some((offset, segment.end));
        tasks.spawn(fetch(
            client.clone(),
            url.clone(),
            range,
            part.to_path_buf(),
            offset,
            counter,
        ));
    }
    (counters, tasks)
}

/// Aborts the remaining tasks, waits for them to stop, and returns `error`.
async fn stop(tasks: &mut JoinSet<Result<()>>, error: Error) -> Error {
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    error
}

/// Downloads `range` (inclusive), or the whole body when `None`, into `part`
/// starting at `offset`, adding each written chunk's length to `counter`.
async fn fetch(
    client: Client,
    url: Url,
    range: Option<(u64, u64)>,
    part: PathBuf,
    offset: u64,
    counter: Arc<AtomicU64>,
) -> Result<()> {
    let mut request = client.get(url);
    if let Some((from, to)) = range {
        request = request.header(RANGE, format!("bytes={from}-{to}"));
    }
    let response = check_status(request.send().await?)?;
    if range.is_some() && response.status() != StatusCode::PARTIAL_CONTENT {
        return Err(Error::RangeIgnored);
    }
    let mut file = OpenOptions::new().write(true).open(&part).await?;
    file.seek(SeekFrom::Start(offset)).await?;
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk?;
        file.write_all(&chunk).await?;
        // Count only bytes the OS has received, so saved progress never
        // runs ahead of the file.
        file.flush().await?;
        counter.fetch_add(chunk.len() as u64, Ordering::Relaxed);
    }
    Ok(())
}

/// `dir/name`, or `dir/name (1).ext`, `dir/name (2).ext`, ... if taken.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let numbered = |n: u32| match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => format!("{stem} ({n}).{ext}"),
        None => format!("{stem} ({n})"),
    };
    (1..)
        .map(|n| dir.join(numbered(n)))
        .find(|p| !p.exists())
        .unwrap_or(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_path_appends_number() {
        let dir = std::env::temp_dir().join(format!("dlm-unit-unique-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(unique_path(&dir, "a.iso"), dir.join("a.iso"));
        std::fs::write(dir.join("a.iso"), b"").unwrap();
        assert_eq!(unique_path(&dir, "a.iso"), dir.join("a (1).iso"));
        std::fs::write(dir.join("a (1).iso"), b"").unwrap();
        assert_eq!(unique_path(&dir, "a.iso"), dir.join("a (2).iso"));
        std::fs::write(dir.join("README"), b"").unwrap();
        assert_eq!(unique_path(&dir, "README"), dir.join("README (1)"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
