//! app側の接続（docs/battle.md 4.2・4.6）の確認。`BattleLinkRuntime` を直接使い、
//! `WinitApp` やウィンドウは作らない。

use std::time::Duration;

use bms_battle_proto::LinkCommand;
use bmz_core::ids::NoteId;
use bmz_core::judge::{Judge, TimingSide};
use bmz_core::lane::Lane;
use bmz_core::time::TimeUs;
use bmz_gameplay::judge::model::JudgementEvent;
use bmz_gameplay::session::{SkinRuntimeEvent, SkinRuntimeEventKind};
use bmz_render::snapshot::RenderSnapshot;
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

use super::BattleLinkRuntime;
use crate::battle_link::{
    ArenaPhase, BattleLinkClient, arena_ir_snapshot, arena_standings, link_url,
};

fn opponent_begin(runtime: &mut BattleLinkRuntime, total_notes: u32) {
    runtime.link.apply_command(LinkCommand::OpponentBegin {
        name: "peer".into(),
        total_notes,
        self_name: None,
    });
}

/// docs/battle.md 15.3 / 15.6 H5・H6 at the runtime layer: `WinitApp::skin_player_name` takes
/// `BattleLinkRuntime::self_name()` (the own name during the opponent's display) and falls back
/// to the profile name when it is `None`. The `WinitApp` part itself is not reachable here.
#[test]
fn battle_link_runtime_self_name_is_given_while_the_opponent_is_shown() {
    let mut runtime = BattleLinkRuntime::default();
    assert_eq!(runtime.self_name(), None, "no opponent: the profile name is used");
    runtime.link.apply_command(LinkCommand::OpponentBegin {
        name: "peer".into(),
        total_notes: 4,
        self_name: Some(" rian ".into()),
    });
    assert_eq!(runtime.self_name(), Some("rian"));
    assert_eq!(runtime.opponent().unwrap().name, "peer", "the opponent name is unchanged");
    runtime.link.apply_command(LinkCommand::OpponentEnd);
    assert_eq!(runtime.self_name(), None, "after opponent_end the profile name is used");
}

#[test]
fn battle_link_runtime_blank_or_missing_self_name_gives_none() {
    let mut runtime = BattleLinkRuntime::default();
    runtime.link.apply_command(LinkCommand::OpponentBegin {
        name: "peer".into(),
        total_notes: 4,
        self_name: Some("   ".into()),
    });
    assert_eq!(runtime.self_name(), None);
    opponent_begin(&mut runtime, 4);
    assert_eq!(runtime.self_name(), None);
}

#[test]
fn battle_link_runtime_disconnect_drops_self_name() {
    let mut runtime = BattleLinkRuntime::default();
    runtime.link.apply_command(LinkCommand::OpponentBegin {
        name: "peer".into(),
        total_notes: 4,
        self_name: Some("rian".into()),
    });
    runtime.on_disconnected();
    assert_eq!(runtime.self_name(), None);
    assert!(runtime.opponent().is_none());
}

#[test]
fn battle_link_runtime_without_opponent_leaves_snapshot_untouched() {
    let mut runtime = BattleLinkRuntime::default();
    let mut snapshot = RenderSnapshot { past_notes: 2, ..Default::default() };
    runtime.observe_play_frame(&mut snapshot);
    runtime.observe_play_ending(&mut snapshot);
    assert_eq!(snapshot.target_ex_score, None);
    assert_eq!(snapshot.projected_target_ex_score, None);
    assert_eq!(snapshot.resolved_target_name, None);
    assert!(runtime.opponent().is_none());
}

