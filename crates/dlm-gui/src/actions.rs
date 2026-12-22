//! Adding a download, with every field checked.

use std::path::{Path, PathBuf};

use dlm_core::checksum::parse_sha256;
use dlm_core::config::Config;
use dlm_core::probe::{sanitize_file_name, validate_url};
use dlm_core::state::{AppState, ItemOptions};
use serde::{Deserialize, Serialize};

/// What the user typed. An empty text means "not given".
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct NewDownload {
    pub link: String,
    pub name: String,
    pub folder: String,
    pub parts: Option<u8>,
    pub sha256: String,
}

/// What is wrong with one field of [`NewDownload`].
#[derive(Debug, PartialEq, Serialize)]
pub struct FieldError {
    pub field: &'static str,
    pub text: String,
}

/// Puts `new` in the queue and returns its ID. On mistakes, nothing is added
/// and every wrong field is named.
pub fn add(state_file: &Path, config: &Config, new: &NewDownload) -> Result<u32, Vec<FieldError>> {
    let mut errors = Vec::new();
    let mut wrong = |field, text: &str| {
        errors.push(FieldError {
            field,
            text: text.into(),
        });
    };

    let link = new.link.trim();
    if validate_url(link).is_err() {
        wrong("link", "Paste a link that starts with http:// or https://");
    }
    let file_name = given(&new.name).and_then(|name| {
        let safe = sanitize_file_name(name);
        if safe.is_none() {
            wrong("name", "This can't be a file name");
        }
        safe
    });
    let folder = match given(&new.folder) {
        Some(folder) => full_path(folder),
        // The config may have a relative one, as for `dlm add`.
        None => std::path::absolute(&config.download_dir).ok(),
    };
    if folder.is_none() {
        wrong("folder", "Use a full path, starting with / or ~/");
    }
    if new.parts.is_some_and(|parts| !(1..=16).contains(&parts)) {
        wrong("parts", "1 to 16");
    }
    let sha256 = given(&new.sha256).and_then(|sha256| {
        let checked = parse_sha256(sha256).ok();
        if checked.is_none() {
            wrong("sha256", "A SHA-256 is exactly 64 digits (0-9, a-f)");
        }
        checked
    });

    let Some(folder) = folder.filter(|_| errors.is_empty()) else {
        return Err(errors);
    };
    let options = ItemOptions {
        file_name,
        segment_count: new.parts,
        sha256,
        ..ItemOptions::default()
    };
    AppState::modify(state_file, |state| state.add_item(link, folder, options)).map_err(|e| {
        vec![FieldError {
            field: "link",
            text: e.to_string(),
        }]
    })
}

/// `text` without spaces around it; `None` if nothing is left.
fn given(text: &str) -> Option<&str> {
    Some(text.trim()).filter(|text| !text.is_empty())
}

/// `folder` with `~` replaced; `None` if it isn't a full path.
fn full_path(folder: &str) -> Option<PathBuf> {
    let path = match folder.strip_prefix('~') {
        Some("") => std::env::home_dir()?,
        Some(rest) => std::env::home_dir()?.join(rest.strip_prefix('/')?),
        None => PathBuf::from(folder),
    };
    path.is_absolute().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dlm_core::state::DownloadItem;

    fn state_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dlm-gui-add-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("state.json")
    }

    fn config() -> Config {
        Config {
            download_dir: "/data/dl".into(),
            ..Config::default()
        }
    }

    fn new(link: &str) -> NewDownload {
        NewDownload {
            link: link.into(),
            ..NewDownload::default()
        }
    }

    /// Adds `new` to an empty queue and returns the item.
    fn added(name: &str, new: &NewDownload) -> DownloadItem {
        let path = state_file(name);
        assert_eq!(add(&path, &config(), new), Ok(1));
        AppState::load(&path).unwrap().items.remove(0)
    }

    #[test]
    fn add_uses_the_settings() {
        let item = added("plain", &new("  https://x.test/a.iso \n"));
        assert_eq!(item.url, "https://x.test/a.iso");
        assert_eq!(item.file_name, None);
        assert_eq!(item.output_dir, Path::new("/data/dl"));
        assert_eq!(item.segment_count, None);
        assert_eq!(item.sha256, None);
    }

    #[test]
    fn add_takes_every_field() {
        let sha = "AB".repeat(32);
        let item = added(
            "full",
            &NewDownload {
                name: " my file.iso ".into(),
                folder: "/other".into(),
                parts: Some(16),
                sha256: format!(" {sha} "),
                ..new("https://x.test/a.iso")
            },
        );
        assert_eq!(item.file_name.as_deref(), Some("my file.iso"));
        assert_eq!(item.output_dir, Path::new("/other"));
        assert_eq!(item.segment_count, Some(16));
        assert_eq!(item.sha256, Some(sha.to_lowercase()));
    }

    #[test]
    fn add_accepts_a_home_folder() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        for (folder, expected) in [("~/isos", home.join("isos")), ("~", home)] {
            let new = NewDownload {
                folder: folder.into(),
                ..new("https://x.test/a.iso")
            };
            assert_eq!(added("home", &new).output_dir, expected, "{folder}");
        }
    }

    #[test]
    fn name_stays_in_the_folder() {
        let new = NewDownload {
            name: "../../.bashrc".into(),
            ..new("https://x.test/a.iso")
        };
        assert_eq!(added("name", &new).file_name.as_deref(), Some(".bashrc"));
    }

    #[test]
    fn add_checks_every_field() {
        let path = state_file("wrong");
        let new = NewDownload {
            link: "ftp://x.test/secret".into(),
            name: "..".into(),
            folder: "relative".into(),
            parts: Some(17),
            sha256: "abc".into(),
        };
        let errors = add(&path, &config(), &new).unwrap_err();
        let fields: Vec<_> = errors.iter().map(|e| e.field).collect();
        assert_eq!(fields, ["link", "name", "folder", "parts", "sha256"]);
        assert!(errors.iter().all(|e| !e.text.is_empty()));
        assert!(!errors[0].text.contains("secret"), "{errors:?}");
        assert!(!path.exists(), "nothing was added");

        let errors = add(&path, &config(), &NewDownload::default()).unwrap_err();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].field, "link");
    }
}
