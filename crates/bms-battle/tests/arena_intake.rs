//! B30 and B31 of docs/battle-arena.md section 15.8: the public relay takes the records of arena
//! rooms (`schema` 2) and lists them with every engine and the room size; `reports summary`
//! counts them by kind and by the engines of the room. The relay is in-process; every wait has
//! a timeout.

use bms_battle::relay::{self, PublicConfig, RelayConfig};
use bms_battle::reports_cli::{PullOptions, pull, summary};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

const TOKEN: &str = "0123456789abcdefghijklmnopqrstuv";

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bmz-arena-intake-{name}-{}-{:x}",
        std::process::id(),
        bms_battle::random_u64()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// Sends `report` to `/report` and returns the server's answer.
async fn send(addr: std::net::SocketAddr, report: Value) -> Value {
    let (mut ws, _) = timeout(Duration::from_secs(5), connect_async(format!("ws://{addr}/report")))
        .await
        .expect("connect timed out")
        .expect("connect");
    let frame = json!({
        "type": "report",
        "client": {"app": "bmz-battle", "build": 1},
        "report": report,
    });
    ws.send(Message::Text(frame.to_string())).await.expect("send");
    let reply = timeout(Duration::from_secs(10), ws.next())
        .await
        .expect("timed out")
        .expect("closed")
        .expect("error");
    let Message::Text(text) = reply else { panic!("not text: {reply:?}") };
    serde_json::from_str(&text).expect("json")
}

