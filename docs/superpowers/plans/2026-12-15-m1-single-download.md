# M1: Single Download with Progress Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `dlm get <url>` downloads one file over HTTP/HTTPS with a progress bar (PRD F1).

**Architecture:** `dlm-core` gets the types (`DownloadItem`, `Segment`, `DownloadStatus`, `Config` defaults), the error enum, URL probing, file-name extraction and a single-stream downloader that reports `ProgressEvent`s through a Tokio channel and never prints. `dlm-cli` turns those events into an `indicatif` bar.

**Tech Stack:** tokio, reqwest 0.13 (default rustls + platform verifier = system certs, `stream` feature), futures, url, thiserror (core), anyhow + indicatif (cli), wiremock (dev).

**Spec:** [PRD](../../../docs/PRD-dlm-2026-12-14.md) sections 6, 7 F1, 9; [CLAUDE.md](../../../CLAUDE.md).

## Global Constraints

- Core never prints; no `unwrap`/`expect` in `dlm-core` outside tests.
- Stream in chunks; never hold a whole file in memory.
- Write to `<output_dir>/<file_name>.part`; rename to the final name only when complete. If the final name exists, use `name (1).ext`, `name (2).ext`, ...
- File name order: `--name`, else last URL path segment (percent-decoded), else `Content-Disposition`, else `download-<id>`. Every candidate goes through `sanitize_file_name`.
- Exit codes: 0 success, 1 error, 130 Ctrl+C.
- HTTP tests use wiremock only. Never disable certificate checks. Follow at most 10 redirects (reqwest default).
- Sizes shown in binary units (`12.4 MiB`).

## Review Focus

1. **Malicious names.** URL `/..%2F..%2Fetc%2Fpasswd` or `Content-Disposition: filename="../../x"` must not escape the folder. Test `sanitize_strips_path_parts` (Task 1).
2. **HTTP error status.** 404/500 must fail with a clear message and leave no final-named file. Test `get_404_fails_without_file` (Task 3).
3. **Unknown size.** No `Content-Length`: download still completes; progress has no total. Test `downloads_without_content_length` (Task 3).
4. **Existing final file.** Never overwritten; ` (1)` appended. Test `unique_path_appends_number` (Task 3).
5. **HEAD rejected.** Server returns 405 to HEAD: probe falls back to GET. Test `probe_falls_back_to_get` (Task 2).

---

### Task 1: Core types, errors, file names

**Files:** Modify `crates/dlm-core/{Cargo.toml,src/error.rs,src/state.rs,src/config.rs,src/probe.rs,src/progress.rs}`

**Interfaces (produces):**
- `error.rs`: `pub enum Error` (thiserror) with `Http(#[from] reqwest::Error)`, `Io(#[from] std::io::Error)`, `Status(u16)`, `InvalidUrl(String)`, `RangeIgnored`; `pub type Result<T> = std::result::Result<T, Error>`.
- `state.rs`: `pub enum DownloadStatus { Queued, Downloading, Paused, Completed, Failed }`; `pub struct Segment { index: u8, start: u64, end: u64, downloaded: u64 }`; `pub struct DownloadItem` with the PRD fields (`file_name: Option<String>`, `created_at: u64` unix seconds); `DownloadItem::new(id, url, file_name, output_dir) -> Self`. All derive `Clone, Debug, PartialEq` (serde comes in M2).
- `config.rs`: `pub struct Config { download_dir, segments: u8, min_segment_size: u64, retries: u8, timeout_secs: u64, user_agent: String }` with `Default` (`~/Downloads`, 4, 1 MiB, 3, 30, `dlm/<version>`).
- `progress.rs`: `pub enum ProgressEvent { Started { file_name: String, total: Option<u64> }, Progress { downloaded: u64 }, Notice(String) }`.
- `probe.rs`: `pub fn validate_url(&str) -> Result<Url>` (http/https only); `pub fn sanitize_file_name(&str) -> Option<String>`; `pub fn file_name_from_url(&Url) -> Option<String>`; `pub fn file_name_from_content_disposition(&str) -> Option<String>`.

