use dlm_core::config::Config;
use dlm_core::error::Error;
use dlm_core::probe::{build_client, probe};
use reqwest::header::HeaderMap;
use url::Url;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn client() -> reqwest::Client {
    build_client(&Config::default()).unwrap()
}

fn url(server: &MockServer, p: &str) -> Url {
    Url::parse(&format!("{}{p}", server.uri())).unwrap()
}

#[tokio::test]
async fn probe_reads_size_ranges_etag() {
    let server = MockServer::start().await;
    Mock::given(method("HEAD"))
        .and(path("/f.bin"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-length", "1234")
                .insert_header("accept-ranges", "bytes")
                .insert_header("etag", "\"abc\"")
                .insert_header("last-modified", "Wed, 21 Oct 2026 07:28:00 GMT")
                .insert_header("content-disposition", "attachment; filename=\"real.bin\""),
        )
        .mount(&server)
        .await;

    let info = probe(&client(), &url(&server, "/f.bin"), &HeaderMap::new())
        .await
        .unwrap();
    assert_eq!(info.total_size, Some(1234));
    assert!(info.supports_ranges);
    assert_eq!(info.etag.as_deref(), Some("\"abc\""));
    assert_eq!(
        info.last_modified.as_deref(),
        Some("Wed, 21 Oct 2026 07:28:00 GMT")
    );
    assert_eq!(info.file_name.as_deref(), Some("real.bin"));
}

#[tokio::test]
async fn probe_falls_back_to_get() {
    let server = MockServer::start().await;
    Mock::given(method("HEAD"))
        .respond_with(ResponseTemplate::new(405))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/f.bin"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![7u8; 42]))
        .mount(&server)
        .await;

    let info = probe(&client(), &url(&server, "/f.bin"), &HeaderMap::new())
        .await
        .unwrap();
    assert_eq!(info.total_size, Some(42));
    assert!(!info.supports_ranges);
}

#[tokio::test]
async fn probe_404_is_status_error() {
    let server = MockServer::start().await;
    Mock::given(method("HEAD"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;

    let err = probe(&client(), &url(&server, "/missing"), &HeaderMap::new())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Status(404)), "{err:?}");
}

#[tokio::test]
async fn probe_reports_content_type() {
    let server = MockServer::start().await;
    Mock::given(path("/page"))
        .respond_with(
            ResponseTemplate::new(200).insert_header("content-type", "Text/HTML; charset=utf-8"),
        )
        .mount(&server)
        .await;
    Mock::given(path("/bare"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    for (p, expected) in [("/page", Some("text/html")), ("/bare", None)] {
        let info = probe(&client(), &url(&server, p), &HeaderMap::new())
            .await
            .unwrap();
        assert_eq!(info.content_type.as_deref(), expected, "{p}");
    }
}
