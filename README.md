<div align="center">

<img src="crates/dlm-gui/icons/128x128.png" alt="" width="96">

# dlm

**A small, fast download manager for Linux, written in Rust.**<br>
For the terminal, with a window if you want one.

[![crates.io](https://img.shields.io/crates/v/dlm-cli?style=flat-square)](https://crates.io/crates/dlm-cli)
[![CI](https://img.shields.io/github/actions/workflow/status/muhammedbarghou/DLM/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/muhammedbarghou/DLM/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/crates/l/dlm-cli?style=flat-square)](LICENSE)

[Install](#install) • [Quick start](#quick-start) • [Commands](#commands) • [Background](#keep-downloading-in-the-background) • [Browser](#download-from-your-browser) • [Window](#the-window) • [Configuration](#configuration)

![The dlm window with a list of downloads](docs/window.png)

</div>

## Features

- **Resume:** continues interrupted downloads, even after a reboot.
- **Parallel parts:** fetches several parts of a large file at once.
- **Queue:** downloads several files at a time; pause or resume each one.
- **Speed limit and SHA-256 checks** built in.
- **Background downloads** with the optional `dlm daemon`.
- **Browser extension:** takes over the downloads you click in Brave, Chrome or Chromium.
- **Three views of the same queue:** plain commands, a full-screen terminal view and a desktop window.

## Install

### Window and command (`.deb`)

For Ubuntu 24.04 or newer, or Debian 13 or newer. Download `dlm_<version>_amd64.deb` from the [latest release](https://github.com/muhammedbarghou/DLM/releases/latest), then:

```bash
sudo apt install ./dlm_*_amd64.deb
```

If you installed `dlm` another way before, see [Coming from another installation](#coming-from-another-installation).

### Command only

With [Rust](https://rustup.rs), from crates.io:

```bash
cargo install dlm-cli
```

Without Rust, use the prebuilt binary for 64-bit Linux. It runs on any distribution:

```bash
curl -LO https://github.com/muhammedbarghou/DLM/releases/latest/download/dlm-x86_64-unknown-linux-musl.tar.gz
curl -LO https://github.com/muhammedbarghou/DLM/releases/latest/download/dlm-x86_64-unknown-linux-musl.tar.gz.sha256
sha256sum -c dlm-x86_64-unknown-linux-musl.tar.gz.sha256
tar xzf dlm-x86_64-unknown-linux-musl.tar.gz && install -Dm755 dlm ~/.local/bin/dlm
```

If `dlm` is not found afterwards, add `~/.local/bin` to your `PATH`.

For the latest code: `cargo install --git https://github.com/muhammedbarghou/DLM dlm-cli`.

## Quick start

Download one file now:

```bash
dlm get https://example.com/ubuntu.iso
```

Or use the queue, for downloads you may want to continue later:

```text
$ dlm add https://example.com/ubuntu.iso
Added #1  ubuntu.iso

$ dlm start
#1 ubuntu.iso  ████████░░░░░░░  52%  2.9/5.7 GiB  18.2 MiB/s  ETA 2m41s
^C
Paused. Progress saved. Run `dlm start` to resume.
```

> [!TIP]
> Put a URL in single quotes when it contains `&` or `?`, like `dlm get 'https://…?a=1&b=2'`. Otherwise the shell splits it at each `&`, and dlm only gets the first piece.

> [!NOTE]
> `dlm get` can't resume. If it fails or you press Ctrl+C, the partial file is removed.

## Commands

| Command | What it does |
|---|---|
| `dlm get <url> [options]` | Download a file now, without the queue. |
| `dlm add <url> [options]` | Add a URL to the queue. |
| `dlm list` | Show every download with its status, progress and size. |
| `dlm start` | Download the queue. Picks up interrupted and failed items where they stopped, and items you add while it runs. |
| `dlm pause [id]` | Stop a download until you resume it, even across restarts. Without an ID, all of them. |
| `dlm resume [id]` | Continue a paused download, or try a failed one again. Without an ID, all of them. |
| `dlm remove <id> [--delete-file]` | Take an item out of the queue. `--delete-file` also deletes its file or partial file. |
| `dlm clear` | Forget completed downloads. The files stay on disk. |
| `dlm tui` | Open the [full-screen view](#full-screen-view). |
| `dlm daemon` | [Keep downloading in the background](#keep-downloading-in-the-background). |
| `dlm browser install\|remove\|status` | [Connect dlm to your browser](#download-from-your-browser). |
| `dlm config path` | Print where the config file lives. |

Options for `get` and `add`:

| Option | Meaning |
|---|---|
| `--output DIR` | Folder to save in (default: `download_dir`, usually `~/Downloads`) |
| `--name NAME` | File name to save as |
| `--segments N` | Parallel parts, 1–16 (`1` = one stream) |
| `--header "Name: value"` | Extra request header, for example a token. Repeat for more. |
| `--cookie "name=value"` | Cookie to send. Repeat for more. |
| `--sha256 HEX` | Expected SHA-256. A finished file that doesn't match is deleted and the download fails; `dlm start` then downloads it again from the start. |

Options for `start`, `tui` and `daemon`:

| Option | Meaning |
|---|---|
| `--limit RATE` | Total speed of all items together, like `500K`, `2M` or `1G` (1K = 1024 bytes per second). Also works with `get`. |
| `--parallel N` | Items to download at once, 1–8 (default 3) |

> [!IMPORTANT]
> Headers and cookies are saved with the queue item in `state.json`, which only your user can read, and deleted from it when the download completes. If the server redirects to a different host, cookies are not sent on, but other `--header` values are.

### Running commands at the same time

Only one of `dlm start`, `dlm tui` and `dlm daemon` downloads the queue at a time. You can still `add`, `list`, `pause`, `resume`, `remove` and `clear` from another terminal; changes take effect within about a second. Pause an item before you remove it while it is downloading.

### When a download starts over

`dlm start` continues from where it stopped. It starts over, and says why, if the file on the server changed, the partial file was deleted, or the server can't resume.

## Full-screen view

`dlm tui` shows the queue with live progress, speed and ETA, and lets you run it from the keyboard.

| Key | What it does |
|---|---|
| `s` | Start the queue, or pause it while it runs. With the daemon: pause everything, or resume it. |
| `p` | Pause or resume the selected item, or try a failed one again |
| `a` | Add a URL (Enter to add, Esc to cancel). It goes to your download folder. |
| `d` | Remove the selected item from the queue. Its files stay on disk. |
| `c` | Forget completed items |
| `↑` `↓` or `k` `j` | Select an item |
| `q` or Ctrl+C | Quit. Downloads run by this view are paused and saved first; the daemon's continue. |

## Keep downloading in the background

`dlm daemon` downloads the queue and then waits for more. While it runs, `dlm add` is enough: the download starts right away if a slot is free.

> [!TIP]
> With the window, you don't need the steps below: turn on "Start with the computer" in its settings.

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

- **Watch:** `dlm start` shows its downloads live, and Ctrl+C closes only the view. `dlm tui` works too.
- **Log:** `journalctl --user -u dlm`. It names downloads by ID only, never by URL.
- **Logging out** stops it, unless you run `loginctl enable-linger` once.
- **To remove it:** `systemctl --user disable --now dlm`, then delete the `dlm.service` file.

<details>
<summary><b>Retries, restarts and changed settings</b></summary>

- **Network problems:** if the connection is down or the server is busy, it tries again every minute. Other errors, like a wrong address, wait for `dlm resume`.
- **Restarts:** when it starts, it continues interrupted downloads and tries failed ones again. Downloads you paused stay paused.
- **Settings:** a change in the config file works within about a second. Running downloads take over only the speed limit; the rest is for downloads that start afterwards. A changed `download_dir` is only for downloads you add afterwards. If the file has a mistake, the previous settings stay. `--limit` and `--parallel` win over the file.

</details>

## Download from your browser

With the dlm extension, a click on a download in Brave, Chrome or Chromium goes to dlm. Files behind a login work too.

1. Set up [`dlm daemon`](#keep-downloading-in-the-background), so something is always there to download.
2. Connect dlm to your browsers:

   ```bash
   dlm browser install
   ```

3. Open `brave://extensions` (or `chrome://extensions`), turn on "Developer mode", choose "Load unpacked", and pick the folder the command printed. The browser says that the extension can read data on all sites: it needs that for the cookies of the site you download from.

The extension's button opens a panel with the whole queue. There you can pause, resume and remove downloads, open their folder, or turn catching downloads off. You get a notification when a download finishes or fails. Files go to `download_dir` from the [configuration](#configuration).

> [!WARNING]
> Browsers scan some downloads for malware and warn about dangerous ones. Files taken by the extension skip that, so open only files you trust.

**After updating dlm:** restart the daemon with `systemctl --user restart dlm`, run `dlm browser install` again, and press Reload on the extension.

**To remove it:** run `dlm browser remove`, then remove the extension in the browser.

<details>
<summary><b>What stays in your browser, and known limits</b></summary>

Your browser keeps a download when dlm can't take it, and the panel says why. For example, dlm isn't running, or the site gives dlm a different file, as with some forms. It also keeps private windows, files a page makes itself, and downloads started by other extensions.

- **Links that work only once** may fail in dlm, because your browser has already used them. Usually the browser's own download then continues. If dlm was busy and had to queue the file, it fails later and you get a notification; click the link again.
- **After a long pause,** a file behind a login may fail to continue, because its cookies expired. Remove it and click the link again.
- **Forms:** if the site doesn't say how big the file is, dlm can't always tell that it got something else, such as the same report without your filters. Turn catching off for those.
- **"Save link as":** the file still goes to `download_dir`. Your browser asks the extension before it asks you for a folder.
- **Browsers installed as Snap or Flatpak** aren't found.
- **`dlm browser status`** shows which browsers are set up. It can't tell whether you loaded the extension.

</details>

## The window

Open **dlm** from your applications, or run `dlm-gui`. It shows the same queue as the terminal and the browser panel.

- **Add** a link at the top. The button next to it lets you choose the name, folder, parts and checksum first.
- **Click a download** for its details and the progress of each part.
- **Filter** by status or kind of file in the sidebar.
- **Settings** has the download folder, downloads at once, parts per file, speed limit, start with the computer, your browser, and light or dark. Changes work right away.

The window starts `dlm daemon` if nothing downloads the queue yet. Closing the window stops nothing. If downloads don't run, a bar at the top says why.

**After an update,** close the window and open it again. If the daemon is still the old one, the bar at the top says so: press **Restart**. Running downloads are saved and continue.

### Coming from another installation

The package puts `dlm` into `/usr/bin`. Remove the old one, so you don't have two versions: run `cargo uninstall dlm-cli`, or delete `~/.local/bin/dlm` if you downloaded the binary. Then open the window:

1. In **Settings**, "Start with the computer" may say that it points to a missing dlm. Press **Repair**.
2. Under **Browser**, press **Set up**, then Reload on the extension.

If you wrote the service file yourself in an unusual way, for example with `/usr/bin/env`, the window doesn't change it. It tells you which file to edit.

> [!NOTE]
> Update every `dlm` on your computer together. An older one that uses the same queue resets the window's "Downloaded today" count.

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

<details>
<summary><b>Where dlm keeps its files</b></summary>

| Path | What |
|---|---|
| `~/.config/dlm/config.toml` | Settings (optional) |
| `~/.local/share/dlm/state.json` | The queue and download progress |
| `<download folder>/<name>.<id>.part` | A download in progress |
| `~/.local/share/dlm/daemon.json` | The version and options of the running daemon |
| `~/.local/share/dlm/daemon.log` | What the daemon said, if the window started it |
| `~/.local/share/dlm/extension/` | The browser extension, written by `dlm browser install` |

`dlm` follows the XDG base directory variables (`XDG_CONFIG_HOME`, `XDG_DATA_HOME`).

</details>

<details>
<summary><b>Exit codes</b></summary>

| Code | Meaning |
|---|---|
| `0` | Success |
| `1` | Error (the message says what happened) |
| `2` | Invalid command-line arguments |
| `130` | Stopped with Ctrl+C. Also when you close the `dlm start` view of the daemon, because the downloads aren't finished. |

</details>

## Safety

- HTTPS certificates are checked against your system's trusted certificates. This is never turned off.
- File names from URLs and servers are cleaned up, so a server can't write outside the download folder.
- `dlm` never runs downloaded files.
- Only the dlm extension can start `dlm` from the browser. Websites and other extensions can't.
- Before writing, `dlm` checks that the disk has room for the rest of the file, and stops with a clear message if it doesn't.

## Development

| Crate | What |
|---|---|
| [`dlm-core`](crates/dlm-core) | The library with all download logic. It never prints; it reports progress through a channel. |
| [`dlm-cli`](crates/dlm-cli) | The `dlm` command, the terminal view and the browser extension |
| [`dlm-gui`](crates/dlm-gui) | The desktop window, made with Tauri |

```bash
cargo build --release   # the program is then at target/release/dlm
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The tests use a local fake server and need no internet. CI runs these checks and `cargo audit` on every push.

The window isn't built by default. It needs `libwebkit2gtk-4.1-dev`, and its page tests need Node 22 or newer and Chrome, Chromium or Brave:

```bash
cargo run -p dlm-gui
cargo test -p dlm-gui
node --test --test-concurrency=2 'crates/dlm-gui/tests/page/*.test.mjs'
scripts/build-deb.sh
```

<details>
<summary><b>Releasing a new version</b></summary>

1. Bump `version` in `[workspace.package]` in `Cargo.toml`, and the `dlm-core` version on the dependency line in `crates/dlm-cli/Cargo.toml`, to the same new version.
2. Merge that change into `main`.
3. Tag it and push the tag:

   ```bash
   git tag vX.Y.Z && git push origin vX.Y.Z
   ```

The `release.yml` workflow then checks that the tag matches the version, runs the same checks as CI, publishes `dlm-core` and then `dlm-cli` to crates.io, builds the Linux binary and the `.deb`, and creates the GitHub Release.

</details>
