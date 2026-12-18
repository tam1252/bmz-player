//! The arena (3 or more players; docs/battle-arena.md): one judge track per seat, the ranking
//! and the rival computed from them every frame, and the snapshots handed to the skin.
//!
//! Everything here runs on the window thread and is pure data: tracks are filled by the link
//! messages, standings are recomputed from the tracks and the player's own score when a snapshot
//! is built. The gameplay thread never sees the arena.

use bms_battle_proto::{ArenaPlayer, PlayTrack};
use bmz_render::scene::{
    IR_RANKING_ENTRY_SLOTS, ResultIrRankingEntrySnapshot, ResultIrRankingName, ResultIrScope,
    ResultIrSnapshot, ResultIrState,
};
use bmz_render::snapshot::{ArenaPlayerRenderSnapshot, ArenaRenderSnapshot, RenderSnapshot};

use super::normalize_player_name;

/// Players of an arena including oneself (docs/battle-arena.md 2.1).
pub const ARENA_MAX_PLAYERS: usize = 8;
/// Upper bound of the judges kept per seat. The arena does not tell the note count (BMZ uses its
/// own chart's, which all players share), so tracks are only capped, not sized.
const ARENA_TRACK_CAP: u32 = 1_000_000;
/// Name of the ranking source shown by the IR panel of the arena Result (text 1020).
pub const ARENA_IR_PROVIDER_NAME: &str = "ARENA";

const CLEAR_NO_PLAY: u8 = 0;
const CLEAR_FAILED: u8 = 1;

/// One other player of the arena.
#[derive(Debug, Clone)]
pub struct ArenaPeer {
    pub seat: u8,
    pub name: String,
    pub track: PlayTrack,
    /// Clear lamp 0..=10 from `opponent_result`, once it arrived.
    pub clear: Option<u8>,
    /// Disconnected or quit during the play (`arena_player_left`).
    pub left: bool,
}

/// The arena as told by the tool.
#[derive(Debug, Clone)]
pub struct ArenaState {
    pub self_seat: u8,
    /// Own name from the room (trimmed, `None` when empty).
    pub self_name: Option<String>,
    /// Everyone but oneself, by ascending seat.
    pub peers: Vec<ArenaPeer>,
    /// `arena_end` arrived: every result is settled. The standings stay until the Result is left.
    pub ended: bool,
}

impl ArenaState {
    /// Builds the arena of an `arena_begin`. Seats outside 1..=8, oneself and duplicates are
    /// dropped; at most seven others are kept. `None` when no other player is left.
    pub fn begin(self_seat: u8, self_name: &str, players: &[ArenaPlayer]) -> Option<Self> {
        let mut peers: Vec<ArenaPeer> = Vec::new();
        for player in players {
            if !(1..=ARENA_MAX_PLAYERS as u8).contains(&player.seat)
                || player.seat == self_seat
                || peers.iter().any(|peer| peer.seat == player.seat)
            {
                continue;
            }
            peers.push(ArenaPeer {
                seat: player.seat,
                name: player.name.clone(),
                track: PlayTrack::new(ARENA_TRACK_CAP),
                clear: None,
                left: false,
            });
        }
        peers.sort_by_key(|peer| peer.seat);
        peers.truncate(ARENA_MAX_PLAYERS - 1);
        if peers.is_empty() {
            return None;
        }
        Some(Self { self_seat, self_name: normalize_player_name(self_name), peers, ended: false })
    }

    fn peer_mut(&mut self, seat: u8) -> Option<&mut ArenaPeer> {
        self.peers.iter_mut().find(|peer| peer.seat == seat)
    }

    /// `opponent_judges` with a seat. Unknown seats are dropped.
    pub fn apply_judges(&mut self, seat: u8, start_index: u32, codes: &[u8]) {
        if let Some(peer) = self.peer_mut(seat)
            && !peer.track.append_at(start_index, codes)
        {
            tracing::debug!(seat, start_index, "battle link: arena judges have a gap");
        }
    }

    /// `opponent_result` with a seat.
    pub fn apply_result(&mut self, seat: u8, clear: u8) {
        if let Some(peer) = self.peer_mut(seat) {
            peer.clear = Some(clear.min(10));
        }
    }

    /// `arena_player_left`. A player whose result already arrived stays as it was.
    pub fn mark_left(&mut self, seat: u8) {
        if let Some(peer) = self.peer_mut(seat)
            && peer.clear.is_none()
        {
            peer.left = true;
        }
    }

    /// `arena_player_restart`: the player began again, so its judges and result are dropped.
    pub fn restart(&mut self, seat: u8) {
        if let Some(peer) = self.peer_mut(seat) {
            peer.track = PlayTrack::new(ARENA_TRACK_CAP);
            peer.clear = None;
            peer.left = false;
        }
    }

