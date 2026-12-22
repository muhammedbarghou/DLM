//! `dlm browser install` and `dlm browser remove`: tell the browsers how to
//! start dlm, and write the extension to a folder they can load it from.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, ensure};
use dlm_core::config::config_path;
use serde::Serialize;
use serde_json::{Value, json};

use super::EXTENSION_ID;
use crate::commands::state_file;

/// The name the extension uses to ask the browser for dlm.
const HOST_NAME: &str = "io.github.muhammedbarghou.dlm";

/// Where a browser looks for programs that extensions may start.
const HOSTS_DIR: &str = "NativeMessagingHosts";

/// The extension, built into the program.
const EXTENSION_FILES: &[(&str, &[u8])] = &[
    (
        "manifest.json",
        include_bytes!("../../extension/manifest.json"),
    ),
    ("icon.png", include_bytes!("../../extension/icon.png")),
    (
        "background.js",
        include_bytes!("../../extension/background.js"),
    ),
    ("common.js", include_bytes!("../../extension/common.js")),
    ("popup.html", include_bytes!("../../extension/popup.html")),
    ("popup.css", include_bytes!("../../extension/popup.css")),
    ("popup.js", include_bytes!("../../extension/popup.js")),
];

pub fn run_install() -> Result<ExitCode> {
    let (config_dir, data_dir) = folders()?;
    let exe = std::env::current_exe().context("could not find where dlm is installed")?;
    let browsers = install(&config_dir, &data_dir, &exe)?;
    println!("Connected dlm to: {}", browsers.join(", "));
    println!(
        "
Now add the extension, once per browser:
  1. Open brave://extensions (or chrome://extensions)
  2. Turn on \"Developer mode\"
  3. Choose \"Load unpacked\" and pick {}
After updating dlm, restart its daemon (systemctl --user restart dlm), run this
command again and press Reload on the extension.",
        extension_dir(&data_dir).display()
    );
    Ok(ExitCode::SUCCESS)
}

pub fn run_remove() -> Result<ExitCode> {
    let (config_dir, data_dir) = folders()?;
    remove(&config_dir, &data_dir)?;
    println!("Disconnected dlm from your browsers.");
    println!("Remove the extension itself in brave://extensions (or chrome://extensions).");
    Ok(ExitCode::SUCCESS)
}

/// Which browsers are set up.
#[derive(Debug, Serialize)]
struct Status {
    /// The folder to load the extension from.
    extension: PathBuf,
    browsers: Vec<BrowserStatus>,
}

#[derive(Debug, Serialize)]
struct BrowserStatus {
    name: String,
    /// The `dlm` it starts; `None` if it isn't set up.
    dlm: Option<String>,
}

pub fn run_status(json: bool) -> Result<ExitCode> {
    let (config_dir, data_dir) = folders()?;
    let status = status(&config_dir, &data_dir);
    if json {
        println!("{}", serde_json::to_string(&status)?);
    } else {
        print!("{}", format_status(&status));
    }
    Ok(ExitCode::SUCCESS)
}

fn format_status(status: &Status) -> String {
    if status.browsers.is_empty() {
        return "No Brave, Chrome or Chromium found\n".into();
    }
    let line = |b: &BrowserStatus| match &b.dlm {
        Some(dlm) => format!("{}  set up ({dlm})\n", b.name),
        None => format!("{}  not set up\n", b.name),
    };
    status.browsers.iter().map(line).collect()
}

fn status(config_dir: &Path, data_dir: &Path) -> Status {
    Status {
        extension: extension_dir(data_dir),
        browsers: browsers(config_dir)
            .iter()
            .map(|folder| BrowserStatus {
                name: name(folder),
                dlm: connected_dlm(folder),
            })
            .collect(),
    }
}

/// The program named in a browser's connection file, if there is one.
fn connected_dlm(browser: &Path) -> Option<String> {
    let path = browser.join(HOSTS_DIR).join(connection_file_name());
    let connection: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    Some(connection["path"].as_str()?.to_string())
}

