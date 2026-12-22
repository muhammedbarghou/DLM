//! What the page may know about the queue. Never a full address, header or
//! cookie: they can hold secrets, and the page doesn't need them.

use dlm_core::probe::validate_url;
use dlm_core::state::{AppState, DownloadItem, DownloadStatus, Finished};
use serde::Serialize;

/// The queue as the page gets it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Queue {
    pub items: Vec<Item>,
    /// Files finished in the last two days, for "downloaded today".
    pub recent: Vec<Finished>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Item {
    pub id: u32,
    pub name: String,
    /// Only the address's host, like `cdn.kernel.org`.
    pub site: String,
    pub shown: Shown,
    pub bytes: u64,
    /// `None` if the server didn't say.
    pub size: Option<u64>,
    /// Empty if the size is unknown.
    pub parts: Vec<Part>,
    pub folder: String,
    /// Unix seconds.
    pub added: u64,
    pub category: Option<Category>,
    /// Why it failed.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Part {
    pub size: u64,
    pub done: u64,
}

/// The status as people think of it, not as the state file has it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Shown {
    Downloading,
    /// The user paused it, but it hasn't stopped yet.
    Pausing,
    /// Everything is there; its checksum is being checked.
    Checking,
    /// It downloads by itself when it's its turn.
    Waiting,
    Paused,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Category {
    Documents,
    Compressed,
    Videos,
    Music,
    Images,
    Programs,
}

/// `running`: whether anyone downloads the queue right now.
pub fn queue(state: &AppState, running: bool) -> Queue {
    Queue {
        items: state.items.iter().map(|i| item(i, running)).collect(),
        recent: state.recent.clone(),
    }
}

fn item(item: &DownloadItem, running: bool) -> Item {
    let name = item.display_name();
    let shown = shown(item, running);
    Item {
        id: item.id,
        site: site(&item.url),
        shown,
        bytes: item.bytes_done(),
        size: item.total_size,
        parts: item
            .segments
            .iter()
            .map(|segment| Part {
                size: segment.size(),
                done: segment.downloaded,
            })
            .collect(),
        folder: item.output_dir.display().to_string(),
        added: item.created_at,
        category: category(&name),
        error: item
            .error_message
            .clone()
            .filter(|_| shown == Shown::Failed),
        name,
    }
}

fn shown(item: &DownloadItem, running: bool) -> Shown {
    match item.status {
        DownloadStatus::Completed => Shown::Completed,
        DownloadStatus::Failed => Shown::Failed,
        DownloadStatus::Downloading if running => {
            if item.held {
                Shown::Pausing
            } else if item.is_verifying() {
                Shown::Checking
            } else {
                Shown::Downloading
            }
        }
        // Also `Downloading` while nobody runs the queue: a crash left it.
        _ if item.held => Shown::Paused,
        _ => Shown::Waiting,
    }
}

/// The host of `url`, without user name, password or port.
fn site(url: &str) -> String {
    validate_url(url)
        .ok()
        .and_then(|url| url.host_str().map(String::from))
        .unwrap_or_default()
}

