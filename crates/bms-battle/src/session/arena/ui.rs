//! `state.room` of an arena room (docs/battle-arena.md 14.6) and its builder.

use super::rank::{self, clear_name};
use super::{ArenaRoom, Rec};
use crate::session::lag::{self, UiJudgeLag};
use crate::session::{Core, Phase, RoomSettings};
use bms_battle_proto::ChartInfo;
use serde::Serialize;
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiArenaInfo {
    pub capacity: u8,
    /// The own seat.
    pub me: u8,
    /// The seat of the host.
    pub host: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiArenaMember {
    pub seat: u8,
    pub name: String,
    pub firsts: u32,
    /// The member's player (BMZ) is connected.
    pub link: bool,
    /// Has the chart of the round: `null` while unanswered or outside a round.
    pub have: Option<bool>,
    pub ready: bool,
    /// The member's player is ready to start (held start); `null` when no held start is used.
    pub start_ready: Option<bool>,
    /// `"player"` / `"spectator"` in this round, `null` while not decided.
    pub role: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiArenaPlayer {
    pub seat: u8,
    /// The name at the start of the round (kept after the member left, until the round ends).
    pub name: String,
    pub playing: bool,
    pub ex: u32,
    /// The EX score at the note the own player has just passed (docs/battle-arena.md 2.3).
    pub ex_at_my_note: u32,
    pub max_ex: u32,
    pub past_notes: u32,
    pub total_notes: u32,
    pub max_combo: u32,
    pub bp: u32,
    pub gauge: f32,
    /// Clear lamp name (`"failed"`, `"hard"`, ...); `null` until the result arrives.
    pub clear: Option<&'static str>,
    #[serde(rename = "final")]
    pub is_final: bool,
    /// Left the room or quit during the play.
    pub left: bool,
    pub rank: u32,
    /// The arrangement option the player used (`play_start.arrange`, lower case); `null` until
    /// its play has started (docs/battle.md 20.6).
    pub arrange: Option<String>,
    /// The key lanes of the play were mirrored for the 2P side.
    pub mirror: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiArenaRound {
    pub number: u32,
    pub phase: &'static str,
    pub chart: Option<ChartInfo>,
    pub countdown_ms: u64,
    pub start_error: Option<String>,
    pub same_layout: Option<bool>,
    /// The host may press "start now".
    pub can_start_now: bool,
    pub ready_count: u32,
    /// The own player cannot start a chart: the play is started by hand (link protocol 5.5).
    pub manual_start: bool,
    pub players: Vec<UiArenaPlayer>,
    /// The own tool joined after the start signal: it has no scores of this round
    /// (docs/battle-arena.md 13.7); `players` is empty.
    pub scores_hidden: bool,
    /// The seat the difference is taken against; `null` for a spectator.
    pub rival: Option<u8>,
    pub diff: Option<i64>,
    /// Delay of the judgements of the slowest opponent (docs/battle.md 21.4); `null` before any.
    pub judge_lag_ms: Option<UiJudgeLag>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiArenaHistoryPlayer {
    pub seat: u8,
    pub name: String,
    pub ex: u32,
    pub clear: &'static str,
    pub rank: u32,
    pub arrange: Option<String>,
    pub mirror: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiArenaHistory {
    pub number: u32,
    pub chart: ChartInfo,
    pub max_ex: u32,
    pub players: Vec<UiArenaHistoryPlayer>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiArenaRoom {
    pub code: String,
    /// Invite code `<relay URL>#<room code>` (or the room code alone on a public relay).
    pub invite: String,
    pub invite_scope: &'static str,
    pub arena: UiArenaInfo,
    pub members: Vec<UiArenaMember>,
    pub settings: RoomSettings,
    /// The players can fix the arrangement by an LR2 seed (`arm_lr2`) and at least one is an LR2
    /// player (docs/battle.md 20.3).
    pub lr2_seed_room: bool,
    /// An LR2 seed room in which every player also has `arm_lr2_srandom`: the room's S-RANDOM is
    /// the battle S-RANDOM and is aligned (docs/battle.md 23.3, 23.4).
    pub lr2_srandom_room: bool,
    /// "Ready" cannot be given: the own player's arrangement option is not one a battle can use
    /// and the room does not fix the layout (docs/battle.md 20.6.1); `null` otherwise.
    pub ready_blocked: Option<String>,
    pub picker: u8,
    pub candidate: Option<ChartInfo>,
    pub round: UiArenaRound,
    pub history: Vec<UiArenaHistory>,
    /// Names of the champions once the match is over; `null` before.
    pub champions: Option<Vec<String>>,
}

impl Rec {
    fn clear(&self) -> Option<&'static str> {
        match (&self.side.result, self.side.is_final) {
            (Some(result), _) => Some(clear_name(result.clear)),
            (None, true) => Some("failed"),
            (None, false) => None,
        }
    }
}

impl ArenaRoom {
    /// The value a player is compared by (docs/battle-arena.md 2.3, docs/battle.md 21.3); a
    /// spectator, or a player after its own play, sees everyone's current EX score.
    ///
    /// For the others it is the own current EX score minus the difference at the position both
    /// have reached (`p` = the smaller of the two counts of judged notes): what has not arrived yet
    /// counts as equal to the own play. An opponent that is ahead, or one that is settled (its
    /// result is in, or it left), has no such part: its EX score at the own note is used.
    fn value_of(&self, rec: &Rec) -> u32 {
        let Some(mine) = self.round.recs.get(&self.me) else { return rec.side.ex() };
        if rec.seat == self.me || mine.side.is_final {
            return rec.side.ex();
        }
        let at = mine.side.track.past_notes();
        if rec.side.is_final || rec.left {
            return rec.side.track.ex_score_at(at);
        }
        let p = at.min(rec.side.track.past_notes());
        let own_after = mine.side.track.ex_score().saturating_sub(mine.side.track.ex_score_at(p));
        own_after + rec.side.track.ex_score_at(p)
    }

    /// `(seat, value)` of every player of the round, in seat order.
    fn values(&self) -> Vec<(u8, u32)> {
        let finished = self.round.phase == Phase::Finished;
        self.round
            .recs
            .values()
            .map(|rec| (rec.seat, if finished { rec.side.ex() } else { self.value_of(rec) }))
            .collect()
    }

    pub(in crate::session) fn ui(&self, core: &Core, now: Instant) -> UiArenaRoom {
        let round = &self.round;
        let values = self.values();
        let ranks = rank::ranks(&values);
        let value = |seat: u8| values.iter().find(|&&(s, _)| s == seat).map_or(0, |&(_, v)| v);
        let in_round = matches!(round.phase, Phase::Countdown | Phase::Playing | Phase::Finished);
        let (rival, diff) = if in_round && round.recs.contains_key(&self.me) {
            match rank::rival(self.me, &values) {
                Some(seat) => {
                    (Some(seat), Some(i64::from(value(self.me)) - i64::from(value(seat))))
                }
                None => (None, None),
            }
        } else {
            (None, None)
        };
        let countdown_ms = match (&round.go, round.phase) {
            (Some(go), Phase::Countdown) => {
                u64::try_from(go.starts_at.saturating_duration_since(now).as_millis())
                    .unwrap_or(u64::MAX)
            }
            _ => 0,
        };
        let picker = self.shown_picker();
        let candidate = if picker == self.me {
            core.select.clone()
        } else {
            self.members.get(&picker).and_then(|member| member.candidate.clone())
        };
        let sync_shown =
            round.sync_planned && matches!(round.phase, Phase::Countdown | Phase::Playing);
        let members = self
            .members
            .iter()
            .map(|(&seat, member)| {
                let is_player = round.players.contains(&seat) && !member.late && !round.observer;
                let role = match round.phase {
                    Phase::Countdown | Phase::Playing | Phase::Finished => {
                        Some(if is_player { "player" } else { "spectator" })
                    }
                    _ => {
                        (member.late || (seat == self.me && round.observer)).then_some("spectator")
                    }
                };
                UiArenaMember {
                    seat,
                    name: member.name.clone(),
                    firsts: member.firsts,
                    link: if seat == self.me { core.link_connected } else { member.app.is_some() },
                    have: round.have.get(&seat).copied(),
                    ready: round.ready.contains(&seat),
                    start_ready: (sync_shown && is_player)
                        .then(|| round.start_ready.contains(&seat)),
                    role,
                }
            })
            .collect();
        let players = round
            .recs
            .values()
            .map(|rec| UiArenaPlayer {
                seat: rec.seat,
                name: rec.name.clone(),
                playing: rec.side.play_id.is_some() && !rec.side.is_final,
                ex: rec.side.ex(),
                ex_at_my_note: value(rec.seat),
                max_ex: rec.side.max_ex(),
                past_notes: if rec.side.result.is_some() {
                    rec.side.track.total_notes()
                } else {
                    rec.side.track.past_notes()
                },
                total_notes: rec.side.track.total_notes(),
                max_combo: rec
                    .side
                    .result
                    .as_ref()
                    .map_or(rec.side.track.max_combo(), |result| result.max_combo),
                bp: rec.side.result.as_ref().map_or(rec.side.track.bp(), |result| result.bp),
                gauge: rec.side.gauge,
                clear: rec.clear(),
                is_final: rec.side.is_final,
                left: rec.left,
                rank: ranks.get(&rec.seat).copied().unwrap_or(1),
                arrange: rec.side.arrange.clone(),
                mirror: rec.side.mirror,
            })
            .collect();
        let champions = (self.match_over() && round.phase == Phase::Finished).then(|| {
            let firsts = self.members.iter().map(|(&seat, member)| (seat, member.firsts)).collect();
            rank::champions(&firsts)
                .into_iter()
                .filter_map(|seat| self.members.get(&seat).map(|member| member.name.clone()))
                .collect()
        });
        UiArenaRoom {
            code: self.code.clone(),
            invite: self.invite.clone(),
            invite_scope: self.invite_scope.as_str(),
            arena: UiArenaInfo { capacity: self.capacity, me: self.me, host: self.host() },
            members,
            settings: self.settings.clone(),
            lr2_seed_room: self.lr2_room_for_ui(core),
            lr2_srandom_room: self.lr2_srandom_room_for_ui(core),
            ready_blocked: self.ready_blocked(core),
            picker,
            candidate,
            round: UiArenaRound {
                number: self.round_no,
                phase: round.phase.name(),
                chart: round.chart.clone(),
                countdown_ms,
                start_error: round.start_error.clone(),
                same_layout: self.same_layout(core),
                can_start_now: self.can_start_now(),
                ready_count: u32::try_from(self.ready_count()).unwrap_or(u32::MAX),
                manual_start: round.manual_start,
                players,
                scores_hidden: round.observer
                    && matches!(round.phase, Phase::Countdown | Phase::Playing | Phase::Finished),
                rival,
                diff,
                judge_lag_ms: lag::slowest(
                    round.recs.values().filter(|rec| rec.seat != self.me).map(|rec| rec.lag.ui()),
                ),
            },
            history: self
                .history
                .iter()
                .map(|entry| UiArenaHistory {
                    number: entry.number,
                    chart: entry.chart.clone(),
                    max_ex: entry.max_ex,
                    players: entry
                        .players
                        .iter()
                        .map(|p| UiArenaHistoryPlayer {
                            seat: p.seat,
                            name: p.name.clone(),
                            ex: p.ex,
                            clear: p.clear,
                            rank: p.rank,
                            arrange: p.arrange.clone(),
                            mirror: p.mirror,
                        })
                        .collect(),
                })
                .collect(),
            champions,
        }
    }
}
