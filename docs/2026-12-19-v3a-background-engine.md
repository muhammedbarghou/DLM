# v3a: Background engine (`dlm daemon`) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Downloads keep running with no terminal open: `dlm daemon` runs the queue, `dlm add` starts downloads right away, and single items can be paused and resumed.

**Architecture:** `state.json` stays the only link between processes. Commands set a `held` mark on items; the one existing download loop, `run_queue`, rereads the file every second and obeys it. The daemon is `run_queue` told not to stop when the queue is empty. Viewers compare two readings of the file and turn the difference into the `QueueEvent`s the bars already draw.

**Tech Stack:** Existing crates only (tokio `signal` and `sync` are already enabled in `dlm-cli`).

**Spec:** [v3a design](2026-12-19-v3a-background-engine-design.md), approved 2026-12-19.

## Global Constraints

- CLAUDE.md applies in full: no new crates, the core never prints, no `unwrap()`/`expect()` in `dlm-core` outside tests, teaching rules, ask before each "You write" part.
- The daemon is optional. Every command works without it.
- Only commands write `held`; the runner never does.
- New `DownloadItem` fields use `#[serde(default)]`; `STATE_VERSION` stays 1.
- Only one process runs the queue: daemon, `dlm start` and `dlm tui` share `dlm.lock`.
- The daemon prints item IDs and outcomes only, never URLs, file names or error texts.
- Network retry delay: 60 seconds. Reaction to a pause or an added URL: about 1 second.
- Work on branch `v3a-daemon`. Each task ends with `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` passing, then a commit.

## Review Focus

1. **Resume while the item is still stopping**: it must continue, not stay stuck. Test `resume_while_stopping_continues` (Task 2).
2. **The daemon is killed outright** (`kill -9`, power cut): the next start finishes the download. Test `killed_daemon_recovers` (Task 3).
3. **`dlm start` is watching when the daemon stops**: it says so and exits 1, not waits forever. Test `view_ends_when_daemon_stops` (Task 4).
4. **A lock held by an older dlm**, which writes nothing into it: treated as `dlm start`. Test `lock_without_kind_is_start` (Task 3).
5. **A stalled download in the TUI**: the speed falls to zero instead of showing the last value. Test `follow_speed_drops_when_stalled` (Task 5).

## File Structure

| File | Responsibility |
|---|---|
| `dlm-core/src/queue.rs` | `hold` / `release` rules |
| `dlm-core/src/runner.rs` | Per-item pause, keep running, network retry |
| `dlm-core/src/lock.rs` (new) | Who holds `dlm.lock` |
| `dlm-core/src/follow.rs` (new) | `changes`: two states in, events out |
| `dlm-cli/src/commands/{pause,resume,daemon,follow}.rs` (new) | Thin commands; `follow` is the `dlm start` view |
| `dlm-cli/tests/daemon.rs` (new) | Runs the real `dlm` binary in a temp home |

---

### Task 1: The pause mark, `dlm pause` and `dlm resume`

**Rust concepts:** `#[serde(default)]` for old files, `Option` arguments in clap, returning `bool` for "did anything change".
**You write (offer):** `hold` and `release`.

**Files:**
- Modify: `crates/dlm-core/src/{state,queue,error}.rs`, `crates/dlm-cli/src/main.rs`, `crates/dlm-cli/src/commands/{mod,start,remove}.rs`, `CLAUDE.md` (milestone line, "You write" rows for this plan)
- Create: `crates/dlm-cli/src/commands/{pause,resume}.rs`

**Interfaces:**
- Produces:
  - `DownloadItem`: `#[serde(default)] pub held: bool`
  - `error.rs`: `Error::AlreadyCompleted(u32)`, message `#<id> is already completed`
  - `queue.rs`, on `AppState`:
    - `pub fn hold(&mut self, id: u32, running: bool) -> Result<bool>`: `running` means some process holds `dlm.lock`. Sets `held`. The status becomes `Paused` unless it is `Downloading` and `running` is true. `Ok(false)` if already held.
    - `pub fn release(&mut self, id: u32) -> Result<bool>`: acts on held or `Failed` items. Clears `held`; `Paused` or `Failed` becomes `Queued` with `error_message` cleared; `Downloading` keeps its status. Otherwise `Ok(false)`.
    - Both return `NotFound` or `AlreadyCompleted` as errors.
    - `pub fn hold_all(&mut self, running: bool) -> usize`, `pub fn release_all(&mut self) -> usize`: every unfinished item; return how many changed.
    - `pending_ids` also leaves out held items.
  - `state.rs`: `update_item` keeps the `held` value from the file; `claim` returns `None` for a held item.
  - CLI: `dlm pause [id]`, `dlm resume [id]`