#[test]
fn battle_link_runtime_opponent_sets_target_for_ahead_behind_and_unreceived() {
    let mut runtime = BattleLinkRuntime::default();
    opponent_begin(&mut runtime, 4);

    // 相手が何も送っていない。
    let mut snapshot = RenderSnapshot { past_notes: 3, ..Default::default() };
    runtime.observe_play_frame(&mut snapshot);
    assert_eq!(snapshot.target_ex_score, Some(0));
    assert_eq!(snapshot.projected_target_ex_score, Some(0));
    assert_eq!(snapshot.resolved_target_name.as_deref(), Some("peer"));

    // 相手: PG GR PG（EX 5）。
    runtime.link.apply_command(LinkCommand::OpponentJudges {
        start_index: 0,
        codes: vec![0, 1, 0],
        seat: None,
    });
    // 自分が遅れている（1件）: 相手の現在値 5、同じ位置の相手 2。
    let mut behind = RenderSnapshot { past_notes: 1, ..Default::default() };
    runtime.observe_play_frame(&mut behind);
    assert_eq!((behind.target_ex_score, behind.projected_target_ex_score), (Some(5), Some(2)));
    // 自分が先行している（4件）: 相手は届いた3件までの 5。
    let mut ahead = RenderSnapshot { past_notes: 4, ..Default::default() };
    runtime.observe_play_frame(&mut ahead);
    assert_eq!((ahead.target_ex_score, ahead.projected_target_ex_score), (Some(5), Some(5)));

    // opponent_end で表示を解除すると、以後は snapshot に触らない。
    runtime.link.apply_command(LinkCommand::OpponentEnd);
    let mut cleared = RenderSnapshot { past_notes: 1, ..Default::default() };
    runtime.observe_play_frame(&mut cleared);
    assert_eq!(cleared.target_ex_score, None);
    assert_eq!(cleared.projected_target_ex_score, None);
}

#[test]
fn battle_link_runtime_stop_resets_arm_and_opponent() {
    let mut runtime = BattleLinkRuntime::default();
    runtime.link.apply_command(LinkCommand::Arm {
        seed: 1,
        bms_random_seed: 2,
        arrange: None,
        mirror: false,
        opponent: None,
        lr2_seed: None,
    });
    opponent_begin(&mut runtime, 4);
    assert!(runtime.armed().is_some());
    assert!(runtime.opponent().is_some());
    runtime.stop();
    assert!(runtime.armed().is_none());
    assert!(runtime.opponent().is_none());
}

/// 無効化（`stop`）でクライアントを捨てると、接続が閉じる。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn battle_link_runtime_disable_closes_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = BattleLinkClient::spawn_url(link_url(port), Duration::from_millis(50)).unwrap();
    let mut runtime = BattleLinkRuntime { client: Some(client), ..Default::default() };
    let (tcp, _) = listener.accept().await.unwrap();
    let mut server = accept_async(tcp).await.unwrap();
    assert!(server.next().await.unwrap().is_ok());

    runtime.stop();
    assert!(runtime.client.is_none());
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match server.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "link was not closed after the client was disabled");
}

// ---------------------------------------------------------------------------
// docs/battle-arena.md (stage 4): the arena at the runtime layer. The acceptance tests A1..A15
// are written separately; these cover the wiring of the messages, the target values and the
// exclusion with the 1v1 opponent.
// ---------------------------------------------------------------------------

fn arena_begin(runtime: &mut BattleLinkRuntime) {
    runtime.link.apply_command(LinkCommand::ArenaBegin {
        self_seat: 2,
        self_name: " wak ".into(),
        players: vec![
            bms_battle_proto::ArenaPlayer { seat: 1, name: "a".into() },
            bms_battle_proto::ArenaPlayer { seat: 3, name: "c".into() },
            bms_battle_proto::ArenaPlayer { seat: 4, name: "d".into() },
        ],
    });
}

fn arena_judges(runtime: &mut BattleLinkRuntime, seat: Option<u8>, codes: Vec<u8>) {
    runtime.link.apply_command(LinkCommand::OpponentJudges { start_index: 0, codes, seat });
}

#[test]
fn hello_advertises_the_arena_capability() {
    let bms_battle_proto::LinkEvent::Hello { caps, .. } = crate::battle_link::hello_event() else {
        panic!("hello");
    };
    assert!(caps.iter().any(|cap| cap == bms_battle_proto::cap::ARENA));
}

