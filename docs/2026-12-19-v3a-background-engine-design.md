# v3a: Background engine (`dlm daemon`), design

Status: **approved by Muhammed, 2026-12-19.** Spec parent: [PRD](PRD-dlm-2026-12-14.md) sections 3 and 14 (v3).

Marks: **[M]** Muhammed decided this. **[C]** Claude's call; change it freely.

## Why

Today downloads stop when `dlm start` or `dlm tui` closes. A daemon (a program that keeps running with no window) lets them continue, and gives the later GUI something to share the queue with.

**Goals**

- Close the terminal; downloads continue.
- With the daemon running, `dlm add` is enough: the download starts right away if a slot is free. **[M]**
- Pause and resume one item, not only the whole queue.
- What you paused stays paused, even after a reboot. What was merely interrupted resumes by itself.

**Not in this phase:** the GUI, remote access, scheduling, the browser extension, adding an item already paused, changing the speed limit while running.

**It has failed if** dlm needs the daemon to work, a pause is silently undone, or a download is lost or corrupted.

## Approaches

| | How | Trade-off |
|---|---|---|
| **A. Shared file (picked) [M]** | Commands and daemon communicate only through `state.json` | Least new code; works with or without the daemon. Reactions take about a second. |
| B. File plus socket | Pause and live progress over a Unix socket | Instant, but needs a message format, version checks, and a second path in the TUI |
| C. Everything over a socket | The daemon owns the queue | Every command needs two versions, because the daemon is optional |

A socket can be added later if the GUI needs one; nothing here blocks it.

## What the user sees

| Command | Daemon running | No daemon |
|---|---|---|
| `dlm daemon [--limit] [--parallel]` | Error: already running | Runs the engine in the foreground until Ctrl+C or SIGTERM |
| `dlm add` | Starts within about a second if a slot is free | As today |
| `dlm start` | Queues failed items again, then shows live progress. Ctrl+C closes only the view. | As today, but skips items you paused |
| `dlm pause [id]` | Stops the item within about a second, progress saved | Marks it paused |
| `dlm resume [id]` | Continues it; also retries a failed item | Clears the mark; the next `dlm start` downloads it |
| `dlm tui` | Live view. Quitting leaves downloads running. | As today |
| `dlm remove` | Refused while downloading: "pause it first" | As today |
| `dlm list`, `clear`, `get` | As today | As today |

Details, all **[C]**:

- `pause` and `resume` without an ID apply to every unfinished item, including failed ones. URLs added after a `dlm pause` still start right away.
- An unknown ID or a completed item is an error (exit 1). Pausing a paused item, or resuming one that isn't paused or failed, succeeds and says so.
- `dlm start` with only paused items left says how many, and to run `dlm resume`.
- `dlm start` and `dlm tui` reject `--limit` and `--parallel` while the daemon runs, because they would do nothing. The daemon reads its options and config once, at startup.
- TUI keys: new `p` pauses or resumes the selected item. With the daemon, `s` pauses all, or resumes all if everything is paused. Without it, `s` works as today.

Exit codes, all **[C]**:

| Case | Code |
|---|---|
| Daemon stopped by SIGTERM (systemd) | 0 |
| Daemon stopped by Ctrl+C | 130 |
| `dlm start` view: everything finished | 0 |
| `dlm start` view: an item failed, or the daemon stopped | 1 |
| `dlm start` view closed with Ctrl+C | 130, so `dlm start && next` doesn't continue with unfinished files |

## How it works

### The pause mark

`DownloadItem` gains `held: bool`: "the user paused this". `DownloadStatus::Paused` alone keeps meaning "stopped, will continue".

- `pause` sets `held`. If nothing is downloading the item, it also sets the status to `Paused`. Otherwise the runner does that once the item has really stopped.
- `resume` clears `held` and turns `Paused` or `Failed` into `Queued`.
- **Only commands write `held`; the runner never does.** `AppState::update_item` replaces the whole item today, which would erase a pause made a moment earlier. It must keep the `held` value already in the file.
- `pending_ids` leaves held items out, so `dlm start`, the TUI and the daemon all respect the mark.

### The runner (`runner.rs`)

`run_queue` stays the only download loop. Changes:

1. `RunOptions` gains `keep_running: bool`. When true, an empty queue means wait and look again, not return.
2. It rereads the state every second even when all slots are full, so it notices pauses. Today it does so only with a free slot.
3. Each item gets its own cancel flag. The runner sets it when the item becomes held; stopping the whole run sets all of them.
4. "Tried once per run" remains, with three ways back in: the item is `Queued` again (`resume`), it stopped because of a pause that has since been cleared, or its network retry is due.
5. `QueueSummary::paused` becomes true only when the whole run is stopped. Otherwise, pausing one item would make `dlm start` exit with 130.

**Added after the final review [C]:**

- A run starts by marking items a crash left `Downloading` as `Paused`. Nobody works on them, and otherwise `remove` would refuse and a held one would never stop.
- If an item's last state can't be saved (a full disk, say), it is written again every second. With `keep_running`, the run puts up with an unusable state file for 30 seconds before it ends with an error.

**Network retry [C]:** only with `keep_running`, an item that failed from a network error, HTTP 429 or HTTP 5xx is tried again after 60 seconds, for as long as it keeps failing that way. Without this, a daemon that starts at login before Wi-Fi connects would mark every download failed and stop. Other failures (404, wrong checksum, full disk) wait for `dlm resume`.

### Live progress without events

Viewers in another process can't receive the runner's events, so they compare two readings of the file. A new core function does this:

```rust
pub fn changes(old: &AppState, new: &AppState) -> Vec<QueueEvent>
```

It returns the `QueueEvent`s the existing progress bars and TUI already understand. `dlm start` and the TUI use it now; the GUI can later.

The file must hold a little more:

- `received: u64`: bytes so far when the size is unknown. Segments can't record that, so today it is lost. It is for display only; `resume_decision` keeps using segments.
- `notice: Option<String>`: the last message such as "the remote file changed; starting over". Cleared when the item is next claimed.
- One extra save just before the SHA-256 check, so viewers can show "Verifying" (all bytes in, checksum set, still `Downloading`).

New fields use `#[serde(default)]`, so existing state files load and the state version stays 1. Paused items from before the upgrade have no mark, so the daemon resumes them.

### Who is running

The daemon holds the same `dlm.lock` as `dlm start`, so two processes can never run the queue at once. Whoever takes the lock writes its kind (`daemon`, `start` or `tui`) into the file, and others read it only while the lock is held. That is how `dlm start` chooses between showing the view and today's "already running" error.

Checking the lock means taking it for an instant. A process that wants to keep it therefore retries for up to a second before giving up.

### Running it at login

The README gets a short systemd user unit, created with `command -v dlm` so it fits both install methods: `Restart=on-failure`, `RestartSec=5`. It also explains that the daemon stops at logout unless the user runs `loginctl enable-linger`. dlm itself doesn't touch systemd. **[C]**

If the TUI is already running the queue, the daemon exits with a clear error, and systemd tries again every 5 seconds until it can start.

### Safety

- The daemon opens no port or socket. `state.json` stays readable only by its owner (0600).
- It logs item IDs and outcomes only, because URLs and error texts can contain tokens and the output lands in the system log.
- SIGTERM takes the same save-and-pause path as Ctrl+C. After a crash or power cut, items left as `Downloading` resume at the next start, as today.

## Constraints

CLAUDE.md applies. No new crates: the signal support needed is in tokio, already used. Core logic goes in `dlm-core`; the daemon command is a thin file in `dlm-cli/src/commands/`.

## Tests that matter most

1. A pause made while the runner is saving progress survives.
2. Pausing one of two running items stops only that one; resuming continues from its saved bytes.
3. Pause, then resume before the item has stopped: it continues and isn't stuck.
4. A held item is skipped by a new run; an interrupted one is resumed.
5. With `keep_running`, an item added to an empty queue is downloaded, and cancelling an idle run returns promptly.
6. A network failure is retried after 60 seconds (test clock); a 404 isn't.
7. `changes` covers start, progress, restart from zero, finish, failure and removal.
8. An old state file without the new fields loads.
9. By hand: close the terminal, log out and in, suspend and wake, start with Wi-Fi off.

## Build order

Each step works and is tested before the next:

1. The pause mark, `dlm pause` and `dlm resume`, and one cancel flag per item.
2. `keep_running`, network retry, and `dlm daemon` with SIGTERM.
3. The extra saved fields, `changes`, and the `dlm start` view.
4. The TUI with the daemon, and the `p` key.
5. README with the systemd unit, and release v0.4.0.

**Suggested "You write" part:** the `changes` function. It is pure (data in, data out), easy to test, and the center of this design. Muhammed decides when the plan is written.
