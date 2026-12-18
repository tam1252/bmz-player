//! Smoke tests of the public relay and the tool's use of it (docs/battle-public-relay.md).
//! The full acceptance tests (P1 to P29) are written separately.

mod common;

use bms_battle::ServerHandle;
use bms_battle::relay::{self, PublicConfig, RelayConfig};
use bms_battle::server::{self, AppOptions};
use common::{App, Ui, WAIT};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bms-battle-test-{name}-{}-{:x}",
        std::process::id(),
        bms_battle::random_u64()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

async fn ws(addr: std::net::SocketAddr, path: &str) -> Ws {
    let (ws, _) = timeout(WAIT, connect_async(format!("ws://{addr}{path}")))
        .await
        .expect("connect timed out")
        .expect("connect failed");
    ws
}

async fn ask(ws: &mut Ws, request: Value) -> Value {
    ws.send(Message::Text(request.to_string())).await.expect("send");
    loop {
        match timeout(WAIT, ws.next()).await.expect("timed out").expect("closed").expect("error") {
            Message::Text(text) => return serde_json::from_str(&text).expect("json"),
            _ => continue,
        }
    }
}

async fn start_public(dir: &Path, token: Option<&str>) -> ServerHandle {
    let mut cfg = PublicConfig::new(dir.to_path_buf());
    cfg.admin_token = token.map(str::to_string);
    let (handle, _) =
        relay::start_public("127.0.0.1:0".parse().expect("addr"), RelayConfig::default(), cfg)
            .await
            .expect("start public relay");
    handle
}