/// A browser's name: that of its settings folder.
fn name(browser: &Path) -> String {
    let name = browser.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// The folder with every program's settings, usually `~/.config`, and dlm's
/// own data folder, usually `~/.local/share/dlm`.
fn folders() -> Result<(PathBuf, PathBuf)> {
    let config = config_path().context("could not find your home folder")?;
    let state = state_file()?;
    // `<config>/dlm/config.toml` and `<data>/dlm/state.json`.
    let config_dir = config.ancestors().nth(2);
    let folders = config_dir.zip(state.parent());
    let (config_dir, data_dir) = folders.context("could not find your home folder")?;
    Ok((config_dir.to_path_buf(), data_dir.to_path_buf()))
}

/// Connects every browser found in `config_dir` to the program `exe`, and
/// writes the extension into `data_dir`. Returns the browsers' names.
fn install(config_dir: &Path, data_dir: &Path, exe: &Path) -> Result<Vec<String>> {
    let browsers = browsers(config_dir);
    ensure!(
        !browsers.is_empty(),
        "found no Brave, Chrome or Chromium in {}; start your browser once, then try again",
        config_dir.display()
    );
    let folder = extension_dir(data_dir);
    write(&folder, EXTENSION_FILES)?;

    let exe = exe.to_str().context("dlm's own path isn't valid text")?;
    let connection = json!({
        "name": HOST_NAME,
        "description": "dlm, a download manager",
        "path": exe,
        "type": "stdio",
        // No other extension, and no website, may start dlm.
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    });
    let connection = serde_json::to_vec_pretty(&connection)?;
    for browser in &browsers {
        write(
            &browser.join(HOSTS_DIR),
            &[(&connection_file_name(), &connection)],
        )?;
    }
    Ok(browsers.iter().map(|b| name(b)).collect())
}

/// Deletes exactly what `install` writes. Missing files are fine.
fn remove(config_dir: &Path, data_dir: &Path) -> Result<()> {
    for browser in browsers(config_dir) {
        delete(&browser.join(HOSTS_DIR).join(connection_file_name()))?;
    }
    let folder = extension_dir(data_dir);
    for (name, _) in EXTENSION_FILES {
        delete(&folder.join(name))?;
    }
    // Fails, as it should, if something of the user's is still in there.
    let _ = std::fs::remove_dir(&folder);
    Ok(())
}

fn connection_file_name() -> String {
    format!("{HOST_NAME}.json")
}

fn extension_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("extension")
}

