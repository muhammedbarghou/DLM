# v3b: Brave extension Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Clicking a download in Brave downloads it with dlm, and a panel in the browser shows and controls the queue.

**Architecture:** Brave starts `dlm` itself and exchanges JSON messages with it over stdin and stdout ("native messaging"). Each connection is one short-lived `dlm` process that handles one request, using the same functions and `state.json` as the other commands. The extension is thin JavaScript; every decision about a download is made in Rust.

**Tech Stack:** Existing crates only. `dlm-cli` gains `serde` and `serde_json` (already used by `dlm-core`) and tokio's `time` feature. The extension is plain JavaScript, Manifest V3, with no build step.

**Spec:** [v3b design](2026-12-19-v3b-browser-extension-design.md).

## Changes from the design

Found while reading dlm's code and Chromium's source. Approving this plan approves them.

1. **The safety section is wrong on one point.** It says files Brave marks as dangerous stay with Brave. But Chromium asks extensions for the file name *before* it checks the address against its list of dangerous downloads (`download_target_determiner.cc`), so the extension usually can't know. dlm would take such a file. Brave's full-page warning for dangerous websites is a separate check and still works. The extension still skips anything already marked; the README must state the real limit. Task 5 checks this by hand.
2. **10 seconds for everything**, not only for the first bytes. Chromium stops waiting for an extension after 15 seconds and continues the download by itself.
3. **A stricter "same file?" check.** When sizes can't settle it, the two content types must also match if both are known. Otherwise a form download that answers dlm with, say, a JSON error page would be saved as the file.
4. **✕ in the panel also deletes the partial file**, because nobody would look for a `.part` file after clicking ✕. It never deletes a finished file.

## Global Constraints

- CLAUDE.md applies in full: no new crates, the core never prints, no `unwrap()`/`expect()` in `dlm-core` outside tests, teaching rules, ask before each "You write" part.
- The helper writes only messages to stdout, nothing else. Child processes get null stdin, stdout and stderr.
- A message is a 4-byte length in native byte order, then JSON. At most 1 MiB (1,048,576 bytes) each way.
- Never sent to the browser: addresses, headers, cookies. Never logged: anything from a message.
- Host name `io.github.muhammedbarghou.dlm`. Only our extension's ID may start the helper.
- The extension can't choose the folder: files go to `download_dir` from the config.
- A click never ends with nothing. On any doubt, Brave keeps the download.
- `STATE_VERSION` stays 1.
- Work on branch `v3b-extension`. Each task ends with `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` passing, then a commit.

## Review Focus

1. **Brave closes while dlm is still deciding**: the item is taken back, so the file isn't downloaded twice later. Test `closing_early_takes_the_item_back` (Task 3).
2. **`dlm start` ends just as a click arrives**: refused, not left waiting in a queue nobody runs. Test `refused_when_the_runner_stops` (Task 3).
3. **A hostile file name** like `../../.bashrc`: saved inside the download folder. Test `name_cannot_leave_the_folder` (Task 3).
4. **The file manager prints something**: the messages stay intact. Test `show_folder_keeps_output_clean` (Task 2).
5. **A queue with thousands of items**: the list still fits in 1 MiB. Test `list_fits_in_one_message` (Task 2).

## File Structure

| File | Responsibility |
|---|---|
| `dlm-core/src/{probe,downloader,error,config}.rs` | Content type, deleting secrets, address-free errors, new default |
| `dlm-cli/src/browser/mod.rs` (new) | Recognises Brave's start, handles one request, `watch` and controls |
| `dlm-cli/src/browser/messages.rs` (new) | Reading and writing messages, and their types |
| `dlm-cli/src/browser/take.rs` (new) | The `download` request: same file, wait, take or give back |
| `dlm-cli/src/browser/install.rs` (new) | `dlm browser install` and `remove` |
| `dlm-cli/extension/` (new) | `manifest.json`, `icon.png`, `background.js`, `popup.{html,css,js}` |
| `dlm-cli/tests/common/mod.rs` (new) | `Home`, `Background`, `file_server`, `wait_until`, moved from `daemon.rs` |
| `dlm-cli/tests/browser.rs` (new) | Runs the real `dlm` the way Brave does |

