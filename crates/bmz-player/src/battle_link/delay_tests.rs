//! docs/battle.md 21 (S1, S3, S5, S6 of 21.7): `TCP_NODELAY` on the link, the receive time of
//! `release_start`, and the comparison at the position both players have reached.

use super::*;
use bms_battle_proto::ArenaPlayer;

// ---------------------------------------------------------------------------
// S1: TCP_NODELAY
// ---------------------------------------------------------------------------

/// The connection of the player to the tool has Nagle's algorithm off.
#[tokio::test]
async fn s1_the_link_connection_turns_nagle_off() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        tokio_tungstenite::accept_async(tcp).await.unwrap()
    });
    let ws = connect(&link_url(port)).await.expect("connect");
    let tokio_tungstenite::MaybeTlsStream::Plain(stream) = ws.get_ref() else {
        panic!("not a plain socket");
    };
    assert!(stream.nodelay().unwrap());
    drop(server.await);
}

// ---------------------------------------------------------------------------
// S3: chart time 0 is the receive time of release_start + lead_ms
// ---------------------------------------------------------------------------

fn released(received_at: Instant, lead_ms: u32) -> StartHold {
    let mut hold = StartHold::default();
    hold.begin(7, received_at);
    assert!(hold.release_at(lead_ms, received_at));
    hold
}

/// Whenever the window thread takes the release in and starts, chart time 0 stays at the receive
/// time plus the lead: the lead that is left shrinks by what has passed.
#[test]
fn s3_chart_time_zero_does_not_move_when_the_start_is_noticed_late() {
    let received_at = Instant::now();
    let hold = released(received_at, 2000);
    let zero = received_at + Duration::from_millis(2000);
    // At the receive time itself, the whole lead is left.
    assert_eq!(hold.lead_us_at(received_at), Some(2_000_000));
    for late_ms in [0, 1, 8, 16, 33, 120, 900] {
        let now = received_at + Duration::from_millis(late_ms);
        let left = hold.lead_us_at(now).expect("released with a lead");
        assert_eq!(left, 2_000_000 - late_ms as i64 * 1000, "late by {late_ms} ms");
        assert_eq!(now + Duration::from_micros(left as u64), zero, "late by {late_ms} ms");
    }
    // Noticed after the lead has run out: never a negative lead (starts at once).
    assert_eq!(hold.lead_us_at(received_at + Duration::from_millis(2500)), Some(0));
    // The lead is clamped as before (500 ms to 5 s).
    assert_eq!(released(received_at, 100).lead_us_at(received_at), Some(500_000));
    assert_eq!(released(received_at, 9000).lead_us_at(received_at), Some(5_000_000));
    // The full lead of the old calls is untouched, and a release without `lead_ms` has none.
    assert_eq!(hold.lead_us(), Some(2_000_000));
    let mut default_release = StartHold::default();
    default_release.begin(7, received_at);
    assert!(default_release.release_default());
    assert_eq!(default_release.lead_us_at(received_at), None);
}

/// The task takes the time when the message arrives, not when the window thread reads it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s3_the_task_records_the_receive_time_of_release_start() {
    use futures_util::{SinkExt, StreamExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = BattleLinkClient::spawn_url(link_url(port), Duration::from_millis(50)).unwrap();
    let (tcp, _) = listener.accept().await.unwrap();
    let mut server = tokio_tungstenite::accept_async(tcp).await.unwrap();
    server.next().await.unwrap().unwrap(); // hello
    let wait = |client: &BattleLinkClient| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(message) = client.try_recv() {
                return message;
            }
            assert!(Instant::now() < deadline, "no message from the link task");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    assert_eq!(tokio::task::block_in_place(|| wait(&client)), Inbound::Connected);

    let before_send = Instant::now();
    let release = LinkCommand::ReleaseStart { lead_ms: 2000 };
    server.send(Message::Text(serde_json::to_string(&release).unwrap())).await.unwrap();
    // The window thread is busy for a while (a slow frame) before it reads the message.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let read_at = Instant::now();
    let Inbound::ReleaseStart { lead_ms, received_at } =
        tokio::task::block_in_place(|| wait(&client))
    else {
        panic!("release_start is a message of its own");
    };
    assert_eq!(lead_ms, 2000);
    assert!(received_at >= before_send, "not before it was sent");
    assert!(
        read_at.duration_since(received_at) >= Duration::from_millis(250),
        "the time is from the arrival, not from the read"
    );
    // Applied with that time, the lead that is left already has the 300 ms taken off.
    let mut state = LinkState::default();
    state.start_hold.begin(7, before_send);
    state.apply_release_start(lead_ms, received_at);
    let left = state.start_hold.lead_us_at(read_at).unwrap();
    assert!(left <= 1_750_000, "left {left} us");
}

// ---------------------------------------------------------------------------
// S5: the comparison at the position both players have reached
// ---------------------------------------------------------------------------

fn track(total: u32, codes: &[u8]) -> PlayTrack {
    let mut track = PlayTrack::new(total);
    assert!(track.append_at(0, codes));
    track
}