fn index_lines(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("reports").join("index.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// A record of an arena room: the own player and `peers` (engines), `rounds` with the marks.
fn arena(
    kind: &str,
    session: &str,
    own: &str,
    peers: &[Option<&str>],
    checks: &[&[&str]],
) -> Value {
    json!({
        "schema": 2,
        "kind": kind,
        "session": session,
        "tool": {"build": 1},
        "player": {"engine": own},
        "peers": peers.iter().enumerate().map(|(i, e)| json!({"seat": i + 2, "engine": e})).collect::<Vec<_>>(),
        "connection": {"capacity": peers.len() + 1, "seat": 1},
        "rounds": checks.iter().map(|c| json!({"checks": c})).collect::<Vec<_>>(),
    })
}

/// A record of a room for two (`schema` 1).
fn duel(kind: &str, session: &str, own: &str, peer: &str) -> Value {
    json!({
        "schema": 1, "kind": kind, "session": session, "tool": {"build": 1},
        "player": {"engine": own}, "peer": {"engine": peer},
        "rounds": [{"checks": ["aborted"]}],
    })
}

async fn public_relay(data: &Path) -> bms_battle::ServerHandle {
    let mut cfg = PublicConfig::new(data.to_path_buf());
    cfg.admin_token = Some(TOKEN.to_string());
    let (handle, _) =
        relay::start_public("127.0.0.1:0".parse().expect("addr"), RelayConfig::default(), cfg)
            .await
            .expect("start public relay");
    handle
}

/// B30: `schema` 2 `arena_session` and `manual` are saved and listed with every engine and the
/// room size; `schema` 1 is as before (two engines, no `capacity`); the other combinations are
/// `bad_request`; the size limits are the ones of `session` and `manual`.
#[tokio::test]
async fn b30_the_relay_takes_arena_records_and_lists_every_engine_and_the_capacity() {
    let data = temp_dir("b30");
    let relay = public_relay(&data).await;
    let addr = relay.addr();

    let reply = send(
        addr,
        arena(
            "arena_session",
            "0000000000000001",
            "bmz",
            &[Some("lr2"), None, Some("bmz")],
            &[&["member_left", "aborted"], &["aborted"]],
        ),
    )
    .await;
    assert_eq!(reply["type"], "saved", "{reply}");
    let mut manual = arena("manual", "0000000000000002", "bmz", &[Some("bmz"), Some("lr2")], &[]);
    manual["comment"] = json!("something happened");
    assert_eq!(send(addr, manual).await["type"], "saved");
    assert_eq!(
        send(addr, duel("session", "0000000000000003", "bmz", "lr2")).await["type"],
        "saved"
    );
    assert_eq!(send(addr, duel("manual", "0000000000000004", "lr2", "lr2")).await["type"], "saved");

    let lines = index_lines(&data);
    assert_eq!(lines.len(), 4, "{lines:?}");
    let first = &lines[0];
    assert_eq!(first["kind"], "arena_session");
    assert_eq!(
        first["engines"],
        json!(["bmz", "lr2", null, "bmz"]),
        "own player first, then peers"
    );
    assert_eq!(first["capacity"], 4);
    assert_eq!(first["checks"], json!(["aborted", "member_left"]), "all rounds, sorted, once");
    assert_eq!(first["has_comment"], false);
    let second = &lines[1];
    assert_eq!(second["kind"], "manual");
    assert_eq!(second["engines"], json!(["bmz", "bmz", "lr2"]));
    assert_eq!(second["capacity"], 3);
    assert_eq!(second["has_comment"], true);
    // `schema` 1: two engines, and no `capacity` at all.
    for (line, engines) in [(&lines[2], json!(["bmz", "lr2"])), (&lines[3], json!(["lr2", "lr2"]))]
    {
        assert_eq!(line["engines"], engines, "{line}");
        assert!(line.get("capacity").is_none(), "{line}");
    }

    // What is not taken.
    let rejected = [
        ("schema 2 session", {
            let mut r = arena("session", "0000000000000005", "bmz", &[Some("bmz")], &[]);
            r["schema"] = json!(2);
            r
        }),
        ("schema 3 arena_session", {
            let mut r = arena("arena_session", "0000000000000006", "bmz", &[Some("bmz")], &[]);
            r["schema"] = json!(3);
            r
        }),
        ("schema 1 arena_session", {
            let mut r = arena("arena_session", "0000000000000007", "bmz", &[Some("bmz")], &[]);
            r["schema"] = json!(1);
            r
        }),
        ("schema 2 unknown kind", arena("other", "0000000000000008", "bmz", &[Some("bmz")], &[])),
        ("no schema", {
            let mut r = duel("session", "0000000000000009", "bmz", "bmz");
            r.as_object_mut().expect("object").remove("schema");
            r
        }),
    ];
    for (what, report) in rejected {
        let reply = send(addr, report).await;
        assert_eq!(reply["code"], "bad_request", "{what}: {reply}");
    }
    assert_eq!(index_lines(&data).len(), 4, "nothing of the rejected was stored");

    // The sizes: an `arena_session` is cut at 256 KiB like a `session`; a `manual` takes 1 MiB.
    let padded = |kind: &str, bytes: usize| {
        let mut r = arena(kind, "000000000000000a", "bmz", &[Some("bmz")], &[]);
        r["log"] = json!("x".repeat(bytes));
        r
    };
    let reply = send(addr, padded("arena_session", 300 * 1024)).await;
    assert_eq!(reply["code"], "too_large", "{reply}");
    assert_eq!(send(addr, padded("arena_session", 200 * 1024)).await["type"], "saved");
    assert_eq!(send(addr, padded("manual", 600 * 1024)).await["type"], "saved");
    let reply = send(addr, padded("manual", 1100 * 1024)).await;
    assert_eq!(reply["code"], "too_large", "{reply}");

    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(data);
}

/// The rows of one table of the summary: `key -> count`.
fn table(text: &str, title: &str) -> BTreeMap<String, usize> {
    text.lines()
        .skip_while(|line| *line != title)
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter_map(|line| {
            let (key, count) = line.trim().rsplit_once(' ')?;
            Some((key.trim().to_string(), count.parse().ok()?))
        })
        .collect()
}

/// B31: `reports summary` counts the records by kind and by the engines of the players of the
/// room, whatever their number and order.
#[tokio::test]
async fn b31_summary_counts_arena_records_by_kind_and_by_engines() {
    let data = temp_dir("b31-data");
    let relay = public_relay(&data).await;
    let addr = relay.addr();
    let a = arena(
        "arena_session",
        "0000000000000001",
        "bmz",
        &[Some("lr2"), Some("bmz"), Some("bmz")],
        &[&["aborted"]],
    );
    // The same players in another order.
    let b = arena(
        "arena_session",
        "0000000000000002",
        "lr2",
        &[Some("bmz"), Some("bmz"), Some("bmz")],
        &[&["member_left"]],
    );
    let c = arena("arena_session", "0000000000000003", "bmz", &[Some("bmz"), Some("bmz")], &[]);
    let mut m = arena("manual", "0000000000000004", "bmz", &[Some("bmz"), Some("bmz")], &[]);
    m["comment"] = json!("a manual report of an arena room");
    for report in [a, b, c, m, duel("session", "0000000000000005", "lr2", "bmz")] {
        assert_eq!(send(addr, report).await["type"], "saved");
    }

    let token_dir = temp_dir("b31-token");
    let token_file = token_dir.join("admin-token.txt");
    std::fs::write(&token_file, TOKEN).expect("token file");
    let out = temp_dir("b31-out");
    let options = PullOptions {
        server: format!("ws://{addr}/admin"),
        token_file,
        out: out.clone(),
        relay_log_days: 1,
    };
    assert_eq!(pull(&options).await.expect("pull").reports, 5);

    let mut text = Vec::new();
    summary(&out, None, &mut text).expect("summary");
    let text = String::from_utf8(text).expect("utf8");
    assert!(text.contains("reports: 5"), "{text}");
    let kinds = table(&text, "by kind");
    assert_eq!(
        kinds,
        BTreeMap::from([
            ("arena_session".to_string(), 3),
            ("manual".to_string(), 1),
            ("session".to_string(), 1),
        ]),
        "{text}"
    );
    let engines = table(&text, "by engines");
    assert_eq!(
        engines,
        BTreeMap::from([
            ("bmz + bmz + bmz".to_string(), 2),
            ("bmz + bmz + bmz + lr2".to_string(), 2),
            ("bmz + lr2".to_string(), 1),
        ]),
        "{text}"
    );
    let checks = table(&text, "by check");
    assert_eq!(checks["aborted"], 2, "{text}");
    assert_eq!(checks["member_left"], 1, "{text}");

    relay.shutdown().await;
    for dir in [data, token_dir, out] {
        let _ = std::fs::remove_dir_all(dir);
    }
}