---

### Task 1: Engine changes

**Rust concepts:** `Option<String>` for facts a server may leave out, `std::mem::take` or `clear`, where to fix something once.

**Files:**
- Modify: `crates/dlm-core/src/{probe,downloader,error,config}.rs`, `README.md` (the `parallel_downloads` line and the `dlm start` row), `CLAUDE.md` (milestone line; "You write" row for this plan)
- Test: `crates/dlm-core/tests/{probe,request}.rs` and the unit tests in those files

**Interfaces, produces:**
- `RemoteInfo`: `pub content_type: Option<String>`, lower case, without parameters (`Text/HTML; charset=utf-8` → `text/html`)
- `Config::default().parallel_downloads == 3`
- A completed `DownloadItem` has empty `headers` and `cookies`
- `From<reqwest::Error> for Error` uses `without_url()`, so no error text saved from now on contains an address

- [ ] **Step 1:** Create the branch and commit the design (status changed to approved) and this plan: `docs: design and plan for the Brave extension (v3b)`.
- [ ] **Step 2: Failing tests**
  - `probe_reports_content_type`: the example above; missing header → `None`.
  - `secrets_are_deleted_on_completion`: an item with a header and a cookie; both reach the server, and are empty after `download` succeeds.
  - `secrets_are_kept_on_failure`: the server answers 404; both are still there.
  - `network_error_hides_the_address`: a refused connection to `http://127.0.0.1:<port>/secret-token`; the text has no `secret-token` and still says why it failed.
  - `default_parallel_is_three`.
- [ ] **Step 3:** `cargo test -p dlm-core` → they fail.
- [ ] **Step 4: Implement.** Clear the secrets in `downloader::run`, where the status becomes `Completed`. The 401/403 hint is no longer true: change it to ` (access denied: the file may need a login)`.
- [ ] **Step 5:** Full checks pass.
- [ ] **Step 6:** Commit `core: content type, forget cookies when done, three downloads at once`.

---

### Task 2: The helper: messages, list and controls

**Rust concepts:** the `Read` and `Write` traits (tests use plain bytes instead of a browser), enums as JSON with `#[serde(tag = "type")]`, a thread that feeds a channel.

**Files:**
- Create: `crates/dlm-cli/src/browser/{mod,messages}.rs`, `crates/dlm-cli/extension/manifest.json`, `crates/dlm-cli/tests/{common/mod,browser}.rs`
- Modify: `crates/dlm-cli/Cargo.toml`, `crates/dlm-cli/src/main.rs`, `crates/dlm-cli/src/commands/{remove,clear}.rs`, `crates/dlm-cli/tests/daemon.rs`

**Interfaces, produces:**

```rust
// messages.rs
pub const MAX_MESSAGE: usize = 1024 * 1024;
pub fn read_message(input: &mut impl Read) -> Result<Option<Request>>; // None: closed between messages
pub fn write_message(output: &mut impl Write, reply: &Reply) -> Result<()>;

#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Download(Offer), // Task 3; until then answered with `refused`
    Watch, Pause { id: u32 }, Resume { id: u32 }, Remove { id: u32 },
    PauseAll, ResumeAll, Clear, ShowFolder { id: u32 },
}
pub struct Offer { // missing optional fields are None
    pub candidates: Vec<Candidate>, // the clicked address, then the redirected one if different
    pub file_name: Option<String>, pub size: Option<u64>, pub mime: Option<String>,
    pub referrer: Option<String>, pub user_agent: Option<String>,
}
pub struct Candidate { pub url: String, pub cookies: Vec<String> } // each "name=value"

#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Taken { id: u32 }, Refused { reason: String },
    List { items: Vec<ItemView> }, Ok, Error { message: String },
}
pub struct ItemView {
    pub id: u32, pub name: String, pub status: DownloadStatus, // as "Queued", "Downloading", …
    pub bytes: u64, pub size: Option<u64>, pub held: bool, pub error: Option<String>,
}

// browser/mod.rs
pub const EXTENSION_ID: &str;
pub fn started_by_browser(first_arg: Option<&str>) -> bool; // exactly chrome-extension://<ID>/
pub async fn run() -> anyhow::Result<ExitCode>;
/// Holds the item while it is busy, waits up to 10 s, then removes it.
/// Deletes a partial file, never a finished one.
pub async fn stop_and_remove(state_file: &Path, id: u32) -> anyhow::Result<()>;

// commands/remove.rs: today's rules, shared
pub fn remove(state_file: &Path, id: u32, delete: impl Fn(&DownloadItem) -> bool)
    -> dlm_core::error::Result<DownloadItem>;
```