- [ ] **Step 1: Failing tests**
  - `queue.rs`: `hold_marks_and_pauses` (Queued → held, Paused; second call `Ok(false)`), `hold_running_item_keeps_downloading_status`, `hold_crashed_item_becomes_paused` (`Downloading`, `running: false`), `release_requeues_paused_and_failed` (error text cleared), `release_stopping_item_keeps_downloading_status`, `release_interrupted_item_is_false` (Paused, not held), `hold_and_release_reject_completed_and_unknown`, `hold_all_skips_completed`, `pending_ids_skips_held`.
  - `state.rs`: `update_item_keeps_hold_made_meanwhile` (copy the item, `hold` it in the file, `update_item` with the copy: file still says `held`, progress updated), `claim_skips_held`, `old_state_file_loads_not_held`.
  - `main.rs`: `parses_pause_and_resume` (with and without an ID).
- [ ] **Step 2:** `cargo test --workspace` → fails to compile on the missing names.
- [ ] **Step 3: Implement.** Commands call `AppState::modify`, with `running` from `try_lock(..)?.is_none()` as in `remove.rs`. Output:

  | Case | Text |
  |---|---|
  | One changed | `Paused #3  a.iso` / `Resumed #3  a.iso` |
  | One unchanged | `#3 is already paused` / `Nothing to resume: #3 already downloads with the queue` (an interrupted item also shows as Paused, so "not paused" would confuse) |
  | All | `Paused 2 downloads` / `Resumed 2 downloads` (`1 download`) |
  | Resumed, and nothing holds the lock | extra line: ``Run `dlm start` to download.`` |

  `dlm start`: when held items are left at the end, or are the only unfinished ones, print ``2 downloads are paused. Run `dlm resume` to continue them.`` (`1 download is paused. …`) and don't let that change the exit code. `remove`'s refusal becomes ``#3 is downloading now; run `dlm pause 3` first``.
- [ ] **Step 4:** Full checks pass.
- [ ] **Step 5:** Commit `pause and resume single items`.

Until Task 2, pausing an item that is already downloading only takes effect after it stops.

---

### Task 2: The runner obeys pauses

**Rust concepts:** one `watch` channel per task, a `HashMap` that owns senders, `tokio::select!` with `if` guards.

**Files:**
- Modify: `crates/dlm-core/src/runner.rs`
- Test: `crates/dlm-core/tests/runner.rs`

**Interfaces:**
- Consumes: `held`, `pending_ids`, `claim`, `release` (Task 1)
- Produces: `run_queue` with the same signature; `QueueSummary::paused` is true only when the whole run was cancelled.

**Loop:**

```
running: HashMap<u32, watch::Sender<bool>>     # keep each sender until its task is joined
loop:
    if not stopping:
        state = load
        for id in running, if held in state: send true; remember id in held_stop
        while a slot is free:
            next = lowest pending id, not running, that is Queued or not in tried
            none → break;  tried.insert;  claim (None → try the next);  spawn with its own cancel receiver
    if running is empty: break
    select:
        a task ended      → forget its sender; count it; send Finished
                            if it ended Paused and is in held_stop: tried.remove(id)
        1 s, not stopping → loop again
        cancel, not stopping → stopping = true; send true to every running item
```

The cancel future must never finish when its sender is dropped (wait forever instead): polling a finished future again panics. Paused items count in no total.

- [ ] **Step 1: Failing tests** (existing helpers; a speed limit keeps downloads running long enough)
  - `holding_one_item_leaves_the_other`: two items, `parallel: 2`; `hold(1, true)` after 300 ms. Item 1 ends `Paused` and `held`; item 2 `Completed`; summary `{ completed: 1, failed: 0, paused: false }`.
  - `hold_noticed_when_slots_are_full`: one 10 s item, `parallel: 1`, held after 200 ms; the run returns in under 3 s.
  - `released_item_resumes_in_same_run`: item 1 (range server as in `tests/resume.rs`) held, then released once saved as `Paused`, while a slow item 2 keeps the run alive. Item 1 completes with the right bytes, and one of its requests starts past byte 0.
  - `resume_while_stopping_continues`: hold item 1, wait until its cancel has been sent, set `held = false` while its status is still `Downloading`, with item 2 keeping the run alive. Item 1 completes. If the timing can't be made reliable, move the "which id is next" rule into a private function and test that instead.
  - `held_item_is_not_started`: held before the run; no request reaches the server.
