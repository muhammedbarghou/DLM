# dlm

A small, fast download manager for Linux, written in Rust. For the terminal, with a window if you want one.

- Downloads files over HTTP and HTTPS with a progress bar.
- Resumes interrupted downloads, even after a reboot.
- Speeds up large downloads by fetching several parts of a file at once.
- Keeps a simple queue of URLs, and pauses or resumes single downloads.
- Keeps downloading in the background with the optional `dlm daemon`.
- Takes over the downloads you click in Brave, Chrome or Chromium, if you want.
- Shows and controls everything in a desktop window, if you want.

![The dlm window with a list of downloads](docs/window.png)

## Install

**With the window**, on Ubuntu 24.04 or newer, or Debian 13 or newer: download `dlm_<version>_amd64.deb` from the [latest release](https://github.com/muhammedbarghou/DLM/releases/latest), then:

```bash
sudo apt install ./dlm_*_amd64.deb
```

It contains the window and the `dlm` command. If you installed `dlm` another way before, see [Coming from another installation](#coming-from-another-installation).

The other ways install only the `dlm` command:

**With Rust** ([rustup.rs](https://rustup.rs)), from crates.io:

```bash
cargo install dlm-cli
```

This installs the `dlm` command into `~/.cargo/bin`.

**Without Rust**, download the prebuilt binary for 64-bit Linux (it runs on any distribution), check it, and put it on your `PATH`:

```bash
curl -LO https://github.com/muhammedbarghou/DLM/releases/latest/download/dlm-x86_64-unknown-linux-musl.tar.gz
curl -LO https://github.com/muhammedbarghou/DLM/releases/latest/download/dlm-x86_64-unknown-linux-musl.tar.gz.sha256
sha256sum -c dlm-x86_64-unknown-linux-musl.tar.gz.sha256
tar xzf dlm-x86_64-unknown-linux-musl.tar.gz && install -Dm755 dlm ~/.local/bin/dlm
```

`install -D` creates `~/.local/bin` if it is missing. If `dlm` is not found afterwards, add `~/.local/bin` to your `PATH`.

**Latest code** from GitHub:

```bash
cargo install --git https://github.com/muhammedbarghou/DLM dlm-cli
```

Or build from a clone with `cargo build --release`; the program is then at `target/release/dlm`.

## Usage

### Download one file now

```bash
dlm get https://example.com/ubuntu.iso
```

Put a URL in single quotes when it contains `&` or `?` (`dlm get 'https://…?a=1&b=2'`). Otherwise the shell splits it at each `&` and dlm only gets the first piece.

Options, shared with `dlm add`:

| Option | Meaning |
|---|---|
| `--output DIR` | Folder to save in (default: `~/Downloads`) |
| `--name NAME` | File name to save as |
| `--segments N` | Parallel parts, 1–16 (`1` = one stream) |
| `--header "Name: value"` | Extra request header, for example a token. Repeat for more. |
| `--cookie "name=value"` | Cookie to send. Repeat for more. |
| `--sha256 HEX` | Expected SHA-256 of the file. If the finished file doesn't match, it is deleted and the download fails; `dlm start` then downloads it again from the start. |

Headers and cookies are saved with the queue item in `state.json`, which only your user can read, and deleted from it when the download completes. A cookie is not sent on if the server redirects to a different host; other `--header` values are.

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
| `dlm start [--limit RATE] [--parallel N]` | Download the queue, `N` items at once (1–8, default 3). It picks up interrupted and failed items where they stopped, and items you `dlm add` while it runs. `--limit` caps the total speed of all items together, like `2M`. |
| `dlm pause [id]` | Stop a download until you resume it, or all of them without an ID. It stays paused even if you restart dlm. |
| `dlm resume [id]` | Let a paused download continue where it stopped, or try a failed one again. Without an ID, all of them. |
| `dlm daemon [--limit RATE] [--parallel N]` | Keep downloading the queue in the background. See [below](#keep-downloading-in-the-background). |
| `dlm remove <id> [--delete-file]` | Take an item out of the queue. `--delete-file` also deletes its file or partial file. |
| `dlm clear` | Forget completed downloads. The files stay on disk. |
| `dlm config path` | Print where the config file lives. |

**Running commands at the same time:**
- Only one of `dlm start`, `dlm tui` and `dlm daemon` downloads the queue at a time.
- You can still `add`, `list`, `pause`, `resume`, `remove` and `clear` from another terminal while it runs. A change takes effect within about a second.
- You can't remove an item while it is downloading. Pause it first.

### Keep downloading in the background

`dlm daemon` downloads the queue and then waits for more. While it runs, `dlm add` is enough: the download starts right away if a slot is free.

To start it every time you log in, set it up as a systemd user service:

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

- **Watch:** `dlm start` shows its downloads live. Ctrl+C closes only the view. `dlm tui` works too, and quitting it leaves the downloads running.
- **Network problems:** if the connection is down or the server is busy, it tries again every minute. Other errors, like a wrong address, wait for `dlm resume`.
- **Restarts:** when it starts, it continues interrupted downloads and tries failed ones again. Downloads you paused stay paused.
- **Settings:** a change in the config file works within about a second. Running downloads take over only the speed limit; the rest is for downloads that start afterwards. If the file has a mistake, the previous settings stay. `--limit` and `--parallel` win over the file. A changed `download_dir` is only for downloads you add afterwards.
- **Log:** `journalctl --user -u dlm`. It names downloads by ID only, never by URL.
- **Logging out** stops it, unless you run `loginctl enable-linger` once.
- **To remove it:** `systemctl --user disable --now dlm`, then delete the `dlm.service` file.

### Download from your browser

With the dlm extension, a click on a download in Brave, Chrome or Chromium goes to dlm. Files behind a login work too.

1. Set up [`dlm daemon`](#keep-downloading-in-the-background), so something is always there to download.
2. Connect dlm to your browsers:

   ```bash
   dlm browser install
   ```

3. Open `brave://extensions` (or `chrome://extensions`), turn on "Developer mode", choose "Load unpacked", and pick the folder the command printed. The browser says that the extension can read data on all sites: it needs that for the cookies of the site you download from.

The extension's button opens a panel with the whole queue. There you can pause, resume and remove downloads, open their folder, or turn catching downloads off. You get a notification when a download finishes or fails. Files go to `download_dir` from the [configuration](#configuration).

**Your browser keeps a download** when dlm can't take it, and the panel says why. For example, dlm isn't running, or the site gives dlm a different file, as with some forms. It also keeps private windows, files a page makes itself, and downloads started by other extensions.

- **After updating dlm:** restart the daemon with `systemctl --user restart dlm`, run `dlm browser install` again, and press Reload on the extension.
- **To see which browsers are set up:** `dlm browser status`. It can't tell whether you loaded the extension.
- **To remove it:** run `dlm browser remove`, then remove the extension in the browser.
- **Links that work only once** may fail in dlm, because your browser has already used them. Usually the browser's own download then continues. If dlm was busy and had to queue the file, it fails later and you get a notification; click the link again.
- **After a long pause,** a file behind a login may fail to continue, because its cookies expired. Remove it and click the link again.
- **Forms:** if the site doesn't say how big the file is, dlm can't always tell that it got something else, such as the same report without your filters. Turn catching off for those.
- **"Save link as":** the file still goes to `download_dir`. Your browser asks the extension before it asks you for a folder.
- **Browsers installed as Snap or Flatpak** aren't found.

### The window

Open **dlm** from your applications, or run `dlm-gui`. It shows the same queue as the terminal and the browser panel.

- **Add** a link at the top. The button next to it lets you choose the name, folder, parts and checksum first.
- **Click a download** for its details and the progress of each part.
- **Filter** by status or kind of file in the sidebar.
- **Settings** has the download folder, downloads at once, parts per file, speed limit, start with the computer, your browser, and light or dark. Changes work right away.

The window starts [`dlm daemon`](#keep-downloading-in-the-background) if nothing downloads the queue yet. Closing the window stops nothing. If downloads don't run, a bar at the top says why.

"Downloaded today" counts the files that finished today. An older `dlm` that uses the same queue resets it, so update every `dlm` on your computer together.

#### Coming from another installation

The package puts `dlm` into `/usr/bin`. Remove the old one, so you don't have two versions:

```bash
cargo uninstall dlm-cli
```

If you downloaded the binary instead, delete `~/.local/bin/dlm`. Then open the window:

1. In **Settings**, "Start with the computer" may say that it points to a missing dlm. Press **Repair**.
2. Under **Browser**, press **Set up**, then Reload on the extension.

If you wrote the service file yourself in an unusual way, for example with `/usr/bin/env`, the window doesn't change it. It tells you which file to edit.

#### After an update

Close the window and open it again. If the daemon is still the old one, the bar at the top says so: press **Restart**. Running downloads are saved and continue.

### Full-screen view

```bash
dlm tui [--limit RATE] [--parallel N]
```

`dlm tui` shows the queue with live progress, speed and ETA, and lets you run it from the keyboard. `--limit` and `--parallel` work as in `dlm start`.

| Key | What it does |
|---|---|
| `s` | Start the queue, or pause it while it runs. With the daemon: pause everything, or resume it. |
| `p` | Pause or resume the selected item, or try a failed one again |
| `a` | Add a URL (type it, Enter to add, Esc to cancel). It goes to your download folder. |
| `d` | Remove the selected item from the queue. Its files stay on disk; use `dlm remove --delete-file` to delete them. |
| `c` | Forget completed items |
| `↑` `↓` or `k` `j` | Select an item |
| `q` or Ctrl+C | Quit. If this view is running the downloads, they are paused and saved first. The daemon's continue. |

If the daemon is running, the TUI shows its downloads. Otherwise the TUI runs the queue itself when you press `s`. Items you `dlm add` from another terminal show up within a moment.

### Resuming

Press Ctrl+C during `dlm start` and run it again later. Even after a reboot, it continues from where it stopped. Downloads you stopped with `dlm pause` wait for `dlm resume` instead.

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
# user_agent = "dlm/<version>" # name sent to servers; default follows the installed version
speed_limit = "2M"             # total speed for all downloads (K, M, G; 1K = 1024); unset = no limit
parallel_downloads = 3         # queue items downloading at once, 1-8
```

Command-line options override the config file. An unknown key or a value out of range is an error that names the key.

## Files

| Path | What |
|---|---|
| `~/.config/dlm/config.toml` | Settings (optional) |
| `~/.local/share/dlm/state.json` | The queue and download progress |
| `<download folder>/<name>.<id>.part` | A download in progress |
| `~/.local/share/dlm/daemon.json` | The version and options of the running daemon |
| `~/.local/share/dlm/daemon.log` | What the daemon said, if the window started it |
| `~/.local/share/dlm/extension/` | The browser extension, written by `dlm browser install` |

`dlm` follows the XDG base directory variables (`XDG_CONFIG_HOME`, `XDG_DATA_HOME`).

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success |
| `1` | Error (the message says what happened) |
| `2` | Invalid command-line arguments |
| `130` | Stopped with Ctrl+C. Also when you close the `dlm start` view of the daemon, because the downloads aren't finished. |

## Safety

- HTTPS certificates are checked against your system's trusted certificates. This is never turned off.
- File names from URLs and servers are cleaned up, so a server can't write outside the download folder.
- `dlm` never runs downloaded files.
- Only the dlm extension can start `dlm` from the browser. Websites and other extensions can't.
- Cookies from the browser are stored only in `state.json`, which only your user can read, and are deleted when the download completes.
- **Your browser doesn't check files that dlm downloads.** Browsers scan some downloads for malware and warn about dangerous ones. Files taken by the extension skip that, so open only files you trust.
- Before writing, `dlm` checks the disk has room for the rest of the file, and stops with a clear message if it doesn't.

## Development

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The tests use a local fake server and need no internet. CI runs these checks and `cargo audit` on every push.

The window is in `crates/dlm-gui` and isn't built by default. It needs `libwebkit2gtk-4.1-dev`, and its page tests need Node 22 or newer and Chrome, Chromium or Brave:

```bash
cargo run -p dlm-gui
cargo test -p dlm-gui
node --test --test-concurrency=2 'crates/dlm-gui/tests/page/*.test.mjs'
scripts/build-deb.sh
```

## Releasing

1. Bump `version` in `[workspace.package]` in `Cargo.toml`, and the `dlm-core` version on the dependency line in `crates/dlm-cli/Cargo.toml`, to the same new version.
2. Merge that change into `main`.
3. Tag it and push the tag:

   ```bash
   git tag vX.Y.Z && git push origin vX.Y.Z
   ```

The `release.yml` workflow then checks that the tag matches the version, runs the same checks as CI, publishes `dlm-core` and then `dlm-cli` to crates.io, builds the Linux binary and the `.deb`, and creates the GitHub Release.

## License

MIT
