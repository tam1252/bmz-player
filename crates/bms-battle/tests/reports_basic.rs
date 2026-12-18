//! Smoke test of the match record (docs/battle-public-relay.md 7.3): two tools on a public
//! relay play a round with consent "on"; each sends one record when it leaves the room.

mod common;

use bms_battle::relay::{self, PublicConfig, RelayConfig};
use bms_battle::server::{self, AppOptions};
use common::{FakeBmz, Ui, chart, phase};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bms-battle-test-{name}-{}-{:x}",
        std::process::id(),
        bms_battle::random_u64()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

async fn start_tool(url: &str, app_dir: &Path) -> (bms_battle::ServerHandle, Ui, FakeBmz) {
    let mut options = AppOptions::new(0);
    options.public_relays = vec![url.to_string()];
    options.app_dir = Some(app_dir.to_path_buf());
    options.session.go_delay_ms = 200;
    let handle = server::start_app(options).await.expect("start app");
    let port = handle.addr().port();
    let ui = Ui::connect(port).await;
    let bmz = FakeBmz::connect(port).await;
    (handle, ui, bmz)
}

fn report_lines(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("reports").join("index.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

#[tokio::test]
async fn both_tools_send_a_record_with_the_same_session_and_no_names() {
    let data = temp_dir("rep-data");
    let (relay, _control) = relay::start_public(
        "127.0.0.1:0".parse().expect("addr"),
        RelayConfig::default(),
        PublicConfig::new(data.clone()),
    )
    .await
    .expect("relay");
    let url = format!("ws://{}/room", relay.addr());
    let (dir_a, dir_b) = (temp_dir("rep-a"), temp_dir("rep-b"));
    let (host, mut host_ui, mut host_bmz) = start_tool(&url, &dir_a).await;
    let (guest, mut guest_ui, mut guest_bmz) = start_tool(&url, &dir_b).await;
    host_bmz.open_select(Some(chart())).await;
    guest_bmz.open_select(Some(chart())).await;
    // The test drives every step by hand: with auto_flow on, a finished round is passed through
    // at once (the fake BMZ keeps its scene on select), so "finished" would never be seen.
    for (ui, name) in [(&mut host_ui, "zxqhostname"), (&mut guest_ui, "yxqguestname")] {
        ui.send(json!({"type": "set_config", "name": name, "reports": "on", "auto_flow": false}))
            .await;
        ui.wait_for("consent on and auto_flow off", |s| {
            s["reports"]["consent"] == "on" && s["config"]["auto_flow"] == false
        })
        .await;
    }
    host_ui.send(json!({"type": "create_room"})).await;
    let state = host_ui.wait_for("room", |s| s["room"]["code"].is_string()).await;
    let code = state["room"]["code"].as_str().expect("code").to_string();
    guest_ui.send(json!({"type": "join_room", "code": code})).await;
    host_ui.wait_for("peer", |s| s["room"]["peer"].is_object()).await;
    guest_ui.wait_for("peer", |s| s["room"]["peer"].is_object()).await;

    host_ui.wait_for("candidate", |s| s["room"]["candidate"]["sha256"].is_string()).await;
    host_ui.send(json!({"type": "propose"})).await;
    host_ui.wait_for("proposed", |s| phase(s) == "proposed").await;
    host_bmz.answer_query(true).await;
    guest_bmz.answer_query(true).await;
    host_ui.wait_for("confirm", |s| phase(s) == "confirm").await;
    guest_ui.wait_for("confirm", |s| phase(s) == "confirm").await;
    host_ui.send(json!({"type": "ready", "ready": true})).await;
    guest_ui.send(json!({"type": "ready", "ready": true})).await;
    host_bmz.play_out(1, &[0, 0, 1, 2]).await;
    guest_bmz.play_out(1, &[0, 1, 2, 3]).await;
    host_ui.wait_for("finished", |s| phase(s) == "finished").await;
    guest_ui.wait_for("finished", |s| phase(s) == "finished").await;

    host_ui.send(json!({"type": "leave_room"})).await;
    guest_ui.send(json!({"type": "leave_room"})).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while report_lines(&data).len() < 2 {
        assert!(Instant::now() < deadline, "records did not arrive: {:?}", report_lines(&data));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let lines = report_lines(&data);
    assert_eq!(lines[0]["session"], lines[1]["session"]);
    assert_eq!(lines[0]["kind"], "session");
    // Nothing of the names or the folder shows up in what the server stored.
    let mut all = String::new();
    for day in std::fs::read_dir(data.join("reports")).expect("reports").flatten() {
        if day.path().is_dir() {
            for file in std::fs::read_dir(day.path()).expect("day").flatten() {
                all.push_str(&std::fs::read_to_string(file.path()).expect("report"));
                all.push('\n');
            }
        }
    }
    assert!(!all.contains("zxqhostname") && !all.contains("yxqguestname"), "names leaked");
    let one: Value = serde_json::from_str(all.lines().next().unwrap_or("{}")).expect("json");
    assert_eq!(one["report"]["rounds"][0]["me"]["total_notes"], 4);
    // The pending files were removed after sending.
    for dir in [&dir_a, &dir_b] {
        let pending = dir.join("reports-pending");
        let left = std::fs::read_dir(&pending).map_or(0, |d| d.count());
        assert_eq!(left, 0, "pending file left in {}", pending.display());
    }

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
    for dir in [data, dir_a, dir_b] {
        let _ = std::fs::remove_dir_all(dir);
    }
}
