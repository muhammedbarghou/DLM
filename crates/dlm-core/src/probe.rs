//! Inspect a URL: size, range support, ETag, file name.

use std::time::Duration;

use reqwest::header::{
    ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_TYPE, ETAG, HeaderMap,
    LAST_MODIFIED,
};
use reqwest::{Client, Response};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::config::Config;
use crate::error::{Error, Result};

/// What the server says about a file before we download it.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteInfo {
    pub total_size: Option<u64>,
    pub supports_ranges: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// From `Content-Disposition`, already sanitized.
    pub file_name: Option<String>,
    /// Like `text/html`: lower case, without parameters such as `charset`.
    pub content_type: Option<String>,
}

/// The file as the browser saw it, for a download taken over from there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Expected {
    pub size: Option<u64>,
    pub content_type: Option<String>,
}

impl Expected {
    /// Whether the server gives dlm the same file. A login or error page must
    /// not be saved as the file, so in doubt the answer is no.
    pub fn matches(&self, remote: &RemoteInfo) -> bool {
        if let (Some(ours), Some(theirs)) = (self.size, remote.total_size) {
            return ours == theirs;
        }
        match (&self.content_type, &remote.content_type) {
            (Some(ours), Some(theirs)) => ours.eq_ignore_ascii_case(theirs),
            (None, Some(theirs)) => theirs != "text/html",
            _ => true,
        }
    }
}

/// HTTP client with dlm's user agent and timeouts. reqwest follows at most
/// 10 redirects and verifies certificates against the system's trusted roots.
pub fn build_client(config: &Config) -> Result<Client> {
    let timeout = Duration::from_secs(config.timeout_secs);
    // No total timeout: it would cut off long downloads. These catch stalls.
    Ok(Client::builder()
        .user_agent(&config.user_agent)
        .connect_timeout(timeout)
        .read_timeout(timeout)
        .build()?)
}

/// Asks the server about `url` with HEAD, or with GET (body not read) when
/// HEAD fails or is refused. `headers` go with both requests.
pub async fn probe(client: &Client, url: &Url, headers: &HeaderMap) -> Result<RemoteInfo> {
    let head = client.head(url.clone()).headers(headers.clone());
    let response = match head.send().await {
        Ok(r) if r.status().is_success() => r,
        _ => {
            client
                .get(url.clone())
                .headers(headers.clone())
                .send()
                .await?
        }
    };
    let response = check_status(response)?;
    Ok(remote_info(response.headers()))
}

pub(crate) fn check_status(response: Response) -> Result<Response> {
    let status = response.status();
    if status.is_success() {
        Ok(response)
    } else {
        Err(Error::Status(status.as_u16()))
    }
}

fn remote_info(headers: &HeaderMap) -> RemoteInfo {
    let text = |name| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    RemoteInfo {
        total_size: text(CONTENT_LENGTH).and_then(|v| v.parse().ok()),
        supports_ranges: text(ACCEPT_RANGES).is_some_and(|v| v.eq_ignore_ascii_case("bytes")),
        etag: text(ETAG),
        last_modified: text(LAST_MODIFIED),
        file_name: text(CONTENT_DISPOSITION).and_then(|v| file_name_from_content_disposition(&v)),
        content_type: text(CONTENT_TYPE)
            .and_then(|v| Some(v.split(';').next()?.trim().to_ascii_lowercase()))
            .filter(|v| !v.is_empty()),
    }
}

/// Parses `s` and accepts only http and https URLs.
pub fn validate_url(s: &str) -> Result<Url> {
    match Url::parse(s) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => Ok(url),
        _ => Err(Error::InvalidUrl(s.to_string())),
    }
}

/// Makes a server- or URL-supplied name safe to use inside the download folder:
/// keeps only the part after the last `/` or `\`, drops control characters,
/// and rejects empty, `.` and `..`.
pub fn sanitize_file_name(raw: &str) -> Option<String> {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = last.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim();
    match clean {
        "" | "." | ".." => None,
        name => Some(name.to_string()),
    }
}

/// Last path segment of the URL, percent-decoded and sanitized.
pub fn file_name_from_url(url: &Url) -> Option<String> {
    let last = url.path_segments()?.next_back()?;
    sanitize_file_name(&percent_decode(last))
}