/// The kind of file, from the ending of its name.
pub fn category(name: &str) -> Option<Category> {
    let (stem, ending) = name.rsplit_once('.')?;
    if stem.is_empty() {
        return None; // a hidden file like `.zip`, not an ending
    }
    Some(match ending.to_ascii_lowercase().as_str() {
        "pdf" | "doc" | "docx" | "odt" | "xls" | "xlsx" | "ods" | "csv" | "ppt" | "pptx"
        | "odp" | "txt" | "md" | "epub" => Category::Documents,
        "zip" | "tar" | "gz" | "tgz" | "xz" | "bz2" | "zst" | "7z" | "rar" | "iso" => {
            Category::Compressed
        }
        "mp4" | "mkv" | "webm" | "avi" | "mov" => Category::Videos,
        "mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" => Category::Music,
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "svg" | "avif" => Category::Images,
        "deb" | "rpm" | "appimage" | "run" | "exe" | "msi" | "apk" | "flatpakref" => {
            Category::Programs
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dlm_core::state::Segment;

    #[test]
    fn category_by_ending() {
        let table = [
            (
                Category::Documents,
                "pdf doc docx odt xls xlsx ods csv ppt pptx odp txt md epub",
            ),
            (Category::Compressed, "zip tar gz tgz xz bz2 zst 7z rar iso"),
            (Category::Videos, "mp4 mkv webm avi mov"),
            (Category::Music, "mp3 flac ogg opus wav m4a"),
            (Category::Images, "jpg jpeg png gif webp svg avif"),
            (
                Category::Programs,
                "deb rpm appimage run exe msi apk flatpakref",
            ),
        ];
        for (expected, endings) in table {
            for ending in endings.split(' ') {
                assert_eq!(
                    category(&format!("file.{ending}")),
                    Some(expected),
                    "{ending}"
                );
            }
        }
        assert_eq!(category("A.ZIP"), Some(Category::Compressed));
        assert_eq!(category("dlm.AppImage"), Some(Category::Programs));
        assert_eq!(category("x.tar.gz"), Some(Category::Compressed));
        assert_eq!(category("v1.2 notes.pdf"), Some(Category::Documents));
        // No ending, only an ending, an unknown one, an empty one.
        for name in ["pdf", ".pdf", "a.xyz", "a.", ""] {
            assert_eq!(category(name), None, "{name:?}");
        }
    }

    /// A queue with one 100-byte file, 40 of them done, in two parts.
    fn state(status: DownloadStatus, held: bool) -> AppState {
        let mut state = AppState::default();
        state
            .add("https://x.test/a.iso", None, "/data/dl".into(), None)
            .unwrap();
        let item = &mut state.items[0];
        item.status = status;
        item.held = held;
        item.total_size = Some(100);
        item.segments = vec![
            Segment {
                index: 0,
                start: 0,
                end: 49,
                downloaded: 30,
            },
            Segment {
                index: 1,
                start: 50,
                end: 99,
                downloaded: 10,
            },
        ];
        state
    }

    fn only_item(state: &AppState, running: bool) -> Item {
        let mut items = queue(state, running).items;
        assert_eq!(items.len(), 1);
        items.remove(0)
    }

    #[test]
    fn statuses() {
        use DownloadStatus as Saved;
        // Saved status, held, somebody runs the queue; what is shown.
        let cases = [
            (Saved::Downloading, false, true, Shown::Downloading),
            (Saved::Downloading, true, true, Shown::Pausing),
            (Saved::Queued, false, true, Shown::Waiting),
            (Saved::Paused, false, true, Shown::Waiting), // interrupted
            (Saved::Paused, true, true, Shown::Paused),
            (Saved::Completed, false, true, Shown::Completed),
            // Finished just before a pause could stop it.
            (Saved::Completed, true, true, Shown::Completed),
            (Saved::Failed, false, true, Shown::Failed),
            // Nobody runs the queue: the file still says so after a crash.
            (Saved::Downloading, false, false, Shown::Waiting),
            (Saved::Downloading, true, false, Shown::Paused),
            (Saved::Completed, false, false, Shown::Completed),
        ];
        for (saved, held, running, expected) in cases {
            let shown = only_item(&state(saved, held), running).shown;
            assert_eq!(shown, expected, "{saved:?} held {held} running {running}");
        }
    }

    #[test]
    fn checking_once_all_bytes_are_there() {
        let mut state = state(DownloadStatus::Downloading, false);
        state.items[0].sha256 = Some("00".into());
        assert_eq!(only_item(&state, true).shown, Shown::Downloading);
        state.items[0].segments[0].downloaded = 50;
        state.items[0].segments[1].downloaded = 50;
        assert_eq!(only_item(&state, true).shown, Shown::Checking);
        assert_eq!(only_item(&state, false).shown, Shown::Waiting);
    }

    #[test]
    fn an_item_with_everything() {
        let mut state = state(DownloadStatus::Downloading, false);
        state.items[0].created_at = 1234;
        state.recent = vec![Finished { at: 5, bytes: 6 }];
        let queue = queue(&state, true);
        assert_eq!(
            serde_json::to_value(&queue).unwrap(),
            serde_json::json!({
                "items": [{
                    "id": 1, "name": "a.iso", "site": "x.test",
                    "shown": "Downloading", "bytes": 40, "size": 100,
                    "parts": [{"size": 50, "done": 30}, {"size": 50, "done": 10}],
                    "folder": "/data/dl", "added": 1234,
                    "category": "Compressed", "error": null,
                }],
                "recent": [{"at": 5, "bytes": 6}],
            })
        );
    }

    #[test]
    fn no_secrets() {
        let mut state = AppState::default();
        let url = "https://user:in-password@x.test:8443/in-path/a.iso?key=in-query#in-hash";
        state.add(url, None, "/tmp".into(), None).unwrap();
        state.items[0].headers = vec![("X-Token".into(), "in-header".into())];
        state.items[0].cookies = vec!["sid=in-cookie".into()];
        let json = serde_json::to_string(&queue(&state, true)).unwrap();
        assert!(json.contains("\"site\":\"x.test\""), "{json}");
        for secret in ["user", "in-", "X-Token", "sid"] {
            assert!(!json.contains(secret), "{secret} in {json}");
        }
    }

    #[test]
    fn unknown_size_has_no_parts() {
        let mut state = state(DownloadStatus::Downloading, false);
        state.items[0].total_size = None;
        state.items[0].segments.clear();
        state.items[0].received = 70;
        let item = only_item(&state, true);
        assert_eq!((item.bytes, item.size), (70, None));
        assert!(item.parts.is_empty());
    }

    #[test]
    fn error_only_when_failed() {
        let mut state = state(DownloadStatus::Failed, false);
        state.items[0].error_message = Some("HTTP 404".into());
        assert_eq!(only_item(&state, true).error.as_deref(), Some("HTTP 404"));
        // Paused after it failed: the old error is no news any more.
        state.items[0].status = DownloadStatus::Paused;
        assert_eq!(only_item(&state, true).error, None);
    }
}
