//! The messages between the browser extension and dlm: a 4-byte length in
//! the computer's own byte order, then that many bytes of JSON.

use std::io::{Read, Write};

use anyhow::{Context, Result, ensure};
use dlm_core::state::{AppState, DownloadItem, DownloadStatus};
use serde::{Deserialize, Serialize};

/// The browser refuses longer messages from us, and we from it.
pub const MAX_MESSAGE: usize = 1024 * 1024;

/// How many items the list holds at most, and how long its texts are at
/// most, so that it always fits in one message.
const MAX_ITEMS: usize = 500;
const MAX_TEXT: usize = 200;

/// What the extension asks for.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Download(Offer),
    Watch,
    Pause { id: u32 },
    Resume { id: u32 },
    Remove { id: u32 },
    PauseAll,
    ResumeAll,
    Clear,
    ShowFolder { id: u32 },
}

/// A download the browser is about to do itself.
#[derive(Debug, PartialEq, Deserialize)]
pub struct Offer {
    /// The clicked address, then the one it redirected to, if different.
    pub candidates: Vec<Candidate>,
    pub file_name: Option<String>,
    pub size: Option<u64>,
    pub mime: Option<String>,
    pub referrer: Option<String>,
    pub user_agent: Option<String>,
}

#[derive(Debug, PartialEq, Deserialize)]
pub struct Candidate {
    pub url: String,
    /// The browser's cookies for `url`, each `name=value`.
    pub cookies: Vec<String>,
}

/// What dlm answers.
#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    /// dlm downloads it: the browser should cancel its own copy.
    Taken {
        id: u32,
    },
    /// The browser should download it itself.
    Refused {
        reason: String,
    },
    List {
        items: Vec<ItemView>,
    },
    Ok,
    Error {
        message: String,
    },
}

/// What the panel may know about a download: no address, headers or cookies.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemView {
    pub id: u32,
    pub name: String,
    pub status: DownloadStatus,
    pub bytes: u64,
    pub size: Option<u64>,
    pub held: bool,
    pub error: Option<String>,
}

/// Reads the next message. `None` if the browser closed the connection.
pub fn read_message(input: &mut impl Read) -> Result<Option<Request>> {
    const CUT_OFF: &str = "the message was cut off";
    let length = read_up_to(input, 4)?;
    if length.is_empty() {
        return Ok(None);
    }
    let length: [u8; 4] = length.try_into().ok().context(CUT_OFF)?;
    let length = u32::from_ne_bytes(length) as usize;
    ensure!(length <= MAX_MESSAGE, "the message is too long");
    let body = read_up_to(input, length)?;
    ensure!(body.len() == length, CUT_OFF);
    // serde's own error could quote the message, which may hold secrets.
    let request = serde_json::from_slice(&body)
        .ok()
        .context("dlm doesn't understand this message; run `dlm browser install` again")?;
    Ok(Some(request))
}