- [ ] **Step 1: The fixed ID.** An extension's ID comes from the public key in its manifest. Unpacked extensions aren't signed, so the private key is thrown away. Put the first output in `manifest.json` as `key`, the second in `EXTENSION_ID`:

```bash
openssl genrsa 2048 2>/dev/null | openssl rsa -pubout -outform DER 2>/dev/null | tee /tmp/dlm-key.der | base64 -w0; echo; sha256sum /tmp/dlm-key.der | head -c32 | tr 0-9a-f a-p; echo
```

  The rest of the manifest: `manifest_version` 3, `name` "dlm", `version` "1.0", `minimum_chrome_version` "116", `permissions` `downloads`, `cookies`, `nativeMessaging`, `notifications`, `storage`, and `host_permissions` `http://*/*`, `https://*/*`.
- [ ] **Step 2:** Move the shared test helpers to `tests/common/mod.rs` (with `#![allow(dead_code)]`: each test file uses only some). `cargo test` still passes.
- [ ] **Step 3: Failing unit tests**
  - `message_round_trip`; `split_reads_are_joined` (a reader that gives one byte at a time).
  - `rejects_oversized_length` (1 MiB + 1; nothing after the length is read); `rejects_broken_json`; `closed_mid_message_is_an_error`; `closed_between_messages_is_none`.
  - `only_our_extension_is_recognised`: our ID → true; another ID, a missing final `/`, `add` and no argument → false.
  - `list_fits_in_one_message`: 5,000 items with 200-character names. At most 500 are sent: unfinished items first, then the newest completed ones, in ID order.
  - `list_has_no_secrets`: an item with an address, a header and a cookie; none of the three values is in the JSON.
- [ ] **Step 4: Failing program tests** in `tests/browser.rs`. A `Browser` helper starts `dlm chrome-extension://<ID>/` with piped stdin and stdout in a `Home`.
  - `watch_sends_changes`: the list at once, a new one within 2 s of `dlm add`, and the program ends when stdin closes.
  - `controls_act_on_the_queue`: `pause`, `resume`, `pause_all`, `resume_all` and `clear` answer `ok` and change the state; an unknown ID answers `error`.
  - `remove_stops_a_running_download`: daemon with `--limit 50K`; afterwards the item and its `.part` file are gone.
  - `remove_keeps_a_finished_file`.
  - `show_folder_keeps_output_clean`: a fake `xdg-open` first in `PATH` prints text and records its argument. The reply is a valid `ok`, the argument is the item's folder. A folder that no longer exists answers `error`.
- [ ] **Step 5:** They fail.
- [ ] **Step 6: Implement.**
  - `main` checks `started_by_browser` before `Cli::parse`.
  - A `std::thread` reads stdin and sends messages through a channel; a closed channel means Brave closed the connection. Not tokio's stdin: its blocked read would stop the program from exiting.
  - One request per connection, then exit. `watch` compares the list every 500 ms and sends it when it differs.
  - `show_folder` runs `xdg-open` directly with the folder as its one argument, after checking that it is a directory.
