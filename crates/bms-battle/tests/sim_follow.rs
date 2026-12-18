//! The flow of `sim --follow` (docs/battle.md 6.5). The sim is started from here. A stand-in tool
//! serves `/link` (the BMZ side the sim talks to) and `/ui` (the state the sim reads the leader
//! from), so the leader's progress is exact: the test sets it, and what the sim sends on `/link`
//! (`tick`, `judges`, `play_end`) shows what it did with it. The pure helpers are unit-tested in
//! `sim.rs`; this file covers the flow. Every wait is on a condition with a deadline.

use bms_battle::sim::{self, SimOptions, SimStats};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

/// Room for a busy machine; a wait ends as soon as its condition holds.
const LONG: Duration = Duration::from_secs(30);

/// What the stand-in tool knows: the state the sim reads, and what the sim sent.
#[derive(Default)]
struct Stand {
    /// The `room` of the state served on `/ui`.
    room: Mutex<Value>,
    /// Every leader progress the test set, with the time it was set.
    leader: Mutex<Vec<(Instant, u32)>>,
    /// Every message the sim sent on `/link`, with the time it arrived.
    seen: Mutex<Vec<(Instant, Value)>>,
    /// When `start_chart` was sent.
    started: Mutex<Option<Instant>>,
}

/// A stand-in tool on a free port. `/link` sends `start_chart` once the sim says `hello`;
/// `/ui` serves the current room every 20 ms.
async fn stand_in() -> (Arc<Stand>, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("local addr").port();
    let stand = Arc::new(Stand::default());
    let server = stand.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(route(stream, server.clone()));
        }
    });
    (stand, port)
}

