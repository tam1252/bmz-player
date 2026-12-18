//! docs/battle.md 11.6 B2（bms-battle）: 相手の `judges` は、従来の `opponent_judges` と並んで
//! `opponent_events` として相手のlinkへ届く。`opponent_events` は空POORを含み、`note_id` と全フィールドを保つ。
//! 2つのfake BMZと1つのrelayで1ラウンドを最後まで進める（round_e2e.rs と同じ流れ）。

mod common;

use common::*;
use serde_json::{Value, json};
use std::time::Duration;

/// 判定の符号（先進判定のみ）。host は guest より EX が多くなるように決めてある。
const CODES_HOST: [u8; 4] = [0, 0, 1, 2];
const CODES_GUEST: [u8; 4] = [0, 1, 2, 3];

/// `FakeBmz::play_body` が送る判定列と同じ内容を、JSON配列 `[seq, time_us, lane, judge, side,
/// delta_us, advances, note_id]` の形で書き出す。先進判定 n 件に続けて、空POOR（seq 999）を1件。
fn expected_events(codes: &[u8]) -> Vec<Value> {
    let mut events: Vec<Value> = codes
        .iter()
        .enumerate()
        .map(|(i, &code)| {
            json!([
                i as u64 + 1,
                1_000_000 + i as i64 * 250_000,
                i % 7 + 1,
                code,
                0,
                0,
                true,
                i as u32
            ])
        })
        .collect();
    events.push(json!([999, 1_500_000, 1, 5, 0, 0, false, null]));
    events
}

/// round_e2e.rs の run_round_one と同じ手順で、1ラウンドを `finished` まで進める。
async fn run_round_one(host: &mut App, guest: &mut App, relay_url: &str) {
    form_room(&mut host.ui, &mut guest.ui, relay_url).await;
    host.ui
        .wait_for("host sees candidate", |s| {
            s["room"]["candidate"]["sha256"] == chart().sha256.as_str()
        })
        .await;
    host.ui.send(json!({"type": "propose"})).await;
    host.ui.wait_for("host proposed", |s| phase(s) == "proposed").await;
    host.bmz.answer_query(true).await;
    guest.bmz.answer_query(true).await;
    host.ui.wait_for("host confirm", |s| phase(s) == "confirm").await;
    guest.ui.wait_for("guest confirm", |s| phase(s) == "confirm").await;
    host.ui.send(json!({"type": "ready", "ready": true})).await;
    guest.ui.send(json!({"type": "ready", "ready": true})).await;
    host.bmz.expect_type("arm").await;
    guest.bmz.expect_type("arm").await;
    host.bmz.accept_start().await;
    guest.bmz.accept_start().await;
    host.bmz.play_body(1, &CODES_HOST).await;
    guest.bmz.play_body(1, &CODES_GUEST).await;
    host.ui.wait_for("host finished", |s| phase(s) == "finished").await;
    guest.ui.wait_for("guest finished", |s| phase(s) == "finished").await;
}

/// `links` のうち相手の判定に関わるものだけを順に並べ、`opponent_judges` の直後に
/// 同じ判定の `opponent_events` が来ること、内容（全フィールド）が送られたものと一致することを確かめる。
fn assert_peer_batch(frames: &[Value], codes: &[u8]) {
    let opponent: Vec<&Value> = frames
        .iter()
        .filter(|v| {
            matches!(
                v["type"].as_str(),
                Some("opponent_begin" | "opponent_judges" | "opponent_events")
            )
        })
        .collect();
    let types: Vec<&str> = opponent.iter().map(|v| v["type"].as_str().unwrap_or("")).collect();
    assert_eq!(
        types,
        ["opponent_begin", "opponent_judges", "opponent_events"],
        "order on the link: {opponent:?}"
    );
    assert_eq!(opponent[0]["total_notes"], 4);
    assert_eq!(opponent[1]["start_index"], 0);
    assert_eq!(opponent[1]["codes"], json!(codes), "advancing codes only, as before");
    assert_eq!(
        opponent[2]["events"],
        Value::Array(expected_events(codes)),
        "opponent_events keeps seq, time, lane, judge, side, delta, advances and note_id; \
         the empty POOR (judge 5, note_id null, advances false) is included"
    );
}

#[tokio::test]
async fn b2_peer_judges_arrive_as_opponent_events_after_their_opponent_judges_on_the_other_link() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;

    run_round_one(&mut host, &mut guest, &relay_url).await;

    // 届いたものを、到着順のまま全部集める（round中の他のコマンドも含む）。
    let host_link = host.bmz.take_all_for(Duration::from_millis(300)).await;
    assert_peer_batch(&host_link, &CODES_GUEST);
    let guest_link = guest.bmz.take_all_for(Duration::from_millis(300)).await;
    assert_peer_batch(&guest_link, &CODES_HOST);

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}
