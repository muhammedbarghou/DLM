//! Single-stream and segmented downloads.

use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures::StreamExt;
use reqwest::header::{CONTENT_RANGE, HeaderMap, IF_RANGE, RANGE};
use reqwest::{Client, StatusCode};
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;
use tokio::task::JoinSet;
use url::Url;

use crate::checksum::sha256_file;
use crate::config::Config;
use crate::error::{Error, Result};
use crate::limit::RateLimiter;
use crate::probe::{RemoteInfo, check_status, file_name_from_url, probe, validate_url};
use crate::progress::ProgressEvent;
use crate::request::build_headers;
use crate::state::{DownloadItem, DownloadStatus, Segment};

/// Wait before retry number n is n × this.
const RETRY_DELAY: Duration = Duration::from_millis(500);

/// How often progress is reported and saved.
const TICK: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Finished; the file is at this path.
    Completed(PathBuf),
    /// Stopped because `cancel` became true; progress is in `item.segments`.
    Paused,
}

/// Fails early if `dir`'s disk has less than `needed` bytes free. If the free
/// space can't be read (unusual filesystems), the download goes ahead.
fn check_space(dir: &Path, needed: u64) -> Result<()> {
    match fs4::available_space(dir) {
        Ok(free) => space_error(dir, needed, free).map_or(Ok(()), Err),
        Err(_) => Ok(()),
    }
}

fn space_error(dir: &Path, needed: u64, free: u64) -> Option<Error> {
    (free < needed).then(|| Error::NoSpace {
        dir: dir.to_path_buf(),
        needed,
        free,
    })
}

/// Plans the byte ranges for a fresh download of `size` bytes: `count` equal
/// parts (the last takes the remainder) when the file is at least twice
/// `min_segment_size`, otherwise one part. Never more parts than bytes.
pub fn split_segments(size: u64, count: u8, min_segment_size: u64) -> Vec<Segment> {
    if size == 0 {
        return Vec::new();
    }
    let count = if size >= min_segment_size.saturating_mul(2) {
        u64::from(count).clamp(1, size.max(1))
    } else {
        1
    };
    let part = size / count;
    (0..count)
        .map(|i| Segment {
            index: i as u8,
            start: i * part,
            end: if i == count - 1 {
                size - 1
            } else {
                (i + 1) * part - 1
            },
            downloaded: 0,
        })
        .collect()
}

/// What to do with a download that may have saved progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeDecision {
    /// Nothing downloaded yet: start from zero, nothing to explain.
    Fresh,
    /// Continue each segment from `start + downloaded`.
    Resume,
    /// Throw away the partial file and start from zero, for this reason.
    Restart(String),
}

/// Decides whether `saved` progress can continue, given what the server
/// says now (`remote`) and the length of the `.part` file (`None` if missing).
pub fn resume_decision(
    saved: &DownloadItem,
    remote: &RemoteInfo,
    part_len: Option<u64>,
) -> ResumeDecision {
    if saved.downloaded() == 0 {
        return ResumeDecision::Fresh;
    }
    let restart = |reason: &str| ResumeDecision::Restart(reason.to_string());
    // Every byte counted as downloaded must actually be in the file.
    let needed = saved
        .segments
        .iter()
        .filter(|s| s.downloaded > 0)
        .map(|s| s.start + s.downloaded)
        .max()
        .unwrap_or(0);
    match part_len {
        None => return restart("the partial file is missing"),
        Some(len) if len < needed => {
            return restart("the partial file is shorter than the saved progress");
        }
        Some(_) => {}
    }
    if !remote.supports_ranges {
        return restart("the server doesn't support resuming");
    }
    if remote.total_size != saved.total_size {
        return restart("the remote file changed (different size)");
    }
    let differs =
        |a: &Option<String>, b: &Option<String>| matches!((a, b), (Some(a), Some(b)) if a != b);
    let both_etags = saved.etag.is_some() && remote.etag.is_some();
    if (both_etags && differs(&saved.etag, &remote.etag))
        || (!both_etags && differs(&saved.last_modified, &remote.last_modified))
    {
        return restart("the remote file changed");
    }
    ResumeDecision::Resume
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
    limiter: &RateLimiter,
    events: &UnboundedSender<ProgressEvent>,
    cancel: watch::Receiver<bool>,
    checkpoint: &mut (dyn FnMut(&DownloadItem) -> Result<()> + Send),
) -> Result<Outcome> {
    let mut result = run(
        client,
        item,
        config,
        limiter,
        events,
        cancel.clone(),
        checkpoint,
        false,
    )
    .await;
    if matches!(result, Err(Error::RangeIgnored)) {
        // PRD: a server that ignores ranges has no range support; start over.
        let text = format!(
            "{}: the server can't resume this download; starting over",
            item.display_name()
        );
        notify(item, events, text);
        result = run(
            client, item, config, limiter, events, cancel, checkpoint, true,
        )
        .await;
    }
    if let Err(e) = &result {
        item.status = DownloadStatus::Failed;
        item.error_message = Some(e.to_string());
    }
    result
}