/// Reads `count` bytes; fewer only if the input ends first.
fn read_up_to(input: &mut impl Read, count: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(count as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub fn write_message(output: &mut impl Write, reply: &Reply) -> Result<()> {
    let body = serde_json::to_vec(reply)?;
    ensure!(body.len() <= MAX_MESSAGE, "the answer is too long");
    output.write_all(&(body.len() as u32).to_ne_bytes())?;
    output.write_all(&body)?;
    output.flush()?;
    Ok(())
}

/// The queue as the panel shows it, in ID order. If it is too long for one
/// message, the oldest completed items are left out first.
pub fn list(state: &AppState) -> Vec<ItemView> {
    let (done, mut shown): (Vec<_>, Vec<_>) = state
        .items
        .iter()
        .partition(|i| i.status == DownloadStatus::Completed);
    shown.extend(done.into_iter().rev());
    shown.truncate(MAX_ITEMS);
    shown.sort_unstable_by_key(|i| i.id);
    shown.into_iter().map(view).collect()
}

fn view(item: &DownloadItem) -> ItemView {
    let short = |text: &str| text.chars().take(MAX_TEXT).collect();
    ItemView {
        id: item.id,
        name: short(&item.display_name()),
        status: item.status,
        bytes: item.bytes_done(),
        size: item.total_size,
        held: item.held,
        error: item.error_message.as_deref().map(short),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `json` as the browser would send it.
    fn message(json: &str) -> Vec<u8> {
        let length = u32::try_from(json.len()).unwrap().to_ne_bytes();
        [&length, json.as_bytes()].concat()
    }

    fn read(bytes: &[u8]) -> Result<Option<Request>> {
        read_message(&mut &bytes[..])
    }

    /// Gives one byte per read, like a slow pipe.
    struct Slow<'a>(&'a [u8]);
    impl Read for Slow<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(1);
            self.0.read(&mut buf[..n])
        }
    }

    #[test]
    fn reads_messages_one_after_another() {
        let bytes = [
            message(r#"{"type":"pause","id":3}"#),
            message(r#"{"type":"pause_all"}"#),
        ]
        .concat();
        let mut input = &bytes[..];
        let mut next = || read_message(&mut input).unwrap();
        assert_eq!(next(), Some(Request::Pause { id: 3 }));
        assert_eq!(next(), Some(Request::PauseAll));
        assert_eq!(next(), None, "closed between messages");
    }

    #[test]
    fn split_reads_are_joined() {
        let bytes = message(r#"{"type":"watch"}"#);
        let request = read_message(&mut Slow(&bytes)).unwrap();
        assert_eq!(request, Some(Request::Watch));
    }

    #[test]
    fn rejects_oversized_length() {
        let length = u32::try_from(MAX_MESSAGE + 1).unwrap().to_ne_bytes();
        let bytes = [&length[..], b"rest"].concat();
        let mut input = &bytes[..];
        assert!(read_message(&mut input).is_err());
        assert_eq!(input, b"rest", "nothing after the length was read");
    }

    #[test]
    fn rejects_broken_json() {
        assert!(read(&message("{ not json")).is_err());
    }

    #[test]
    fn closed_mid_message_is_an_error() {
        let bytes = message(r#"{"type":"watch"}"#);
        assert!(read(&bytes[..2]).is_err(), "inside the length");
        assert!(read(&bytes[..9]).is_err(), "inside the JSON");
    }

    #[test]
    fn writes_length_and_json() {
        let mut out = Vec::new();
        write_message(&mut out, &Reply::Ok).unwrap();
        assert_eq!(out, message(r#"{"type":"ok"}"#));
    }

    #[test]
    fn list_fits_in_one_message() {
        let mut state = AppState::default();
        for n in 1..=5000 {
            // The most bytes a character can take.
            let name = Some("🦀".repeat(250));
            state
                .add("https://x.test/a", name, "/tmp".into(), None)
                .unwrap();
            // Items 10 and 20 are unfinished.
            if n != 10 && n != 20 {
                state.items[n - 1].status = DownloadStatus::Completed;
            }
        }
        let items = list(&state);
        let ids: Vec<u32> = items.iter().map(|i| i.id).collect();
        let expected: Vec<u32> = [10, 20].into_iter().chain(4503..=5000).collect();
        assert_eq!(ids, expected);
        write_message(&mut Vec::new(), &Reply::List { items }).unwrap();
    }

    #[test]
    fn list_has_no_secrets() {
        let mut state = AppState::default();
        state
            .add("https://x.test/a.iso?key=in-url", None, "/tmp".into(), None)
            .unwrap();
        state.items[0].headers = vec![("X-Token".into(), "in-header".into())];
        state.items[0].cookies = vec!["sid=in-cookie".into()];
        let json = serde_json::to_string(&list(&state)).unwrap();
        assert!(json.contains("a.iso"), "{json}");
        for secret in ["in-url", "x.test", "in-header", "in-cookie"] {
            assert!(!json.contains(secret), "{secret} in {json}");
        }
    }
}