// The handshake callback must return tungstenite's `ErrorResponse`, which is large; only the
// accepting branch is used here.
#[allow(clippy::result_large_err)]
async fn route(stream: TcpStream, stand: Arc<Stand>) {
    let path = Arc::new(Mutex::new(String::new()));
    let seen_path = path.clone();
    let accepted = accept_hdr_async(stream, move |req: &Request, resp: Response| {
        *seen_path.lock().unwrap() = req.uri().path().to_string();
        Ok(resp)
    })
    .await;
    let Ok(mut ws) = accepted else { return };
    let path = path.lock().unwrap().clone();
    if path == "/ui" {
        loop {
            let room = stand.room.lock().unwrap().clone();
            let state = json!({"type": "state", "room": room});
            if ws.send(Message::Text(state.to_string())).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        return;
    }
    let mut started = false;
    while let Some(Ok(frame)) = ws.next().await {
        let Message::Text(text) = frame else { continue };
        let msg: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let is_hello = msg["type"] == "hello";
        stand.seen.lock().unwrap().push((Instant::now(), msg));
        if is_hello && !started {
            started = true;
            *stand.started.lock().unwrap() = Some(Instant::now());
            let start = json!({
                "type": "start_chart",
                "request_id": 1,
                "sha256": sim::charts()[0].sha256,
            });
            if ws.send(Message::Text(start.to_string())).await.is_err() {
                break;
            }
        }
    }
}

/// A `--follow` sim on `port`: pure judges (skill 1.0), a song of `song` (the synthetic chart
/// when there is no leader), starting 50 ms after `start_chart`.
fn spawn_follower(port: u16, song: Duration) -> tokio::task::JoinHandle<anyhow::Result<()>> {
    let mut opts = SimOptions::new(port);
    opts.name = "follower".to_string();
    opts.song_duration = song;
    opts.start_delay = Duration::from_millis(50);
    opts.skill = 1.0;
    opts.follow = true;
    tokio::spawn(sim::run_with_stats(opts, Arc::new(SimStats::default())))
}

/// The `room` of a 1v1 round: the peer is the leader.
fn one_v_one(past: u32, total: u32, last: bool) -> Value {
    json!({"round": {"peer": {"past_notes": past, "total_notes": total, "final": last}}})
}

/// The `room` of an arena of three (me is seat 2). Seat 1 is the smallest seat but oneself: the
/// leader. Seat 3 runs ahead (twice the leader, up to the total) and must not be followed.
fn arena_of_three(past: u32, total: u32, last: bool) -> Value {
    let ahead = past.saturating_mul(2).min(total);
    json!({
        "arena": {"me": 2, "host": 1, "capacity": 3},
        "round": {"players": [
            {"seat": 1, "past_notes": past, "total_notes": total, "final": last},
            {"seat": 2, "past_notes": ahead, "total_notes": total, "final": false},
            {"seat": 3, "past_notes": ahead, "total_notes": total, "final": false},
        ]}
    })
}

/// Sets the state the sim reads. A leader progress is recorded before the state is served, so a
/// `tick` received later can only have used a value that is in the record.
fn set_room(stand: &Stand, room: Value, leader_past: Option<u32>) {
    if let Some(past) = leader_past {
        stand.leader.lock().unwrap().push((Instant::now(), past));
    }
    *stand.room.lock().unwrap() = room;
}

/// Moves the leader from `from` to `to` in steps, the last one marked `last`.
async fn walk(stand: &Stand, room: impl Fn(u32, bool) -> Value, from: u32, to: u32) {
    let mut past = from;
    while past < to {
        past = (past + 7).min(to);
        set_room(stand, room(past, past == to), Some(past));
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

/// Waits until `probe` gives a value, failing at the deadline.
async fn until<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + LONG;
    loop {
        if let Some(found) = probe() {
            return found;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The first message of `kind` the sim sent, with its arrival time.
fn first_of(stand: &Stand, kind: &str) -> Option<(Instant, Value)> {
    stand.seen.lock().unwrap().iter().find(|(_, m)| m["type"] == kind).cloned()
}

/// The leader progress in effect at `at`.
fn leader_at(stand: &Stand, at: Instant) -> u32 {
    stand
        .leader
        .lock()
        .unwrap()
        .iter()
        .filter(|(set, _)| *set <= at)
        .map(|(_, past)| *past)
        .max()
        .unwrap_or(0)
}

/// Every `(note_id, judge)` the sim sent, in order. A judge event is the tuple
/// `[seq, time_us, lane, judge, side, delta_us, advances, note_id]` (proto `JudgeEvent`).
fn judged(stand: &Stand) -> Vec<(u64, u64)> {
    stand
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, m)| m["type"] == "judges")
        .flat_map(|(_, m)| m["events"].as_array().cloned().unwrap_or_default())
        .map(|event| {
            let note = event[7].as_u64().expect("note_id of the judge event");
            (note, event[3].as_u64().expect("judge of the judge event"))
        })
        .collect()
}

/// Every `tick` never shows more notes than the leader had at that time.
fn assert_never_overtakes(stand: &Stand) {
    let ticks: Vec<(Instant, u64)> = stand
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, m)| m["type"] == "tick")
        .map(|(at, m)| (*at, m["past_notes"].as_u64().expect("past_notes")))
        .collect();
    assert!(!ticks.is_empty(), "the sim sent no tick");
    for (at, past) in ticks {
        let leader = u64::from(leader_at(stand, at));
        assert!(past <= leader, "the follower is at {past}, the leader at {leader}");
    }
}

/// Every note of the chart judged exactly once.
fn assert_every_note_judged_once(judged: &[(u64, u64)], total: u32) {
    let mut ids: Vec<u64> = judged.iter().map(|(id, _)| *id).collect();
    ids.sort_unstable();
    assert_eq!(ids, (0..u64::from(total)).collect::<Vec<_>>(), "the notes judged");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_versus_one_follower_tracks_the_leader_and_ends_at_its_total() {
    // The synthetic chart of the sim is longer than 300: the follower cuts it to the leader's.
    const TOTAL: u32 = 300;
    let (stand, port) = stand_in().await;
    set_room(&stand, one_v_one(0, TOTAL, false), Some(0));
    let sim = spawn_follower(port, Duration::from_secs(60));

    let (_, start) = until("play_start", || first_of(&stand, "play_start")).await;
    assert_eq!(start["total_notes"], TOTAL, "play_start takes the leader's total");
    walk(&stand, |past, last| one_v_one(past, TOTAL, last), 0, TOTAL).await;
    let (_, end) = until("play_end", || first_of(&stand, "play_end")).await;
    assert_eq!(end["reason"], "finished");
    until("result", || first_of(&stand, "result")).await;

    assert_never_overtakes(&stand);
    let judged = judged(&stand);
    assert_every_note_judged_once(&judged, TOTAL);
    assert!(judged.iter().all(|(_, judge)| *judge == 0), "skill 1.0 gives PGREAT only");
    sim.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn arena_follower_follows_the_smallest_other_seat_and_ends_at_its_total() {
    // Longer than the synthetic chart: the follower extends it to the leader's total.
    const TOTAL: u32 = 700;
    let (stand, port) = stand_in().await;
    set_room(&stand, arena_of_three(0, TOTAL, false), Some(0));
    let sim = spawn_follower(port, Duration::from_secs(60));

    let (_, start) = until("play_start", || first_of(&stand, "play_start")).await;
    assert_eq!(start["total_notes"], TOTAL, "play_start takes the leader's total");
    walk(&stand, |past, last| arena_of_three(past, TOTAL, last), 0, TOTAL).await;
    let (_, end) = until("play_end", || first_of(&stand, "play_end")).await;
    assert_eq!(end["reason"], "finished");

    // Seat 3 is ahead all the time: following it would overtake the leader's record.
    assert_never_overtakes(&stand);
    assert_every_note_judged_once(&judged(&stand), TOTAL);
    sim.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leader_that_ends_midway_leaves_the_rest_missed_and_the_play_ends() {
    const TOTAL: u32 = 300;
    const LEFT_AT: u32 = 120;
    let (stand, port) = stand_in().await;
    set_room(&stand, one_v_one(0, TOTAL, false), Some(0));
    let sim = spawn_follower(port, Duration::from_secs(60));

    until("play_start", || first_of(&stand, "play_start")).await;
    // The leader's play ends (it left) at LEFT_AT: `final` with its progress there.
    walk(&stand, |past, last| one_v_one(past, TOTAL, last), 0, LEFT_AT).await;
    let (_, end) = until("play_end", || first_of(&stand, "play_end")).await;
    assert_eq!(end["reason"], "finished");

    assert_never_overtakes(&stand);
    let judged = judged(&stand);
    assert_every_note_judged_once(&judged, TOTAL);
    for (id, judge) in &judged {
        if *id < u64::from(LEFT_AT) {
            assert_eq!(*judge, 0, "note {id} was reached by the leader");
        } else {
            assert_eq!(*judge, 4, "note {id} was not reached: missed");
        }
    }
    sim.abort();
}

/// Without a leader's total for 10 s, the sim goes on by its own chart (docs/battle.md 6.5). One
/// test, because it has to wait those 10 s.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_leader_total_for_ten_seconds_the_sim_plays_its_own_chart() {
    let (stand, port) = stand_in().await;
    // The tool shows a room with nobody to follow.
    set_room(&stand, json!({"round": {"players": [], "peer": null}}), None);
    let sim = spawn_follower(port, Duration::from_secs(2));

    let (at, start) = until("play_start", || first_of(&stand, "play_start")).await;
    let started = stand.started.lock().unwrap().expect("start_chart was sent");
    let waited = at.duration_since(started);
    assert!(
        waited >= Duration::from_millis(9_500) && waited <= Duration::from_secs(13),
        "play_start after {waited:?}, not after the 10 s of waiting"
    );
    let total = start["total_notes"].as_u64().expect("total_notes");
    assert!(total > 0, "the own chart has notes");

    let (_, end) = until("play_end", || first_of(&stand, "play_end")).await;
    assert_eq!(end["reason"], "finished");
    assert_every_note_judged_once(&judged(&stand), total as u32);
    sim.abort();
}