- [ ] **Step 7:** Full checks pass.
- [ ] **Step 8:** Commit `browser helper: list and control the queue`.

---

### Task 3: Taking a download

**Rust concepts:** `tokio::time::timeout_at`, one deadline for many steps, making a decision inside `AppState::modify` so nothing can change in between.
**You write (offer):** `same_file` and its test. It's small, has clear rules, and is the most important decision in this phase.

**Files:**
- Create: `crates/dlm-cli/src/browser/take.rs`
- Modify: `crates/dlm-cli/src/browser/mod.rs`
- Test: `crates/dlm-cli/tests/browser.rs`

**Interfaces:**
- Consumes: `Offer`, `Reply`, `stop_and_remove`, `queue_is_running`, `RemoteInfo::content_type`
- Produces: `pub fn same_file(size: Option<u64>, mime: Option<&str>, remote: &RemoteInfo) -> bool`

| Brave and the server | Same file? |
|---|---|
| Both sizes known | Only if equal; types are ignored |
| A size missing, both types known | Only if the types are equal |
| A size missing, server says `text/html`, Brave's type unknown | No |
| Anything else | Yes |

**Steps of one request**, with one deadline of 10 s from the moment the message arrives:

1. Nothing runs the queue → refuse.
2. Build `Referer` and `User-Agent` headers and check them and the cookies with `parse_header` and `parse_cookie`. Anything invalid → refuse.
3. Probe each candidate with its own cookies. The first one that answers and passes `same_file` wins. None → refuse with the last reason.
4. Add the item: the winning address, `sanitize_file_name` of Brave's name, `download_dir`.
5. Every 100 ms, look at the item:
   - completed, or `bytes_done() > 0` → **taken**, unless its size is now known and differs from Brave's → refuse
   - failed → refuse with its error
   - still queued after 3 s and the queue is running → **taken** (all slots are busy; a free one is filled within 1 s)
   - queued and nothing runs the queue any more → refuse
   - deadline reached, or Brave closed the connection → give back
6. **Give back:** inside one `modify`, look once more. If it has bytes or is completed (and the size fits), it counts as taken, but not when Brave has closed the connection. Otherwise hold it, answer `refused`, then `stop_and_remove`. The answer comes before the cleanup, so Brave continues at once.

| Case | Reason |
|---|---|
| Nothing runs the queue | ``dlm isn't running. Start it with `dlm daemon`.`` |
| Not the same file | `The site gave dlm a different file than your browser.` |
| Too slow | `The site didn't send dlm anything within 10 seconds.` |
| Any dlm error | The error's text |

- [ ] **Step 1: Failing tests**
  - `same_file_rules`: every row of the first table, plus a form download that returns `application/json` where Brave got `application/pdf`.
  - `takes_a_download`: daemon running; `taken`, the file completes with the right bytes, and the server saw the referrer, Brave's user agent (only that one) and the cookies.
  - `refuses_and_leaves_the_queue_unchanged`, one case each: wrong size, a login page (`text/html`, no size), 403, `ftp://` address, a cookie with a line break, nothing running the queue. Each is `refused` with a reason, and `items` is the same as before.
  - `falls_back_to_the_redirected_address`: the first candidate gives 404, the second works.
  - `each_address_gets_its_own_cookies`.
  - `refused_when_no_bytes_come`: the check succeeds, but the file request is delayed 30 s. Refused in under 12 s; afterwards no item and no `.part` file.
  - `taken_when_all_slots_are_busy`: `daemon --parallel 1 --limit 50K` with one item running; taken in under 6 s, and the item is `Queued`.
  - `refused_when_the_runner_stops`: the test holds `dlm.lock` itself, running nothing, and lets go after 1 s.
  - `closing_early_takes_the_item_back`: stdin closed once the item exists but has no bytes; the item disappears.
  - `name_cannot_leave_the_folder`: `../../.bashrc` is saved as `.bashrc` in the download folder.