- [ ] **Step 2:** `cargo test -p dlm-core --test runner` → the new tests fail, the 9 old ones pass.
- [ ] **Step 3: Implement** the loop above.
- [ ] **Step 4:** Full checks pass. By hand: `dlm start --parallel 2` with two large files, `dlm pause 1` in another terminal: one bar stops, the other continues.
- [ ] **Step 5:** Commit `runner: pause one item without stopping the others`.

---

### Task 3: `dlm daemon`

**Rust concepts:** Unix signals, what a daemon is, testing a real program with `std::process::Command`.

**Files:**
- Create: `crates/dlm-core/src/lock.rs`, `crates/dlm-cli/src/commands/daemon.rs`, `crates/dlm-cli/tests/daemon.rs`
- Modify: `crates/dlm-core/src/{lib,error,runner}.rs`, `crates/dlm-core/tests/runner.rs`, `crates/dlm-cli/src/main.rs`, `crates/dlm-cli/src/commands/{mod,start}.rs`, `crates/dlm-cli/src/tui/mod.rs`

**Interfaces:**
- Produces:
  - `lock.rs`: `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum LockKind { Daemon, Start, Tui }`; `pub async fn take_lock(path: &Path, kind: LockKind) -> Result<Option<std::fs::File>>` (tries `state::try_lock` every 50 ms for up to 1 s, then replaces the file's content with `daemon`, `start` or `tui`); `pub fn lock_holder(path: &Path) -> Result<Option<LockKind>>` (`None` = free; empty or unknown content = `Start`)
  - `error.rs`: `pub fn is_temporary(&self) -> bool` on `Error`: `Status(429 | 500..=599)`, and `Http(e)` unless `e.is_builder()` or `e.is_redirect()`
  - `RunOptions` gains `pub keep_running: Option<Duration>`: `None` = return when the queue is done; `Some(d)` = keep waiting for items, and retry temporary failures after `d`
  - CLI: `Command::Daemon(StartArgs)`; `commands::daemon::run(args: StartArgs) -> Result<ExitCode>`

`keep_running` holds the delay instead of the design's plain `bool`, so tests can use a short one. The daemon passes `RETRY_AFTER`, a 60-second constant in `daemon.rs`.

- [ ] **Step 1: Failing core tests**
  - `lock.rs`: `holder_reports_kind`, `free_lock_has_no_holder` (also right after a holder drops it), `lock_without_kind_is_start`, `take_lock_waits_out_a_short_probe` (another handle holds it for 200 ms → `Some`), `take_lock_gives_up` (held throughout → `None` in under 2 s).
  - `error.rs`: `temporary_errors` (429, 500, 503 true; 404, `RangeIgnored`, `ChecksumMismatch` false).
  - `tests/runner.rs`: `keep_running_downloads_item_added_to_empty_queue`, `keep_running_idle_cancel_returns_quickly` (under 1 s), `keep_running_retries_temporary_failure` (503 once, then 200, delay 100 ms, config `retries: 0` → completes), `keep_running_does_not_retry_404` (after 2.5 s: one failure), `without_keep_running_no_retry`.
- [ ] **Step 2:** They fail.
- [ ] **Step 3: Implement the core part.** In the runner, `ItemJob::run` also returns whether the failure was temporary. Keep `retry_at: HashMap<u32, Instant>`; when due, remove the ID from `tried`. An empty `running` ends the loop only if `stopping` or `keep_running` is `None`. `start.rs` and `tui/mod.rs` pass `None` and use `take_lock` with their own kind.
- [ ] **Step 4: Failing program tests** in `crates/dlm-cli/tests/daemon.rs`. A helper runs `env!("CARGO_BIN_EXE_dlm")` with `XDG_DATA_HOME` and `XDG_CONFIG_HOME` in a fresh temp folder and kills the daemon on drop. State is polled with a 10 s limit, never a fixed sleep.
  - `add_downloads_right_away`: daemon running, `dlm add <url> --output <dir>` → the file appears with the right bytes.
  - `sigterm_saves_and_exits_zero`: during a slow download, `kill -TERM <pid>` → exit 0, item `Paused`, not held.
  - `sigint_exits_130`.
  - `killed_daemon_recovers`: `kill -KILL` mid-download, start a new daemon → completes.
  - `paused_item_stays_paused_after_restart`.
  - `second_daemon_is_refused`: exit 1, stderr contains `already running`.
  - `output_has_no_url`: URL with `?token=secret` answering 404 → output contains `#1 failed` and not `secret`.
- [ ] **Step 5: Implement `daemon.rs`.** Register SIGTERM and Ctrl+C handlers before starting the queue; the first signal sends `true` on the cancel channel and decides the exit code (0 or 130). Output: `dlm daemon running`, then `#1 started`, `#1 completed`, `#1 paused`, ``#1 failed (see `dlm tui`)``. Print `started` once per attempt. If the lock is taken: `the dlm daemon is already running`, or `` `dlm start` or `dlm tui` is downloading; close it first ``.
- [ ] **Step 6:** Full checks pass.
- [ ] **Step 7:** Commit `dlm daemon: keep the queue running in the background`.

---

### Task 4: `dlm start` shows the daemon's progress

**Rust concepts:** a pure function (data in, data out), comparing old and new values, reusing one event type for two sources.
**You write (offer, suggested):** `changes`.

**Files:**
- Create: `crates/dlm-core/src/follow.rs`, `crates/dlm-cli/src/commands/follow.rs`
- Modify: `crates/dlm-core/src/{lib,state,downloader}.rs`, `crates/dlm-cli/src/commands/{mod,start}.rs`, `crates/dlm-core/tests/{download,checksum}.rs`, `crates/dlm-cli/tests/daemon.rs`

**Interfaces:**
- Consumes: `lock_holder`, `LockKind` (Task 3); `release`, `pending_ids` (Task 1)
- Produces:
  - `DownloadItem`: `#[serde(default)] pub received: u64`, `#[serde(default)] pub notice: Option<String>`; `pub fn bytes_done(&self) -> u64` (`received` without segments, else `downloaded()`); `pub fn is_verifying(&self) -> bool` (`Downloading`, `sha256` set, `total_size == Some(bytes_done())`)
  - `follow.rs`: `pub fn changes(old: &AppState, new: &AppState) -> Vec<QueueEvent>`
  - `commands/follow.rs`: `pub async fn run(args: StartArgs) -> Result<ExitCode>`

**Rules for `changes`**, per item in ID order; an item missing from `old` counts as `Queued`:

| Condition | Event |
|---|---|
| `notice` is set and differs from before | `Notice` |
| Now `Downloading`, and it wasn't before, or the bytes went down, or the name or total changed | `Started` |
| Now `Downloading`, and `Started` was just sent or the bytes changed | `Progress` |
| `is_verifying` became true | `Verifying` |
| `Completed` or `Failed` now, a different status before | `Finished` with that result |
| `Downloading` before, now `Paused`, `Queued` or gone | `Finished` with `Paused` |

Order within an item is the table's order.

- [ ] **Step 1: Failing tests**
  - `follow.rs`, one per row, plus `no_change_no_events`, `restart_sends_started_again`, `quick_item_still_reports_finished` (Queued → Completed between readings).
  - `tests/download.rs`: `unknown_size_saves_received_bytes` (no `Content-Length`: `received` equals the body length when done), `notice_is_saved` (changed ETag → `item.notice` says why).
  - `tests/checksum.rs`: `saves_before_verifying` (the last checkpoint before `Completed` has `is_verifying() == true`).
  - `state.rs`: `claim_clears_notice`.
  - `tests/daemon.rs`: `start_shows_daemon_downloads` (exit 0 once done), `start_retries_failed_items` (404 first, then 200), `start_exits_1_when_an_item_fails`, `closing_the_view_keeps_downloading` (SIGINT to `dlm start` → 130; the file still completes), `view_ends_when_daemon_stops` (exit 1), `start_rejects_limit_with_daemon`, `start_with_only_paused_items` (exit 0, output mentions `dlm resume`).
- [ ] **Step 2:** They fail.
- [ ] **Step 3: Implement the core part.** The downloader's `sync` also sets `received`; a fresh start resets it to 0. Set `item.notice` where each `Notice` event is sent. Before hashing: `sync_to_disk`, then `checkpoint`.
- [ ] **Step 4: Implement the view.** `start::run` calls `follow::run` when `lock_holder` is `Daemon`. The view then:
  1. Rejects `--limit` / `--parallel`: ``the daemon is running: set speed_limit or parallel_downloads in the config file and restart it``.
  2. Releases every item that is `Failed` and not held.
  3. Every 500 ms, sends `changes` into `ui::show_queue_progress`. The first comparison uses the current state with `Downloading` items set to `Queued`, so running items get a bar and old ones stay silent.
  4. Ends when every item is completed, failed or held: 1 if an item it saw unfinished failed, else 0. Nothing unfinished at the start: `Nothing to download`, or the paused message from Task 1.
  5. Ctrl+C: `View closed. Downloads continue in the background.`, exit 130. Daemon gone with work left: ``The daemon stopped. Progress is saved; run `dlm start` to continue.``, exit 1.
- [ ] **Step 5:** Full checks pass.
- [ ] **Step 6:** Commit `dlm start follows the daemon's downloads`.

---

### Task 5: The TUI with the daemon

**Rust concepts:** extending an enum and letting the compiler list every `match` to update.

**Files:**
- Modify: `crates/dlm-cli/src/tui/{app,mod,view}.rs`

**Interfaces:**
- Consumes: `hold`, `release`, `hold_all`, `release_all`, `lock_holder`, `changes`, `bytes_done`, `is_verifying`
- Produces: `Row` gains `pub held: bool`; `App` gains `pub daemon: bool` and `pub fn follow(&mut self, at: Instant)`; `Action` gains `Hold(u32)`, `Release(u32)`, `HoldAll`, `ReleaseAll`

- [ ] **Step 1: Failing tests**
  - `app.rs`: `p_holds_then_releases_selected` (held or `Failed` → `Release`, otherwise `Hold`; completed or empty list → `None`), `s_with_daemon_pauses_all_then_resumes_all` (`ReleaseAll` only when every unfinished row is held), `q_with_daemon_just_quits`, `reload_shows_received_bytes_and_verifying`, `follow_measures_speed`, `follow_speed_drops_when_stalled` (same bytes for over 3 s → speed 0).
  - `mod.rs`: `daemon_detected_from_lock`, `hold_and_release_change_the_file`, `quit_with_daemon_leaves_items_downloading`, `start_refused_message_names_the_holder`.
  - `view.rs`: `title_shows_daemon`, and the footer contains `p pause one`.
- [ ] **Step 2:** They fail.
- [ ] **Step 3: Implement.**
  - With no runner of its own, the session calls `lock_holder` once a second (not on every tick) and sets `app.daemon`.
  - `App::reload` fills `downloaded` from `bytes_done` and `verifying` from `is_verifying`.
  - `App::follow`, called after each reload while `daemon` is true, records every `Downloading` row in `speeds`, changed or not, and drops the others. The session passes only the `Notice` events from `changes` to `app.apply`.
  - `tui::run` rejects `--limit` / `--parallel` with the Task 4 message before opening the screen.
  - Footer: `s start/pause  p pause one  a add  d remove  c clear  ↑↓ select  q quit`. Title state: `daemon`.
- [ ] **Step 4:** Full checks pass. By hand, with a daemon running: open the TUI, check speed and ETA, press `p` twice, quit, and see the download continue.
- [ ] **Step 5:** Commit `tui: follow the daemon, pause single items`.

---

### Task 6: Docs and release v0.4.0

**Files:**
- Modify: `README.md`, `CLAUDE.md`, `Cargo.toml`, `Cargo.lock`, `crates/dlm-cli/Cargo.toml`

- [ ] **Step 1: README.** Add `pause`, `resume`, `daemon` and the `p` key to the tables. Update "Running commands at the same time", "Resuming" and the exit codes. New section "Keep downloading in the background":

  ```bash
  mkdir -p ~/.config/systemd/user
  cat > ~/.config/systemd/user/dlm.service <<EOF
  [Unit]
  Description=dlm download daemon

  [Service]
  ExecStart=$(command -v dlm) daemon
  Restart=on-failure
  RestartSec=5

  [Install]
  WantedBy=default.target
  EOF
  systemctl --user enable --now dlm
  ```

  Say that: `systemctl --user restart dlm` applies config changes; `journalctl --user -u dlm` shows the log; the daemon stops at logout unless `loginctl enable-linger` is on; interrupted and failed items are tried again when it starts; paused ones are not.
- [ ] **Step 2: Version** `0.4.0` in `[workspace.package]` and on the `dlm-core` dependency line; `cargo build` updates `Cargo.lock`.
- [ ] **Step 3: Checks.** Full checks, `scripts/test-release-scripts.sh`, and `scripts/check-release-tag.sh v0.4.0` prints `0.4.0`.
- [ ] **Step 4: By hand, with Muhammed,** using the README's own steps: close the terminal; log out and in; suspend and wake; start the daemon with Wi-Fi off, then turn it on (downloads begin within about a minute); a real large file compared by SHA-256.
- [ ] **Step 5:** Commit `docs: background downloads; version 0.4.0`, then open the PR.
- [ ] **Step 6 (Muhammed):** merge, then `git tag v0.4.0 && git push origin v0.4.0`. This publishes to crates.io, so Claude doesn't do it. Afterwards, update the milestone line in `CLAUDE.md`.
