//! P21, P22, P24 to P27 of docs/battle-public-relay.md section 13: when records are sent, what
//! they hold, the pending folder, the report the user sends, the size limits, and the log file.
//! Two tools play one round through a public relay (or a plain relay for the room, when the
//! reports must go to a relay that is stopped). Every wait has a timeout.

mod common;

use bms_battle::ServerHandle;
use bms_battle::logging::{LogHub, Secret};
use bms_battle::relay::{self, PublicConfig, RelayConfig};
use bms_battle::server::{self, AppOptions};
use common::{FakeBmz, Ui, chart, phase};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

const WAIT: Duration = Duration::from_secs(10);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bmz-flow-{name}-{}-{:x}",
        std::process::id(),
        bms_battle::random_u64()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// A public relay that keeps its records in `dir`. Returns its `/room` address.
async fn live_relay(dir: &Path) -> (ServerHandle, String) {
    let cfg = PublicConfig::new(dir.to_path_buf());
    let (handle, _) =
        relay::start_public("127.0.0.1:0".parse().expect("addr"), RelayConfig::default(), cfg)
            .await
            .expect("start public relay");
    let url = format!("ws://{}/room", handle.addr());
    (handle, url)
}

/// A plain relay (no records). Returns its `/room` address.
async fn plain_relay() -> (ServerHandle, String) {
    let handle = relay::start("127.0.0.1:0".parse().expect("addr")).await.expect("start relay");
    let url = format!("ws://{}/room", handle.addr());
    (handle, url)
}

/// The address of a port where nothing listens.
fn dead_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    format!("ws://127.0.0.1:{port}/room")
}

/// Options of a tool: the public list, its folder (`reports-pending/`, saved files) and the
/// consent. The tunnel and the embedded relay are kept out of the way.
fn options(list: Vec<String>, app_dir: &Path, consent: &str) -> AppOptions {
    let mut options = AppOptions::new(0);
    options.public_relays = list;
    options.app_dir = Some(app_dir.to_path_buf());
    options.session.go_delay_ms = 200;
    options.embedded_relay_port = 0;
    options.tunnel_probe = false;
    options.config.tunnel = "off".to_string();
    options.config.reports = consent.to_string();
    options
}

struct Player {
    handle: ServerHandle,
    ui: Ui,
    bmz: FakeBmz,
}

async fn player(options: AppOptions, _dir: PathBuf) -> Player {
    let handle = server::start_app(options).await.expect("start tool");
    let port = handle.addr().port();
    let ui = Ui::connect(port).await;
    let bmz = FakeBmz::connect(port).await;
    Player { handle, ui, bmz }
}

async fn stop(player: Player) {
    let Player { handle, ui, bmz } = player;
    drop(ui);
    drop(bmz);
    handle.shutdown().await;
}

/// Both tools play one round to its end in the room `host` creates. Returns the room code.
async fn play_round(host: &mut Player, guest: &mut Player) -> String {
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;
    host.ui.send(json!({"type": "create_room"})).await;
    let state = host.ui.wait_for("room code", |s| s["room"]["code"].is_string()).await;
    let code = state["room"]["code"].as_str().expect("code").to_string();
    guest.ui.send(json!({"type": "join_room", "code": code})).await;
    host.ui.wait_for("peer", |s| s["room"]["peer"].is_object()).await;
    guest.ui.wait_for("peer", |s| s["room"]["peer"].is_object()).await;
    host.ui.wait_for("candidate", |s| s["room"]["candidate"]["sha256"].is_string()).await;
    host.ui.send(json!({"type": "propose"})).await;
    host.ui.wait_for("proposed", |s| phase(s) == "proposed").await;
    host.bmz.answer_query(true).await;
    guest.bmz.answer_query(true).await;
    host.ui.wait_for("confirm", |s| phase(s) == "confirm").await;
    guest.ui.wait_for("confirm", |s| phase(s) == "confirm").await;
    host.ui.send(json!({"type": "ready", "ready": true})).await;
    guest.ui.send(json!({"type": "ready", "ready": true})).await;
    host.bmz.play_out(1, &[0, 0, 1, 2]).await;
    guest.bmz.play_out(1, &[0, 1, 2, 3]).await;
    host.ui.wait_for("finished", |s| phase(s) == "finished").await;
    guest.ui.wait_for("finished", |s| phase(s) == "finished").await;
    code
}