// The private twin of `download`, plus `force_fresh`.
#[allow(clippy::too_many_arguments)]
async fn run(
    client: &Client,
    item: &mut DownloadItem,
    config: &Config,
    limiter: &RateLimiter,
    events: &UnboundedSender<ProgressEvent>,
    cancel: watch::Receiver<bool>,
    checkpoint: &mut (dyn FnMut(&DownloadItem) -> Result<()> + Send),
    force_fresh: bool,
) -> Result<Outcome> {
    let url = validate_url(&item.url)?;
    let headers = build_headers(&item.headers, &item.cookies)?;
    let cancelled = cancelled(cancel);
    tokio::pin!(cancelled);
    let info = tokio::select! {
        info = probe(client, &url, &headers) => info?,
        () = &mut cancelled => {
            item.status = DownloadStatus::Paused;
            checkpoint(item)?;
            return Ok(Outcome::Paused);
        }
    };

    // Every time, not only at the click: a login can expire while the item
    // waits. Before anything is written, so the partial file survives.
    if item.expected.as_ref().is_some_and(|e| !e.matches(&info)) {
        return Err(Error::DifferentFile);
    }

    let name = item
        .file_name
        .clone()
        .or_else(|| file_name_from_url(&url))
        .or_else(|| info.file_name.clone())
        .unwrap_or_else(|| format!("download-{}", item.id));
    item.file_name = Some(name.clone());
    tokio::fs::create_dir_all(&item.output_dir).await?;
    let part = item
        .part_path()
        .ok_or_else(|| Error::State("download has no file name".into()))?;
    let part_len = tokio::fs::metadata(&part).await.ok().map(|m| m.len());
    let decision = if force_fresh {
        ResumeDecision::Fresh
    } else {
        resume_decision(item, &info, part_len)
    };
    if let ResumeDecision::Restart(reason) = &decision {
        notify(item, events, format!("{name}: {reason}; starting over"));
    }

    item.total_size = info.total_size;
    item.supports_ranges = info.supports_ranges && !force_fresh;
    item.etag = info.etag;
    item.last_modified = info.last_modified;
    item.status = DownloadStatus::Downloading;
    item.error_message = None;
    if decision != ResumeDecision::Resume {
        // Unknown or zero size: no segments, one plain stream.
        // Parallel parts only when the server can serve ranges; otherwise
        // one part (known size) or a plain stream (unknown size).
        let count = if item.supports_ranges {
            config.segments
        } else {
            1
        };
        item.segments = match info.total_size {
            Some(total) => split_segments(total, count, config.min_segment_size),
            None => Vec::new(),
        };
        item.received = 0;
        File::create(&part).await?;
    }
    if let Some(total) = item.total_size {
        check_space(&item.output_dir, total.saturating_sub(item.downloaded()))?;
    }
    let _ = events.send(ProgressEvent::Started {
        file_name: name.clone(),
        total: item.total_size,
    });

    let (counters, mut pool) =
        start_tasks(client, &url, &headers, item, &part, config.retries, limiter);
    // Parts the server turned away as busy (429/503), waiting for a free slot.
    let mut waiting: Vec<usize> = Vec::new();
    // Connections freed while no part was waiting for one.
    let mut free_slots = 0usize;
    let mut busy_retries = vec![0u8; pool.parts.len()];
    let downloaded = || {
        counters
            .iter()
            .map(|c| c.load(Ordering::Relaxed))
            .sum::<u64>()
    };
    let sync = |item: &mut DownloadItem| {
        for (segment, counter) in item.segments.iter_mut().zip(&counters) {
            segment.downloaded = counter.load(Ordering::Relaxed);
        }
        item.received = downloaded();
    };

    let mut ticker = tokio::time::interval(TICK);
    loop {
        tokio::select! {
            joined = pool.tasks.join_next() => match joined {
                None => break,
                Some(Ok((_, Ok(())))) => {
                    // A connection is free: give it to a part that was turned away.
                    match waiting.pop() {
                        Some(i) => pool.spawn(i, Duration::ZERO),
                        None => free_slots += 1,
                    }
                }
                // Busy, but a connection freed up since: take it now.
                Some(Ok((i, Err(e)))) if is_busy(&e) && free_slots > 0 => {
                    free_slots -= 1;
                    pool.spawn(i, Duration::ZERO);
                }
                // Busy while other parts run: the server limits connections.
                // Wait for one of them to finish instead of failing.
                Some(Ok((i, Err(e)))) if is_busy(&e) && !pool.tasks.is_empty() => waiting.push(i),
                // Busy with nothing else running: an ordinary retry with a delay.
                Some(Ok((i, Err(e)))) if is_busy(&e) && busy_retries[i] < config.retries => {
                    busy_retries[i] += 1;
                    pool.spawn(i, RETRY_DELAY * u32::from(busy_retries[i]));
                }
                Some(Ok((_, Err(e)))) => {
                    let e = stop(&mut pool.tasks, e).await;
                    // Keep the progress so a later `start` can resume.
                    sync(item);
                    let _ = sync_to_disk(&part).await;
                    return Err(e);
                }
                Some(Err(join_error)) => {
                    let e = stop(&mut pool.tasks, Error::Io(join_error.into())).await;
                    sync(item);
                    let _ = sync_to_disk(&part).await;
                    return Err(e);
                }
            },
            _ = ticker.tick() => {
                sync(item);
                let _ = events.send(ProgressEvent::Progress { downloaded: downloaded() });
                // Counters were read first, so after this every counted byte is
                // on disk even if the power goes before the next save.
                sync_to_disk(&part).await?;
                checkpoint(item)?;
            }
            () = &mut cancelled => {
                pool.tasks.abort_all();
                while pool.tasks.join_next().await.is_some() {}
                sync(item);
                item.status = DownloadStatus::Paused;
                sync_to_disk(&part).await?;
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
    // The server may not have said how long the file is.
    let expected_size = item.expected.as_ref().and_then(|e| e.size);
    if expected_size.is_some_and(|size| size != total) {
        forget_part(item, &part).await?;
        return Err(Error::DifferentFile);
    }
    if let Some(expected) = item.sha256.clone() {
        let _ = events.send(ProgressEvent::Verifying);
        // Saved first, so viewers in other processes see what it is doing.
        sync_to_disk(&part).await?;
        checkpoint(item)?;
        let actual = sha256_file(&part).await?;
        if actual != expected {
            // The bytes are wrong somewhere: keeping them would only resume
            // into the same bad file, so the next run starts from zero.
            forget_part(item, &part).await?;
            return Err(Error::ChecksumMismatch { expected, actual });
        }
    }
    let target = claim_unique_path(&item.output_dir, &name)?;
    // Replaces the empty placeholder that reserved the name.
    if let Err(e) = tokio::fs::rename(&part, &target).await {
        let _ = tokio::fs::remove_file(&target).await;
        return Err(e.into());
    }
    item.file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string);
    item.status = DownloadStatus::Completed;
    // Often secrets, and only needed to continue a download.
    item.headers.clear();
    item.cookies.clear();
    let _ = events.send(ProgressEvent::Progress { downloaded: total });
    Ok(Outcome::Completed(target))
}

/// Deletes the partial file, so the next try starts from zero.
async fn forget_part(item: &mut DownloadItem, part: &Path) -> Result<()> {
    tokio::fs::remove_file(part).await?;
    item.segments.clear();
    item.received = 0;
    Ok(())
}

/// Finishes once `cancel` becomes true. If its sender is dropped, nothing can
/// cancel any more, so it waits forever.
pub(crate) async fn cancelled(mut cancel: watch::Receiver<bool>) {
    if cancel.wait_for(|&c| c).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Tells the user `text`: now through `events`, and in the saved item for
/// viewers in other processes.
fn notify(item: &mut DownloadItem, events: &UnboundedSender<ProgressEvent>, text: String) {
    item.notice = Some(text.clone());
    let _ = events.send(ProgressEvent::Notice(text));
}

/// Flushes the file's data to the disk itself (not just to the OS).
async fn sync_to_disk(path: &Path) -> Result<()> {
    File::open(path).await?.sync_data().await?;
    Ok(())
}

/// Spawns one task per unfinished segment (or one plain stream when there are
/// no segments). Returns each segment's shared byte counter and the pool.
fn start_tasks(
    client: &Client,
    url: &Url,
    headers: &HeaderMap,
    item: &DownloadItem,
    part: &Path,
    retries: u8,
    limiter: &RateLimiter,
) -> (Vec<Arc<AtomicU64>>, Pool) {
    let job = Job {
        client: client.clone(),
        url: url.clone(),
        headers: headers.clone(),
        // If-Range needs a strong validator: a strong ETag, else Last-Modified.
        if_range: item
            .etag
            .clone()
            .filter(|e| !e.starts_with("W/"))
            .or_else(|| item.last_modified.clone()),
        part: part.to_path_buf(),
        can_range: item.supports_ranges,
        retries,
        limiter: limiter.clone(),
    };
    let whole_file = item.segments.len() <= 1;
    let parts: Vec<PartSpec> = if item.segments.is_empty() {
        vec![PartSpec {
            start: 0,
            end: None,
            whole_file,
            counter: Arc::new(AtomicU64::new(0)),
        }]
    } else {
        item.segments
            .iter()
            .map(|s| PartSpec {
                start: s.start,
                end: Some(s.end),
                whole_file,
                counter: Arc::new(AtomicU64::new(s.downloaded)),
            })
            .collect()
    };
    let counters = parts.iter().map(|p| p.counter.clone()).collect();
    let unfinished: Vec<usize> = item
        .segments
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.is_done())
        .map(|(i, _)| i)
        .collect();
    let mut pool = Pool {
        job,
        parts,
        tasks: JoinSet::new(),
    };
    if item.segments.is_empty() {
        pool.spawn(0, Duration::ZERO);
    }
    for i in unfinished {
        pool.spawn(i, Duration::ZERO);
    }
    (counters, pool)
}

/// One part of the file a task downloads.
#[derive(Clone)]
struct PartSpec {
    start: u64,
    end: Option<u64>,
    whole_file: bool,
    counter: Arc<AtomicU64>,
}

/// The running segment tasks. Each task reports its part's index.
struct Pool {
    job: Job,
    parts: Vec<PartSpec>,
    tasks: JoinSet<(usize, Result<()>)>,
}

impl Pool {
    /// Starts part `i` after `delay`.
    fn spawn(&mut self, i: usize, delay: Duration) {
        let job = self.job.clone();
        let part = self.parts[i].clone();
        self.tasks.spawn(async move {
            tokio::time::sleep(delay).await;
            (
                i,
                job.run(part.start, part.end, part.whole_file, part.counter)
                    .await,
            )
        });
    }
}

/// What every segment task of one download shares.
#[derive(Clone)]
struct Job {
    client: Client,
    url: Url,
    /// The user's extra headers and cookies.
    headers: HeaderMap,
    if_range: Option<String>,
    part: PathBuf,
    can_range: bool,
    retries: u8,
    limiter: RateLimiter,
}

impl Job {
    /// Downloads bytes `start..=end` (to the end of the body when `end` is
    /// `None`), retrying up to `retries` times. Each attempt continues from
    /// `counter`, the bytes this segment has written so far.
    async fn run(
        self,
        start: u64,
        end: Option<u64>,
        whole_file: bool,
        counter: Arc<AtomicU64>,
    ) -> Result<()> {
        let mut attempt: u8 = 0;
        loop {
            let done = counter.load(Ordering::Relaxed);
            let offset = start + done;
            // A whole file from byte 0 needs no Range header.
            let range = match end {
                Some(end) if !(whole_file && done == 0) => Some((offset, end)),
                _ => None,
            };
            let result = self.fetch(range, offset, &counter).await;
            let error = match result {
                Ok(()) => return Ok(()),
                Err(e) => e,
            };
            // Bytes already written can only be continued with a range request.
            let can_continue =
                counter.load(Ordering::Relaxed) == 0 || (end.is_some() && self.can_range);
            // Busy replies go back to the supervisor, which waits for a free slot.
            if attempt >= self.retries || !can_continue || !is_retryable(&error) || is_busy(&error)
            {
                return Err(error);
            }
            attempt += 1;
            tokio::time::sleep(RETRY_DELAY * u32::from(attempt)).await;
        }
    }
}

/// 429 Too Many Requests / 503 Service Unavailable: the server is busy,
/// often because it limits connections per client.
fn is_busy(error: &Error) -> bool {
    matches!(error, Error::Status(429 | 503))
}

/// Network trouble and server errors may pass; client errors and a server
/// that ignores ranges won't.
fn is_retryable(error: &Error) -> bool {
    !matches!(error, Error::RangeIgnored | Error::Status(400..=499))
}

/// Aborts the remaining tasks, waits for them to stop, and returns `error`.
async fn stop(tasks: &mut JoinSet<(usize, Result<()>)>, error: Error) -> Error {
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    error
}

/// Downloads `range` (inclusive), or the whole body when `None`, into `part`
/// starting at `offset`, adding each written chunk's length to `counter`.
impl Job {
    async fn fetch(
        &self,
        range: Option<(u64, u64)>,
        offset: u64,
        counter: &AtomicU64,
    ) -> Result<()> {
        let mut request = self
            .client
            .get(self.url.clone())
            .headers(self.headers.clone());
        if let Some((from, to)) = range {
            request = request.header(RANGE, format!("bytes={from}-{to}"));
            // If the file changed since the probe, the server sends 200 with the
            // whole new file, which becomes RangeIgnored and a clean restart.
            if let Some(validator) = &self.if_range {
                request = request.header(IF_RANGE, validator);
            }
        }
        let response = check_status(request.send().await?)?;
        // Bytes this request may write; `None` means the whole body.
        let mut remaining = match range {
            Some((from, to)) => {
                let content_range = response
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                // A 200, or a 206 for other bytes, would land at the wrong offset.
                if response.status() != StatusCode::PARTIAL_CONTENT
                    || !content_range.starts_with(&format!("bytes {from}-"))
                {
                    return Err(Error::RangeIgnored);
                }
                Some(to - from + 1)
            }
            None => None,
        };
        let mut file = OpenOptions::new().write(true).open(&self.part).await?;
        file.seek(SeekFrom::Start(offset)).await?;
        let mut body = response.bytes_stream();
        while let Some(chunk) = body.next().await {
            let chunk = chunk?;
            let take = remaining.map_or(chunk.len(), |r| chunk.len().min(r as usize));
            file.write_all(&chunk[..take]).await?;
            // Count only bytes the OS has received, so saved progress never
            // runs ahead of the file.
            file.flush().await?;
            counter.fetch_add(take as u64, Ordering::Relaxed);
            // Pay for the chunk; sleeps here when over the speed limit.
            self.limiter.acquire(take as u64).await;
            if let Some(r) = remaining.as_mut() {
                *r -= take as u64;
                if *r == 0 {
                    break; // ignore anything the server sends past the range
                }
            }
        }
        Ok(())
    }
}

/// Picks `dir/name`, or `dir/name (1).ext`, `dir/name (2).ext`, ... if taken,
/// and reserves it by creating an empty file there. Creating with
/// `create_new` fails if the name exists, so two downloads finishing at the
/// same moment can never pick the same name.
fn claim_unique_path(dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let candidate = |n: u32| match (n, path.extension().and_then(|e| e.to_str())) {
        (0, _) => dir.join(name),
        (n, Some(ext)) => dir.join(format!("{stem} ({n}).{ext}")),
        (n, None) => dir.join(format!("{stem} ({n})")),
    };
    let mut n = 0;
    loop {
        let path = candidate(n);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A paused item: 1000 bytes, 400 done, ETag "a", Last-Modified "mon".
    fn saved() -> DownloadItem {
        let mut item = DownloadItem::new(
            1,
            "https://x.test/f".into(),
            Some("f".into()),
            "/tmp".into(),
        );
        item.total_size = Some(1000);
        item.supports_ranges = true;
        item.etag = Some("\"a\"".into());
        item.last_modified = Some("mon".into());
        item.segments = vec![Segment {
            index: 0,
            start: 0,
            end: 999,
            downloaded: 400,
        }];
        item
    }

    fn remote() -> RemoteInfo {
        RemoteInfo {
            total_size: Some(1000),
            supports_ranges: true,
            etag: Some("\"a\"".into()),
            last_modified: Some("mon".into()),
            file_name: None,
            content_type: None,
        }
    }

    fn is_restart(decision: ResumeDecision) -> bool {
        matches!(decision, ResumeDecision::Restart(_))
    }

    fn ranges(segments: &[Segment]) -> Vec<(u64, u64)> {
        segments.iter().map(|s| (s.start, s.end)).collect()
    }

    #[test]
    fn space_error_only_when_short() {
        let dir = Path::new("/data");
        assert!(space_error(dir, 100, 100).is_none());
        assert!(space_error(dir, 100, 5_000).is_none());
        let error = space_error(dir, 6_120_328_396, 1024 * 1024).unwrap();
        assert_eq!(
            error.to_string(),
            "not enough disk space in /data: need 5.7 GiB, only 1.0 MiB free \
             (free up space or choose another --output folder)"
        );
    }

    #[test]
    fn split_even() {
        let segments = split_segments(400, 4, 1);
        assert_eq!(
            ranges(&segments),
            [(0, 99), (100, 199), (200, 299), (300, 399)]
        );
        assert_eq!(
            segments.iter().map(|s| s.index).collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
        assert!(segments.iter().all(|s| s.downloaded == 0));
    }

    #[test]
    fn split_last_takes_remainder() {
        assert_eq!(ranges(&split_segments(10, 3, 1)), [(0, 2), (3, 5), (6, 9)]);
    }

    #[test]
    fn split_small_file_is_one_segment() {
        assert_eq!(ranges(&split_segments(1999, 4, 1000)), [(0, 1998)]);
        assert_eq!(split_segments(2000, 4, 1000).len(), 4);
    }

    #[test]
    fn split_one_requested() {
        assert_eq!(ranges(&split_segments(10_000_000, 1, 1)), [(0, 9_999_999)]);
    }

    #[test]
    fn split_never_makes_empty_segments() {
        assert_eq!(ranges(&split_segments(3, 16, 1)), [(0, 0), (1, 1), (2, 2)]);
        assert!(split_segments(0, 4, 1).is_empty());
    }

    #[test]
    fn fresh_when_nothing_downloaded() {
        let mut item = saved();
        item.segments[0].downloaded = 0;
        assert_eq!(
            resume_decision(&item, &remote(), None),
            ResumeDecision::Fresh
        );
        item.segments.clear();
        assert_eq!(
            resume_decision(&item, &remote(), Some(500)),
            ResumeDecision::Fresh
        );
    }

    #[test]
    fn resume_when_unchanged() {
        assert_eq!(
            resume_decision(&saved(), &remote(), Some(400)),
            ResumeDecision::Resume
        );
        assert_eq!(
            resume_decision(&saved(), &remote(), Some(1000)),
            ResumeDecision::Resume
        );
    }

    #[test]
    fn restart_when_etag_changed() {
        let changed = RemoteInfo {
            etag: Some("\"b\"".into()),
            ..remote()
        };
        let ResumeDecision::Restart(reason) = resume_decision(&saved(), &changed, Some(400)) else {
            panic!("expected restart");
        };
        assert!(reason.contains("changed"), "{reason}");
    }

    #[test]
    fn restart_when_size_changed() {
        let bigger = RemoteInfo {
            total_size: Some(2000),
            ..remote()
        };
        assert!(is_restart(resume_decision(&saved(), &bigger, Some(400))));
        let unknown = RemoteInfo {
            total_size: None,
            ..remote()
        };
        assert!(is_restart(resume_decision(&saved(), &unknown, Some(400))));
    }

    #[test]
    fn restart_when_ranges_unsupported() {
        let no_ranges = RemoteInfo {
            supports_ranges: false,
            ..remote()
        };
        assert!(is_restart(resume_decision(&saved(), &no_ranges, Some(400))));
    }

    #[test]
    fn restart_when_part_missing_or_short() {
        assert!(is_restart(resume_decision(&saved(), &remote(), None)));
        assert!(is_restart(resume_decision(&saved(), &remote(), Some(399))));
    }

    #[test]
    fn missing_etag_now_compares_last_modified() {
        let no_etag = RemoteInfo {
            etag: None,
            ..remote()
        };
        assert_eq!(
            resume_decision(&saved(), &no_etag, Some(400)),
            ResumeDecision::Resume
        );
        let no_etag_new_date = RemoteInfo {
            etag: None,
            last_modified: Some("tue".into()),
            ..remote()
        };
        assert!(is_restart(resume_decision(
            &saved(),
            &no_etag_new_date,
            Some(400)
        )));
        let nothing = RemoteInfo {
            etag: None,
            last_modified: None,
            ..remote()
        };
        assert_eq!(
            resume_decision(&saved(), &nothing, Some(400)),
            ResumeDecision::Resume
        );
    }

    #[test]
    fn claim_unique_path_appends_number() {
        let dir = std::env::temp_dir().join(format!("dlm-unit-unique-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Each call reserves its name by creating it, so the next one moves on.
        assert_eq!(claim_unique_path(&dir, "a.iso").unwrap(), dir.join("a.iso"));
        assert!(dir.join("a.iso").exists());
        assert_eq!(
            claim_unique_path(&dir, "a.iso").unwrap(),
            dir.join("a (1).iso")
        );
        assert_eq!(
            claim_unique_path(&dir, "a.iso").unwrap(),
            dir.join("a (2).iso")
        );
        std::fs::write(dir.join("README"), b"").unwrap();
        assert_eq!(
            claim_unique_path(&dir, "README").unwrap(),
            dir.join("README (1)")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
