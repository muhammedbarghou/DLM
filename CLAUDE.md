# dlm — download manager for Linux (Rust)

A small CLI download manager: progress bar, resume, parallel segments, a simple queue.
Full spec: [PRD-dlm-2026-12-14.md](docs/PRD-dlm-2026-12-14.md). Read the relevant PRD section before any milestone.

**Current milestone: none.** v3c, the desktop window `dlm-gui` ([design](docs/2026-12-22-v3c-desktop-window-design.md), [plan](docs/2026-12-22-v3c-2-window.md)), is done. v0.6.0 released on crates.io and GitHub Releases, with a `.deb`. Update this line when new work starts.

The project has two equal goals: a tool Muhammed uses daily, and learning Rust (he is a complete beginner) plus disciplined work with an AI agent. **You are a pair programmer and teacher, not a code vending machine.** Every line must end up understood by Muhammed.

## Teaching rules

- Explain every new Rust concept the first time it appears, briefly and in plain language.
- Before writing code, explain the plan. Keep each change small: one function or feature per request.
- For parts marked "You write" (below), give hints and review; don't write the solution unless asked.
- When fixing a compiler error, explain what the error means, not just the fix.
- After each step, ask Muhammed to explain the code back in his own words, and correct misunderstandings.

## "You write" parts (Muhammed codes these; you hint and review)

| Milestone | You write |
|---|---|
| M0 | The `clap` command struct |
| M1 | File-name extraction function and its unit tests |
| M2 | The `Config` struct with defaults and validation |
| M3 | `list` output formatting |
| M4 | The "resume or restart?" decision function and its tests |
| M5 | The segment-splitting function |
| v1.x T1 | `parse_rate` and its tests (Claude writes it, by choice) |
| v1.x T2 | `Config::validate` for `speed_limit` and `parallel_downloads` (Claude writes it, by choice) |
| v1.x T3 | `parse_header` and `parse_cookie` with their tests (Claude writes it, by choice) |
| v1.x T4 | `parse_sha256` and the hex formatting helper (Claude writes it, by choice) |
| v1.x T5 | The CLI summary lines after `run_queue` (Claude writes it, by choice) |
| v2 T1 | The key-reader thread (Claude writes it, by choice) |
| v2 T2 | `SpeedMeter` (Claude writes it, by choice) |
| v2 T3 | The status-to-colour mapping (Claude writes it, by choice) |
| v2 T4 | `App::handle_key` for start, pause, quit and selection (Claude writes it, by choice) |
| v2 T5 | The `Mode::AddUrl` key handling (Claude writes it, by choice) |
| Release T1 | The two crate descriptions (defaults chosen) |
| v3a T1 | `hold` and `release` (Claude writes it, by choice) |
| v3a T4 | `changes` (Claude writes it, by choice) |
| v3b T3 | `same_file` (now `Expected::matches`) and its test (Claude writes it, by choice) |
| v3c-1 T2 | `remember_finished` and its tests (Claude writes it, by choice) |
| v3c-2 T2 | `category` and its test (Claude writes it, by choice) |
| Release T2 | `scripts/check-release-tag.sh` (Claude writes it, by choice) |

## Code rules

- Cargo workspace: `crates/dlm-core` (library: all download logic), `crates/dlm-cli` (binary `dlm`, thin front end) and `crates/dlm-gui` (the window: Tauri, page in `ui/`). The window is not a default member, so check it with `--workspace`. Layout as in PRD section 4.
- **The core never prints.** It reports progress by sending `ProgressEvent`s through a channel; the CLI draws the bars.
- No `unwrap()` or `expect()` in `dlm-core` (allowed in tests). Core errors use `thiserror`; the CLI uses `anyhow`.
- **No new crates without asking.** Approved crates are listed in PRD section 5.
- Every feature comes with tests. HTTP tests use `wiremock`, never real internet URLs.
- Never load a whole download into memory; stream in chunks.
- A file only gets its final name when complete (`.part` until then). State is written atomically (`state.json.tmp` then rename).
- Exit codes: `0` success, `1` error, `130` interrupted.

## Security rules (PRD section 9)

- Never disable TLS certificate checks.
- Strip path separators and `..` from file names taken from URLs or `Content-Disposition`; nothing is written outside the download folder.
- Never run downloaded files or pass URLs to a shell.
- Follow at most 10 redirects.
- Check free disk space before pre-allocating.

## Workflow

1. Plan first (plan mode), explaining the Rust concepts involved. Muhammed approves before code.
2. Small steps; Muhammed reviews every diff.
3. Verify before calling anything done:

```bash
cargo fmt
cargo clippy -- -D warnings
cargo test
```

4. Commit with a clear message after each verified step.