#[test]
fn s5_a_shorter_opponent_is_taken_as_equal_to_me_for_what_has_not_arrived() {
    let own = track(20, &[0; 5]); // EX 10 after 5 notes
    // The opponent's two judges that have arrived are PGREAT too: nothing separates us.
    // (The old value was its EX at my 5th note, 4.)
    let peer = track(20, &[0, 0]);
    assert_eq!(compared_ex(Some(&own), 10, 5, &peer, false), 10);
    // Two GREAT: the difference at the position both have reached (2 notes) is 4 - 2 = 2.
    let peer = track(20, &[1, 1]);
    assert_eq!(compared_ex(Some(&own), 10, 5, &peer, false), 8);
    // Nothing has arrived: the opponent is equal to me.
    let peer = track(20, &[]);
    assert_eq!(compared_ex(Some(&own), 10, 5, &peer, false), 10);
    // I am ahead of nothing yet.
    assert_eq!(compared_ex(Some(&PlayTrack::new(20)), 0, 0, &peer, false), 0);
}

#[test]
fn s5_an_opponent_that_is_ahead_is_taken_at_my_position_as_before() {
    let own = track(20, &[0; 5]);
    let peer = track(20, &[0, 1, 0, 0, 2, 0, 0, 0]);
    // EX of the opponent after 5 notes: 2 + 1 + 2 + 2 + 0 = 7.
    assert_eq!(compared_ex(Some(&own), 10, 5, &peer, false), 7);
    // Exactly as many as I have: the same.
    let peer = track(20, &[0, 1, 0, 0, 2]);
    assert_eq!(compared_ex(Some(&own), 10, 5, &peer, false), 7);
}

#[test]
fn s5_a_settled_opponent_is_taken_at_my_position_as_before() {
    let own = track(20, &[0; 5]);
    let peer = track(20, &[1, 1]);
    // Its result is in (or it left): nothing is on its way, so its score at my position counts.
    assert_eq!(compared_ex(Some(&own), 10, 5, &peer, true), 2);
    assert_eq!(compared_ex(Some(&own), 10, 5, &peer, true), peer.ex_score_at(5));
}

#[test]
fn s5_without_the_own_judges_the_old_comparison_is_used() {
    let peer = track(20, &[1, 1]);
    assert_eq!(compared_ex(None, 10, 5, &peer, false), 2);
    // An own track that does not cover my position (its judges are not all known).
    let short = track(20, &[0, 0]);
    assert_eq!(compared_ex(Some(&short), 10, 5, &peer, false), 2);
}

/// The arena uses the same value for the bars and the ranks; a settled player is as before.
#[test]
fn s5_arena_standings_use_the_comparison() {
    let players = [
        ArenaPlayer { seat: 2, name: "b".into() },
        ArenaPlayer { seat: 3, name: "c".into() },
        ArenaPlayer { seat: 4, name: "d".into() },
    ];
    let mut arena = ArenaState::begin(1, "me", &players).unwrap();
    let own = track(20, &[0; 5]); // EX 10
    arena.apply_judges(2, 0, &[1, 1]); // behind, 2 GREAT: 10 - (4 - 2) = 8
    arena.apply_judges(3, 0, &[0; 8]); // ahead: EX 10 at my 5th note
    arena.apply_judges(4, 0, &[0, 0]); // settled with 4 points
    arena.apply_result(4, 5);
    let standings =
        arena_standings(&arena, 10, ArenaPhase::Play { my_past_notes: 5, own: Some(&own) });
    let values: Vec<u32> = standings.rows.iter().map(|row| row.value).collect();
    assert_eq!(values, [10, 8, 10, 4]);
    let currents: Vec<u32> = standings.rows.iter().map(|row| row.current_ex).collect();
    assert_eq!(currents, [10, 2, 16, 4], "the real EX scores are not changed");
    let ranks: Vec<u8> = standings.rows.iter().map(|row| row.rank).collect();
    assert_eq!(ranks, [1, 3, 1, 4]);
}

// ---------------------------------------------------------------------------
// S6: late arrival does not make the opponent look behind
// ---------------------------------------------------------------------------

/// Both players judge the same notes; the opponent's judges arrive `delay` notes late. The
/// difference is 0 at every moment (it used to be negative by the EX of the late notes).
#[test]
fn s6_the_same_judgements_give_a_zero_difference_whatever_the_delay() {
    let codes: Vec<u8> = (0..60).map(|i| [0, 0, 1, 0, 2, 0, 1][i % 7]).collect();
    for delay in [1_usize, 3, 7, 20] {
        let mut own = PlayTrack::new(60);
        let mut peer = PlayTrack::new(60);
        let mut old_was_behind = false;
        for mine in 1..=codes.len() {
            own.push_code(codes[mine - 1]);
            let arrived = mine.saturating_sub(delay);
            while (peer.past_notes() as usize) < arrived {
                peer.push_code(codes[peer.past_notes() as usize]);
            }
            let my_ex = own.ex_score();
            let shown = compared_ex(Some(&own), my_ex, mine as u32, &peer, false);
            assert_eq!(shown, my_ex, "delay {delay} notes, my note {mine}");
            old_was_behind |= peer.ex_score_at(mine as u32) < my_ex;
        }
        assert!(old_was_behind, "the old comparison showed the opponent behind (delay {delay})");
    }
}