/// The `filename*=` (preferred) or `filename=` value of a Content-Disposition header.
pub fn file_name_from_content_disposition(header: &str) -> Option<String> {
    let mut plain = None;
    for param in header.split(';').map(str::trim) {
        let Some((key, value)) = param.split_once('=') else {
            continue;
        };
        match key.trim().to_ascii_lowercase().as_str() {
            // RFC 5987: charset'language'percent-encoded-value
            "filename*" => {
                if let Some((_, encoded)) = value.split_once("''") {
                    return sanitize_file_name(&percent_decode(encoded.trim_matches('"')));
                }
            }
            "filename" => plain = Some(value.trim().trim_matches('"').to_string()),
            _ => {}
        }
    }
    sanitize_file_name(&plain?)
}

/// Decodes `%XX` escapes; invalid escapes are kept as they are.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok());
        match (bytes[i], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_file_rules() {
        const PDF: Option<&str> = Some("application/pdf");
        const HTML: Option<&str> = Some("text/html");
        const JSON: Option<&str> = Some("application/json");
        // The browser's size and type, the server's size and type, the answer.
        let cases = [
            // Both sizes known: only they count.
            (Some(9), PDF, Some(9), PDF, true),
            (Some(9), PDF, Some(9), JSON, true),
            (Some(9), PDF, Some(8), PDF, false),
            // A size missing: the types must match.
            (None, PDF, Some(9), PDF, true),
            (Some(9), PDF, None, PDF, true),
            (None, Some("Application/PDF"), None, PDF, true),
            (None, HTML, None, HTML, true),
            (None, PDF, Some(9), HTML, false),
            // A form download: dlm's plain request gets an error instead.
            (None, PDF, Some(9), JSON, false),
            // A type missing: only a web page is suspicious.
            (None, None, None, HTML, false),
            (None, None, None, PDF, true),
            (None, PDF, None, None, true),
            (None, None, None, None, true),
        ];
        for (size, mime, total_size, content_type, expected) in cases {
            let remote = RemoteInfo {
                total_size,
                supports_ranges: false,
                etag: None,
                last_modified: None,
                file_name: None,
                content_type: content_type.map(String::from),
            };
            let expected_file = Expected {
                size,
                content_type: mime.map(String::from),
            };
            assert_eq!(
                expected_file.matches(&remote),
                expected,
                "browser {size:?} {mime:?}, server {total_size:?} {content_type:?}"
            );
        }
    }

    #[test]
    fn validate_url_accepts_http_and_https() {
        assert!(validate_url("http://x.test/a").is_ok());
        assert!(validate_url("https://x.test/a").is_ok());
    }

    #[test]
    fn validate_url_rejects_other_schemes_and_garbage() {
        for bad in ["ftp://x.test/a", "file:///etc/passwd", "not a url", ""] {
            assert!(validate_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn file_name_from_url_takes_last_segment() {
        let url = Url::parse("https://x.test/a/b%20c.iso?x=1#frag").unwrap();
        assert_eq!(file_name_from_url(&url).as_deref(), Some("b c.iso"));
    }

    #[test]
    fn file_name_from_url_none_for_bare_host() {
        for u in ["https://x.test", "https://x.test/", "https://x.test/dir/"] {
            assert_eq!(file_name_from_url(&Url::parse(u).unwrap()), None, "{u}");
        }
    }

    #[test]
    fn content_disposition_plain_and_utf8() {
        assert_eq!(
            file_name_from_content_disposition(r#"attachment; filename="a.zip""#).as_deref(),
            Some("a.zip")
        );
        assert_eq!(
            file_name_from_content_disposition("attachment; filename=b.tar.gz").as_deref(),
            Some("b.tar.gz")
        );
        assert_eq!(
            file_name_from_content_disposition(
                r#"attachment; filename="fallback.pdf"; filename*=UTF-8''r%C3%A9sum%C3%A9.pdf"#
            )
            .as_deref(),
            Some("résumé.pdf")
        );
        assert_eq!(file_name_from_content_disposition("inline"), None);
    }

    #[test]
    fn sanitize_strips_path_parts() {
        assert_eq!(
            sanitize_file_name("../../etc/passwd").as_deref(),
            Some("passwd")
        );
        assert_eq!(
            sanitize_file_name(r"..\..\win.ini").as_deref(),
            Some("win.ini")
        );
        assert_eq!(
            sanitize_file_name("a\0b\nc.txt").as_deref(),
            Some("abc.txt")
        );
        assert_eq!(sanitize_file_name("  ok.iso  ").as_deref(), Some("ok.iso"));
        for bad in ["", "..", ".", "/", "a/..", "   "] {
            assert_eq!(sanitize_file_name(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn encoded_slash_in_url_cannot_escape() {
        let url = Url::parse("https://x.test/..%2F..%2Fetc%2Fpasswd").unwrap();
        assert_eq!(file_name_from_url(&url).as_deref(), Some("passwd"));
    }
}
