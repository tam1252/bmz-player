//! P29 of docs/battle-public-relay.md section 13: `reports pull` takes only what is new on the
//! second run, and `reports summary` counts what was taken. The public relay is in-process with
//! an admin password; the password is read from a file (with a byte order mark, as Notepad
//! writes it). Every wait has a timeout.

use bms_battle::relay::{self, PublicConfig, RelayConfig};
use bms_battle::reports_cli::{PullOptions, pull, summary};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

const TOKEN: &str = "0123456789abcdefghijklmnopqrstuv";

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bmz-cli-{name}-{}-{:x}",
        std::process::id(),
        bms_battle::random_u64()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// Stores one session report through `/report` and returns its number.
async fn store(addr: std::net::SocketAddr, session: &str) -> String {
    let (mut ws, _) = timeout(Duration::from_secs(5), connect_async(format!("ws://{addr}/report")))
        .await
        .expect("connect timed out")
        .expect("connect");
    let frame = json!({
        "type": "report",
        "client": {"app": "bmz-battle", "build": 1},
        "report": {"schema": 1, "kind": "session", "session": session, "tool": {"build": 1},
                   "rounds": [{"checks": ["aborted"]}]},
    });
    ws.send(Message::Text(frame.to_string())).await.expect("send");
    let reply = timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("timed out")
        .expect("closed")
        .expect("error");
    let Message::Text(text) = reply else { panic!("not text: {reply:?}") };
    let value: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(value["type"], "saved", "{value}");
    value["id"].as_str().expect("id").to_string()
}

fn pull_options(server: &str, token_file: &Path, out: &Path) -> PullOptions {
    PullOptions {
        server: server.to_string(),
        token_file: token_file.to_path_buf(),
        out: out.to_path_buf(),
        relay_log_days: 3,
    }
}

/// P29: a second pull takes only what came after the first; the summary counts what is there.
#[tokio::test]
async fn p29_second_pull_takes_only_new_records_and_summary_counts_them() {
    let data = temp_dir("data");
    let mut cfg = PublicConfig::new(data.clone());
    cfg.admin_token = Some(TOKEN.to_string());
    let (handle, _) =
        relay::start_public("127.0.0.1:0".parse().expect("addr"), RelayConfig::default(), cfg)
            .await
            .expect("start public relay");
    let addr = handle.addr();
    let server = format!("ws://{addr}/admin");

    let token_dir = temp_dir("token");
    let token_file = token_dir.join("admin-token.txt");
    std::fs::write(&token_file, format!("{}{TOKEN}\r\n", '\u{feff}')).expect("token file");
    let out = temp_dir("out");

    for session in ["0000000000000001", "0000000000000002", "0000000000000003"] {
        store(addr, session).await;
    }
    let first = pull(&pull_options(&server, &token_file, &out)).await.expect("first pull");
    assert_eq!(first.reports, 3, "the first pull takes all three");
    let index = std::fs::read_to_string(out.join("index.jsonl")).expect("index");
    assert_eq!(index.lines().count(), 3);
    assert!(out.join(".cursor").is_file(), "the cursor is kept");

    let mut later = Vec::new();
    for session in ["0000000000000004", "0000000000000005"] {
        later.push(store(addr, session).await);
    }
    let second = pull(&pull_options(&server, &token_file, &out)).await.expect("second pull");
    assert_eq!(second.reports, 2, "the second pull takes only the two new ones");
    let index = std::fs::read_to_string(out.join("index.jsonl")).expect("index");
    let ids: Vec<String> = index
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).expect("json"))
        .map(|v| v["id"].as_str().expect("id").to_string())
        .collect();
    assert_eq!(ids.len(), 5, "five lines, none twice");
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), 5, "no number is listed twice");
    for id in &later {
        assert!(ids.contains(id), "{id} is in the index");
        let found = std::fs::read_dir(out.join("reports"))
            .expect("reports dir")
            .flatten()
            .any(|day| day.path().join(format!("{id}.json")).is_file());
        assert!(found, "{id} is stored under reports/");
    }

    let third = pull(&pull_options(&server, &token_file, &out)).await.expect("third pull");
    assert_eq!(third.reports, 0, "nothing is new");

    let mut text = Vec::new();
    summary(&out, None, &mut text).expect("summary");
    let text = String::from_utf8(text).expect("utf8");
    assert!(text.contains("reports: 5"), "the summary counts five: {text}");
    assert!(text.contains("reports: 5") && text.matches("aborted").count() >= 1, "{text}");

    handle.shutdown().await;
    for dir in [data, token_dir, out] {
        let _ = std::fs::remove_dir_all(dir);
    }
}
