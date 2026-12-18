//! Extra request headers and cookies the user asked to send.
//!
//! Error messages name a header or cookie but never show its value: values
//! are often secrets (tokens, session IDs).

use reqwest::header::{COOKIE, HeaderMap, HeaderName, HeaderValue};

use crate::error::{Error, Result};

/// Headers dlm sets itself; a user value would break ranges or the request.
const RESERVED: [&str; 4] = ["range", "if-range", "content-length", "host"];

/// Parses `"Name: value"` into its trimmed name and value.
pub fn parse_header(s: &str) -> Result<(String, String)> {
    let Some((name, value)) = s.split_once(':') else {
        return Err(Error::InvalidHeader(
            "a header must look like \"Name: value\"".into(),
        ));
    };
    let (name, value) = (name.trim(), value.trim());
    check_header(name, value)?;
    Ok((name.to_string(), value.to_string()))
}

/// Parses `"name=value"` into a cookie, trimmed.
pub fn parse_cookie(s: &str) -> Result<String> {
    let s = s.trim();
    let Some((name, value)) = s.split_once('=') else {
        return Err(Error::InvalidHeader(
            "a cookie must look like \"name=value\"".into(),
        ));
    };
    if name.trim().is_empty() {
        return Err(Error::InvalidHeader("cookie with an empty name".into()));
    }
    if s.contains(';') || s.chars().any(char::is_control) {
        return Err(Error::InvalidHeader(format!(
            "cookie {name:?}: no ';' or control characters allowed (use one --cookie per cookie)"
        )));
    }
    // The joined Cookie header must still be a valid header value.
    HeaderValue::from_str(value)
        .map_err(|_| Error::InvalidHeader(format!("cookie {name:?} has an invalid value")))?;
    Ok(s.to_string())
}

/// The headers to send with every request of a download: `headers`, plus
/// all `cookies` joined with `"; "` into one `Cookie` header. Checks them
/// again, since the state file may have been edited by hand.
pub fn build_headers(headers: &[(String, String)], cookies: &[String]) -> Result<HeaderMap> {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        let (name, value) = check_header(name, value)?;
        map.insert(name, value);
    }
    if !cookies.is_empty() {
        for cookie in cookies {
            parse_cookie(cookie)?;
        }
        let joined = HeaderValue::from_str(&cookies.join("; "))
            .map_err(|_| Error::InvalidHeader("invalid cookie value".into()))?;
        map.insert(COOKIE, joined);
    }
    Ok(map)
}

fn check_header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue)> {
    let header = HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| Error::InvalidHeader(format!("invalid header name {name:?}")))?;
    if RESERVED.contains(&header.as_str()) {
        return Err(Error::InvalidHeader(format!(
            "header {name:?} is set by dlm and can't be changed"
        )));
    }
    let value = HeaderValue::from_str(value)
        .map_err(|_| Error::InvalidHeader(format!("header {name:?} has an invalid value")))?;
    Ok((header, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_header_trims_and_splits() {
        assert_eq!(
            parse_header("X-Token:  abc ").unwrap(),
            ("X-Token".to_string(), "abc".to_string())
        );
        // Only the first colon splits: values may contain colons.
        assert_eq!(
            parse_header("Referer: https://x.test/").unwrap().1,
            "https://x.test/"
        );
    }

    #[test]
    fn parse_header_rejects() {
        for bad in [
            "NoColon",
            ": v",
            "Bad Name: v",
            "Range: bytes=0-1",
            "host: x",
            "X-A: a\nb",
        ] {
            assert!(parse_header(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn parse_cookie_accepts_and_trims() {
        assert_eq!(parse_cookie(" sid=abc ").unwrap(), "sid=abc");
    }

    #[test]
    fn parse_cookie_rejects() {
        for bad in ["novalue", "=v", "a=b; c=d", "a=b\nc"] {
            assert!(parse_cookie(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn invalid_cookie_error_hides_value() {
        let err = parse_cookie("sid=se\ncret").unwrap_err().to_string();
        assert!(!err.contains("cret"), "{err}");
        assert!(err.contains("sid"), "{err}");
        let err = parse_header("X-Token: se\ncret").unwrap_err().to_string();
        assert!(!err.contains("cret"), "{err}");
    }

    #[test]
    fn build_headers_joins_cookies() {
        let map = build_headers(
            &[("X-Token".into(), "abc".into())],
            &["a=1".into(), "b=2".into()],
        )
        .unwrap();
        assert_eq!(map["x-token"], "abc");
        assert_eq!(map["cookie"], "a=1; b=2");
        assert!(build_headers(&[], &[]).unwrap().is_empty());
    }
}
