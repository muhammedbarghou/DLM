//! The error type for dlm-core.

/// Everything that can go wrong inside the download engine.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    // Not `#[from]`: that would make reqwest a `source`, and the CLI, which
    // prints the whole chain, would show every cause twice.
    #[error("network error: {}", cause_chain(.0))]
    Http(reqwest::Error),
    // Not `#[from]`, for the same reason as `Http`.
    #[error("file error: {0}")]
    Io(std::io::Error),
    #[error("server answered HTTP {code}{hint}", code = .0, hint = status_hint(*.0))]
    Status(u16),
    #[error("invalid URL '{0}': only http:// and https:// URLs are supported")]
    InvalidUrl(String),
    #[error("invalid config: {0}")]
    Config(String),
    #[error("state file problem: {0}")]
    State(String),
    /// Another dlm process is using something this one needs.
    #[error("{0}")]
    Busy(String),
    #[error(
        "not enough disk space in {}: need {}, only {} free \
         (free up space or choose another --output folder)",
        dir.display(),
        human_bytes(*needed),
        human_bytes(*free)
    )]
    NoSpace {
        dir: std::path::PathBuf,
        needed: u64,
        free: u64,
    },
    #[error("{0}")]
    ShowFolder(String),
    #[error("no download with ID {0}")]
    NotFound(u32),
    #[error("#{0} is already completed")]
    AlreadyCompleted(u32),
    /// Names the header or cookie, never its value.
    #[error("invalid --header or --cookie: {0}")]
    InvalidHeader(String),
    #[error("invalid --sha256: {0}")]
    InvalidChecksum(String),
    #[error(
        "checksum mismatch: expected {expected}, got {actual} \
         (the file was deleted; run dlm start to download it again)"
    )]
    ChecksumMismatch { expected: String, actual: String },
    #[error(
        "the site sent a different file than your browser got; the login may have expired \
         (remove this download and click the link again)"
    )]
    DifferentFile,
    #[error("server ignored the byte range request")]
    RangeIgnored,
}

use crate::progress::human_bytes;

pub type Result<T> = std::result::Result<T, Error>;

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Io(error)
    }
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        // The address may contain a secret, and this text is saved and shown.
        Error::Http(error.without_url())
    }
}

impl Error {
    /// Whether trying again later, with nothing changed, may work: the
    /// network is down, or the server is busy or broken.
    pub fn is_temporary(&self) -> bool {
        match self {
            Error::Status(429 | 500..=599) => true,
            // A malformed request or a redirect loop stays wrong.
            Error::Http(e) => !e.is_builder() && !e.is_redirect(),
            _ => false,
        }
    }
}

/// `error` and each cause below it, joined with `: `, skipping a cause whose
/// text is already shown.
fn cause_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(c) = cause {
        let part = c.to_string();
        if !text.contains(&part) {
            text.push_str(": ");
            text.push_str(&part);
        }
        cause = c.source();
    }
    text
}

/// What a common HTTP error code means for the user.
fn status_hint(status: u16) -> &'static str {
    match status {
        401 | 403 => " (access denied: the file may need a login)",
        404 | 410 => " (not found: check the URL)",
        429 | 503 => " (server busy: try again later)",
        500..=599 => " (server problem: try again later)",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Layer(&'static str, Option<Box<Layer>>);
    impl std::fmt::Display for Layer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }
    impl std::error::Error for Layer {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.1.as_deref().map(|l| l as _)
        }
    }

    #[test]
    fn cause_chain_skips_repeats() {
        // reqwest repeats its message one level down.
        let error = Layer(
            "error decoding response body",
            Some(Box::new(Layer(
                "error decoding response body",
                Some(Box::new(Layer(
                    "end of file before message length reached",
                    None,
                ))),
            ))),
        );
        assert_eq!(
            cause_chain(&error),
            "error decoding response body: end of file before message length reached"
        );
    }

    #[test]
    fn io_errors_have_no_source_so_the_cli_prints_them_once() {
        let error = Error::from(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert!(std::error::Error::source(&error).is_none());
    }

    #[test]
    fn temporary_errors() {
        for code in [429, 500, 503, 599] {
            assert!(Error::Status(code).is_temporary(), "{code}");
        }
        let lasting = [
            Error::Status(404),
            Error::RangeIgnored,
            Error::ChecksumMismatch {
                expected: "a".into(),
                actual: "b".into(),
            },
        ];
        for error in lasting {
            assert!(!error.is_temporary(), "{error}");
        }
    }

    #[tokio::test]
    async fn no_connection_is_temporary_but_a_bad_request_is_not() {
        let client = reqwest::Client::new();
        // A port nothing listens on: bound, read, and closed again.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let url = format!("http://127.0.0.1:{port}/");
        let refused = client.get(url).send().await.unwrap_err();
        assert!(Error::from(refused).is_temporary());
        let bad = client.get("not a url").send().await.unwrap_err();
        assert!(!Error::from(bad).is_temporary());
    }

    #[tokio::test]
    async fn network_error_hides_the_address() {
        // Port 1: nothing listens there.
        let url = "http://127.0.0.1:1/secret-token";
        let refused = reqwest::Client::new().get(url).send().await.unwrap_err();
        let text = Error::from(refused).to_string();
        assert!(!text.contains("secret-token"), "{text}");
        assert!(text.contains("refused"), "{text}");
    }

    #[test]
    fn status_says_what_it_means() {
        assert_eq!(
            Error::Status(404).to_string(),
            "server answered HTTP 404 (not found: check the URL)"
        );
        let denied = Error::Status(403).to_string();
        assert!(denied.contains("the file may need a login"), "{denied}");
        assert!(Error::Status(503).to_string().contains("try again later"));
        assert_eq!(Error::Status(418).to_string(), "server answered HTTP 418");
    }
}