#[test]
fn arena_feeds_the_rival_into_the_target_values_every_frame() {
    let mut runtime = BattleLinkRuntime::default();
    arena_begin(&mut runtime);
    assert_eq!(runtime.self_name(), Some("wak"), "own name comes from arena_begin");
    arena_judges(&mut runtime, Some(1), vec![0, 0, 0, 0]); // EX 8
    arena_judges(&mut runtime, Some(3), vec![0, 0]); // EX 4
    // Seatless judges in an arena are dropped.
    arena_judges(&mut runtime, None, vec![0; 20]);

    // I have processed 2 notes with EX 3: seat 1 is at 4 at this position (rival, leader).
    let mut snapshot = RenderSnapshot { past_notes: 2, ex_score: 3, ..Default::default() };
    runtime.observe_play_frame(&mut snapshot);
    assert_eq!(snapshot.target_ex_score, Some(8));
    assert_eq!(snapshot.projected_target_ex_score, Some(4));
    assert_eq!(snapshot.resolved_target_name.as_deref(), Some("a"));
    let arena = snapshot.arena.as_ref().expect("arena snapshot");
    assert_eq!(arena.self_seat, 2);
    let order: Vec<u8> = arena.players.iter().map(|player| player.seat).collect();
    assert_eq!(order, [2, 1, 3, 4], "oneself first, then ascending seats");
    assert_eq!(arena.self_rank, 3, "tied 3rd... 4 beats 3, 4 beats 3, 0 trails");

    // I pass seat 1 and 3 at the same position: the rival becomes the best other.
    let mut snapshot = RenderSnapshot { past_notes: 2, ex_score: 4, ..Default::default() };
    runtime.observe_play_frame(&mut snapshot);
    assert_eq!(snapshot.arena.as_ref().unwrap().self_rank, 1);
    assert_eq!(snapshot.resolved_target_name.as_deref(), Some("a"));
    assert_eq!(snapshot.projected_target_ex_score, Some(4));
}

#[test]
fn arena_and_one_to_one_exclude_each_other() {
    let mut runtime = BattleLinkRuntime::default();
    arena_begin(&mut runtime);
    // 1v1 messages without a seat do not touch the arena.
    runtime.link.apply_command(LinkCommand::OpponentResult { clear: 5, seat: None });
    assert_eq!(runtime.link.opponent_clear.value(), None);
    assert!(runtime.arena().is_some() && runtime.opponent().is_none());
    // A 1v1 round after the arena replaces it.
    opponent_begin(&mut runtime, 4);
    assert!(runtime.arena().is_none() && runtime.opponent().is_some());
    // ... and the arena replaces the 1v1 opponent.
    arena_begin(&mut runtime);
    assert!(runtime.arena().is_some() && runtime.opponent().is_none());
    // Messages with a seat outside an arena are dropped.
    runtime.link.apply_command(LinkCommand::ArenaEnd);
    runtime.on_disconnected();
    arena_judges(&mut runtime, Some(1), vec![0]);
    assert!(runtime.arena().is_none());
}

#[test]
fn arena_players_who_leave_restart_or_finish_are_tracked_per_seat() {
    let mut runtime = BattleLinkRuntime::default();
    arena_begin(&mut runtime);
    arena_judges(&mut runtime, Some(3), vec![0, 0, 0]);
    runtime.link.apply_command(LinkCommand::ArenaPlayerLeft { seat: 3 });
    let mut snapshot = RenderSnapshot { past_notes: 9, ..Default::default() };
    runtime.observe_play_frame(&mut snapshot);
    let seat3 = &snapshot.arena.as_ref().unwrap().players[2];
    assert!(seat3.left && seat3.current_ex == 6, "kept in place with its score");
    runtime.link.apply_command(LinkCommand::ArenaPlayerRestart { seat: 3 });
    let mut snapshot = RenderSnapshot { past_notes: 9, ..Default::default() };
    runtime.observe_play_frame(&mut snapshot);
    let seat3 = &snapshot.arena.as_ref().unwrap().players[2];
    assert!(!seat3.left && seat3.current_ex == 0);
    runtime.link.apply_command(LinkCommand::OpponentResult { clear: 6, seat: Some(3) });
    runtime.link.apply_command(LinkCommand::ArenaEnd);
    assert!(runtime.arena().is_some_and(|arena| arena.ended), "the standings stay for the Result");
    runtime.on_disconnected();
    assert!(runtime.arena().is_none());
}

/// Arena of four: oneself is seat 2 (EX 6 after my 3rd note), the others are seats 1, 3 and 4.
fn arena_frame(runtime: &mut BattleLinkRuntime, my_ex: u32, my_past_notes: u32) -> RenderSnapshot {
    let mut snapshot =
        RenderSnapshot { past_notes: my_past_notes, ex_score: my_ex, ..Default::default() };
    runtime.observe_play_frame(&mut snapshot);
    snapshot
}

