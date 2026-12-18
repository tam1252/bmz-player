//! P23 of docs/battle-public-relay.md section 13: each mark of `checks` (section 7.4) is set when
//! its situation is made. Two tools play one round; the fake BMZ players send the situation
//! (wrong EX, other note counts, a stopped play, a dropped link, a dropped relay, a line that is
//! not JSON, a mixed engine, shifted lanes). The marks are read from the index lines of the
//! records. Every wait has a timeout.

mod common;

use bms_battle::ServerHandle;
use bms_battle::relay::{self, PublicConfig, RelayConfig};
use bms_battle::server::{self, AppOptions};
use bms_battle_proto::{JudgeEvent, LinkEvent, PlayResult, PlayStart};
use common::{FakeBmz, Ui, chart, phase, play_start};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(12);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bmz-checks-{name}-{}-{:x}",
        std::process::id(),
        bms_battle::random_u64()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// One tool and the fake BMZ on it.
struct Player {
    handle: ServerHandle,
    ui: Ui,
    bmz: FakeBmz,
}

/// Options of a tool whose records go to `public` (reports on).
fn options(public: &str, app_dir: &Path) -> AppOptions {
    let mut options = AppOptions::new(0);
    options.public_relays = vec![public.to_string()];
    options.app_dir = Some(app_dir.to_path_buf());
    options.session.go_delay_ms = 200;
    options.embedded_relay_port = 0;
    options.tunnel_probe = false;
    options.config.tunnel = "off".to_string();
    options.config.reports = "on".to_string();
    options
}

async fn player(options: AppOptions, engine: Option<&str>) -> Player {
    let handle = server::start_app(options).await.expect("start tool");
    let port = handle.addr().port();
    let ui = Ui::connect(port).await;
    let mut bmz = FakeBmz::connect(port).await;
    bmz.engine = engine.map(str::to_string);
    Player { handle, ui, bmz }
}

/// A public relay that keeps its records in `dir`. Returns its `/room` address.
async fn public_relay(dir: &Path) -> (ServerHandle, String) {
    let (handle, _) = relay::start_public(
        "127.0.0.1:0".parse().expect("addr"),
        RelayConfig::default(),
        PublicConfig::new(dir.to_path_buf()),
    )
    .await
    .expect("start public relay");
    let url = format!("ws://{}/room", handle.addr());
    (handle, url)
}

/// Both sides open the chart and reach the ready state; nothing is played yet.
async fn prepare(host: &mut Player, guest: &mut Player) {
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
    // A player without capabilities (an other engine) is not asked; its chart counts as there.
    if guest.bmz.engine.is_none() {
        guest.bmz.answer_query(true).await;
    }
    host.ui.wait_for("confirm", |s| phase(s) == "confirm").await;
    guest.ui.wait_for("confirm", |s| phase(s) == "confirm").await;
    host.ui.send(json!({"type": "ready", "ready": true})).await;
    guest.ui.send(json!({"type": "ready", "ready": true})).await;
}

/// One play sent by hand after `start_chart` was accepted. `codes` are the advancing judgements
/// (0 PGREAT, 1 GREAT, 2 GOOD, 3 BAD, 4 POOR). `ex` is the EX sent in `result` (None: the true
/// one). `send_result` false leaves `result` out. `shift_lanes` moves the lanes of the notes.
async fn play_by_hand(
    bmz: &mut FakeBmz,
    codes: &[u8],
    ex: Option<u32>,
    end_reason: &str,
    send_result: bool,
    shift_lanes: bool,
) {
    let mut start: PlayStart = play_start(1, codes.len() as u32);
    if shift_lanes {
        for note in &mut start.notes {
            note.lane = note.lane % 7 + 1;
        }
    }
    bmz.send(&LinkEvent::PlayStart(start)).await;
    let events: Vec<JudgeEvent> = codes
        .iter()
        .enumerate()
        .map(|(i, &code)| JudgeEvent {
            seq: i as u64 + 1,
            time_us: 1_000_000 + i as i64 * 250_000,
            lane: (i % 7 + 1) as u8,
            judge: code,
            side: 0,
            delta_us: 0,
            advances: true,
            note_id: Some(i as u32),
        })
        .collect();
    bmz.send(&LinkEvent::Judges { play_id: 1, events }).await;
    bmz.send(&LinkEvent::PlayEnd { play_id: 1, reason: end_reason.to_string() }).await;
    if send_result {
        let true_ex: u32 = codes
            .iter()
            .map(|&c| match c {
                0 => 2,
                1 => 1,
                _ => 0,
            })
            .sum();
        let mut counts = [0_u32; 6];
        for &code in codes {
            counts[usize::from(code)] += 1;
        }
        let bp = counts[3] + counts[4];
        bmz.send(&LinkEvent::Result(PlayResult {
            play_id: 1,
            ex: ex.unwrap_or(true_ex),
            max_combo: codes.len() as u32,
            bp,
            counts,
            clear: 5,
            gauge: 60.0,
            score_rate: 50.0,
        }))
        .await;
        bmz.send(&LinkEvent::Scene { scene: "result".to_string() }).await;
    }
}