    /// Every other player has its result or left, or the tool declared the arena over.
    pub fn is_settled(&self) -> bool {
        self.ended || self.peers.iter().all(|peer| peer.clear.is_some() || peer.left)
    }

    /// The lamp of a peer on the Result list: what it sent, else FAILED once it left or the
    /// arena ended without it, else NO PLAY while it may still send one.
    fn peer_lamp(&self, peer: &ArenaPeer) -> u8 {
        peer.clear.unwrap_or(if peer.left || self.ended { CLEAR_FAILED } else { CLEAR_NO_PLAY })
    }
}

/// Which values the standings use (docs/battle-arena.md 2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArenaPhase<'a> {
    /// Playing: the others compared at the position both have reached (docs/battle.md 21.3).
    /// `own` is the own judge track; without it (`None`, or one that does not cover
    /// `my_past_notes`) the others are taken at the note position oneself has processed
    /// (docs/battle-arena.md 2.3).
    Play { my_past_notes: u32, own: Option<&'a PlayTrack> },
    /// Result: everyone's latest (final) EX score.
    Result,
}

/// One player of the standings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArenaStanding {
    pub seat: u8,
    pub name: String,
    pub is_self: bool,
    /// The value that ranks (docs/battle-arena.md 2.3).
    pub value: u32,
    pub current_ex: u32,
    pub rank: u8,
    pub left: bool,
    /// Clear lamp for the Result list (peers only; oneself is filled by the caller).
    pub lamp: u8,
    /// The player's result arrived (oneself counts as arrived).
    pub arrived: bool,
}

/// The ranking in graph order: oneself first, then the others by ascending seat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArenaStandings {
    pub rows: Vec<ArenaStanding>,
}

impl ArenaStandings {
    pub fn self_rank(&self) -> u8 {
        self.rows.first().map_or(1, |row| row.rank)
    }

    /// The player oneself is compared with (docs/battle-arena.md 2.4): the best of the others
    /// while oneself is first (a tie for first included), else the player in first place. A tie
    /// goes to the player further left in the graph.
    pub fn rival(&self) -> Option<&ArenaStanding> {
        let others = self.rows.iter().skip(1);
        let best = others.clone().map(|row| row.value).max()?;
        others.into_iter().find(|row| row.value == best)
    }

    /// The snapshot for the skin; `result_final` is the Result's "every result settled".
    pub fn to_render(&self, self_seat: u8, result_final: bool) -> ArenaRenderSnapshot {
        ArenaRenderSnapshot {
            self_seat,
            self_rank: self.self_rank(),
            result_final,
            players: self
                .rows
                .iter()
                .map(|row| ArenaPlayerRenderSnapshot {
                    seat: row.seat,
                    name: row.name.clone(),
                    is_self: row.is_self,
                    rank: row.rank,
                    bar_ex: row.value,
                    current_ex: row.current_ex,
                    left: row.left,
                })
                .collect(),
        }
    }
}

/// Computes the standings. Equal values share a rank and the next ranks are skipped
/// (1, 1, 3).
pub fn arena_standings(arena: &ArenaState, my_ex: u32, phase: ArenaPhase<'_>) -> ArenaStandings {
    let mut rows = vec![ArenaStanding {
        seat: arena.self_seat,
        name: arena.self_name.clone().unwrap_or_default(),
        is_self: true,
        value: my_ex,
        current_ex: my_ex,
        rank: 1,
        left: false,
        lamp: CLEAR_NO_PLAY,
        arrived: true,
    }];
    for peer in &arena.peers {
        let current = peer.track.ex_score();
        let value = match phase {
            ArenaPhase::Play { my_past_notes, own } => super::compared_ex(
                own,
                my_ex,
                my_past_notes,
                &peer.track,
                peer.clear.is_some() || peer.left,
            ),
            ArenaPhase::Result => current,
        };
        rows.push(ArenaStanding {
            seat: peer.seat,
            name: peer.name.clone(),
            is_self: false,
            value,
            current_ex: current,
            rank: 1,
            left: peer.left,
            lamp: arena.peer_lamp(peer),
            arrived: peer.clear.is_some(),
        });
    }
    let values: Vec<u32> = rows.iter().map(|row| row.value).collect();
    for row in &mut rows {
        let better = values.iter().filter(|&&value| value > row.value).count();
        row.rank = (better + 1).min(ARENA_MAX_PLAYERS) as u8;
    }
    ArenaStandings { rows }
}