/// docs/battle-arena.md A1: the ranking of four players comes from the judge tracks at my note
/// position (2.3). A tie shares the rank and skips the next one (1st, 1st, 3rd), and a player who
/// has not reached my position counts with its current EX.
#[test]
fn a1_four_player_arena_ranks_come_from_the_tracks_at_my_position_with_ties() {
    let mut runtime = BattleLinkRuntime::default();
    arena_begin(&mut runtime);
    arena_judges(&mut runtime, Some(1), vec![0, 0, 0, 0]); // EX 8; at my 3rd note 6
    arena_judges(&mut runtime, Some(3), vec![0, 0, 1]); // EX 5, reached my 3rd note
    arena_judges(&mut runtime, Some(4), vec![0, 0]); // EX 4, has not reached my 3rd note

    let snapshot = arena_frame(&mut runtime, 6, 3);
    let arena = snapshot.arena.as_ref().expect("arena snapshot");
    let seats: Vec<u8> = arena.players.iter().map(|player| player.seat).collect();
    assert_eq!(seats, [2, 1, 3, 4]);
    let ranks: Vec<u8> = arena.players.iter().map(|player| player.rank).collect();
    assert_eq!(ranks, [1, 1, 3, 4], "tie for first, then 3rd and 4th");
    let values: Vec<u32> = arena.players.iter().map(|player| player.bar_ex).collect();
    assert_eq!(values, [6, 6, 5, 4], "values at my note position");
    let currents: Vec<u32> = arena.players.iter().map(|player| player.current_ex).collect();
    assert_eq!(currents, [6, 8, 5, 4], "current EX of each player");
    assert_eq!(arena.self_rank, 1);
    // Oneself is first (tied): the rival is the best other, seat 1 (left on the tie).
    assert_eq!(snapshot.resolved_target_name.as_deref(), Some("a"));
    assert_eq!(snapshot.projected_target_ex_score, Some(6));
    assert_eq!(snapshot.target_ex_score, Some(8));
}

/// docs/battle-arena.md A2: the rival is the best other when oneself is first (a tie for first
/// included), and the first place otherwise (the left one on a tie). The sign of 153 follows the
/// rank: ex - rival value is positive when first, negative when behind, zero on a tie.
#[test]
fn a2_rival_and_the_sign_of_the_difference_follow_the_rank() {
    // (my EX, judges of seats 1, 3, 4 with my past notes = 2): (rival name, rival value, my rank).
    let cases: [(u32, [&[u8]; 3], &str, u32, u8); 4] = [
        // Me first: seat 1 (3) is the best other. 153 = 4 - 3 = +1.
        (4, [&[0, 1], &[1, 1], &[]], "a", 3, 1),
        // Me second: seat 1 (4) leads. 153 = 2 - 4 = -2.
        (2, [&[0, 0], &[1, 1], &[]], "a", 4, 2),
        // Me tied for first with seat 1 (4): the best other is seat 1. 153 = 0.
        (4, [&[0, 0], &[1, 1], &[]], "a", 4, 1),
        // Me third (EX 3; seats 3 and 4 at 4 are ahead, seat 1 at 2 is behind): the left one of
        // the leaders (seat 3) is the rival. 153 = 3 - 4 = -1.
        (3, [&[1, 1], &[0, 0], &[0, 0]], "c", 4, 3),
    ];
    for (my_ex, judges, rival_name, rival_value, my_rank) in cases {
        let mut runtime = BattleLinkRuntime::default();
        arena_begin(&mut runtime);
        for (seat, codes) in [1_u8, 3, 4].into_iter().zip(judges) {
            arena_judges(&mut runtime, Some(seat), codes.to_vec());
        }
        let snapshot = arena_frame(&mut runtime, my_ex, 2);
        assert_eq!(snapshot.arena.as_ref().unwrap().self_rank, my_rank, "EX {my_ex}");
        assert_eq!(snapshot.resolved_target_name.as_deref(), Some(rival_name), "EX {my_ex}");
        assert_eq!(snapshot.projected_target_ex_score, Some(rival_value), "EX {my_ex}");
    }
}

