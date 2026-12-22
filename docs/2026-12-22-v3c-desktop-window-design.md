# v3c: Desktop window (`dlm-gui`), design

Status: **approved by Muhammed, 2026-12-22**, with five new crates (see Constraints). Part 1: [engine plan](2026-12-22-v3c-1-engine.md), done. Part 2: [window plan](2026-12-22-v3c-2-window.md). Builds on the [background engine](2026-12-19-v3a-background-engine-design.md) and the [browser extension](2026-12-19-v3b-browser-extension-design.md) (v0.5.0).

Marks: **[M]** Muhammed decided this. **[C]** Claude's call; change it freely.

The look is fixed by the clickable [mockup](v3c-mockup/window.html), which Muhammed approved on 2026-12-22. Where this text and the mockup differ, this text wins.

## Why

dlm should feel like a complete app: one place to see, sort and manage every download, with a modern look. The browser panel stays for quick looks. **[C: my reading, not contradicted]**

**Goals**

- Everything the queue can do, without a terminal: add with options, pause, resume, retry, remove, open the folder, change settings.
- The look of the mockup, in light and dark, with Muhammed's theme. **[M]**
- Closing the window never stops a download.
- Terminal, browser panel and window always show the same queue.

**Not in this phase:** an icon in the top bar, scheduling, "time saved", Connections and Log tabs, headers and cookies in the Add dialog, other languages, AppImage or Flatpak, changing the queue's order.

**It has failed if** a download stops or is lost because of the window, dlm needs the window to work, a file name from a website can run code in it, or the settings file gets damaged.

## Approaches

| | How | Trade-off |
|---|---|---|
| **A. Tauri (picked) [M]** | HTML and CSS on screen, Rust behind it | Closest to the wanted look with the least work, same style as the panel; the screen is JavaScript, and it needs the system's WebKitGTK |
| B. Slint | Slint's own design language, Rust behind it | One program; more handwork for this look |
| C. iced | Everything in Rust | Most Rust to learn; most work for this look, still 0.x |

No Tailwind, React or npm: the theme's values are used as ordinary CSS variables. **[C, announced and not contradicted]**

## What the user sees

### Main window

- **Sidebar:** All downloads, Downloading, Waiting, Paused, Completed, Failed, then categories, each with its count. Settings at the bottom.
- **Cards:** number downloading, current total speed, downloaded today.
- **List:** newest first. Name, website, status, progress, speed with time left, when added, and two buttons: the main action (pause, resume, try again, show in folder) and ✕.
- **Details:** clicking a row slides them in. Overview: ring, status, speed, downloaded, total size, time left, added, folder. Segments: one bar per part. For an unknown size: bytes only, no percent, no ring, no segments.
- **Pause all** becomes **Resume all** when every unfinished download is paused by the user. **Clear done** forgets completed downloads; files stay.
- Smallest size 900×600. Below 1120 wide, the Added column goes (it stays in the details) and the sidebar shrinks to its icons, with the names as tooltips. The buttons of a row are always visible. **[C]**
- Opening the app again brings the open window to the front instead of opening a second one. **[C]**

| Status shown | In dlm |
|---|---|
| Downloading | `Downloading`, not held ("Pausing…" when held, "Checking…" while the checksum is verified) |
| Waiting | `Queued`, or `Paused` but not held (interrupted; it continues by itself) |
| Paused | held |
| Completed, Failed | the same |

**Categories** come from the file name's ending, ignoring upper and lower case: **[C]**

| Category | Endings |
|---|---|
| Documents | pdf, doc, docx, odt, xls, xlsx, ods, csv, ppt, pptx, odp, txt, md, epub |
| Compressed | zip, tar, gz, tgz, xz, bz2, zst, 7z, rar, iso |
| Videos | mp4, mkv, webm, avi, mov |
| Music | mp3, flac, ogg, opus, wav, m4a |
| Images | jpg, jpeg, png, gif, webp, svg, avif |
| Programs | deb, rpm, appimage, run, exe, msi, apk, flatpakref |

Anything else is only under All downloads.

### Adding

- Paste a link and press Enter or Add: it's queued at once with the usual settings. A link that isn't http or https shows why, and stays in the field.
- The options button opens a dialog: link, file name, folder, parts (1–16), SHA-256. Mistakes are shown next to the field, and nothing is added.

### Removing

✕ means the same as in the browser panel: a running download is stopped first, a partial file is deleted, a finished file never is. If something was already downloaded, the window asks first: "Remove this and delete the 2.6 GiB already downloaded?" **[C]**

### Settings

Each change is saved at once and works without a restart. **[C, announced]**

| Setting | Config key |
|---|---|
| Folder (typed or chosen) | `download_dir`; new downloads only |
| Downloads at once, 1–8 | `parallel_downloads` |
| Parts per file, 1–16 | `segments`; downloads that start from zero afterwards |
| Limit the speed, in MiB/s | `speed_limit`; off removes the key. A value that isn't whole MiB, like `500K`, is shown as it is and kept until changed |
| Start with the computer | the `dlm` systemd user service |
| Browser | `dlm browser install` |
| Theme: System, Light, Dark | kept by the window itself, not in the config |