/// Playing: the rival into the target values (docs/battle-arena.md 3) and the arena into the
/// snapshot. The own score, judges and gauge are left alone.
pub fn apply_arena_to_snapshot(
    arena: &ArenaState,
    own: Option<&PlayTrack>,
    snapshot: &mut RenderSnapshot,
) {
    let standings = arena_standings(
        arena,
        snapshot.ex_score,
        ArenaPhase::Play { my_past_notes: snapshot.past_notes, own },
    );
    if let Some(rival) = standings.rival() {
        snapshot.target_ex_score = Some(rival.current_ex);
        snapshot.projected_target_ex_score = Some(rival.value);
        snapshot.resolved_target_name = Some(rival.name.clone());
    }
    snapshot.arena = Some(standings.to_render(arena.self_seat, false));
}

/// The IR ranking of the arena Result (docs/battle-arena.md 5.2): rows by rank, then the
/// graph order (oneself first, then the seat). The skin's IR panel shows the match.
pub fn arena_ir_snapshot(
    arena: &ArenaState,
    standings: &ArenaStandings,
    self_lamp: u8,
    elapsed_ms: i32,
) -> ResultIrSnapshot {
    let mut rows: Vec<&ArenaStanding> = standings.rows.iter().collect();
    rows.sort_by_key(|row| row.rank);
    let mut entries = [ResultIrRankingEntrySnapshot::EMPTY; IR_RANKING_ENTRY_SLOTS];
    for (slot, row) in entries.iter_mut().zip(&rows) {
        *slot = ResultIrRankingEntrySnapshot {
            rank: Some(i64::from(row.rank)),
            ex_score: Some(i64::from(row.value)),
            clear_index: Some(i64::from(if row.is_self { self_lamp } else { row.lamp })),
            player_name: ResultIrRankingName::from_display_name(&row.name),
        };
    }
    let mut counts = [0_u32; 11];
    let mut arrived = 0_u32;
    for row in &standings.rows {
        if row.arrived {
            arrived += 1;
            counts[usize::from(if row.is_self { self_lamp } else { row.lamp }).min(10)] += 1;
        }
    }
    let cleared: u32 = counts[2..].iter().sum();
    ResultIrSnapshot {
        online: true,
        state: ResultIrState::Loaded,
        provider_name: ResultIrRankingName::from_display_name(ARENA_IR_PROVIDER_NAME),
        user_name: ResultIrRankingName::from_display_name(
            arena.self_name.as_deref().unwrap_or_default(),
        ),
        connect_begin_ms: Some(elapsed_ms),
        connect_success_ms: Some(elapsed_ms),
        connect_fail_ms: None,
        rank: Some(i64::from(standings.self_rank())),
        total_player: Some(standings.rows.len() as i64),
        clear_rate: (arrived > 0)
            .then(|| (f64::from(cleared) * 100.0 / f64::from(arrived)).round() as i64),
        clear_counts: Some(counts),
        previous_rank: None,
        scope: ResultIrScope::Global,
        global_scope_supported: false,
        rival_scope_supported: false,
        scroll_offset: 0,
        scroll_max: 0,
        entries,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_arena(self_seat: u8, others: &[(u8, &str)]) -> ArenaState {
        let players: Vec<ArenaPlayer> = others
            .iter()
            .map(|&(seat, name)| ArenaPlayer { seat, name: name.to_string() })
            .collect();
        ArenaState::begin(self_seat, "me", &players).expect("arena")
    }

    fn pgreats(count: usize) -> Vec<u8> {
        vec![0; count]
    }

    #[test]
    fn begin_orders_seats_and_drops_invalid_players() {
        let players = [
            ArenaPlayer { seat: 4, name: "d".into() },
            ArenaPlayer { seat: 1, name: "a".into() },
            ArenaPlayer { seat: 4, name: "dup".into() },
            ArenaPlayer { seat: 2, name: "self".into() },
            ArenaPlayer { seat: 0, name: "zero".into() },
            ArenaPlayer { seat: 9, name: "nine".into() },
        ];
        let arena = ArenaState::begin(2, "  me ", &players).unwrap();
        let seats: Vec<u8> = arena.peers.iter().map(|peer| peer.seat).collect();
        assert_eq!(seats, [1, 4]);
        assert_eq!(arena.self_name.as_deref(), Some("me"));
        assert!(ArenaState::begin(2, "me", &[]).is_none());
    }

    #[test]
    fn ties_share_a_rank_and_skip_the_next() {
        let mut arena = make_arena(1, &[(2, "b"), (3, "c"), (4, "d")]);
        arena.apply_judges(2, 0, &pgreats(5));
        arena.apply_judges(3, 0, &pgreats(5));
        arena.apply_judges(4, 0, &pgreats(2));
        // I have 3 PGREAT (EX 6): b and c have 10, d has 4.
        let standings = arena_standings(&arena, 6, ArenaPhase::Result);
        let ranks: Vec<u8> = standings.rows.iter().map(|row| row.rank).collect();
        assert_eq!(ranks, [3, 1, 1, 4]);
    }

    #[test]
    fn play_compares_the_others_at_my_note_position() {
        let mut arena = make_arena(1, &[(2, "b")]);
        arena.apply_judges(2, 0, &pgreats(10));
        // I processed 3 notes: b's value is its EX after 3 notes (6), its current is 20.
        let standings =
            arena_standings(&arena, 4, ArenaPhase::Play { my_past_notes: 3, own: None });
        assert_eq!(standings.rows[1].value, 6);
        assert_eq!(standings.rows[1].current_ex, 20);
        assert_eq!(standings.self_rank(), 2);
    }

    #[test]
    fn rival_is_the_best_other_when_first_and_the_leader_otherwise() {
        let mut arena = make_arena(2, &[(1, "a"), (3, "c"), (4, "d")]);
        arena.apply_judges(1, 0, &pgreats(3));
        arena.apply_judges(3, 0, &pgreats(5));
        arena.apply_judges(4, 0, &pgreats(5));
        // I am first with EX 12: the rival is the best other, c (left of d on a tie).
        let first = arena_standings(&arena, 12, ArenaPhase::Result);
        assert_eq!(first.self_rank(), 1);
        assert_eq!(first.rival().map(|row| row.seat), Some(3));
        // I am third with EX 7 behind c and d (10): the leader at the left of the graph is c.
        let third = arena_standings(&arena, 7, ArenaPhase::Result);
        assert_eq!(third.self_rank(), 3);
        assert_eq!(third.rival().map(|row| row.seat), Some(3));
        // Tied for first: still compared with the best other.
        let tied = arena_standings(&arena, 10, ArenaPhase::Result);
        assert_eq!(tied.self_rank(), 1);
        assert_eq!(tied.rival().map(|row| row.seat), Some(3));
    }

    #[test]
    fn restart_and_left_keep_or_reset_the_track() {
        let mut arena = make_arena(1, &[(2, "b"), (3, "c")]);
        arena.apply_judges(2, 0, &pgreats(4));
        arena.mark_left(2);
        assert!(arena.peers[0].left);
        assert_eq!(arena.peers[0].track.ex_score(), 8, "a left player keeps its score");
        arena.restart(2);
        assert!(!arena.peers[0].left);
        assert_eq!(arena.peers[0].track.ex_score(), 0);
        // A result that already arrived is not undone by a later `left`.
        arena.apply_result(3, 6);
        arena.mark_left(3);
        assert!(!arena.peers[1].left);
    }

    #[test]
    fn settled_follows_results_departures_and_the_end() {
        let mut arena = make_arena(1, &[(2, "b"), (3, "c")]);
        assert!(!arena.is_settled());
        arena.apply_result(2, 5);
        arena.mark_left(3);
        assert!(arena.is_settled());
        let mut open = make_arena(1, &[(2, "b")]);
        assert!(!open.is_settled());
        open.ended = true;
        assert!(open.is_settled());
    }

    #[test]
    fn ir_rows_follow_rank_then_graph_order() {
        let mut arena = make_arena(2, &[(1, "a"), (3, "c")]);
        arena.apply_judges(1, 0, &pgreats(5));
        arena.apply_judges(3, 0, &pgreats(5));
        arena.apply_result(1, 6);
        arena.mark_left(3);
        let standings = arena_standings(&arena, 10, ArenaPhase::Result);
        let ir = arena_ir_snapshot(&arena, &standings, 5, 100);
        // All three have EX 10: oneself first, then seat 1, then seat 3.
        let names: Vec<&str> = ir.entries.iter().map(|entry| entry.player_name.as_str()).collect();
        assert_eq!(&names[..3], ["me", "a", "c"]);
        assert!(ir.entries[3].rank.is_none());
        assert_eq!(ir.rank, Some(1));
        assert_eq!(ir.total_player, Some(3));
        let lamps: Vec<Option<i64>> = ir.entries.iter().take(3).map(|e| e.clear_index).collect();
        assert_eq!(lamps, [Some(5), Some(6), Some(i64::from(CLEAR_FAILED))]);
        assert_eq!(ir.provider_name.as_str(), "ARENA");
        assert_eq!(ir.user_name.as_str(), "me");
        // Results arrived: me (5) and a (6); c left without one.
        assert_eq!(ir.clear_rate, Some(100));
        assert_eq!(ir.clear_counts.map(|counts| counts.iter().sum::<u32>()), Some(2));
    }
}