/// docs/battle-arena.md A3: when the order changes, the rival, its name and its values change on
/// the next frame (values 153 / 121 / 114 / text 1 are read from these fields).
#[test]
fn a3_the_rival_name_and_values_switch_on_the_next_frame_when_the_order_changes() {
    let mut runtime = BattleLinkRuntime::default();
    arena_begin(&mut runtime);
    arena_judges(&mut runtime, Some(1), vec![0, 0]); // value 4 at 2 notes, 4 at 4 notes
    arena_judges(&mut runtime, Some(3), vec![1, 1, 0, 0]); // value 2 at 2 notes, 6 at 4 notes

    // Frame 1 (2 notes): me 2, seat 1 4, seat 3 2. Seat 1 is the rival.
    let first = arena_frame(&mut runtime, 2, 2);
    assert_eq!(first.resolved_target_name.as_deref(), Some("a"));
    assert_eq!(first.projected_target_ex_score, Some(4));
    assert_eq!(first.target_ex_score, Some(4));

    // Frame 2 (4 notes): me 4, seat 1 4, seat 3 6. Seat 3 is now the leader and the rival.
    let second = arena_frame(&mut runtime, 4, 4);
    assert_eq!(second.resolved_target_name.as_deref(), Some("c"));
    assert_eq!(second.projected_target_ex_score, Some(6));
    assert_eq!(second.target_ex_score, Some(6));
    assert_eq!(second.arena.as_ref().unwrap().self_rank, 2);
}

/// docs/battle-arena.md A7 (1v1 side): during a 1v1 round the arena is absent, so the skin
/// sees no arena (20400 false). During an arena the 1v1 opponent is absent.
#[test]
fn a7_one_versus_one_has_no_arena_and_an_arena_has_no_one_versus_one_opponent() {
    let mut runtime = BattleLinkRuntime::default();
    opponent_begin(&mut runtime, 4);
    let mut snapshot = RenderSnapshot { past_notes: 1, ..Default::default() };
    runtime.observe_play_frame(&mut snapshot);
    assert!(snapshot.arena.is_none(), "1v1: 20400 stays false");

    let mut runtime = BattleLinkRuntime::default();
    arena_begin(&mut runtime);
    let snapshot = arena_frame(&mut runtime, 0, 1);
    assert!(snapshot.arena.is_some(), "arena: 20400 true");
    assert!(runtime.opponent().is_none(), "arena: no 1v1 opponent, so 20300 stays false");
}

/// docs/battle-arena.md A8: the Result IR of the arena lists the match, in rank order (oneself
/// first on a tie, then the seats), with names, EX, clear lamps, 179 (own rank) and 180 (players).
#[test]
fn a8_result_ir_lists_the_match_with_rank_name_ex_lamp_and_counts() {
    let mut runtime = BattleLinkRuntime::default();
    arena_begin(&mut runtime);
    arena_judges(&mut runtime, Some(1), vec![0, 0, 0, 0, 0]); // EX 10
    arena_judges(&mut runtime, Some(3), vec![0, 0, 1]); // EX 5
    arena_judges(&mut runtime, Some(4), vec![]); // EX 0
    runtime.link.apply_command(LinkCommand::OpponentResult { clear: 6, seat: Some(1) });
    runtime.link.apply_command(LinkCommand::OpponentResult { clear: 4, seat: Some(3) });
    runtime.link.apply_command(LinkCommand::OpponentResult { clear: 2, seat: Some(4) });
    let arena = runtime.arena().expect("arena");
    let standings = arena_standings(arena, 7, ArenaPhase::Result);
    let ir = arena_ir_snapshot(arena, &standings, 5, 1000);

    let rows: Vec<(Option<i64>, &str, Option<i64>, Option<i64>)> = ir
        .entries
        .iter()
        .take(4)
        .map(|entry| (entry.rank, entry.player_name.as_str(), entry.ex_score, entry.clear_index))
        .collect();
    assert_eq!(
        rows,
        [
            (Some(1), "a", Some(10), Some(6)),
            (Some(2), "wak", Some(7), Some(5)),
            (Some(3), "c", Some(5), Some(4)),
            (Some(4), "d", Some(0), Some(2)),
        ]
    );
    assert!(ir.entries[4].rank.is_none(), "rows 5 to 10 are empty");
    assert_eq!(ir.rank, Some(2), "179: my rank");
    assert_eq!(ir.total_player, Some(4), "180: players of the arena");
    assert_eq!(ir.provider_name.as_str(), "ARENA");
}

