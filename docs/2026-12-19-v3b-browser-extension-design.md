# v3b: Brave extension, design

Status: **approved by Muhammed, 2026-12-19**, with [four changes](2026-12-22-v3b-browser-extension.md#changes-from-the-design) approved 2026-12-22. Builds on the [background engine](2026-12-19-v3a-background-engine-design.md) (v0.4.0).

Marks: **[M]** Muhammed decided this. **[C]** Claude's call; change it freely.

## Why

Clicking a download in Brave should download it with dlm, as IDM does on Windows: no copying links, no terminal. **[M]** dlm becomes the default downloader, with its speed, resuming and background downloads.

**Goals**

- One click in Brave starts the download in dlm, with no questions asked. **[M]**
- Files behind a login work, using the browser's cookies.
- A panel in the browser shows progress and lets you pause, resume and remove.
- A click never ends with nothing: if dlm can't take a download, Brave does it.

**Not in this phase:** a separate desktop window (decide after using this), a dialog before each download, video grabbing from pages, Firefox, the Chrome Web Store.

**It has failed if** a download is lost, the wrong content is saved as the file, another website or extension can control dlm, or cookies leak.

## Approaches

| | How | Trade-off |
|---|---|---|
| **A. The browser starts dlm (picked) [M]** | Brave launches `dlm` and exchanges messages with it directly ("native messaging") | Only our extension can use it, nothing listens on the network; needs a one-time setup command |
| B. Web server in the daemon | The extension calls `127.0.0.1` | Any website or program could try to reach it, so it needs a secret key; more code |
| C. `dlm://` links | A click opens dlm | dlm can't answer back, so a failure loses the download |

## What the user sees

**Setup, once:**

1. `dlm browser install` connects dlm to the Chromium-based browsers it finds and writes the extension to `~/.local/share/dlm/extension`.
2. In `brave://extensions`, turn on Developer mode, choose "Load unpacked", and pick that folder. The command prints these steps.

After a dlm update, run step 1 again and press Reload on the extension.

**The panel**, behind the extension's button:

```text
┌─ dlm ──────────────────── [on] ─┐
│ ubuntu.iso                   ⏸ ✕│
│ ████████░░░░  62%  18 MiB/s  2m │
│ opencode.deb                 📂 │
│ done · 153.7 MiB                │
│ report.pdf                   ↻ ✕│
│ failed: access denied           │
├─────────────────────────────────┤
│ Pause all            Clear done │
└─────────────────────────────────┘
```

- The switch turns catching downloads on or off. It's on at first. **[C]**
- 📂 opens the folder. dlm never opens the file itself, because of the rule "never run downloaded files". **[C]**
- The button shows how many downloads are active.
- A notification appears when a download finishes or fails, not when it starts. **[C]**
- It lists the whole queue, including what you added in the terminal.

## How a click is handled

1. Brave asks extensions for the file name before finishing a download, and waits for the answer. The extension uses that pause (`downloads.onDeterminingFilename`).
2. The extension sends dlm the address, file name, size, type, referring page, browser name (user agent), and the cookies for that address.
3. dlm checks that the daemon, `dlm start` or `dlm tui` is downloading the queue, then asks the server about the file.
4. **Same file?** If both sizes are known, they must be equal. Otherwise, a web page (`text/html`) is refused unless Brave also got one. This catches login pages and downloads that came from a form.
5. dlm adds the item and waits up to 10 seconds for its first bytes. If every slot is busy, being queued is enough.
6. **Success:** the extension cancels Brave's copy and removes it from Brave's list.
   **Anything else:** dlm removes its item, and Brave continues its own download. The panel says why.

Two addresses are tried: first the one you clicked, then the one it redirected to. The first survives a later resume better, because redirect targets often expire. **[C]**

**Left to Brave without asking dlm:** anything that isn't http or https (files a page builds itself), private windows, downloads started by other extensions, and files Brave marks as dangerous.

## The parts

### `dlm` as the browser's helper

Brave starts the program with `chrome-extension://<ID>/` as its first argument. `main` recognises that before reading normal commands and starts the helper. **[C]** No separate program is needed.

Messages are JSON with a 4-byte length in front, at most 1 MB to the browser. The helper writes nothing else to its output, because any stray text breaks the connection. It refuses input over 1 MB.

| From the extension | Answer |
|---|---|
| `download` (the fields from step 2) | `taken` with the ID, or `refused` with a reason |
| `watch` | The list now, then again whenever it changes, until the connection closes |
| `pause`, `resume`, `remove` with an ID, `pause_all`, `resume_all`, `clear` | `ok` or `error` with a message |
| `show_folder` with an ID | `ok` or `error` |

- These use the functions behind `dlm pause`, `dlm resume` and the rest, so the rules can't differ. `remove` pauses a running download first and waits for it to stop.
- The list sent to the browser holds ID, name, status, bytes, size, whether the user paused it, and the error. It never holds addresses, headers or cookies, and error texts are sent without addresses.
- Each connection is its own short-lived process; `state.json` and its lock already handle several at once.

### `dlm browser install` and `dlm browser remove`

`install` writes the extension files (built into the program) and one small connection file per browser found: Brave (every channel, such as Brave Origin Nightly), Chrome and Chromium, in their `NativeMessagingHosts` folder under `~/.config`. The connection file names our extension's fixed ID as the only one allowed, and the full path of the running `dlm`. `remove` deletes exactly those files. Finding no browser is an error that says so.

### The extension

Plain JavaScript, no framework and no build step, in `crates/dlm-cli/extension/` so that it ships with the crate. **[C]** It stays thin: decisions live in Rust, where they are tested. It holds a connection open while downloads are active, for the badge and notifications.

Permissions: `downloads`, `cookies`, `nativeMessaging`, `notifications`, `storage`, and access to all sites. The last one is needed to read cookies for whichever site you download from. Brave will warn about this when you load it.

### Changes to the engine

- `RemoteInfo` also reports the content type.
- **Headers and cookies are deleted from the queue file when a download completes.** A failed or paused one keeps them, because it needs them to continue. This also applies to `--header` and `--cookie`.
- The default for `parallel_downloads` becomes 3, so a second click doesn't wait. **[C]** A value in the config file still wins.

## Safety

- Only our extension's ID can start the helper this way, and websites can't send it messages.
- Everything from the browser is checked as if typed by a stranger: the address must be http or https, the name goes through `sanitize_file_name`, and headers and cookies through the existing checks. Files go only to the configured folder; the extension can't choose one.
- Cookies travel from Brave to dlm directly, are stored only in `state.json` (readable by your user only), and are never logged.
- **A real loss:** Brave scans some finished downloads for malware, and files taken by dlm skip that. Brave's early warnings still apply, because files it marks as dangerous stay with Brave.

## Known limits

- A link that works only once may fail when dlm asks for it again, after Brave already did. Brave's own copy then continues.
- Sites that check more than cookies, referring page and user agent may refuse dlm. Brave does those downloads.
- Cookies that expire during a long pause can make a resume fail.

## Constraints

CLAUDE.md applies. No new crates: JSON support in `dlm-cli` uses `serde` and `serde_json`, which are already approved and used by `dlm-core`.

## Tests that matter most

1. Messages: split reads, an oversized length, broken JSON, and the connection closing mid-message.
2. `download`: taken, wrong size, login page instead of the file, 403, nothing downloading the queue, and no bytes within 10 seconds. Every refusal leaves the queue as it was.
3. Cookies and headers reach the server, are gone after completion, and never appear in the list or in errors.
4. `install` and `remove` in a temporary home folder, including several browsers and none.
5. The real program, started as Brave starts it, against the real daemon.
6. By hand in Brave: a normal file, a file behind a login, a form download, two at once, daemon stopped, private window, and Brave restarted during a download.

## Build order

1. **A quick throwaway test in your Brave**, before anything else: can an extension start a program from this folder, and does Brave wait while we hold the file name? If either answer is no, we come back to this design.
2. The engine changes: content type, deleting cookies, the new default.
3. The helper: messages, then `download`, then the list and controls.
4. `dlm browser install` and `remove`.
5. The extension: catching downloads, then the panel.
6. README, hand checks, release v0.5.0.

**Suggested "You write" part:** the "same file?" check in step 4. It's a small function with clear rules, and the most important decision in this phase.