An invalid value is refused with the reason, and the old one stays.

**Browser:** lists the browsers found, with one "Set up" button for all of them, because `dlm browser install` always does all. It then shows the three steps for loading the extension, with the folder's path, because the browser allows only the user to do that part. dlm can't see whether that was done, so the mockup's word "Connected" would promise too much: **[C]**

| Shown | When |
|---|---|
| Set up | The connection file names the `dlm` this window uses |
| Set up again | The file names another or a missing `dlm` |
| Not set up | There is no file |

### When something is wrong

A bar at the top of the window, and the list stays visible: **[C]**

| Case | Bar |
|---|---|
| Nothing downloads the queue while downloads wait | "Downloads aren't running", the reason if starting failed, and "Start" |
| The running daemon is older than this window | "An older dlm is running: changed settings and today's total won't work." As the service: "Restart", or, if the service starts another `dlm`, its path and "Use the new dlm", which changes the `ExecStart` line and restarts. Not the service: "Restart" stops the daemon by the process ID in `daemon.json`; a daemon from before 0.6.0 has none, so the bar gives the command to stop it |
| `dlm start` or `dlm tui` runs the queue | "Downloads run in a terminal. They stop when it is closed, and changed settings apply after that." |
| The running daemon is newer than this window | "dlm was updated. Close this window and open it again." No button |
| `state.json` or the config can't be read | The error, with the file's path |