/// docs/battle-arena.md A9: results and judges that arrive late update the Result rows and the
/// rank, and 20405 (all results settled) becomes true only when every player has its result.
#[test]
fn a9_late_results_update_the_rows_and_settle_the_arena_when_all_have_arrived() {
    let mut runtime = BattleLinkRuntime::default();
    arena_begin(&mut runtime);
    arena_judges(&mut runtime, Some(1), vec![0, 0]); // EX 4
    arena_judges(&mut runtime, Some(3), vec![0, 0, 0]); // EX 6
    let me = 7;

    // Nothing but the judges has arrived: me first, seat 3 has no lamp yet (NO PLAY = 0).
    let arena = runtime.arena().expect("arena");
    let standings = arena_standings(arena, me, ArenaPhase::Result);
    assert_eq!(standings.self_rank(), 1);
    assert!(!arena.is_settled());
    let ir = arena_ir_snapshot(arena, &standings, 5, 0);
    assert_eq!(ir.entries[0].player_name.as_str(), "wak", "me first, rank 1 for EX 7 vs 6");
    assert_eq!(ir.entries[1].clear_index, Some(0), "seat 3 has no result yet");
    assert_eq!(ir.clear_rate, Some(100), "only me has arrived: 1 of 1 cleared");

    // Seat 3's judges arrive late and it goes ahead; then the results come.
    arena_judges(&mut runtime, Some(3), vec![0; 10]); // EX 20
    runtime.link.apply_command(LinkCommand::OpponentResult { clear: 5, seat: Some(1) });
    let arena = runtime.arena().expect("arena");
    let standings = arena_standings(arena, me, ArenaPhase::Result);
    assert_eq!(standings.self_rank(), 2, "seat 3 is now first");
    assert!(!arena.is_settled(), "seat 3 has no result yet");
    runtime.link.apply_command(LinkCommand::OpponentResult { clear: 6, seat: Some(3) });
    assert!(!runtime.arena().expect("arena").is_settled(), "seat 4 has no result yet");
    runtime.link.apply_command(LinkCommand::OpponentResult { clear: 2, seat: Some(4) });
    let arena = runtime.arena().expect("arena");
    let standings = arena_standings(arena, me, ArenaPhase::Result);
    assert!(arena.is_settled());
    assert!(standings.to_render(arena.self_seat, arena.is_settled()).result_final, "20405 true");
    let ir = arena_ir_snapshot(arena, &standings, 5, 0);
    assert_eq!(ir.entries[0].player_name.as_str(), "c");
    assert_eq!(ir.entries[0].ex_score, Some(20));
    assert_eq!(ir.entries[0].clear_index, Some(6));
    assert_eq!(ir.entries[2].clear_index, Some(5), "seat 1 arrived");
}

/// docs/battle-arena.md A10: a player who left stays in the list with the EX it had at that time
/// and FAILED, and the list keeps its rank.
#[test]
fn a10_a_player_who_left_stays_in_the_list_with_its_ex_and_failed() {
    let mut runtime = BattleLinkRuntime::default();
    arena_begin(&mut runtime);
    arena_judges(&mut runtime, Some(3), vec![0, 0, 0]); // EX 6 when it left
    runtime.link.apply_command(LinkCommand::ArenaPlayerLeft { seat: 3 });
    // Its judges stop; the arena goes on and then ends.
    runtime.link.apply_command(LinkCommand::ArenaEnd);
    let arena = runtime.arena().expect("arena stays for the Result");
    let standings = arena_standings(arena, 8, ArenaPhase::Result);
    let ir = arena_ir_snapshot(arena, &standings, 5, 0);
    let left = ir
        .entries
        .iter()
        .find(|entry| entry.player_name.as_str() == "c")
        .expect("the player who left is listed");
    assert_eq!(left.ex_score, Some(6), "its EX at the time it left");
    assert_eq!(left.clear_index, Some(1), "FAILED");
    assert!(left.rank.is_some());
    assert_eq!(ir.total_player, Some(4), "the leaver is counted in 180");
}