#[tokio::test]
async fn info_and_client_too_old_and_report_intake() {
    let dir = temp_dir("info");
    std::fs::write(dir.join("info.json"), r#"{"min_build":5,"latest_build":7,"notice":"hello"}"#)
        .expect("info file");
    let mut cfg = PublicConfig::new(dir.clone());
    cfg.info_file = Some(dir.join("info.json"));
    cfg.admin_token = Some("x".repeat(40));
    let (handle, control) =
        relay::start_public("127.0.0.1:0".parse().expect("addr"), RelayConfig::default(), cfg)
            .await
            .expect("start");
    let addr = handle.addr();

    let mut c = ws(addr, "/room").await;
    let info = ask(&mut c, json!({"type": "info"})).await;
    assert_eq!(info["type"], "info");
    assert_eq!(info["min_build"], 5);
    assert_eq!(info["notice"], "hello");
    let old = ask(
        &mut c,
        json!({"type":"create","protocol":1,"name":"a","client":{"app":"bmz-battle","build":4}}),
    )
    .await;
    assert_eq!(old, json!({"type":"error","code":"client_too_old"}));
    let ok = ask(&mut c, json!({"type":"create","protocol":1,"name":"a"})).await;
    assert_eq!(ok["type"], "created");

    // /report
    let mut r = ws(addr, "/report").await;
    let saved = ask(
        &mut r,
        json!({"type":"report","client":{"app":"bmz-battle","build":1},
               "report":{"schema":1,"kind":"session","session":"9f2c41d07a3be865",
                         "tool":{"build":1},"rounds":[{"checks":["aborted"]}]}}),
    )
    .await;
    let id = saved["id"].as_str().expect("id").to_string();
    assert!(id.starts_with("R-") && id.len() == 10);
    let mut bad = ws(addr, "/report").await;
    let err = ask(&mut bad, json!({"type":"report","report":{"schema":2,"kind":"session"}})).await;
    assert_eq!(err["code"], "bad_request");

    // /admin
    let mut a = ws(addr, "/admin").await;
    a.send(Message::Text(json!({"type":"auth","token":"x".repeat(40)}).to_string()))
        .await
        .expect("auth");
    let list = ask(&mut a, json!({"type":"list","after":null,"limit":500})).await;
    assert_eq!(list["items"][0]["id"], id.as_str());
    assert_eq!(list["items"][0]["checks"], json!(["aborted"]));
    let got = ask(&mut a, json!({"type":"get","id":id})).await;
    assert_eq!(got["item"]["report"]["session"], "9f2c41d07a3be865");
    let stats = ask(&mut a, json!({"type":"stats"})).await;
    assert!(stats["connections"].as_u64().is_some());

    control.flush_oplog();
    // The operations log never holds the loopback address.
    let log_dir = dir.join("relay");
    let mut text = String::new();
    for entry in std::fs::read_dir(&log_dir).expect("relay dir").flatten() {
        text.push_str(&std::fs::read_to_string(entry.path()).expect("log"));
    }
    assert!(text.contains("\"event\":\"start\"") && text.contains("\"event\":\"create\""));
    assert!(!text.contains("\"ip\":\"127"), "{text}");
    assert!(text.lines().filter(|l| l.contains("conn_open")).all(|l| l.contains("\"ip\":\"")));
    handle.shutdown().await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn admin_is_hidden_without_a_password_and_origin_is_refused() {
    let dir = temp_dir("admin");
    let handle = start_public(&dir, None).await;
    let url = format!("ws://{}/admin", handle.addr());
    assert!(connect_async(url).await.is_err(), "/admin must be 404 without a password");
    let mut request =
        tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(format!(
            "ws://{}/room",
            handle.addr()
        ))
        .expect("request");
    request.headers_mut().insert("Origin", "http://example.com".parse().expect("header"));
    assert!(connect_async(request).await.is_err(), "Origin must be refused");
    handle.shutdown().await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn tool_creates_on_the_public_relay_and_another_joins_with_the_code() {
    let dir = temp_dir("tool");
    let relay = start_public(&dir, None).await;
    let url = format!("ws://{}/room", relay.addr());

    let mut options = AppOptions::new(0);
    options.public_relays = vec![url.clone()];
    let host = server::start_app(options).await.expect("host app");
    let mut host_ui = Ui::connect(host.addr().port()).await;
    let state =
        host_ui.wait_for("public relay checked", |s| s["public_relay"]["state"] == "ok").await;
    assert_eq!(state["reports"]["available"], true);
    assert_eq!(state["prewarm"]["state"], "off");
    host_ui.send(json!({"type": "create_room"})).await;
    let state = host_ui.wait_for("room", |s| s["room"]["code"].is_string()).await;
    let code = state["room"]["code"].as_str().expect("code").to_string();
    assert_eq!(code.len(), 6);
    assert_eq!(state["room"]["invite"], code.as_str());
    assert_eq!(state["room"]["invite_scope"], "public_relay");

    let mut options = AppOptions::new(0);
    options.public_relays = vec!["ws://127.0.0.1:9/room".to_string(), url];
    let guest = server::start_app(options).await.expect("guest app");
    let mut guest_ui = Ui::connect(guest.addr().port()).await;
    guest_ui.send(json!({"type": "join_room", "code": code})).await;
    guest_ui.wait_for("guest in room", |s| s["room"]["peer"].is_object()).await;
    host_ui.wait_for("host sees guest", |s| s["room"]["peer"].is_object()).await;
    assert_eq!(host_ui.state["room"]["round"]["number"], 1, "{}", host_ui.state["room"]);

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn unreachable_public_relay_falls_back_and_empty_list_is_off() {
    let mut options = AppOptions::new(0);
    options.public_relays = vec!["ws://127.0.0.1:9/room".to_string()];
    options.embedded_relay_port = 0;
    let host = server::start_app(options).await.expect("app");
    let mut ui = Ui::connect(host.addr().port()).await;
    ui.wait_for("unreachable", |s| s["public_relay"]["state"] == "unreachable").await;
    ui.send(json!({"type": "create_room"})).await;
    let state = ui.wait_for("room", |s| s["room"]["code"].is_string()).await;
    assert_eq!(state["room"]["invite_scope"], "lan");
    host.shutdown().await;

    let app = App::start(3000).await;
    assert_eq!(app.ui.state["public_relay"]["state"], "off");
    assert_eq!(app.ui.state["reports"]["available"], false);
    app.shutdown().await;
    let _ = Duration::from_secs(0);
}

#[tokio::test]
async fn the_tool_pings_the_relay_while_connected() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("ws://{}/room", listener.local_addr().expect("addr"));
    let pings = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = pings.clone();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut ws = tokio_tungstenite::accept_async(stream).await.expect("handshake");
        while let Some(Ok(message)) = ws.next().await {
            match message {
                Message::Ping(_) => {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                Message::Text(text) if text.contains("\"create\"") => {
                    let _ = ws
                        .send(Message::Text(json!({"type":"created","room":"K7M2QX"}).to_string()))
                        .await;
                }
                _ => {}
            }
        }
    });
    let mut options = AppOptions::new(0);
    options.relay_ping_interval = Duration::from_millis(100);
    let app = server::start_app(options).await.expect("app");
    let mut ui = Ui::connect(app.addr().port()).await;
    ui.send(json!({"type": "set_config", "relay_url": url})).await;
    ui.send(json!({"type": "create_room"})).await;
    ui.wait_for("room", |s| s["room"]["code"] == "K7M2QX").await;
    tokio::time::sleep(Duration::from_millis(650)).await;
    let seen = pings.load(std::sync::atomic::Ordering::SeqCst);
    assert!((4..=7).contains(&seen), "pings seen: {seen}");
    app.shutdown().await;
}