A failed action (such as removing a download that doesn't stop) shows a short message at the bottom.

## How it works

### Who downloads

**The window never downloads anything itself.** It only makes sure the daemon runs. When it opens, and whenever the user adds or resumes something and nobody holds `dlm.lock`:

1. If the service file exists, `systemctl --user start dlm`.
2. Otherwise start `dlm daemon` as a separate process in its own session, so it outlives the window. It ends when the user logs out.

If `dlm start` or `dlm tui` holds the lock, the window starts nothing.

Starting worked only if the daemon holds `dlm.lock` within 3 seconds; `systemctl` reports success even when the program quits right away. If step 1 didn't work, for example because the service file names a `dlm` that was removed, step 2 is tried. The reason shown is the last line the daemon wrote. **[C]**

**If the queue stops while the window is open**, because `dlm start` ended, the daemon crashed or the user stopped it, the window doesn't start it again by itself: stopping it may have been on purpose. It checks the lock once a second and shows the bar with "Start". Nothing is shown as Downloading then, whatever `state.json` still says. **[C]**

**Start with the computer** (really: when you log in) is on when the service is enabled. Turning it on writes `~/.config/systemd/user/dlm.service`, as in the README, if there isn't one, then `daemon-reload` and `enable`. An existing file isn't changed without asking. If it names a `dlm` that doesn't exist, the setting shows "Points to a missing dlm" with "Repair", which changes only the program's name in its `ExecStart` line. A file written in another way than one plain `ExecStart=…/dlm …` is never changed; the window names it instead. **[C]** A daemon that is already running keeps running, and the service takes over at the next login. Turning it off is `disable` without stopping: downloads continue until logout.

**Which `dlm`:** the one in the same folder as `dlm-gui`, else the first in `PATH`. If there is none, the bar says so.

### Changes to the engine

- **Settings while running:** the daemon looks once a second whether the config file changed, and applies `parallel_downloads` and `speed_limit` at once, and the rest to downloads that start afterwards. Fewer slots than running downloads: nothing is stopped, but no new one starts until there is room. `--limit` and `--parallel` keep winning. If the new file is invalid, it keeps the old settings and logs that, without the values. `dlm start` and `dlm tui` read the config once, as today.
- **`RateLimiter`** can change its rate, including from and to "no limit", for downloads that are already running.
- **Downloaded today:** `AppState` gains `recent: Vec<Finished { at, bytes }>` with `#[serde(default)]`, added to when an item becomes `Completed`, in the same save, and cut to the last two days. The window adds up those since local midnight. So "today" is the size of the files *finished* today, clearing the list doesn't change it, and `dlm get` doesn't count. `STATE_VERSION` stays 1.
- **Shared actions:** the logic behind `dlm pause`, `resume`, `remove`, `clear` and the helper's "stop, then remove" and "show folder" moves from `dlm-cli` into a new `dlm-core/src/control.rs`, returning values instead of text. The CLI and the browser helper use it too, so the rules can't differ.
- **Writing the config:** changes only the affected key and keeps the user's comments and order. Written to a temporary file, then renamed.
- **What the daemon is running with:** at its start it writes `daemon.json` next to `dlm.lock`: version, and the values of `--limit` and `--parallel` if given. The window trusts it only while the daemon holds the lock; no file means an older daemon. `dlm.lock` stays as it is, because older versions compare its exact text. For a setting fixed by an option, Settings shows the field locked, with "Set when the daemon was started". **[C]**
- **`dlm browser status --json`:** the browsers found, and for each the `dlm` it is set up with, if any, so the window doesn't need its own copy of those rules.

### The window's own part

- **Rust side:** a background loop reads `state.json` every 500 ms and sends the list to the page when it changed. Each action is a small Tauri command that checks its input and calls `control.rs`.
- **What the page gets per item:** ID, name, website (host only), status, held, verifying, bytes, size, parts, folder, added, category, error. Never the full address, headers or cookies.
- **Page:** plain HTML, CSS and JavaScript modules in `crates/dlm-gui/ui`, no build step. Rows are updated in place, and speed is averaged over 5 seconds, as in the panel. The newest 500 matching downloads are shown, with "Show more"; counts cover all.
- **Inter** ships with the app (OFL licence), so the look is the same everywhere.

### Title bar

The mockup draws its own minimise, maximise and close buttons. On GNOME with Wayland it's unclear whether moving, resizing, double-click to maximise and snapping to the screen's edge then all work. **This is tried first, with a throwaway window. If any of them doesn't work, the window gets the normal system title bar instead.** **[C]**

Result, 2026-12-22: Muhammed tried all of it on GNOME 50 with Wayland, and it works. **Our own title bar stays. [M]**

## Safety

- The page loads nothing from the internet: content policy `default-src 'self'`, no remote pages, links don't open inside the window.
- File names and errors go in with `textContent` only.
- The page may call only our own commands, the folder chooser and the window buttons; no general file or shell access.
- "Show in folder" opens a folder with `xdg-open`, never a file. Programs are started directly, never through a shell.
- Names, addresses and checksums go through the same checks as `dlm add`.

## Constraints

CLAUDE.md applies, including the teaching rules.

- **New crates, to be approved with this design:** `tauri` **[M]**, `tauri-build`, `tauri-plugin-dialog` (the folder chooser), and `tauri-plugin-single-instance` (one window only). `toml_edit` was approved too, but isn't needed: the `toml` crate can locate a value in the file.
- **Tools for development only:** Ubuntu's `libwebkit2gtk-4.1-dev` and the Tauri command-line tool, which builds the `.deb`.
- `dlm` must still build as one static program without WebKitGTK. The new crate is a workspace member but not a default one, so `cargo build` and `cargo test` without `--workspace` work without those libraries.
- Works on Ubuntu 24.04 and newer.

## Shipping (v0.6.0)

- A `.deb` with `dlm-gui`, `dlm`, a menu entry and an icon, attached to the GitHub Release next to today's static `dlm`. The release waits for it, as it does for the other builds.
- `dlm-gui` isn't published on crates.io (`publish = false`), because it needs system libraries that `cargo install` can't bring.
- CI installs WebKitGTK and checks the new crate as well.
- README: installing the `.deb`; that a `dlm` from `cargo install` should be removed or updated along with it, and its service file points to the old place; and restarting the daemon after an update.

## Tests that matter most

1. **Engine:** a speed limit switched on, changed and off during a download; more and fewer slots while running; an invalid config keeps the old settings; command-line options keep winning.
2. **`recent`:** added once per file, survives `clear`, old entries go, old state files load.
3. **Config writing:** comments and order kept, removing `speed_limit`, an invalid value changes nothing.
4. **`control.rs`:** today's tests for pause, resume and remove move along and still pass.
5. **Categories and the list for the page:** every ending, no address or secret in it.
6. **Starting the daemon:** with a fake `systemctl` and `dlm` first in `PATH`: service there, no service, a service with a missing `dlm`, lock already held, nothing found, a daemon that quits at once, an older daemon. It keeps running when its starter ends.
7. **The page** in a real browser with a made-up backend: every status and button, a file named `<img src=x onerror=alert(1)>.txt`, both themes, keyboard only, contrast at least 4.5, and 900×600 with every button reachable.
8. **By hand:** the real window next to the terminal and the browser panel, closing it during a download, logging out and in, installing the `.deb` on a system without dlm.

## Build order

1. Throwaway: a Tauri window on this computer with our own title bar.
2. Engine: `control.rs`, `recent`, settings while running, writing the config, `browser status`.
3. The window with the list, live, read-only.
4. Actions: pause, resume, remove, add, starting the daemon.
5. Details, filters, categories.
6. Settings.
7. The `.deb`, CI, README, release v0.6.0.

Steps 2 and 3–7 could be two plans; the engine changes are useful and testable without the window.

**Suggested "You write" part:** `category(name)`, which turns a file name into a category, with its tests.

## Learned while building the engine

- An older `dlm` that saves the queue drops `recent`, so "Downloaded today" starts again. The README should say to update every `dlm` together.
- Each change of the speed limit gives one free second. The window saves the limit when editing ends, not on every key.
- `show_folder` doesn't wait for `xdg-open`. The window runs for hours, so it must collect the ended process.
- The version must be raised to 0.6.0 before the window compares it with the daemon's.

## Left to the builder

File layout inside `crates/dlm-gui`, names of commands and events, exact wording of errors, animation details, and how the page is tested with a made-up backend.
