# dlm

A small, fast command-line download manager for Linux, written in Rust.

- Downloads files over HTTP and HTTPS with a progress bar.
- Resumes interrupted downloads, even after a reboot.
- Speeds up large downloads by fetching several parts of a file at once.
- Keeps a simple queue of URLs.

## Install

You need Rust ([rustup.rs](https://rustup.rs)).

```bash
cargo install --git https://github.com/muhammedbarghou/DLM dlm-cli
```

This installs the `dlm` command into `~/.cargo/bin`.

To build from a clone instead:

```bash
cargo build --release
```

The program is then at `target/release/dlm`.

## Usage

### Download one file now

```bash
dlm get https://example.com/ubuntu.iso
```

Options, shared with `dlm add`:

| Option | Meaning |
|---|---|
| `--output DIR` | Folder to save in (default: `~/Downloads`) |
| `--name NAME` | File name to save as |
| `--segments N` | Parallel parts, 1–16 (`1` = one stream) |
| `--header "Name: value"` | Extra request header, for example a token. Repeat for more. |
| `--cookie "name=value"` | Cookie to send. Repeat for more. |
| `--sha256 HEX` | Expected SHA-256 of the file. If the finished file doesn't match, it is deleted and the download fails; `dlm start` then downloads it again from the start. |

Headers and cookies are saved with the queue item in `state.json`, which only your user can read. A cookie is not sent on if the server redirects to a different host; other `--header` values are.

`dlm get` also takes `--limit RATE` to cap its speed, like `500K`, `2M` or `1G` (1K = 1024 bytes per second).

`dlm get` can't resume. If it fails or you press Ctrl+C, the partial file is removed. Use the queue for downloads you may want to continue later.

### The queue

```text
$ dlm add https://example.com/ubuntu.iso
Added #1  ubuntu.iso

$ dlm list
ID  NAME        STATUS  PROGRESS  SIZE
1   ubuntu.iso  Queued  -         ?

$ dlm start
#1 ubuntu.iso  ████████░░░░░░░  52%  2.9/5.7 GiB  18.2 MiB/s  ETA 2m41s
^C
Paused. Progress saved. Run `dlm start` to resume.
```

| Command | What it does |
|---|---|
| `dlm add <url> [options]` | Add a URL to the queue. |
| `dlm list` | Show every download with its status, progress and size. |
| `dlm start [--limit RATE] [--parallel N]` | Download the queue, `N` items at once (1–8, default 1). It picks up paused and failed items where they stopped, and items you `dlm add` while it runs. `--limit` caps the total speed of all items together, like `2M`. |
| `dlm remove <id> [--delete-file]` | Take an item out of the queue. `--delete-file` also deletes its file or partial file. |
| `dlm clear` | Forget completed downloads. The files stay on disk. |
| `dlm config path` | Print where the config file lives. |

**Running commands at the same time:**
- Only one `dlm start` runs at a time.
- You can still `add`, `list`, `remove` and `clear` from another terminal while it runs.
- You can't remove an item while it is downloading.

### Full-screen view

```bash
dlm tui [--limit RATE] [--parallel N]
```

`dlm tui` shows the queue with live progress, speed and ETA, and lets you run it from the keyboard. `--limit` and `--parallel` work as in `dlm start`.

| Key | What it does |
|---|---|
| `s` | Start the queue, or pause it while it runs |
| `a` | Add a URL (type it, Enter to add, Esc to cancel). It goes to your download folder. |
| `d` | Remove the selected item from the queue. Its files stay on disk; use `dlm remove --delete-file` to delete them. |
| `c` | Forget completed items |
| `↑` `↓` or `k` `j` | Select an item |
| `q` or Ctrl+C | Quit. If downloads are running, they are paused and saved first. |

While it downloads, the TUI counts as a `dlm start`: only one of them can run the queue at a time. Items you `dlm add` from another terminal show up within a moment.

### Resuming

Press Ctrl+C during `dlm start` and run it again later. Even after a reboot, it continues from where it stopped.

It starts over, and says why, in these cases:
- the file on the server changed
- the partial file was deleted
- the server can't resume

## Configuration

`dlm` works without a config file. To change the defaults, create `~/.config/dlm/config.toml`. Every key is optional:

```toml
download_dir = "~/Downloads"   # where files go
segments = 4                   # parallel parts per download, 1-16
min_segment_size = 1048576     # files smaller than twice this use one part
retries = 3                    # retries per part before giving up
timeout_secs = 30              # give up on a stalled connection after this
user_agent = "dlm/0.3.0"
speed_limit = "2M"             # total speed for all downloads (K, M, G; 1K = 1024); unset = no limit
parallel_downloads = 1         # queue items downloading at once, 1-8
```

Command-line options override the config file. An unknown key or a value out of range is an error that names the key.

## Files

| Path | What |
|---|---|
| `~/.config/dlm/config.toml` | Settings (optional) |
| `~/.local/share/dlm/state.json` | The queue and download progress |
| `<download folder>/<name>.<id>.part` | A download in progress |

`dlm` follows the XDG base directory variables (`XDG_CONFIG_HOME`, `XDG_DATA_HOME`).

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success |
| `1` | Error (the message says what happened) |
| `2` | Invalid command-line arguments |
| `130` | Stopped with Ctrl+C |

## Safety

- HTTPS certificates are checked against your system's trusted certificates. This is never turned off.
- File names from URLs and servers are cleaned up, so a server can't write outside the download folder.
- `dlm` never runs downloaded files.
- Before writing, `dlm` checks the disk has room for the rest of the file, and stops with a clear message if it doesn't.

## Development

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The tests use a local fake server and need no internet. CI runs these checks and `cargo audit` on every push.

## License

MIT