- [ ] Tests first (unit, in `probe.rs`): `validate_url_accepts_http_and_https`, `validate_url_rejects_other_schemes_and_garbage`, `file_name_from_url_takes_last_segment` (`https://x.test/a/b%20c.iso?x=1` → `b c.iso`), `file_name_from_url_none_for_bare_host`, `content_disposition_plain_and_utf8` (`attachment; filename="a.zip"` → `a.zip`; `filename*=UTF-8''r%C3%A9sum%C3%A9.pdf` → `résumé.pdf`), `sanitize_strips_path_parts` (`../../etc/passwd` → `etc_passwd`-style name with no `/`, `..` alone → `None`, empty → `None`).
- [ ] Run `cargo test -p dlm-core` → fails to compile (RED). Implement. → PASS.
- [ ] Commit `Add core types, errors and file-name extraction`.

### Task 2: Probe

**Interfaces:** `pub struct RemoteInfo { total_size: Option<u64>, supports_ranges: bool, etag: Option<String>, last_modified: Option<String>, file_name: Option<String> }`; `pub async fn probe(client: &reqwest::Client, url: &Url) -> Result<RemoteInfo>`; `pub fn build_client(config: &Config) -> Result<reqwest::Client>` (user agent, `connect_timeout` and `read_timeout` from `timeout_secs`; no total timeout, it would kill long downloads).

HEAD; if HEAD fails or returns 405/501, GET (headers only, body dropped). Non-2xx → `Error::Status`.

- [ ] Integration tests in `crates/dlm-core/tests/probe.rs`: `probe_reads_size_ranges_etag`, `probe_falls_back_to_get`, `probe_404_is_status_error`. RED → implement → GREEN. Commit `Add URL probe`.

### Task 3: Single-stream downloader

**Interfaces:** in `downloader.rs`:
- `pub enum Outcome { Completed(PathBuf), Paused }`
- `pub async fn download(client: &Client, item: &mut DownloadItem, config: &Config, events: &UnboundedSender<ProgressEvent>, cancel: watch::Receiver<bool>, checkpoint: &mut (dyn FnMut(&DownloadItem) -> Result<()> + Send)) -> Result<Outcome>`
- `pub fn unique_path(dir: &Path, name: &str) -> PathBuf`

Flow: probe → pick file name (Global Constraints order) → stream body to `.part` → every second send `Progress` and call `checkpoint` → on completion rename to `unique_path` and set `item.file_name` to the final name, status `Completed`. If `cancel` turns true: stop, status `Paused`, return `Ok(Outcome::Paused)`. On error: status `Failed`, `error_message` set, return the error.

- [ ] Tests in `crates/dlm-core/tests/download.rs` (wiremock, temp dir under `std::env::temp_dir()`): `get_downloads_byte_identical` (300 KiB of patterned bytes, compare bytes), `get_404_fails_without_file`, `downloads_without_content_length`, `uses_content_disposition_name`; unit `unique_path_appends_number`. RED → implement → GREEN. Commit `Add single-stream downloader`.

### Task 4: `dlm get` in the CLI

**Files:** `crates/dlm-cli/{Cargo.toml,src/main.rs,src/commands/mod.rs,src/commands/get.rs,src/ui.rs}`

- `main` becomes `#[tokio::main] async fn main() -> ExitCode`; errors print `error: <msg>` and return 1.
- `ui.rs`: `pub fn human_bytes(u64) -> String` (`1536` → `1.5 KiB`, `0` → `0 B`); `pub async fn show_progress(rx) ` draws the bar (`{msg} {wide_bar} {percent}% {binary_bytes}/{binary_total_bytes} {binary_bytes_per_sec} ETA {eta}`; spinner with bytes and speed when total unknown).
- `commands/get.rs`: `pub async fn run(args: DownloadArgs) -> anyhow::Result<ExitCode>`: `--output`/`--segments` override `Config::default()`; Ctrl+C sets the cancel flag → prints `Interrupted. Partial file kept: <path>` and returns 130.

- [ ] Unit test `human_bytes_formats` RED → GREEN. Manual: `dlm get` against a local `python3 -m http.server` file → identical `cmp`; `dlm get https://x.test/` → error, exit 1.
- [ ] Commit `Add dlm get`.
