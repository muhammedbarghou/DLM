//! Inspect a URL: size, range support, ETag, file name.

use url::Url;

use crate::error::{Error, Result};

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