- [ ] **Step 2:** They fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Full checks pass; run `cargo test -p dlm-cli --test browser` five times to catch timing problems.
- [ ] **Step 5:** Commit `browser helper: take a download, or give it back`.

---

### Task 4: `dlm browser install` and `remove`

**Rust concepts:** `include_bytes!` (files built into the program), nested clap subcommands, `std::env::current_exe`.

**Files:**
- Create: `crates/dlm-cli/src/browser/install.rs`, `crates/dlm-cli/extension/icon.png` (128×128, a simple download arrow)
- Modify: `crates/dlm-cli/src/{main,browser/mod}.rs`, `crates/dlm-cli/extension/manifest.json` (icons)

**Interfaces, produces:**
- CLI: `dlm browser install`, `dlm browser remove`
- `const EXTENSION_FILES: &[(&str, &[u8])]`: file name and contents. Later tasks add their files here.
- `fn install(config_dir: &Path, data_dir: &Path, exe: &Path) -> Result<Vec<String>>` (the browsers found), `fn remove(config_dir: &Path, data_dir: &Path) -> Result<()>`

Browsers, by folder in `~/.config`: every `BraveSoftware/Brave-*`, `google-chrome`, `google-chrome-beta`, `google-chrome-unstable`, `chromium`. In each: `NativeMessagingHosts/io.github.muhammedbarghou.dlm.json` with `name`, `description`, `path` (absolute), `type` `stdio`, `allowed_origins` `["chrome-extension://<ID>/"]`.

- [ ] **Step 1: Failing tests**, each with temp folders:
  - `installs_for_every_browser_found`: Brave-Browser, Brave-Origin-Nightly and chromium folders; three correct connection files, no folder made for Chrome, and every extension file in `dlm/extension`.
  - `install_twice_updates_the_path`.
  - `no_browser_is_an_error`: the message names Brave, Chrome and Chromium, and nothing is written.
  - `remove_deletes_only_our_files`: another program's connection file and an unknown file in the extension folder stay; removing twice succeeds.
  - `manifest_is_valid_json`; `parses_browser_install_and_remove`.
- [ ] **Step 2:** They fail.
- [ ] **Step 3: Implement.** `install` prints the browsers it connected, then:

```text
Now add the extension, once per browser:
  1. Open brave://extensions (or chrome://extensions)
  2. Turn on "Developer mode"
  3. Choose "Load unpacked" and pick /home/you/.local/share/dlm/extension
After updating dlm, run this command again and press Reload on the extension.
```

- [ ] **Step 4:** Full checks pass. `cargo package --list -p dlm-cli --allow-dirty` lists the extension files. By hand: install, load it in Brave, and the ID shown equals `EXTENSION_ID`.
- [ ] **Step 5:** Commit `dlm browser install and remove`.

---

### Task 5: The extension catches downloads

**JavaScript concepts:** events, `async`/`await`, the service worker (a script Brave starts when needed and stops when idle).

**Files:**
- Create: `crates/dlm-cli/extension/background.js`
- Modify: `manifest.json` (`background.service_worker`), `EXTENSION_FILES`

**Interfaces, produces**, in `chrome.storage.local`: `enabled` (missing means on) and `lastRefusal` `{ name, reason }`, cleared by the next taken download.

**Behaviour of `downloads.onDeterminingFilename`:**

1. Leave it to Brave, without asking dlm: switched off, `incognito`, `byExtensionId` set, `danger` other than `safe`, or a clicked or final address that isn't http(s).
2. Otherwise return `true` (Brave waits), and connect with `connectNative`. Send `download`: `url` and `finalUrl` as candidates, each with `cookies.getAll({ url })`; the file name; `totalBytes` (`-1` → `null`); `mime` (empty → `null`); `referrer`; `navigator.userAgent`.
3. `taken` → `downloads.cancel`, then `downloads.erase`.
4. `refused`, a closed connection, an exception, or no answer after 13 s → `suggest()` exactly once, and save `lastRefusal`. After 13 s also disconnect, so dlm gives the item back. After `refused`, let dlm close the connection, because it is still cleaning up. If dlm couldn't be started, the reason is ``Brave couldn't start dlm. Run `dlm browser install`.``