/// The settings folders of the browsers in `config_dir`, sorted.
fn browsers(config_dir: &Path) -> Vec<PathBuf> {
    // Each Brave channel has its own folder, such as `Brave-Browser-Beta`.
    let brave = std::fs::read_dir(config_dir.join("BraveSoftware"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("Brave-"))
        .map(|entry| entry.path());
    let others = [
        "chromium",
        "google-chrome",
        "google-chrome-beta",
        "google-chrome-unstable",
    ];
    let mut found: Vec<PathBuf> = brave
        .chain(others.map(|name| config_dir.join(name)))
        .filter(|folder| folder.is_dir())
        .collect();
    found.sort();
    found
}

/// Writes `files`, given as name and contents, into `folder`.
fn write(folder: &Path, files: &[(&str, &[u8])]) -> Result<()> {
    std::fs::create_dir_all(folder)
        .with_context(|| format!("could not create {}", folder.display()))?;
    for (name, contents) in files {
        let path = folder.join(name);
        std::fs::write(&path, contents)
            .with_context(|| format!("could not write {}", path.display()))?;
    }
    Ok(())
}

/// Deletes the file at `path`, if it exists.
fn delete(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("could not delete {}", path.display()))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A `~/.config` and a `~/.local/share/dlm`, with `browsers` installed.
    fn home(name: &str, browsers: &[&str]) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("dlm-install-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let config = dir.join("config");
        fs::create_dir_all(&config).unwrap();
        for browser in browsers {
            fs::create_dir_all(config.join(browser)).unwrap();
        }
        (config, dir.join("share/dlm"))
    }

    fn connection_file(config: &Path, browser: &str) -> PathBuf {
        config
            .join(browser)
            .join("NativeMessagingHosts/io.github.muhammedbarghou.dlm.json")
    }

    fn connection(config: &Path, browser: &str) -> Value {
        let text = fs::read(connection_file(config, browser)).unwrap();
        serde_json::from_slice(&text).unwrap()
    }

    #[test]
    fn installs_for_every_browser_found() {
        let browsers = [
            "BraveSoftware/Brave-Browser",
            "BraveSoftware/Brave-Origin-Nightly",
            "chromium",
        ];
        let (config, data) = home("all", &browsers);
        let found = install(&config, &data, Path::new("/opt/dlm")).unwrap();
        assert_eq!(found, ["Brave-Browser", "Brave-Origin-Nightly", "chromium"]);
        for browser in browsers {
            let file = connection(&config, browser);
            assert_eq!(file["name"], HOST_NAME, "{browser}");
            assert_eq!(file["path"], "/opt/dlm", "{browser}");
            assert_eq!(file["type"], "stdio", "{browser}");
            assert_eq!(
                file["allowed_origins"],
                json!([format!("chrome-extension://{EXTENSION_ID}/")]),
                "{browser}"
            );
        }
        assert!(!config.join("google-chrome").exists());
        for (name, contents) in EXTENSION_FILES {
            let written = fs::read(data.join("extension").join(name)).unwrap();
            assert!(written == *contents, "{name}");
        }
    }

    #[test]
    fn install_twice_updates_the_path() {
        let (config, data) = home("twice", &["google-chrome"]);
        for exe in ["/old/dlm", "/new/dlm"] {
            install(&config, &data, Path::new(exe)).unwrap();
        }
        assert_eq!(connection(&config, "google-chrome")["path"], "/new/dlm");
    }

    #[test]
    fn no_browser_is_an_error() {
        let (config, data) = home("none", &["some-editor"]);
        let error = install(&config, &data, Path::new("/opt/dlm"))
            .unwrap_err()
            .to_string();
        for name in ["Brave", "Chrome", "Chromium"] {
            assert!(error.contains(name), "{error}");
        }
        assert!(!data.exists());
    }

    #[test]
    fn remove_deletes_only_our_files() {
        let (config, data) = home("remove", &["chromium"]);
        install(&config, &data, Path::new("/opt/dlm")).unwrap();
        let ours = connection_file(&config, "chromium");
        let other = ours.with_file_name("other.program.json");
        let unknown = data.join("extension/notes.txt");
        fs::write(&other, "{}").unwrap();
        fs::write(&unknown, "mine").unwrap();

        remove(&config, &data).unwrap();
        assert!(!ours.exists());
        assert!(!data.join("extension/manifest.json").exists());
        assert!(other.exists() && unknown.exists());

        fs::remove_file(&unknown).unwrap();
        remove(&config, &data).unwrap();
        assert!(!data.join("extension").exists(), "empty now");
        remove(&config, &data).unwrap();
    }

    #[test]
    fn status_lists_each_browser() {
        let (config, data) = home("status", &["chromium", "BraveSoftware/Brave-Browser"]);
        install(&config, &data, Path::new("/opt/dlm")).unwrap();
        // Installed afterwards, and one whose file is damaged.
        fs::create_dir_all(config.join("google-chrome")).unwrap();
        fs::write(connection_file(&config, "chromium"), "{ not").unwrap();

        let status = status(&config, &data);
        let folder = data.join("extension");
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            json!({"extension": folder, "browsers": [
                {"name": "Brave-Browser", "dlm": "/opt/dlm"},
                {"name": "chromium", "dlm": null},
                {"name": "google-chrome", "dlm": null},
            ]})
        );
        assert_eq!(
            format_status(&status),
            "Brave-Browser  set up (/opt/dlm)\nchromium  not set up\ngoogle-chrome  not set up\n"
        );
    }

    #[test]
    fn status_without_a_browser() {
        let (config, data) = home("status-none", &[]);
        let text = format_status(&status(&config, &data));
        assert_eq!(text, "No Brave, Chrome or Chromium found\n");
    }

    #[test]
    fn every_extension_file_is_shipped() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("extension");
        for entry in fs::read_dir(folder).unwrap() {
            let name = entry.unwrap().file_name();
            let shipped = EXTENSION_FILES.iter().any(|(n, _)| name == *n);
            assert!(shipped, "{name:?} is missing in EXTENSION_FILES");
        }
    }

    #[test]
    fn manifest_names_only_files_we_ship() {
        let manifest: Value = serde_json::from_slice(EXTENSION_FILES[0].1).unwrap();
        let shipped = |name: &Value| EXTENSION_FILES.iter().any(|(n, _)| name == n);
        assert!(shipped(&manifest["icons"]["128"]));
        assert!(shipped(&manifest["background"]["service_worker"]));
        assert!(shipped(&manifest["action"]["default_popup"]));
    }
}