/// Waits until both UIs show "finished".
async fn wait_finished(host: &mut Player, guest: &mut Player) {
    host.ui.wait_for_within(WAIT, "finished on host", |s| phase(s) == "finished").await;
    guest.ui.wait_for_within(WAIT, "finished on guest", |s| phase(s) == "finished").await;
}

fn index_lines(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("reports").join("index.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Both UIs leave the room; returns the marks of the two records together.
async fn finish_ui(host_ui: &mut Ui, guest_ui: &mut Ui, relay_dir: &Path) -> BTreeSet<String> {
    host_ui.send(json!({"type": "leave_room"})).await;
    guest_ui.send(json!({"type": "leave_room"})).await;
    let deadline = Instant::now() + WAIT;
    let lines = loop {
        let lines = index_lines(relay_dir);
        if lines.len() >= 2 || Instant::now() > deadline {
            break lines;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(lines.len(), 2, "both records arrived: {lines:?}");
    let mut marks = BTreeSet::new();
    for line in &lines {
        for check in line["checks"].as_array().expect("checks") {
            marks.insert(check.as_str().expect("mark").to_string());
        }
    }
    marks
}

/// Both tools leave, and the tools and the records are removed.
async fn finish(host: &mut Player, guest: &mut Player, relay_dir: &Path) -> BTreeSet<String> {
    finish_ui(&mut host.ui, &mut guest.ui, relay_dir).await
}

async fn stop(host: Player, guest: Player) {
    host.handle.shutdown().await;
    guest.handle.shutdown().await;
}

/// A set-up of two tools whose records and room share one public relay. `engine_guest` is the
/// engine of the guest's BMZ (None: the default).
async fn standard(
    name: &str,
    engine_guest: Option<&str>,
) -> (ServerHandle, PathBuf, Player, Player, [PathBuf; 2]) {
    let relay_dir = temp_dir(&format!("{name}-relay"));
    let (relay, url) = public_relay(&relay_dir).await;
    let dirs = [temp_dir(&format!("{name}-h")), temp_dir(&format!("{name}-g"))];
    let mut host = player(options(&url, &dirs[0]), None).await;
    let mut guest = player(options(&url, &dirs[1]), engine_guest).await;
    // These tests drive every step by hand (docs/battle.md 19.4).
    host.ui.send(json!({"type": "set_config", "auto_flow": false})).await;
    guest.ui.send(json!({"type": "set_config", "auto_flow": false})).await;
    (relay, relay_dir, host, guest, dirs)
}

fn cleanup(relay_dir: &Path, dirs: &[PathBuf]) {
    let _ = std::fs::remove_dir_all(relay_dir);
    for dir in dirs {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// ----- P23 ------------------------------------------------------------------------------------

/// P23: `result_mismatch`: the EX sent in `result` is not the EX counted from the judgements.
#[tokio::test]
async fn p23_result_mismatch_is_marked() {
    let (relay, relay_dir, mut host, mut guest, dirs) = standard("result", None).await;
    prepare(&mut host, &mut guest).await;
    host.bmz.accept_start().await;
    guest.bmz.accept_start().await;
    play_by_hand(&mut host.bmz, &[0, 0, 1, 2], Some(99), "finished", true, false).await;
    play_by_hand(&mut guest.bmz, &[0, 1, 2, 3], None, "finished", true, false).await;
    wait_finished(&mut host, &mut guest).await;
    let marks = finish(&mut host, &mut guest, &relay_dir).await;
    assert!(marks.contains("result_mismatch"), "marks: {marks:?}");
    stop(host, guest).await;
    relay.shutdown().await;
    cleanup(&relay_dir, &dirs);
}

/// P23: `total_notes_mismatch`: the two plays have different numbers of notes.
#[tokio::test]
async fn p23_total_notes_mismatch_is_marked() {
    let (relay, relay_dir, mut host, mut guest, dirs) = standard("total", None).await;
    prepare(&mut host, &mut guest).await;
    host.bmz.accept_start().await;
    guest.bmz.accept_start().await;
    play_by_hand(&mut host.bmz, &[0, 0, 1, 2], None, "finished", true, false).await;
    play_by_hand(&mut guest.bmz, &[0, 1, 2, 3, 0], None, "finished", true, false).await;
    wait_finished(&mut host, &mut guest).await;
    let marks = finish(&mut host, &mut guest, &relay_dir).await;
    assert!(marks.contains("total_notes_mismatch"), "marks: {marks:?}");
    stop(host, guest).await;
    relay.shutdown().await;
    cleanup(&relay_dir, &dirs);
}

/// P23: `final_missing_peer`: the peer's play was stopped and no `result` came. The round is
/// finished when the stop settles, and the mark is set (section 7.4: it may come with `aborted`).
#[tokio::test]
async fn p23_final_missing_is_marked_when_a_result_never_comes() {
    let (relay, relay_dir, mut host, mut guest, dirs) = standard("final", None).await;
    prepare(&mut host, &mut guest).await;
    host.bmz.accept_start().await;
    guest.bmz.accept_start().await;
    play_by_hand(&mut host.bmz, &[0, 0, 1, 2], None, "finished", true, false).await;
    play_by_hand(&mut guest.bmz, &[0, 1], None, "aborted", false, false).await;
    host.ui.wait_for_within(WAIT, "round over on host", |s| phase(s) == "finished").await;
    let marks = finish(&mut host, &mut guest, &relay_dir).await;
    assert!(marks.contains("final_missing_peer"), "marks: {marks:?}");
    stop(host, guest).await;
    relay.shutdown().await;
    cleanup(&relay_dir, &dirs);
}

/// P23: `start_failed`: the BMZ could not start the chart (`start_result` with an error).
#[tokio::test]
async fn p23_start_failed_is_marked() {
    let (relay, relay_dir, mut host, mut guest, dirs) = standard("startfail", None).await;
    prepare(&mut host, &mut guest).await;
    let start = host.bmz.expect_type("start_chart").await;
    let request_id = start["request_id"].as_u64().expect("request_id");
    host.bmz
        .send(&LinkEvent::StartResult { request_id, ok: false, error: Some("busy".to_string()) })
        .await;
    guest.bmz.accept_start().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let marks = finish(&mut host, &mut guest, &relay_dir).await;
    assert!(marks.contains("start_failed"), "marks: {marks:?}");
    stop(host, guest).await;
    relay.shutdown().await;
    cleanup(&relay_dir, &dirs);
}

/// P23: `aborted`: the play was stopped before its result.
#[tokio::test]
async fn p23_aborted_is_marked() {
    let (relay, relay_dir, mut host, mut guest, dirs) = standard("aborted", None).await;
    prepare(&mut host, &mut guest).await;
    host.bmz.accept_start().await;
    guest.bmz.accept_start().await;
    play_by_hand(&mut host.bmz, &[0, 0, 1, 2], None, "finished", true, false).await;
    play_by_hand(&mut guest.bmz, &[0, 1], None, "aborted", false, false).await;
    host.ui.wait_for_within(WAIT, "the round is over", |s| phase(s) == "finished").await;
    let marks = finish(&mut host, &mut guest, &relay_dir).await;
    assert!(marks.contains("aborted"), "marks: {marks:?}");
    stop(host, guest).await;
    relay.shutdown().await;
    cleanup(&relay_dir, &dirs);
}

/// P23: `link_dropped`: the connection of the player to the tool closed during the play.
#[tokio::test]
async fn p23_link_dropped_is_marked() {
    let (relay, relay_dir, mut host, mut guest, dirs) = standard("linkdrop", None).await;
    prepare(&mut host, &mut guest).await;
    host.bmz.accept_start().await;
    guest.bmz.accept_start().await;
    host.ui
        .wait_for_within(WAIT, "countdown or playing", |s| {
            matches!(phase(s), "countdown" | "playing")
        })
        .await;
    guest
        .ui
        .wait_for_within(WAIT, "countdown or playing", |s| {
            matches!(phase(s), "countdown" | "playing")
        })
        .await;
    // The guest's player goes away without a word.
    let gone = guest.bmz;
    drop(gone);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let marks = finish_ui(&mut host.ui, &mut guest.ui, &relay_dir).await;
    assert!(marks.contains("link_dropped"), "marks: {marks:?}");
    host.handle.shutdown().await;
    guest.handle.shutdown().await;
    relay.shutdown().await;
    cleanup(&relay_dir, &dirs);
}

/// P23: `bad_link_message`: the player sends a text that is not JSON.
#[tokio::test]
async fn p23_bad_link_message_is_marked() {
    let (relay, relay_dir, mut host, mut guest, dirs) = standard("badlink", None).await;
    prepare(&mut host, &mut guest).await;
    host.bmz.accept_start().await;
    guest.bmz.accept_start().await;
    guest.bmz.send_raw("{ this is not json").await;
    play_by_hand(&mut host.bmz, &[0, 0, 1, 2], None, "finished", true, false).await;
    play_by_hand(&mut guest.bmz, &[0, 1, 2, 3], None, "finished", true, false).await;
    wait_finished(&mut host, &mut guest).await;
    let marks = finish(&mut host, &mut guest, &relay_dir).await;
    assert!(marks.contains("bad_link_message"), "marks: {marks:?}");
    stop(host, guest).await;
    relay.shutdown().await;
    cleanup(&relay_dir, &dirs);
}

/// P23: `layout_unknown`: the two plays come from different engines, so the layout is compared
/// by lane hashes, which are not sent.
#[tokio::test]
async fn p23_layout_unknown_is_marked_for_a_mixed_room() {
    let (relay, relay_dir, mut host, mut guest, dirs) = standard("layout", Some("lr2")).await;
    prepare(&mut host, &mut guest).await;
    // The other engine has no `start_chart`: its play is started by hand (section 16.3).
    host.bmz.accept_start().await;
    play_by_hand(&mut host.bmz, &[0, 0, 1, 2], None, "finished", true, false).await;
    play_by_hand(&mut guest.bmz, &[0, 1, 2, 3], None, "finished", true, false).await;
    wait_finished(&mut host, &mut guest).await;
    let marks = finish(&mut host, &mut guest, &relay_dir).await;
    assert!(marks.contains("layout_unknown"), "marks: {marks:?}");
    stop(host, guest).await;
    relay.shutdown().await;
    cleanup(&relay_dir, &dirs);
}

/// P23: `unknown_note_ids`: in a room of two engines, the notes of one side cannot be matched
/// with the other side's (the lanes differ).
#[tokio::test]
async fn p23_unknown_note_ids_is_marked_for_a_mixed_room_with_other_lanes() {
    let (relay, relay_dir, mut host, mut guest, dirs) = standard("unknownids", Some("lr2")).await;
    prepare(&mut host, &mut guest).await;
    // The other engine has no `start_chart`: its play is started by hand (section 16.3).
    host.bmz.accept_start().await;
    play_by_hand(&mut host.bmz, &[0, 0, 1, 2], None, "finished", true, false).await;
    play_by_hand(&mut guest.bmz, &[0, 1, 2, 3], None, "finished", true, true).await;
    wait_finished(&mut host, &mut guest).await;
    let marks = finish(&mut host, &mut guest, &relay_dir).await;
    assert!(marks.contains("unknown_note_ids"), "marks: {marks:?}");
    stop(host, guest).await;
    relay.shutdown().await;
    cleanup(&relay_dir, &dirs);
}

/// P23: `final_missing_me`: this side's play was stopped and no `result` came from it (the mark is
/// on the record of that side).
#[tokio::test]
async fn p23_final_missing_me_is_marked_on_the_stopped_side() {
    let (relay, relay_dir, mut host, mut guest, dirs) = standard("finalme", None).await;
    prepare(&mut host, &mut guest).await;
    host.bmz.accept_start().await;
    guest.bmz.accept_start().await;
    play_by_hand(&mut host.bmz, &[0, 1], None, "aborted", false, false).await;
    play_by_hand(&mut guest.bmz, &[0, 0, 1, 2], None, "finished", true, false).await;
    host.ui.wait_for_within(WAIT, "round over on host", |s| phase(s) == "finished").await;
    let marks = finish(&mut host, &mut guest, &relay_dir).await;
    assert!(marks.contains("final_missing_me"), "marks: {marks:?}");
    stop(host, guest).await;
    relay.shutdown().await;
    cleanup(&relay_dir, &dirs);
}

/// The capabilities of a BMZ that can hold its start (section 14).
const HOLDING_CAPS: &[&str] = &["query_chart", "start_chart", "start_hold"];

/// P23: `start_gap`: both BMZ hold the start (section 14), and the second play begins more than
/// 500 ms after the first (here the guest's `play_start` is sent 800 ms later).
#[tokio::test]
async fn p23_start_gap_is_marked_when_held_starts_differ_by_more_than_500_ms() {
    let (relay, relay_dir, mut host, mut guest, dirs) = standard("gap", None).await;
    host.bmz.set_caps(HOLDING_CAPS);
    guest.bmz.set_caps(HOLDING_CAPS);
    host.ui.send(json!({"type": "set_config", "name": "hostgap", "auto_flow": false})).await;
    guest.ui.send(json!({"type": "set_config", "name": "guestgap", "auto_flow": false})).await;
    host.ui.wait_for("host name", |s| s["config"]["name"] == "hostgap").await;
    guest.ui.wait_for("guest name", |s| s["config"]["name"] == "guestgap").await;
    prepare(&mut host, &mut guest).await;
    let host_start = host.bmz.expect_type("start_chart").await;
    let guest_start = guest.bmz.expect_type("start_chart").await;
    assert_eq!(host_start["hold"], true, "the start is held");
    assert_eq!(guest_start["hold"], true, "the start is held");
    // Both BMZ load the chart and are ready; the tool releases both starts.
    for (bmz, start) in [(&mut host.bmz, &host_start), (&mut guest.bmz, &guest_start)] {
        let request_id = start["request_id"].as_u64().expect("request_id");
        bmz.send(&LinkEvent::StartResult { request_id, ok: true, error: None }).await;
        bmz.send(&LinkEvent::StartReady { request_id }).await;
    }
    host.bmz.expect_type("release_start").await;
    guest.bmz.expect_type("release_start").await;
    play_by_hand(&mut host.bmz, &[0, 0, 1, 2], None, "finished", true, false).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    play_by_hand(&mut guest.bmz, &[0, 1, 2, 3], None, "finished", true, false).await;
    wait_finished(&mut host, &mut guest).await;
    let marks = finish(&mut host, &mut guest, &relay_dir).await;
    assert!(marks.contains("start_gap"), "marks: {marks:?}");
    stop(host, guest).await;
    relay.shutdown().await;
    cleanup(&relay_dir, &dirs);
}

/// P23: `relay_dropped`: the connection to the room's relay is lost during the play. The records
/// go to a public relay that stays up.
#[tokio::test]
async fn p23_relay_dropped_is_marked() {
    let relay_dir = temp_dir("relaydrop-relay");
    let (public, public_url) = public_relay(&relay_dir).await;
    let room = relay::start("127.0.0.1:0".parse().expect("addr")).await.expect("room relay");
    let room_url = format!("ws://{}/room", room.addr());
    let dirs = [temp_dir("relaydrop-h"), temp_dir("relaydrop-g")];
    let mut host_options = options(&public_url, &dirs[0]);
    let mut guest_options = options(&public_url, &dirs[1]);
    host_options.config.relay_url = room_url.clone();
    guest_options.config.relay_url = room_url;
    let mut host = player(host_options, None).await;
    let mut guest = player(guest_options, None).await;
    prepare(&mut host, &mut guest).await;
    host.bmz.accept_start().await;
    guest.bmz.accept_start().await;
    host.ui
        .wait_for_within(WAIT, "countdown or playing", |s| {
            matches!(phase(s), "countdown" | "playing")
        })
        .await;
    room.shutdown().await;
    let marks = finish_ui(&mut host.ui, &mut guest.ui, &relay_dir).await;
    assert!(marks.contains("relay_dropped"), "marks: {marks:?}");
    stop(host, guest).await;
    public.shutdown().await;
    cleanup(&relay_dir, &dirs);
}