- [ ] **Step 1: Implement**, then `node --check crates/dlm-cli/extension/background.js`. No automated tests: the rules that matter are in Rust, and these are the browser's own events.
- [ ] **Step 2: By hand in Brave**, daemon running. Each download must exist exactly once:
  - a normal file; a file behind a login; a form download; two clicks at once
  - daemon stopped; dlm's connection file removed; private window; the switch off (set `enabled` from the extension's console)
  - Brave closed right after a click, then opened again
  - a test file from `testsafebrowsing.appspot.com`: write down whether Brave or dlm got it (see "Changes from the design", 1)
- [ ] **Step 3:** Full checks pass. Commit `extension: send downloads to dlm`.

---

### Task 6: The panel, badge and notifications

**Files:**
- Create: `crates/dlm-cli/extension/popup.{html,css,js}`
- Modify: `background.js`, `manifest.json` (`action.default_popup`), `EXTENSION_FILES`

**Panel** (layout as drawn in the design): opens its own `watch` connection; each button sends one message with `sendNativeMessage`.

- Rows, newest first. Downloading: bar, percent, speed (from the last two lists) and time left; ⏸ ✕. Queued: "waiting"; ⏸ ✕. Paused: ↻ ✕. Failed: the error; ↻ ✕. Completed: size; 📂. Unknown size: bytes only, no bar.
- Top: the on/off switch. Below it, `lastRefusal` as "Brave downloaded *name*: *reason*". Bottom: Pause all, and Clear done. "Pause all" becomes "Resume all" when every unfinished item is held.
- Every button has an `aria-label`. An `error` reply is shown in the panel.
- **Names and errors go in with `textContent`, never `innerHTML`**: a file name comes from a stranger's website.
- Empty list: "No downloads yet". No connection: the "couldn't start dlm" text from Task 5.

**Badge and notifications** (`background.js`): after a taken download, when Brave starts, and when the panel opens, keep one `watch` connection while any item is queued or downloading and not held. The badge shows how many (empty for 0). An item that becomes completed or failed since the previous list gives one notification, and only one per item for repeated failures.

- [ ] **Step 1: Implement**, then `node --check` both scripts.
- [ ] **Step 2: By hand in Brave:** each row type and button; an item added in the terminal appears; a file named `<img src=x onerror=alert(1)>.txt` shows as plain text; one notification per finished file; light and dark theme; keyboard only.
- [ ] **Step 3:** Full checks pass. Commit `extension: panel, badge and notifications`.

---

### Task 7: Docs and release v0.5.0

**Files:** `README.md`, `Cargo.toml`, `crates/dlm-cli/Cargo.toml`, `Cargo.lock`, `CLAUDE.md`

- [ ] **Step 1: README.** New section "Download from your browser": setup, what stays with the browser, updating, removing. In "Safety": cookies are stored only until the download completes; **Brave doesn't scan files dlm takes, and may not warn about dangerous ones** (use the result from Task 5); "all sites" access is for reading cookies. Known limits as in the design.
- [ ] **Step 2: Version** `0.5.0` in both places (README, "Releasing"); `cargo build` updates `Cargo.lock`.
- [ ] **Step 3:** Full checks, `scripts/test-release-scripts.sh`, and `scripts/check-release-tag.sh v0.5.0` prints `0.5.0`.
- [ ] **Step 4: By hand, with Muhammed:** follow the README from the start with the release build, and use it for a day.
- [ ] **Step 5:** Commit `docs: browser extension; version 0.5.0`, then open the PR.
- [ ] **Step 6 (Muhammed):** merge, then `git tag v0.5.0 && git push origin v0.5.0`. This publishes to crates.io, so Claude doesn't do it. Afterwards, update the milestone line in `CLAUDE.md`.