async fn leave_both(host: &mut Player, guest: &mut Player) {
    host.ui.send(json!({"type": "leave_room"})).await;
    guest.ui.send(json!({"type": "leave_room"})).await;
}

/// The lines of `reports/index.jsonl` in `dir` (empty when there is none).
fn index_lines(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("reports").join("index.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Waits until `dir` holds at least `n` index lines; returns them.
async fn wait_lines(dir: &Path, n: usize) -> Vec<Value> {
    let deadline = Instant::now() + WAIT;
    loop {
        let lines = index_lines(dir);
        if lines.len() >= n {
            return lines;
        }
        assert!(Instant::now() < deadline, "records did not arrive: {lines:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Every file below `dir` joined as text.
fn all_text(dir: &Path) -> String {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    out.push(path);
                }
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, &mut files);
    files
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The pending files of a tool (`reports-pending/`).
fn pending_files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir.join("reports-pending"))
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

fn attempts_of(path: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value.get("attempts").and_then(Value::as_u64)
}

/// Waits until the pending file counts `n` failed sends.
async fn wait_attempts(file: &Path, n: u64) {
    // A send to a closed port takes about two seconds on this machine.
    let deadline = Instant::now() + Duration::from_secs(30);
    while attempts_of(file) != Some(n) {
        assert!(
            Instant::now() < deadline,
            "the failure count is {:?}, not {n}; file: {:?}",
            attempts_of(file),
            std::fs::read_to_string(file).map(|t| t.chars().take(120).collect::<String>())
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Waits until `pred` holds for the pending files of `dir`.
async fn wait_pending(dir: &Path, what: &str, pred: impl Fn(&[PathBuf]) -> bool) {
    let deadline = Instant::now() + WAIT;
    loop {
        let files = pending_files(dir);
        if pred(&files) {
            return;
        }
        assert!(Instant::now() < deadline, "{what}: pending files {files:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// ----- P21 ------------------------------------------------------------------------------------

/// P21: with consent "ask" or "off", a round and leaving the room send nothing to `/report`.
#[tokio::test]
async fn p21_ask_and_off_send_no_record_after_a_round() {
    for consent in ["ask", "off"] {
        let relay_dir = temp_dir("p21-relay");
        let (relay, url) = live_relay(&relay_dir).await;
        let (dh, dg) = (temp_dir("p21-h"), temp_dir("p21-g"));
        let mut host = player(options(vec![url.clone()], &dh, consent), dh.clone()).await;
        let mut guest = player(options(vec![url], &dg, consent), dg.clone()).await;
        // Without this, the host's `finished` is passed on at once: its screen is still the
        // select screen (the fake BMZ does not send `play`), so the next round starts.
        host.ui.send(json!({"type": "set_config", "auto_flow": false})).await;
        guest.ui.send(json!({"type": "set_config", "auto_flow": false})).await;
        host.ui.wait_for("auto_flow off", |s| s["config"]["auto_flow"] == false).await;
        guest.ui.wait_for("auto_flow off", |s| s["config"]["auto_flow"] == false).await;
        play_round(&mut host, &mut guest).await;
        leave_both(&mut host, &mut guest).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(index_lines(&relay_dir).is_empty(), "consent {consent}: nothing reaches /report");
        assert!(
            pending_files(&dh).is_empty() && pending_files(&dg).is_empty(),
            "consent {consent}"
        );
        stop(host).await;
        stop(guest).await;
        relay.shutdown().await;
        for dir in [relay_dir, dh, dg] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

// ----- P22 ------------------------------------------------------------------------------------

/// P22: with consent "on", each tool sends one record on leaving; both have the same session
/// number; names and the folder of the tool are in no stored file, even when a log line holds
/// them.
#[tokio::test]
async fn p22_on_sends_one_record_per_tool_with_names_and_paths_removed() {
    let relay_dir = temp_dir("p22-relay");
    let (relay, url) = live_relay(&relay_dir).await;
    let (dh, dg) = (temp_dir("p22-h"), temp_dir("p22-g"));
    let hub_host = LogHub::new(Some(dh.join("bms-battle.log")));
    let mut host_options = options(vec![url.clone()], &dh, "on");
    host_options.log_hub = Some(hub_host.clone());
    let mut host = player(host_options, dh.clone()).await;
    let mut guest = player(options(vec![url], &dg, "on"), dg.clone()).await;
    host.ui.send(json!({"type": "set_config", "auto_flow": false, "name": "zxqhostname"})).await;
    guest.ui.send(json!({"type": "set_config", "auto_flow": false, "name": "yxqguestname"})).await;
    host.ui.wait_for("name", |s| s["config"]["name"] == "zxqhostname").await;
    guest.ui.wait_for("name", |s| s["config"]["name"] == "yxqguestname").await;
    // A log line that holds both names, written while the room is open.
    tracing::subscriber::with_default(hub_host.subscriber(), || {
        tracing::warn!(target: "bms_battle::session", "peer zxqhostname met yxqguestname");
    });

    play_round(&mut host, &mut guest).await;
    leave_both(&mut host, &mut guest).await;
    let lines = wait_lines(&relay_dir, 2).await;
    assert_eq!(lines[0]["session"], lines[1]["session"], "both records share the session number");
    assert!(lines.iter().all(|l| l["kind"] == "session"));
    let stored = all_text(&relay_dir.join("reports"));
    // The records are written when the room is gone; the peer's name must still be hidden there
    // (section 7.3: the names of both sides are replaced before a log line is stored).
    for name in ["zxqhostname", "yxqguestname"] {
        assert!(!stored.contains(name), "{name} is in a stored record");
    }
    let folder = dh.display().to_string().replace('\\', "\\\\");
    assert!(!stored.contains(&folder), "the folder of the tool leaked");
    assert!(stored.contains("<name>"), "the log line keeps its place with the names hidden");
    wait_pending(&dh, "host pending sent", |f| f.is_empty()).await;
    wait_pending(&dg, "guest pending sent", |f| f.is_empty()).await;

    stop(host).await;
    stop(guest).await;
    relay.shutdown().await;
    for dir in [relay_dir, dh, dg] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// ----- P24 ------------------------------------------------------------------------------------

/// P24: a record that cannot be sent stays in `reports-pending/`; the next start sends it and
/// removes the file. Three failures remove it.
#[tokio::test]
async fn p24_unsent_record_waits_in_pending_and_goes_on_the_next_start() {
    let (dh, dg) = (temp_dir("p24-h"), temp_dir("p24-g"));
    let (room, room_url) = plain_relay().await;
    // Round 1: the room is on a plain relay, the records go to a stopped public relay.
    let mut host = player(options(vec![dead_url()], &dh, "on"), dh.clone()).await;
    let mut guest = player(options(vec![dead_url()], &dg, "on"), dg.clone()).await;
    host.ui
        .send(json!({"type": "set_config", "auto_flow": false, "relay_url": room_url.clone()}))
        .await;
    guest
        .ui
        .send(json!({"type": "set_config", "auto_flow": false, "relay_url": room_url.clone()}))
        .await;
    play_round(&mut host, &mut guest).await;
    leave_both(&mut host, &mut guest).await;
    wait_pending(&dh, "host record waits", |f| f.len() == 1).await;
    wait_pending(&dg, "guest record waits", |f| f.len() == 1).await;
    let file = pending_files(&dh)[0].clone();
    let deadline = Instant::now() + WAIT;
    while attempts_of(&file) != Some(1) {
        assert!(Instant::now() < deadline, "one failure is counted");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    stop(host).await;
    stop(guest).await;
    room.shutdown().await;

    // Start again with a live public relay: the records are sent and the files removed.
    let relay_dir = temp_dir("p24-relay");
    let (relay, url) = live_relay(&relay_dir).await;
    let host = player(options(vec![url.clone()], &dh, "on"), dh.clone()).await;
    let guest = player(options(vec![url], &dg, "on"), dg.clone()).await;
    let lines = wait_lines(&relay_dir, 2).await;
    assert_eq!(lines[0]["session"], lines[1]["session"]);
    wait_pending(&dh, "host pending removed", |f| f.is_empty()).await;
    wait_pending(&dg, "guest pending removed", |f| f.is_empty()).await;
    stop(host).await;
    stop(guest).await;
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(&relay_dir);

    // Three failures remove the file: the first failure was the round's; two more starts fail.
    let (dead_h, dead_g) = (temp_dir("p24-dead-h"), temp_dir("p24-dead-g"));
    let (room, room_url) = plain_relay().await;
    let mut host = player(options(vec![dead_url()], &dead_h, "on"), dead_h.clone()).await;
    let mut guest = player(options(vec![dead_url()], &dead_g, "on"), dead_g.clone()).await;
    host.ui
        .send(json!({"type": "set_config", "auto_flow": false, "relay_url": room_url.clone()}))
        .await;
    guest.ui.send(json!({"type": "set_config", "auto_flow": false, "relay_url": room_url})).await;
    play_round(&mut host, &mut guest).await;
    leave_both(&mut host, &mut guest).await;
    wait_pending(&dead_h, "first failure", |f| f.len() == 1).await;
    let file = pending_files(&dead_h)[0].clone();
    wait_attempts(&file, 1).await;
    stop(host).await;
    stop(guest).await;
    // Start 1: the send fails again (second failure). Start 2: the third failure removes it.
    let again = player(options(vec![dead_url()], &dead_h, "on"), dead_h.clone()).await;
    wait_attempts(&file, 2).await;
    stop(again).await;
    let again = player(options(vec![dead_url()], &dead_h, "on"), dead_h.clone()).await;
    wait_pending(&dead_h, "third failure removes the file", |f| f.is_empty()).await;
    stop(again).await;
    room.shutdown().await;
    for dir in [dh, dg, dead_h, dead_g] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// P24: changing consent to "off" removes the waiting records.
#[tokio::test]
async fn p24_turning_consent_off_removes_the_waiting_records() {
    let dh = temp_dir("p24-off");
    let dg = temp_dir("p24-off-g");
    let (room, room_url) = plain_relay().await;
    let mut host = player(options(vec![dead_url()], &dh, "on"), dh.clone()).await;
    let mut guest = player(options(vec![dead_url()], &dg, "on"), dg.clone()).await;
    host.ui
        .send(json!({"type": "set_config", "auto_flow": false, "relay_url": room_url.clone()}))
        .await;
    guest.ui.send(json!({"type": "set_config", "auto_flow": false, "relay_url": room_url})).await;
    play_round(&mut host, &mut guest).await;
    leave_both(&mut host, &mut guest).await;
    wait_pending(&dh, "record waits", |f| f.len() == 1).await;
    host.ui.send(json!({"type": "set_config", "reports": "off"})).await;
    host.ui.wait_for("consent off", |s| s["reports"]["consent"] == "off").await;
    wait_pending(&dh, "consent off removes the records", |f| f.is_empty()).await;
    stop(host).await;
    stop(guest).await;
    room.shutdown().await;
    for dir in [dh, dg] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// ----- P25 ------------------------------------------------------------------------------------

/// A second connection to `/ui` that keeps the messages that are not state snapshots (the
/// `report_preview` answer is sent to every UI connection).
struct Feed {
    rx: tokio::sync::mpsc::UnboundedReceiver<Value>,
}

impl Feed {
    async fn connect(port: u16) -> Feed {
        let (mut ws, _) = connect_async(format!("ws://127.0.0.1:{port}/ui")).await.expect("ui");
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(message)) = ws.next().await {
                if let Message::Text(text) = message
                    && let Ok(value) = serde_json::from_str::<Value>(&text)
                    && tx.send(value).is_err()
                {
                    break;
                }
            }
        });
        Feed { rx }
    }

    async fn until(&mut self, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        loop {
            let value = tokio::time::timeout(WAIT, self.rx.recv())
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
                .expect("ui closed");
            if pred(&value) {
                return value;
            }
        }
    }
}

/// P25: the preview is what is sent (without `comment` and `contact`); the number is shown.
#[tokio::test]
async fn p25_preview_is_what_is_sent_and_the_number_is_shown() {
    let relay_dir = temp_dir("p25-relay");
    let (relay, url) = live_relay(&relay_dir).await;
    let dir = temp_dir("p25-tool");
    let mut tool = player(options(vec![url], &dir, "ask"), dir.clone()).await;
    let mut feed = Feed::connect(tool.handle.addr().port()).await;

    tool.ui.send(json!({"type": "preview_report"})).await;
    let message = feed.until("report_preview", |v| v["type"] == "report_preview").await;
    let preview: Value =
        serde_json::from_str(message["json"].as_str().expect("json")).expect("json");
    assert!(preview.get("comment").is_none() && preview.get("contact").is_none());

    tool.ui.send(json!({"type": "send_report", "comment": "テスト本文です", "contact": "tester-contact"})).await;
    let state = tool.ui.wait_for("sent", |s| s["reports"]["manual"]["state"] == "sent").await;
    let id = state["reports"]["manual"]["id"].as_str().expect("id").to_string();
    assert!(id.starts_with("R-") && id.len() == 10, "number {id}");

    let stored = std::fs::read_dir(relay_dir.join("reports"))
        .expect("reports dir")
        .flatten()
        .map(|d| d.path())
        .filter(|p| p.is_dir())
        .find_map(|day| std::fs::read_to_string(day.join(format!("{id}.json"))).ok())
        .expect("stored file");
    let stored: Value = serde_json::from_str(&stored).expect("json");
    assert_eq!(stored["report"]["comment"], "テスト本文です");
    assert_eq!(stored["report"]["contact"], "tester-contact");
    let mut sent = stored["report"].clone();
    sent.as_object_mut().expect("object").remove("comment");
    sent.as_object_mut().expect("object").remove("contact");
    assert_eq!(sent, preview, "the preview is what the server received");

    stop(tool).await;
    relay.shutdown().await;
    for d in [relay_dir, dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// P25: a report that cannot be sent is saved to a file next to the executable; when that fails
/// `file_error` is set.
#[tokio::test]
async fn p25_unsent_report_can_be_saved_to_a_file() {
    let dir = temp_dir("p25-file");
    let mut tool = player(options(vec![dead_url()], &dir, "ask"), dir.clone()).await;
    tool.ui.send(json!({"type": "send_report", "comment": "x", "contact": ""})).await;
    tool.ui.wait_for("failed", |s| s["reports"]["manual"]["state"] == "failed").await;
    tool.ui
        .send(json!({"type": "save_report_file", "comment": "saved words", "contact": ""}))
        .await;
    let state = tool.ui.wait_for("file", |s| s["reports"]["manual"]["file"].is_string()).await;
    let path = PathBuf::from(state["reports"]["manual"]["file"].as_str().expect("file"));
    assert!(path.starts_with(&dir), "the file is next to the executable: {path:?}");
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("saved file")).expect("json");
    assert_eq!(saved["comment"], "saved words");
    assert_eq!(saved["kind"], "manual");
    stop(tool).await;
    let _ = std::fs::remove_dir_all(dir);
}

/// P25: a folder that cannot be written gives `file_error`.
#[tokio::test]
async fn p25_file_error_when_the_folder_cannot_be_written() {
    let dir = temp_dir("p25-missing").join("no-such-folder");
    let mut tool = player(options(vec![dead_url()], &dir, "ask"), dir.clone()).await;
    tool.ui.send(json!({"type": "save_report_file", "comment": "x", "contact": ""})).await;
    let state =
        tool.ui.wait_for("file error", |s| s["reports"]["manual"]["file_error"] == true).await;
    assert!(state["reports"]["manual"]["file"].is_null());
    stop(tool).await;
}

// ----- P26 ------------------------------------------------------------------------------------

const KIB: usize = 1024;

/// P26: a manual report made of a long log is kept within 900 KiB, the debug log is cut and the
/// newest 200 warnings stay.
#[tokio::test]
async fn p26_manual_report_stays_within_its_size_and_cuts_the_debug_log_first() {
    let relay_dir = temp_dir("p26-relay");
    let (relay, url) = live_relay(&relay_dir).await;
    let dir = temp_dir("p26-tool");
    let hub = LogHub::new(None);
    let mut options = options(vec![url], &dir, "ask");
    options.log_hub = Some(hub.clone());
    let mut tool = player(options, dir.clone()).await;
    tracing::subscriber::with_default(hub.subscriber(), || {
        for i in 0..2000 {
            tracing::warn!(target: "bms_battle::session", "line {i:04} {}", "x".repeat(1000));
        }
    });

    let mut feed = Feed::connect(tool.handle.addr().port()).await;
    tool.ui.send(json!({"type": "preview_report"})).await;
    let message = feed.until("report_preview", |v| v["type"] == "report_preview").await;
    let text = message["json"].as_str().expect("json");
    let preview: Value = serde_json::from_str(text).expect("json");
    // The text shown is indented; the report that is sent is compact and keeps the limit.
    let sent_size = serde_json::to_string(&preview).expect("compact").len();
    assert!(sent_size <= 900 * KIB, "the report that is sent is {sent_size} bytes");
    let debug_len = preview["debug_log"].as_array().map_or(0, Vec::len);
    assert!(debug_len < 2000, "the debug log was cut: {debug_len} lines");
    assert_eq!(preview["log"].as_array().map_or(0, Vec::len), 200, "the warnings keep 200 lines");
    assert!(
        preview["log"]
            .as_array()
            .and_then(|l| l.last())
            .is_some_and(|l| l["msg"].as_str().is_some_and(|m| m.starts_with("line 1999 "))),
        "the newest warning is kept"
    );

    tool.ui.send(json!({"type": "send_report", "comment": "long", "contact": ""})).await;
    let state = tool.ui.wait_for("sent", |s| s["reports"]["manual"]["state"] == "sent").await;
    let id = state["reports"]["manual"]["id"].as_str().expect("id").to_string();
    let stored = std::fs::read_dir(relay_dir.join("reports"))
        .expect("reports")
        .flatten()
        .map(|d| d.path())
        .filter(|p| p.is_dir())
        .find_map(|day| std::fs::read_to_string(day.join(format!("{id}.json"))).ok())
        .expect("stored");
    assert!(stored.len() <= 1024 * KIB, "the stored report is {} bytes", stored.len());

    stop(tool).await;
    relay.shutdown().await;
    for d in [relay_dir, dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// P26: a record of a round with a long log stays within 256 KiB; the oldest lines go first.
#[tokio::test]
async fn p26_session_record_stays_within_its_size() {
    let relay_dir = temp_dir("p26s-relay");
    let (relay, url) = live_relay(&relay_dir).await;
    let (dh, dg) = (temp_dir("p26s-h"), temp_dir("p26s-g"));
    let hub = LogHub::new(None);
    let mut host_options = options(vec![url.clone()], &dh, "on");
    host_options.log_hub = Some(hub.clone());
    let mut host = player(host_options, dh.clone()).await;
    let mut guest = player(options(vec![url], &dg, "on"), dg.clone()).await;
    tracing::subscriber::with_default(hub.subscriber(), || {
        for i in 0..2000 {
            tracing::warn!(target: "bms_battle::session", "line {i:04} {}", "x".repeat(2000));
        }
    });
    // Without this, the round would be advanced at its `finished` (see play_round).
    host.ui.send(json!({"type": "set_config", "auto_flow": false})).await;
    guest.ui.send(json!({"type": "set_config", "auto_flow": false})).await;
    host.ui.wait_for("auto_flow off", |s| s["config"]["auto_flow"] == false).await;
    guest.ui.wait_for("auto_flow off", |s| s["config"]["auto_flow"] == false).await;
    play_round(&mut host, &mut guest).await;
    leave_both(&mut host, &mut guest).await;
    let lines = wait_lines(&relay_dir, 2).await;
    // The records of the two tools arrive in no fixed order, and only the host's log holds the
    // injected lines; the index line has no field that tells them apart, so pick by content.
    let stored = lines
        .iter()
        .filter_map(|line| {
            let id = line["id"].as_str()?;
            std::fs::read_dir(relay_dir.join("reports"))
                .ok()?
                .flatten()
                .map(|d| d.path())
                .filter(|p| p.is_dir())
                .find_map(|day| std::fs::read_to_string(day.join(format!("{id}.json"))).ok())
        })
        .find(|text| text.contains("line 1999 "))
        .expect("a stored record holds the injected lines");
    assert!(stored.len() <= 256 * KIB + 4 * KIB, "the record is {} bytes", stored.len());
    let value: Value = serde_json::from_str(&stored).expect("json");
    let log = value["report"]["log"].as_array().expect("log");
    assert!(log.len() < 200, "the log was cut: {} lines", log.len());
    // The newest injected line is kept. Lines after it (other than the injected ones) are real
    // log lines of the round; they are shown, not failed on, because the round may write its own.
    let msg = |l: &Value| l["msg"].as_str().unwrap_or("").to_string();
    let newest = log
        .iter()
        .rposition(|l| msg(l).starts_with("line 1999 "))
        .expect("the newest injected line is kept");
    let after = &log[newest + 1..];
    for line in after {
        eprintln!(
            "p26: log line after the newest injected line: level={} target={} msg={}",
            line["level"],
            line["target"],
            msg(line)
        );
    }
    assert!(
        after.iter().all(|l| !msg(l).starts_with("line ")),
        "an injected line comes after the newest one"
    );
    assert!(!stored.contains("line 0000 "), "the oldest line goes first");

    stop(host).await;
    stop(guest).await;
    relay.shutdown().await;
    for d in [relay_dir, dh, dg] {
        let _ = std::fs::remove_dir_all(d);
    }
}

// ----- P27 ------------------------------------------------------------------------------------

/// P27: the log file is written, and it turns over at 1 MiB (one old copy is kept); names, the
/// invite code and the user's folder name do not appear in it.
#[test]
fn p27_log_file_turns_over_and_hides_names_and_the_invite() {
    let dir = temp_dir("p27");
    let path = dir.join("bms-battle.log");
    let hub = LogHub::new(Some(path.clone()));
    hub.set_secrets(
        1,
        vec![
            Secret { text: "zxqhostname".to_string(), replacement: "<name>" },
            Secret {
                text: "wss://abc.trycloudflare.com/room#K7M2QX".to_string(),
                replacement: "<invite>",
            },
        ],
    );
    tracing::subscriber::with_default(hub.subscriber(), || {
        for i in 0..6000 {
            tracing::info!(
                target: "bms_battle::session",
                "line {i:05} zxqhostname wss://abc.trycloudflare.com/room#K7M2QX C:\\Users\\tester\\bmz\\song.json {}",
                "y".repeat(120)
            );
        }
    });
    let current = std::fs::metadata(&path).expect("log file").len();
    assert!(current <= 1024 * 1024, "the current file is at most 1 MiB: {current}");
    let old = dir.join("bms-battle.log.1");
    assert!(old.is_file(), "the old copy is kept");
    let text = format!(
        "{}{}",
        std::fs::read_to_string(&old).unwrap_or_default(),
        std::fs::read_to_string(&path).unwrap_or_default()
    );
    assert!(!text.contains("zxqhostname"), "a name is in the log");
    assert!(!text.contains("K7M2QX"), "the invite code is in the log");
    assert!(!text.contains("tester"), "the user name of the path is in the log");
    assert!(text.contains("<name>") && text.contains("<invite>") && text.contains("<user>"));
    let _ = std::fs::remove_dir_all(dir);
}

/// P27: in a real round, the tools' log files hold no name and no invite code.
#[tokio::test]
async fn p27_tools_log_files_hold_no_name_and_no_invite() {
    let relay_dir = temp_dir("p27-relay");
    let (relay, url) = live_relay(&relay_dir).await;
    let (dh, dg) = (temp_dir("p27-h"), temp_dir("p27-g"));
    let hub_h = LogHub::new(Some(dh.join("bms-battle.log")));
    let hub_g = LogHub::new(Some(dg.join("bms-battle.log")));
    let mut host_options = options(vec![url.clone()], &dh, "on");
    host_options.log_hub = Some(hub_h);
    let mut guest_options = options(vec![url], &dg, "on");
    guest_options.log_hub = Some(hub_g);
    let mut host = player(host_options, dh.clone()).await;
    let mut guest = player(guest_options, dg.clone()).await;
    host.ui.send(json!({"type": "set_config", "auto_flow": false, "name": "zxqhostname"})).await;
    guest.ui.send(json!({"type": "set_config", "auto_flow": false, "name": "yxqguestname"})).await;
    host.ui.wait_for("name", |s| s["config"]["name"] == "zxqhostname").await;
    guest.ui.wait_for("name", |s| s["config"]["name"] == "yxqguestname").await;
    let code = play_round(&mut host, &mut guest).await;
    leave_both(&mut host, &mut guest).await;
    wait_lines(&relay_dir, 2).await;
    stop(host).await;
    stop(guest).await;
    relay.shutdown().await;
    for dir in [&dh, &dg] {
        let text = std::fs::read_to_string(dir.join("bms-battle.log")).unwrap_or_default();
        assert!(
            !text.contains("zxqhostname") && !text.contains("yxqguestname"),
            "names in {dir:?}"
        );
        assert!(!text.contains(&code), "the invite code is in {dir:?}");
    }
    for dir in [relay_dir, dh, dg] {
        let _ = std::fs::remove_dir_all(dir);
    }
}