/// docs/battle-arena.md A11 (what is feasible in a unit test): the arena writes only the rival
/// target fields and the arena snapshot. Every other field of the play snapshot, including the
/// own EX score, the judges and the gauge that the saved score is made of, is left as it was.
/// The saved score itself is written by the gameplay session, which never sees the arena: that
/// path is not reachable from this test.
#[test]
fn a11_arena_does_not_touch_the_own_score_fields_of_the_play_snapshot() {
    let base = RenderSnapshot {
        past_notes: 3,
        ex_score: 6,
        combo: 2,
        max_combo: 2,
        total_notes: 10,
        gauge: 61.5,
        ..Default::default()
    };
    let mut alone = base.clone();
    BattleLinkRuntime::default().observe_play_frame(&mut alone);

    let mut runtime = BattleLinkRuntime::default();
    arena_begin(&mut runtime);
    arena_judges(&mut runtime, Some(1), vec![0, 0, 0, 0]);
    arena_judges(&mut runtime, Some(3), vec![1, 1]);
    let mut with_arena = base.clone();
    runtime.observe_play_frame(&mut with_arena);
    assert!(with_arena.arena.is_some() && with_arena.target_ex_score.is_some());

    let mut stripped = with_arena.clone();
    stripped.target_ex_score = alone.target_ex_score;
    stripped.projected_target_ex_score = alone.projected_target_ex_score;
    stripped.resolved_target_name = alone.resolved_target_name.clone();
    stripped.arena = None;
    assert_eq!(stripped, alone, "only the target fields and the arena differ");
    assert_eq!(with_arena.ex_score, 6);
    assert_eq!(with_arena.gauge, 61.5);
}

// ---------------------------------------------------------------------------
// docs/battle.md 21 (S2, S6): the link messages are taken in before the snapshot is made, and
// a late opponent does not look behind.
// ---------------------------------------------------------------------------

/// S2: what the opponent's judges brought is in the picture of the frame that takes them in, when
/// `intake` runs before the snapshot is made (the frame does this before `consume_active_play`).
/// Without it, the same frame is made without them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s2_opponent_judges_that_arrived_are_in_the_same_frames_snapshot() {
    use bms_battle_proto::LinkEvent;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = BattleLinkClient::spawn_url(link_url(port), Duration::from_millis(50)).unwrap();
    let mut runtime = BattleLinkRuntime { client: Some(client), ..Default::default() };
    let (tcp, _) = listener.accept().await.unwrap();
    let mut server = accept_async(tcp).await.unwrap();
    let hello = server.next().await.unwrap().unwrap();
    let hello: LinkEvent = serde_json::from_str(hello.to_text().unwrap()).unwrap();
    assert!(matches!(hello, LinkEvent::Hello { .. }));
    // `Connected` is taken in by the first frames.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !runtime.connected {
        runtime.intake();
        assert!(std::time::Instant::now() < deadline, "not connected");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let begin =
        LinkCommand::OpponentBegin { name: "peer".into(), total_notes: 10, self_name: None };
    let judges = LinkCommand::OpponentJudges { start_index: 0, codes: vec![0; 4], seat: None };
    for command in [begin, judges] {
        server.send(Message::Text(serde_json::to_string(&command).unwrap())).await.unwrap();
    }
    // The messages are in the task's queue now; the window thread has not taken them in yet.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let snapshot = || RenderSnapshot { past_notes: 4, ex_score: 6, ..Default::default() };

    let mut before_intake = snapshot();
    runtime.observe_play_frame(&mut before_intake);
    assert_eq!(before_intake.target_ex_score, None, "a snapshot made before the intake");

    runtime.intake();
    let mut same_frame = snapshot();
    runtime.observe_play_frame(&mut same_frame);
    assert_eq!(same_frame.target_ex_score, Some(8), "the judges are in the frame that took them");
    assert_eq!(same_frame.resolved_target_name.as_deref(), Some("peer"));
}

/// S2, the order inside the frame: the early intake is called before `consume_active_play`, which
/// is where the snapshot of the play gets the opponent's values. (`WinitApp` cannot be made in a
/// test, so the order of the two calls in the frame is read from the source.)
#[test]
fn s2_the_frame_takes_the_link_in_before_consume_active_play() {
    let source = include_str!("../lifecycle.rs");
    let intake = source.find(concat!("self.intake_battle_", "link();")).expect("intake call");
    let consume = source.find(concat!("self.consume_active_", "play();")).expect("consume call");
    assert!(intake < consume, "intake_battle_link must come before consume_active_play");
    let source = include_str!("../battle_link.rs");
    let poll_fn = source.find("fn poll_battle_link").expect("poll_battle_link");
    let body = &source[poll_fn..];
    let end = body.find("fn sync_battle_link_client").expect("next function");
    assert!(
        !body[..end].contains(concat!(".try_", "recv()")),
        "the later poll must not read again"
    );
}

