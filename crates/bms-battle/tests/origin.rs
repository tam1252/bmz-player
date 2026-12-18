//! A9 (bms-battle): `/link` refuses any connection that carries an `Origin` header (403), `/ui`
//! refuses a foreign origin (403) and accepts `http://127.0.0.1:{port}`. docs/battle.md 6.2.

use bms_battle::server::{self, AppOptions};
use std::time::Duration;
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Error;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode, header::ORIGIN};

const WAIT: Duration = Duration::from_secs(5);

/// Tries to open `path` on the app at `port`, optionally with an `Origin` header.
/// `Ok(())` means the WebSocket upgrade succeeded; `Err(status)` is the HTTP status refused.
async fn try_open(port: u16, path: &str, origin: Option<&str>) -> Result<(), StatusCode> {
    let url = format!("ws://127.0.0.1:{port}{path}");
    let mut request = url.into_client_request().expect("request");
    if let Some(origin) = origin {
        request.headers_mut().insert(ORIGIN, HeaderValue::from_str(origin).expect("header value"));
    }
    match timeout(WAIT, connect_async(request)).await.expect("connect timed out") {
        Ok((ws, _)) => {
            drop(ws);
            Ok(())
        }
        Err(Error::Http(response)) => Err(response.status()),
        Err(other) => panic!("expected an HTTP refusal or an upgrade, got {other}"),
    }
}

async fn start() -> bms_battle::ServerHandle {
    server::start_app(AppOptions::new(0)).await.expect("start app")
}

#[tokio::test]
async fn link_with_origin_header_is_forbidden() {
    let app = start().await;
    let port = app.addr().port();
    assert_eq!(
        try_open(port, "/link", Some("http://evil.example")).await,
        Err(StatusCode::FORBIDDEN)
    );
    // Even the app's own origin is refused on /link: only non-browser clients connect there.
    assert_eq!(
        try_open(port, "/link", Some(&format!("http://127.0.0.1:{port}"))).await,
        Err(StatusCode::FORBIDDEN)
    );
    app.shutdown().await;
}

#[tokio::test]
async fn link_without_origin_header_is_accepted() {
    let app = start().await;
    let port = app.addr().port();
    assert_eq!(try_open(port, "/link", None).await, Ok(()));
    app.shutdown().await;
}

#[tokio::test]
async fn ui_with_foreign_origin_is_forbidden() {
    let app = start().await;
    let port = app.addr().port();
    assert_eq!(
        try_open(port, "/ui", Some("http://evil.example")).await,
        Err(StatusCode::FORBIDDEN)
    );
    assert_eq!(
        try_open(port, "/ui", Some("http://127.0.0.1:1")).await,
        Err(StatusCode::FORBIDDEN),
        "same host but another port is foreign"
    );
    assert_eq!(
        try_open(port, "/ui", Some("https://127.0.0.1")).await,
        Err(StatusCode::FORBIDDEN),
        "another scheme is foreign"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn ui_with_own_origin_is_accepted() {
    let app = start().await;
    let port = app.addr().port();
    assert_eq!(
        try_open(port, "/ui", Some(&format!("http://127.0.0.1:{port}"))).await,
        Ok(()),
        "http://127.0.0.1:{{port}} upgrades"
    );
    assert_eq!(
        try_open(port, "/ui", Some(&format!("http://localhost:{port}"))).await,
        Ok(()),
        "http://localhost:{{port}} upgrades"
    );
    assert_eq!(try_open(port, "/ui", None).await, Ok(()), "clients without Origin are allowed");
    app.shutdown().await;
}