fn judged_event(sequence: u64, judge: Judge) -> SkinRuntimeEvent {
    SkinRuntimeEvent {
        sequence,
        kind: SkinRuntimeEventKind::Judgement(JudgementEvent {
            note_id: Some(NoteId(sequence as u32)),
            lane: Lane::Key3,
            judge,
            side: TimingSide::Slow,
            delta: TimeUs(1500),
            time: TimeUs(sequence as i64 * 100_000),
            affects_score: true,
            advances_score: true,
        }),
    }
}

/// S6 at the runtime: both play the same judgements and the opponent's arrive 3 notes late. The
/// target the skin gets (the bar and the difference are made from it) equals my own EX score at
/// every frame, so the difference is 0 (it was negative by the EX of the late notes).
#[test]
fn s6_a_late_opponent_with_the_same_judgements_shows_no_difference() {
    let judges = [Judge::PGreat, Judge::PGreat, Judge::Great, Judge::PGreat, Judge::Good];
    let codes: Vec<u8> = (0..30).map(|i| [0, 0, 1, 0, 2][i % 5]).collect();
    let mut runtime = BattleLinkRuntime {
        connected: true,
        current_play: Some(1),
        own_track: bms_battle_proto::PlayTrack::new(30),
        ..Default::default()
    };
    opponent_begin(&mut runtime, 30);
    let (mut my_ex, mut sent) = (0_u32, 0_usize);
    let mut old_showed_behind = false;
    for mine in 1..=30_usize {
        my_ex += [2, 2, 1, 2, 0][(mine - 1) % 5];
        // The opponent's judges of the notes up to `mine - 3` have arrived.
        let arrived = mine.saturating_sub(3);
        if arrived > sent {
            runtime.link.apply_command(LinkCommand::OpponentJudges {
                start_index: sent as u32,
                codes: codes[sent..arrived].to_vec(),
                seat: None,
            });
            sent = arrived;
        }
        let mut snapshot = RenderSnapshot {
            past_notes: mine as u32,
            ex_score: my_ex,
            skin_events: vec![judged_event(mine as u64, judges[(mine - 1) % 5])],
            ..Default::default()
        };
        runtime.observe_play_frame(&mut snapshot);
        assert_eq!(snapshot.projected_target_ex_score, Some(my_ex), "my note {mine}");
        let actual = runtime.opponent().unwrap().track.ex_score();
        assert_eq!(snapshot.target_ex_score, Some(actual), "the real score stays");
        old_showed_behind |= runtime.opponent().unwrap().track.ex_score_at(mine as u32) < my_ex;
    }
    assert!(old_showed_behind, "the old comparison showed the opponent behind");
}

/// The arena: the same, for every other player and the rank.
#[test]
fn s6_a_late_player_of_the_arena_is_not_ranked_below_an_equal_one() {
    let judges = [Judge::PGreat, Judge::Great];
    let mut runtime = BattleLinkRuntime {
        connected: true,
        current_play: Some(1),
        own_track: bms_battle_proto::PlayTrack::new(40),
        ..Default::default()
    };
    arena_begin(&mut runtime);
    let mut my_ex = 0;
    for mine in 1..=20_usize {
        my_ex += [2, 1][(mine - 1) % 2];
        // Seat 1 is 2 notes late, seat 3 is 5 late, seat 4 is up to date.
        for (seat, late) in [(1_u8, 2_usize), (3, 5), (4, 0)] {
            let have = mine.saturating_sub(late);
            let peer = runtime.arena().unwrap().peers.iter().find(|p| p.seat == seat).unwrap();
            let sent = peer.track.past_notes() as usize;
            if have > sent {
                let codes: Vec<u8> = (sent..have).map(|i| [0, 1][i % 2]).collect();
                runtime.link.apply_command(LinkCommand::OpponentJudges {
                    start_index: sent as u32,
                    codes,
                    seat: Some(seat),
                });
            }
        }
        let mut snapshot = RenderSnapshot {
            past_notes: mine as u32,
            ex_score: my_ex,
            skin_events: vec![judged_event(mine as u64, judges[(mine - 1) % 2])],
            ..Default::default()
        };
        runtime.observe_play_frame(&mut snapshot);
        let arena = snapshot.arena.as_ref().unwrap();
        for player in &arena.players {
            assert_eq!(player.bar_ex, my_ex, "seat {} at my note {mine}", player.seat);
            assert_eq!(player.rank, 1, "seat {} at my note {mine}", player.seat);
        }
    }
}
