//! The round flow of an arena room: 3 to 8 players at the same chart (docs/battle-arena.md 10 to
//! 14), separate from the 1v1 flow of [`super::Room`] (section 10).
//!
//! Like the 1v1 room it is a plain state machine: the [`Session`](super::Session) feeds it the
//! link events, the relay messages and the UI commands, and it pushes link commands and relay
//! requests to [`Core::out`]. Every tool of the room runs the same machine on the same
//! broadcast messages; only the host sends `go`, `release` and the `match_state` of a joiner.

mod rank;
mod record;
mod ui;

use super::lag::JudgeLag;
use record::{ArenaMeta, PeerLog};

pub use ui::{
    UiArenaHistory, UiArenaHistoryPlayer, UiArenaInfo, UiArenaMember, UiArenaPlayer, UiArenaRoom,
    UiArenaRound,
};

use super::{
    Core, DEFAULT_ENGINE, ENGINE_LR2, ForwardedGauge, GAUGE_REPEAT_INTERVAL, Go, InviteScope,
    JUDGES_PER_MESSAGE, MAX_APP_CHARS, MAX_ARRANGE_CHARS, MAX_ENGINE_CHARS, MAX_GO_DELAY_MS,
    MAX_ROUNDS_SETTING, Output, PING_COUNT, PING_INTERVAL, PendingGauge, Phase, RoomSettings,
    START_LEAD_MS, START_RELEASE_TIMEOUT, Side, battle_arrange, clean_chart, clean_name,
    clean_play_start, clean_result, clean_tick, new_session_id, same_sha, unusable_arrange,
    valid_session_id,
};
use super::{PeerInfo, ReportEvent, RoomRecord};
use crate::truncate_chars;
use bms_battle_proto::{
    ArenaMember, ArenaPlayer, ChartInfo, JudgeEvent, LinkCommand, LinkEvent, PeerMessage,
    PlayStart, RelayRequest, Tick, cap, lr2_seed_from_go_seed, pick,
};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// A member that has not answered `have` this long after the `propose` counts as not having the
/// chart (docs/battle-arena.md 13.2).
const HAVE_TIMEOUT: Duration = Duration::from_secs(10);
/// Most members of a room.
const MAX_SEATS: u8 = 8;

/// A member of the room (also the own seat).
struct Member {
    name: String,
    /// The member's `hello` carried `"sync_start"`.
    sync: bool,
    /// The member's `hello` carried `"arm_lr2"` (its player can use an LR2 seed).
    arm_lr2: bool,
    /// The member's `hello` carried `"arm_lr2_srandom"` (its player can lay out the battle
    /// S-RANDOM; docs/battle.md 23.3). `"arm_mirror"` is not read: an arena sends no `mirror`.
    arm_lr2_srandom: bool,
    engine: Option<String>,
    /// `app` of the member's `hello`; present only while its player is connected.
    app: Option<String>,
    /// The chart the member selects, as a picker tells it (`candidate`).
    candidate: Option<ChartInfo>,
    /// Number of first places in this match. It belongs to the member, not to the seat: a member
    /// that leaves takes it away and the next one on the seat starts at zero.
    firsts: u32,
    /// Came in while a round was running: takes part from the next round.
    late: bool,
}

impl Member {
    fn new(name: String, late: bool) -> Self {
        Self {
            name,
            sync: false,
            arm_lr2: false,
            arm_lr2_srandom: false,
            engine: None,
            app: None,
            candidate: None,
            firsts: 0,
            late,
        }
    }
}

/// One player of the round: what it played, by seat.
struct Rec {
    seat: u8,
    /// The name at the time of the round (kept after the member left).
    name: String,
    side: Side,
    /// Left the room or quit during the play; counts as `final` with the values it had.
    left: bool,
    /// Delays of this player's judgements as seen by the own tool (docs/battle.md 21.4).
    lag: JudgeLag,
    /// Left the room during the countdown or the play (for the record; quitting is not leaving).
    departed: bool,
    /// Judge events received from this player in the round (for the record).
    events: u64,
    /// When its `play_start` arrived (for the record).
    start_at: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum LinkMode {
    /// Nothing is sent about the opponents (a spectator, or a player without `arena` in a room
    /// of 3 or more players).
    #[default]
    Off,
    /// 3 or more players: `arena_begin` and the `seat` messages.
    Arena,
    /// Exactly 2 players: the messages of a 1v1 (docs/battle-arena.md 10).
    Duel,
}

/// A held start (docs/battle-arena.md 13.4).
struct ArenaSync {
    /// `start_chart` of the own player that holds the start; `None` for a host that only watches.
    request_id: Option<u64>,
    sent_at: Instant,
    me_ready: bool,
    /// Host: the release has been issued. Player: its BMZ has been released.
    released: bool,
    /// Host: when the own `release_start` goes out.
    own_release_at: Option<Instant>,
    /// Host: `release` messages waiting for their turn.
    pending: Vec<(u8, Instant)>,
}

#[derive(Default)]
struct ArenaPing {
    sent: Vec<(u32, Instant)>,
    next_at: Option<Instant>,
    /// Smallest round trip by seat.
    rtt: BTreeMap<u8, Duration>,
}

#[derive(Default)]
struct ArenaRound {
    phase: Phase,
    chart: Option<ChartInfo>,
    /// Who proposed the chart.
    picker: Option<u8>,
    proposed_at: Option<Instant>,
    have_timeout_fired: bool,
    have: BTreeMap<u8, bool>,
    ready: BTreeSet<u8>,
    /// `propose` carried `ready`: get ready when the round reaches `confirm`.
    ready_on_confirm: bool,
    /// The others were told the own player cannot take part (`have` false), because its
    /// arrangement option is not one a battle can use (docs/battle.md 20.6.1).
    blocked_told: bool,
    query_id: Option<u64>,
    go: Option<Go>,
    /// The seats that play (`go.players`); everyone else watches.
    players: Vec<u8>,
    recs: BTreeMap<u8, Rec>,
    start_request: Option<u64>,
    start_error: Option<String>,
    sync: Option<ArenaSync>,
    /// A held start is used in this round (all players can do it).
    sync_planned: bool,
    start_ready: BTreeSet<u8>,
    ping: ArenaPing,
    link: LinkMode,
    /// The own player was told about the round (`arm` and the opponents).
    link_begun: bool,
    armed_sent: bool,
    manual_start: bool,
    /// The room joined while this round was running: its data is not known here.
    observer: bool,
    /// Two players only: the gauge forwarding of a 1v1.
    gauge_sent: Option<ForwardedGauge>,
    gauge_pending: Option<PendingGauge>,
    /// Chart time of the latest `tick` of the own player and when it arrived (docs/battle.md 21.4).
    me_tick: Option<(i64, Instant)>,
    /// Facts kept for the record (docs/battle-arena.md 15.1).
    meta: ArenaMeta,
}

struct HistoryPlayer {
    seat: u8,
    name: String,
    ex: u32,
    clear: &'static str,
    rank: u32,
    arrange: Option<String>,
    mirror: bool,
}

struct ArenaHistory {
    number: u32,
    chart: ChartInfo,
    max_ex: u32,
    players: Vec<HistoryPlayer>,
}

pub(super) struct ArenaRoom {
    pub(super) code: String,
    pub(super) invite: String,
    pub(super) invite_scope: InviteScope,
    capacity: u8,
    me: u8,
    pub(super) me_name: String,
    /// Everyone in the room by seat, the own seat included.
    members: BTreeMap<u8, Member>,
    settings: RoomSettings,
    /// Battle number (docs/battle-public-relay.md 6): decided by the creator.
    session: String,
    round_no: u32,
    /// Rounds of this match that have ended.
    rounds_done: u32,
    /// The seat whose turn it is to pick (rotation); it falls to the host when it is gone.
    nominal_picker: u8,
    round: ArenaRound,
    history: Vec<ArenaHistory>,
    /// Waiting for the host's `match_state` (a joiner).
    awaiting_state: bool,
    /// What the room remembers for a record; `None` until the room is entered.
    pub(super) rec: Option<RoomRecord>,
    /// The people that were in the room, for the record.
    peer_log: PeerLog,
}

impl ArenaRoom {
    // ----- creation ---------------------------------------------------------------------------

    /// The room the own tool created (seat `me`, alone).
    pub(super) fn created(code: String, capacity: u8, me: u8, me_name: String) -> Self {
        let mut members = BTreeMap::new();
        members.insert(me, Member::new(me_name.clone(), false));
        Self {
            code,
            invite: String::new(),
            invite_scope: InviteScope::Relay,
            capacity,
            me,
            me_name,
            members,
            settings: RoomSettings {
                arrange: None,
                pick: pick::ROTATE.to_string(),
                rounds: RoomSettings::default().rounds,
            },
            session: new_session_id(),
            round_no: 1,
            rounds_done: 0,
            nominal_picker: me,
            round: ArenaRound::default(),
            history: Vec::new(),
            awaiting_state: false,
            rec: None,
            peer_log: PeerLog::default(),
        }
    }

    /// The room the own tool joined (`others` are the members already in it).
    pub(super) fn joined(
        code: String,
        capacity: u8,
        me: u8,
        me_name: String,
        others: &[ArenaMember],
    ) -> Self {
        let mut room = Self::created(code, capacity, me, me_name);
        for other in others.iter().filter(|m| (1..=MAX_SEATS).contains(&m.id) && m.id != me) {
            room.members.insert(other.id, Member::new(clean_name(&other.name), false));
            room.peer_log.joined(other.id);
        }
        room.awaiting_state = true;
        room.nominal_picker = room.host();
        room
    }

    // ----- small helpers ------------------------------------------------------------------------

    /// The names of everyone in the room (for the log filter).
    pub(super) fn names(&self) -> Vec<&str> {
        self.members.values().map(|member| member.name.as_str()).collect()
    }

    /// The host is the member with the smallest seat (docs/battle-arena.md 11.2).
    fn host(&self) -> u8 {
        self.members.keys().next().copied().unwrap_or(self.me)
    }

    fn is_host(&self) -> bool {
        self.host() == self.me
    }

    fn seats(&self) -> Vec<u8> {
        self.members.keys().copied().collect()
    }

    /// Whose turn it is to pick the next chart (docs/battle-arena.md 13.1).
    fn picker_seat(&self) -> u8 {
        if self.settings.pick == pick::ROTATE && self.members.contains_key(&self.nominal_picker) {
            self.nominal_picker
        } else {
            self.host()
        }
    }

    /// The picker as shown: the one that proposed while a round is running.
    fn shown_picker(&self) -> u8 {
        match self.round.picker {
            Some(seat) if self.round.phase != Phase::Idle && self.members.contains_key(&seat) => {
                seat
            }
            _ => self.picker_seat(),
        }
    }

    /// The picker of the round after this one.
    fn next_picker_seat(&self) -> u8 {
        if self.match_over() || self.settings.pick != pick::ROTATE {
            return self.host();
        }
        rank::next_after(self.nominal_picker, &self.seats()).unwrap_or_else(|| self.host())
    }

    fn match_over(&self) -> bool {
        self.settings.rounds > 0 && self.rounds_done >= self.settings.rounds
    }

    fn next_number(&self) -> u32 {
        if self.match_over() { 1 } else { self.round_no + 1 }
    }

    fn clear_late(&mut self) {
        for member in self.members.values_mut() {
            member.late = false;
        }
    }

    fn ready_count(&self) -> usize {
        self.round
            .ready
            .iter()
            .filter(|seat| self.members.get(seat).is_some_and(|member| !member.late))
            .count()
    }

    /// The host may start with the players that are ready now (docs/battle-arena.md 13.2): two
    /// or more are ready, whether or not the host itself is (a host without the chart watches).
    fn can_start_now(&self) -> bool {
        self.is_host() && self.round.phase == Phase::Confirm && self.ready_count() >= 2
    }

    /// The engines of the players differ from the own one (the seeds mean different things).
    fn mixed_engine(&self, core: &Core) -> bool {
        let own = core.own_engine();
        self.round
            .players
            .iter()
            .filter(|&&seat| seat != self.me)
            .filter_map(|seat| self.members.get(seat))
            .any(|member| member.engine.as_deref().unwrap_or(DEFAULT_ENGINE) != own)
    }

    /// Every one of `seats` can fix the layout by an LR2 seed and at least one of them is an LR2
    /// player (docs/battle.md 20.3).
    fn lr2_among(&self, core: &Core, seats: &[u8]) -> bool {
        if !core.own_arm_lr2() {
            return false;
        }
        let mut any_lr2 = core.own_engine() == ENGINE_LR2;
        for member in
            seats.iter().filter(|&&seat| seat != self.me).filter_map(|s| self.members.get(s))
        {
            if !member.arm_lr2 {
                return false;
            }
            any_lr2 |= member.engine.as_deref() == Some(ENGINE_LR2);
        }
        any_lr2
    }

    /// Every one of `seats` also lays out the battle S-RANDOM (`arm_lr2_srandom`) in an LR2 seed
    /// room (docs/battle.md 23.3).
    fn lr2_srandom_among(&self, core: &Core, seats: &[u8]) -> bool {
        self.lr2_among(core, seats)
            && core.own_arm_lr2_srandom()
            && seats
                .iter()
                .filter(|&&seat| seat != self.me)
                .filter_map(|seat| self.members.get(seat))
                .all(|member| member.arm_lr2_srandom)
    }

    /// The room as the screen sees it, for the battle S-RANDOM (like [`Self::lr2_room_for_ui`]).
    pub(super) fn lr2_srandom_room_for_ui(&self, core: &Core) -> bool {
        if self.round.players.is_empty() {
            let everyone: Vec<u8> = self.members.keys().copied().collect();
            self.lr2_srandom_among(core, &everyone)
        } else {
            self.lr2_srandom_among(core, &self.round.players)
        }
    }

    /// The players of the round use an LR2 seed.
    fn lr2_seed_room(&self, core: &Core) -> bool {
        !self.round.players.is_empty() && self.lr2_among(core, &self.round.players)
    }

    /// The room as the screen sees it: the players of the round while one runs, otherwise
    /// everyone in the room (any of them may play the next round).
    pub(super) fn lr2_room_for_ui(&self, core: &Core) -> bool {
        if self.round.players.is_empty() {
            let everyone: Vec<u8> = self.members.keys().copied().collect();
            self.lr2_among(core, &everyone)
        } else {
            self.lr2_seed_room(core)
        }
    }

    /// The room's arrangement as it takes effect: an LR2 seed room can fix only OFF / MIRROR /
    /// RANDOM (docs/battle.md 20.3).
    fn effective_arrange(&self, _core: &Core) -> Option<String> {
        battle_arrange(self.settings.arrange.as_deref())
    }

    /// An `arm` will reach the own player: an LR2 seed room, or a room of one engine whose player
    /// takes `arm_seed`. Judged by everyone in the room before the round has players.
    fn arm_applies(&self, core: &Core) -> bool {
        if self.round.players.is_empty() {
            let mixed =
                self.members.iter().filter(|&(&seat, _)| seat != self.me).any(|(_, m)| {
                    m.engine.as_deref().unwrap_or(DEFAULT_ENGINE) != core.own_engine()
                });
            self.lr2_room_for_ui(core) || (!mixed && core.own_has(cap::ARM_SEED))
        } else {
            self.lr2_seed_room(core) || (!self.mixed_engine(core) && core.own_has(cap::ARM_SEED))
        }
    }

    /// The own player's arrangement option when it blocks "ready" (docs/battle.md 20.6.1).
    pub(super) fn ready_blocked(&self, core: &Core) -> Option<String> {
        if self.members.len() < 2 {
            return None;
        }
        if self.effective_arrange(core).is_some() && self.arm_applies(core) {
            return None;
        }
        unusable_arrange(core.own_arrange.as_deref())
    }

    /// Tells the others whether the own player can take part, while the round is still open:
    /// a player that cannot be ready is a spectator of the round, like one without the chart
    /// (docs/battle.md 20.6.1; the others do not wait for it).
    fn sync_block(&mut self, core: &mut Core, now: Instant) {
        let blocked = self.ready_blocked(core).is_some();
        if !matches!(self.round.phase, Phase::Proposed | Phase::Confirm)
            || self.round.have.get(&self.me) != Some(&true)
            || blocked == self.round.blocked_told
        {
            return;
        }
        self.round.blocked_told = blocked;
        let round = self.round_no;
        self.send(core, PeerMessage::Have { round, available: !blocked });
        if blocked && self.round.ready.remove(&self.me) {
            self.send(core, PeerMessage::Ready { round, ready: false });
        }
        self.check_go(core, now);
    }

    /// The host puts a room arrangement an LR2 seed room cannot fix back to "each player's own"
    /// and tells the others. Only between rounds.
    pub(super) fn normalize_settings(&mut self, core: &mut Core) {
        if !self.is_host() || !matches!(self.round.phase, Phase::Idle | Phase::Finished) {
            return;
        }
        if self.settings.arrange.is_some()
            && battle_arrange(self.settings.arrange.as_deref()).is_none()
        {
            self.settings.arrange = None;
            self.send_settings(core, None);
        }
    }

    /// All players hash the same layout (docs/battle-arena.md 13.5): `Some(false)` as soon as two
    /// differ, `Some(true)` once everyone that plays has told its layout, otherwise `None`.
    fn same_layout(&self, core: &Core) -> Option<bool> {
        let mixed = self.mixed_engine(core);
        let hashes: Vec<&str> = self
            .round
            .recs
            .values()
            .filter(|rec| rec.side.play_id.is_some())
            .filter_map(|rec| {
                if mixed { rec.side.lane_hash.as_deref() } else { rec.side.layout_hash.as_deref() }
            })
            .collect();
        if hashes.len() < 2 {
            return None;
        }
        if hashes.iter().any(|hash| *hash != hashes[0]) {
            return Some(false);
        }
        let expected = self
            .round
            .recs
            .values()
            .filter(|rec| !(rec.left && rec.side.play_id.is_none()))
            .count();
        (hashes.len() == expected).then_some(true)
    }

    /// Every player has a `sync_start` (the own one counts through its `start_hold`).
    fn sync_possible(&self, core: &Core) -> bool {
        !self.round.players.is_empty()
            && self.round.players.iter().all(|seat| {
                if *seat == self.me {
                    core.own_start_hold()
                } else {
                    self.members.get(seat).is_some_and(|member| member.sync)
                }
            })
    }

    fn me_is_player(&self) -> bool {
        self.round.recs.contains_key(&self.me) && !self.round.observer
    }

    fn me_rec(&mut self) -> Option<&mut Rec> {
        self.round.recs.get_mut(&self.me)
    }

    // ----- sending ---------------------------------------------------------------------------------

    /// Sends `message` to everyone else, or to the seat `to`.
    fn send_opt(&self, core: &mut Core, to: Option<u8>, message: PeerMessage) {
        if self.members.len() < 2 {
            return;
        }
        if to.is_some_and(|seat| !self.members.contains_key(&seat)) {
            return;
        }
        match serde_json::to_value(&message) {
            Ok(data) => {
                core.out.push(Output::Relay(RelayRequest::Relay { data, to: to.map(u32::from) }))
            }
            Err(err) => tracing::warn!("cannot serialize peer message: {err}"),
        }
    }

    fn send(&self, core: &mut Core, message: PeerMessage) {
        self.send_opt(core, None, message);
    }

    fn send_to(&self, core: &mut Core, seat: u8, message: PeerMessage) {
        self.send_opt(core, Some(seat), message);
    }

    /// `hello` to everyone, or to one new member (docs/battle-arena.md 12).
    pub(super) fn send_hello(&self, core: &mut Core, to: Option<u8>) {
        let message = core.peer_hello(self.me_name.clone(), &self.session);
        self.send_opt(core, to, message);
    }

    fn send_settings(&self, core: &mut Core, to: Option<u8>) {
        let settings = &self.settings;
        let message = PeerMessage::Settings {
            arrange: settings.arrange.clone(),
            pick: settings.pick.clone(),
            rounds: settings.rounds,
        };
        self.send_opt(core, to, message);
    }

    fn send_match_state(&self, core: &mut Core, to: Option<u8>) {
        let message = PeerMessage::MatchState {
            session: self.session.clone(),
            round: self.round_no,
            phase: self.round.phase.name().to_string(),
            firsts: self
                .members
                .iter()
                .map(|(seat, member)| (seat.to_string(), member.firsts))
                .collect(),
            picker: Some(self.nominal_picker),
        };
        self.send_opt(core, to, message);
    }

    fn send_candidate(&self, core: &mut Core) {
        if self.picker_seat() == self.me {
            let chart = core.select.clone();
            self.send(core, PeerMessage::Candidate { chart });
        }
    }

    // ----- round transitions ----------------------------------------------------------------------

    /// Back to Idle (the current round is dropped).
    fn enter_idle(&mut self, core: &mut Core) {
        self.round = ArenaRound::default();
        self.clear_late();
        self.normalize_settings(core);
        self.send_candidate(core);
    }

    /// Cancels a round that has not finished.
    fn drop_round(&mut self, core: &mut Core) {
        // A round that got as far as the countdown stays in the record.
        self.record_round(core);
        self.end_battle_link(core);
        self.enter_idle(core);
    }

    fn reset_match(&mut self) {
        self.round_no = 1;
        self.rounds_done = 0;
        for member in self.members.values_mut() {
            member.firsts = 0;
        }
        self.history.clear();
        self.nominal_picker = self.host();
    }

    fn advance_round(&mut self, core: &mut Core) {
        if self.match_over() {
            self.reset_match();
        } else {
            self.round_no += 1;
            self.nominal_picker = self.next_picker_seat();
        }
        self.enter_idle(core);
    }

    /// Tells the own player that the round is over: `disarm` and `arena_end` (or `opponent_end`).
    fn end_battle_link(&mut self, core: &mut Core) {
        let round = &mut self.round;
        if !round.link_begun {
            return;
        }
        if round.armed_sent {
            core.link_disarm();
        }
        match round.link {
            LinkMode::Arena => core.link_cap(cap::ARENA, LinkCommand::ArenaEnd),
            LinkMode::Duel => core.link_cap(cap::OPPONENT, LinkCommand::OpponentEnd),
            LinkMode::Off => {}
        }
        round.link_begun = false;
        round.armed_sent = false;
        round.link = LinkMode::Off;
    }

    /// The room is being dropped (left, relay lost): the player must not stay armed.
    pub(super) fn on_drop(&mut self, core: &mut Core) {
        if matches!(self.round.phase, Phase::Countdown | Phase::Playing) {
            self.end_battle_link(core);
        }
    }

    // ----- Proposed / Confirm -----------------------------------------------------------------------

    fn begin_have(&mut self, core: &mut Core, now: Instant) {
        let round = &mut self.round;
        round.set_phase(Phase::Proposed);
        round.proposed_at = Some(now);
        round.have_timeout_fired = false;
        round.have.clear();
        round.ready.clear();
        round.blocked_told = false;
        round.query_id = None;
        self.query_chart(core, now);
    }

    fn query_chart(&mut self, core: &mut Core, now: Instant) {
        let Some(chart) = self.round.chart.clone() else { return };
        if core.link_connected && core.own.is_none() {
            // Wait for the player's `hello`; `on_link_connected` asks again then.
            return;
        }
        if core.link_connected {
            let id = core.request_id();
            if core.own_has(cap::QUERY_CHART) {
                self.round.query_id = Some(id);
                let md5 = Some(chart.md5.clone()).filter(|md5| !md5.is_empty());
                core.link(LinkCommand::QueryChart { request_id: id, sha256: chart.sha256, md5 });
            } else {
                // The player cannot answer: assume the chart is there.
                self.set_have_me(core, now, true);
            }
        } else {
            self.set_have_me(core, now, false);
        }
    }

    fn set_have_me(&mut self, core: &mut Core, now: Instant, available: bool) {
        self.round.have.insert(self.me, available);
        self.round.query_id = None;
        // A player that cannot be ready is told as one without the chart (section 20.6.1).
        let blocked = available && self.ready_blocked(core).is_some();
        self.round.blocked_told = blocked;
        let round = self.round_no;
        self.send(core, PeerMessage::Have { round, available: available && !blocked });
        self.check_confirm(core, now);
    }

    /// Proposed -> Confirm once everyone answered (or 10 s passed) and at least two players,
    /// the picker among them, have the chart (docs/battle-arena.md 13.2).
    fn check_confirm(&mut self, core: &mut Core, now: Instant) {
        if self.round.phase != Phase::Proposed {
            return;
        }
        let eligible: Vec<u8> =
            self.members.iter().filter(|(_, m)| !m.late).map(|(&seat, _)| seat).collect();
        let answered = eligible.iter().all(|seat| self.round.have.contains_key(seat));
        let timed_out = self.round.proposed_at.is_some_and(|at| now >= at + HAVE_TIMEOUT);
        if timed_out {
            self.round.have_timeout_fired = true;
        }
        if !(answered || timed_out) {
            return;
        }
        let haves = eligible.iter().filter(|seat| self.round.have.get(seat) == Some(&true)).count();
        let picker_has =
            self.round.picker.is_some_and(|seat| self.round.have.get(&seat) == Some(&true));
        if picker_has && haves >= 2 {
            self.round.set_phase(Phase::Confirm);
            self.check_go(core, now);
        }
    }

    /// Host: everyone that has the chart is ready -> `go`.
    fn check_go(&mut self, core: &mut Core, now: Instant) {
        if !self.is_host() || self.round.phase != Phase::Confirm {
            return;
        }
        let haves: Vec<u8> = self
            .members
            .iter()
            .filter(|(seat, member)| !member.late && self.round.have.get(seat) == Some(&true))
            .map(|(&seat, _)| seat)
            .collect();
        if haves.is_empty() || !haves.iter().all(|seat| self.round.ready.contains(seat)) {
            return;
        }
        self.host_go(core, now);
    }

    /// Host: sends `go` for the players that are ready.
    fn host_go(&mut self, core: &mut Core, now: Instant) {
        let players: Vec<u8> = self
            .round
            .ready
            .iter()
            .copied()
            .filter(|seat| self.members.get(seat).is_some_and(|member| !member.late))
            .collect();
        if players.len() < 2 {
            return;
        }
        let seed = (core.rng)() & ((1_u64 << 48) - 1);
        let bms_random_seed = (core.rng)();
        let delay_ms = core.params.go_delay_ms.min(MAX_GO_DELAY_MS);
        let round = self.round_no;
        self.send(
            core,
            PeerMessage::Go {
                round,
                seed,
                bms_random_seed,
                delay_ms,
                players: Some(players.clone()),
            },
        );
        self.enter_countdown(core, now, seed, bms_random_seed, delay_ms, players);
    }

    fn enter_countdown(
        &mut self,
        core: &mut Core,
        now: Instant,
        seed: u64,
        bms_random_seed: u64,
        delay_ms: u32,
        players: Vec<u8>,
    ) {
        let recs = players
            .iter()
            .filter_map(|&seat| {
                let name = self.members.get(&seat)?.name.clone();
                Some((
                    seat,
                    Rec {
                        seat,
                        name,
                        side: Side::default(),
                        left: false,
                        lag: JudgeLag::default(),
                        departed: false,
                        events: 0,
                        start_at: None,
                    },
                ))
            })
            .collect();
        let round = &mut self.round;
        round.set_phase(Phase::Countdown);
        round.observer = false;
        round.ready = players.iter().copied().collect();
        round.players = players;
        round.recs = recs;
        round.go = Some(Go {
            seed,
            bms_random_seed,
            starts_at: now + Duration::from_millis(u64::from(delay_ms)),
            started: false,
        });
        round.start_request = None;
        round.start_error = None;
        round.sync = None;
        round.start_ready.clear();
        round.manual_start = false;
        round.link = LinkMode::Off;
        round.link_begun = false;
        round.armed_sent = false;
        round.gauge_sent = None;
        round.gauge_pending = None;
        self.round.sync_planned = self.sync_possible(core);
        self.round.ping = ArenaPing {
            next_at: (self.is_host() && self.round.sync_planned).then_some(now),
            ..ArenaPing::default()
        };
        self.begin_link(core);
    }

    /// `arm` and what the own player is told about the other players (docs/battle-arena.md 13.3).
    /// Waits for the player's `hello`: its capabilities decide.
    fn begin_link(&mut self, core: &mut Core) {
        if self.round.link_begun || !self.me_is_player() || core.own.is_none() {
            return;
        }
        let Some((seed, bms_random_seed)) =
            self.round.go.as_ref().map(|go| (go.seed, go.bms_random_seed))
        else {
            return;
        };
        self.round.link_begun = true;
        if self.lr2_seed_room(core) {
            // `lr2_seed` and the arrangement only: no side mirror, no opponent field
            // (docs/battle.md 20.3).
            let arrange = self.effective_arrange(core);
            core.link(LinkCommand::Arm {
                seed,
                bms_random_seed,
                arrange,
                mirror: false,
                opponent: None,
                lr2_seed: Some(lr2_seed_from_go_seed(seed)),
            });
            self.round.armed_sent = true;
        } else if !self.mixed_engine(core) && core.own_has(cap::ARM_SEED) {
            let arrange = self.effective_arrange(core);
            core.link(LinkCommand::Arm {
                seed,
                bms_random_seed,
                arrange,
                mirror: false,
                opponent: None,
                lr2_seed: None,
            });
            self.round.armed_sent = true;
        }
        let count = self.round.players.len();
        if count >= 3 && core.own_has(cap::ARENA) {
            self.round.link = LinkMode::Arena;
            let players = self
                .round
                .recs
                .values()
                .filter(|rec| rec.seat != self.me)
                .map(|rec| ArenaPlayer { seat: rec.seat, name: rec.name.clone() })
                .collect();
            core.link(LinkCommand::ArenaBegin {
                self_seat: self.me,
                self_name: self.me_name.clone(),
                players,
            });
        } else if count == 2 {
            self.round.link = LinkMode::Duel;
        }
    }

    // ----- Countdown / Playing -------------------------------------------------------------------------

    /// The countdown is over: the players start their chart, everyone moves to Playing.
    fn start_play(&mut self, core: &mut Core, now: Instant) {
        if let Some(go) = self.round.go.as_mut() {
            go.started = true;
        }
        self.round.set_phase(Phase::Playing);
        let hold = self.round.sync_planned;
        if !self.me_is_player() {
            // A spectator host still lets the players go.
            if hold {
                self.round.sync = Some(ArenaSync {
                    request_id: None,
                    sent_at: now,
                    me_ready: false,
                    released: false,
                    own_release_at: None,
                    pending: Vec::new(),
                });
                self.check_release(core, now);
            }
            return;
        }
        let Some(chart) = self.round.chart.clone() else { return };
        if core.link_connected && core.own.is_none() {
            // No `hello` yet: the player is not ready to start anything.
            self.abort_start(core, now, "not_connected");
            return;
        }
        if core.link_connected && !core.own_has(cap::START_CHART) {
            // The player cannot start a chart: the play is started by hand and recognised by its
            // `play_start`.
            self.round.manual_start = true;
        } else if core.link_connected {
            let id = core.request_id();
            self.round.start_request = Some(id);
            if hold {
                self.round.sync = Some(ArenaSync {
                    request_id: Some(id),
                    sent_at: now,
                    me_ready: false,
                    released: false,
                    own_release_at: None,
                    pending: Vec::new(),
                });
            }
            let md5 = Some(chart.md5.clone()).filter(|md5| !md5.is_empty());
            core.link(LinkCommand::StartChart { request_id: id, sha256: chart.sha256, md5, hold });
        } else {
            self.abort_start(core, now, "not_connected");
        }
    }

    /// The own player cannot start: the others are told that this player is out (`play_end` with
    /// `aborted`; its `play_id` is 0 as there is no play).
    fn abort_start(&mut self, core: &mut Core, now: Instant, error: &str) {
        self.round.start_error = Some(error.to_string());
        self.round.meta.start_error = Some(error.to_string());
        self.round.meta.aborted = true;
        let round = self.round_no;
        if let Some(rec) = self.me_rec() {
            rec.side.aborted_at = Some(now);
        }
        self.send(core, PeerMessage::PlayEnd { round, play_id: 0, reason: "aborted".to_string() });
    }

    /// Players still in (neither left nor finished).
    fn active_players(&self) -> Vec<u8> {
        self.round
            .recs
            .values()
            .filter(|rec| !rec.left && !rec.side.is_final && rec.side.aborted_at.is_none())
            .map(|rec| rec.seat)
            .collect()
    }

    /// Everyone's play is final: rank, count the first places, remember the round.
    fn check_finish(&mut self, core: &mut Core) {
        let round = &self.round;
        if round.phase != Phase::Playing
            || round.recs.is_empty()
            || !round.recs.values().all(|rec| rec.side.is_final)
        {
            return;
        }
        let values: Vec<(u8, u32)> =
            round.recs.values().map(|rec| (rec.seat, rec.side.ex())).collect();
        let ranks = rank::ranks(&values);
        for (&seat, &rank) in &ranks {
            if rank == 1
                && let Some(member) = self.members.get_mut(&seat)
            {
                member.firsts += 1;
            }
        }
        let mut players: Vec<HistoryPlayer> = self
            .round
            .recs
            .values()
            .map(|rec| HistoryPlayer {
                seat: rec.seat,
                name: rec.name.clone(),
                ex: rec.side.ex(),
                clear: rec.side.result.as_ref().map_or("failed", |r| rank::clear_name(r.clear)),
                rank: ranks.get(&rec.seat).copied().unwrap_or(1),
                arrange: rec.side.arrange.clone(),
                mirror: rec.side.mirror,
            })
            .collect();
        players.sort_by_key(|p| (p.rank, p.seat));
        let max_ex = self.round.recs.values().map(|rec| rec.side.max_ex()).max().unwrap_or(0);
        self.history.push(ArenaHistory {
            number: self.round_no,
            chart: self.round.chart.clone().unwrap_or_default(),
            max_ex,
            players,
        });
        self.rounds_done += 1;
        self.round.set_phase(Phase::Finished);
        self.round.start_error = None;
        self.end_battle_link(core);
        self.record_round(core);
        if core.recording
            && core.reports_on
            && let Some(data) = self.report_data(core, "arena_session")
        {
            core.out.push(Output::Report(ReportEvent::Snapshot(Box::new(data))));
        }
        if self.is_host() {
            // Whoever joined during the round learns the new first place counts.
            self.send_match_state(core, None);
        }
    }

    // ----- held start (docs/battle-arena.md 13.4) ------------------------------------------------------

    fn one_way(&self, seat: u8) -> Duration {
        self.round.ping.rtt.get(&seat).map_or(Duration::ZERO, |rtt| *rtt / 2)
    }

    /// Host: everyone still in is ready -> release.
    fn check_release(&mut self, core: &mut Core, now: Instant) {
        if !self.is_host() || self.round.phase != Phase::Playing {
            return;
        }
        let Some(sync) = self.round.sync.as_ref().filter(|sync| !sync.released) else { return };
        let me_ready = sync.me_ready;
        let all_ready = self.active_players().iter().all(|seat| {
            if *seat == self.me { me_ready } else { self.round.start_ready.contains(seat) }
        });
        if all_ready {
            self.host_release(core, now);
        }
    }

    /// Host: sends the releases so that every player's BMZ starts at the same time.
    fn host_release(&mut self, core: &mut Core, now: Instant) {
        let others: Vec<(u8, Duration)> = self
            .active_players()
            .into_iter()
            .filter(|seat| *seat != self.me)
            .map(|seat| (seat, self.one_way(seat)))
            .collect();
        let plan = rank::release_plan(&others);
        let me_plays = self.me_is_player();
        let round_no = self.round_no;
        let mut immediate = Vec::new();
        if let Some(sync) = self.round.sync.as_mut() {
            sync.released = true;
            for (seat, wait) in plan.to {
                if wait.is_zero() {
                    immediate.push(seat);
                } else {
                    sync.pending.push((seat, now + wait));
                }
            }
            if me_plays {
                sync.own_release_at = Some(now + plan.own);
            }
        }
        for seat in immediate {
            self.send_to(
                core,
                seat,
                PeerMessage::Release { round: round_no, lead_ms: START_LEAD_MS },
            );
        }
        self.fire_releases(core, now);
    }

    /// Sends the releases and the own `release_start` that are due.
    fn fire_releases(&mut self, core: &mut Core, now: Instant) {
        let round_no = self.round_no;
        let mut due = Vec::new();
        let mut own = false;
        if let Some(sync) = self.round.sync.as_mut() {
            sync.pending.retain(|&(seat, at)| {
                if now >= at {
                    due.push(seat);
                    false
                } else {
                    true
                }
            });
            if sync.own_release_at.is_some_and(|at| now >= at) {
                sync.own_release_at = None;
                own = true;
            }
        }
        for seat in due {
            self.send_to(
                core,
                seat,
                PeerMessage::Release { round: round_no, lead_ms: START_LEAD_MS },
            );
        }
        if own {
            core.link(LinkCommand::ReleaseStart { lead_ms: START_LEAD_MS });
        }
    }

    /// Releases the own BMZ at once (a failed start).
    fn release_own(&mut self, core: &mut Core, reason: &str) {
        if let Some(sync) = self.round.sync.as_mut()
            && !sync.released
        {
            sync.released = true;
            sync.own_release_at = None;
            tracing::info!("arena: releasing the held start ({reason})");
            core.link(LinkCommand::ReleaseStart { lead_ms: START_LEAD_MS });
        }
    }

    fn poll_sync(&mut self, core: &mut Core, now: Instant) {
        if self.round.phase == Phase::Countdown
            && let Some(at) = self.round.ping.next_at
            && now >= at
        {
            let ping = &mut self.round.ping;
            let id = ping.sent.len() as u32 + 1;
            ping.sent.push((id, now));
            ping.next_at = (id < PING_COUNT).then_some(at + PING_INTERVAL);
            for seat in self.active_players().into_iter().filter(|seat| *seat != self.me) {
                self.send_to(core, seat, PeerMessage::Ping { id });
            }
        }
        if self.round.phase == Phase::Playing && self.round.sync.is_some() {
            self.fire_releases(core, now);
            let timed_out = self.is_host()
                && self.round.sync.as_ref().is_some_and(|sync| {
                    !sync.released
                        && now.saturating_duration_since(sync.sent_at) >= START_RELEASE_TIMEOUT
                });
            if timed_out {
                self.host_release(core, now);
            }
        }
    }

    // ----- UI commands ----------------------------------------------------------------------------------

    pub(super) fn ui_propose(&mut self, core: &mut Core, now: Instant, ready: bool) {
        if self.picker_seat() != self.me
            || self.round.phase != Phase::Idle
            || self.round.observer
            || self.members.len() < 2
        {
            return;
        }
        let Some(chart) = core.select.clone() else { return };
        self.round = ArenaRound {
            chart: Some(chart.clone()),
            picker: Some(self.me),
            ready_on_confirm: ready,
            ..ArenaRound::default()
        };
        self.clear_late();
        let round = self.round_no;
        self.send(core, PeerMessage::Propose { round, chart });
        self.begin_have(core, now);
    }

    pub(super) fn ui_cancel(&mut self, core: &mut Core) {
        let may = self.round.picker == Some(self.me) || self.is_host();
        if !may || !matches!(self.round.phase, Phase::Proposed | Phase::Confirm) {
            return;
        }
        let round = self.round_no;
        self.send(core, PeerMessage::Cancel { round });
        self.enter_idle(core);
    }

    pub(super) fn ui_ready(&mut self, core: &mut Core, now: Instant, ready: bool) {
        if self.round.phase != Phase::Confirm || self.round.have.get(&self.me) != Some(&true) {
            return;
        }
        if ready && self.ready_blocked(core).is_some() {
            return;
        }
        if ready {
            self.round.ready.insert(self.me);
        } else {
            self.round.ready.remove(&self.me);
            self.round.ready_on_confirm = false;
        }
        let round = self.round_no;
        self.send(core, PeerMessage::Ready { round, ready });
        self.check_go(core, now);
    }

    /// `ready` that is not the user's own choice: does not count as taking it off by hand.
    fn ui_ready_auto(&mut self, core: &mut Core, now: Instant) {
        self.round.ready.insert(self.me);
        let round = self.round_no;
        self.send(core, PeerMessage::Ready { round, ready: true });
        self.check_go(core, now);
    }

    /// "Start now": the host goes on with the players that are ready (docs/battle-arena.md 13.2).
    pub(super) fn ui_start_now(&mut self, core: &mut Core, now: Instant) {
        if self.can_start_now() {
            self.host_go(core, now);
        }
    }

    pub(super) fn ui_next_round(&mut self, core: &mut Core) {
        if self.round.phase == Phase::Finished {
            self.advance_round(core);
        }
    }

    pub(super) fn ui_set_settings(
        &mut self,
        core: &mut Core,
        arrange: Option<String>,
        pick_value: String,
        rounds: u32,
    ) {
        if !self.is_host() || !matches!(self.round.phase, Phase::Idle | Phase::Finished) {
            return;
        }
        let Some(pick_value) = read_pick(&pick_value) else { return };
        let arrange =
            arrange.map(|a| truncate_chars(a.trim(), MAX_ARRANGE_CHARS)).filter(|a| !a.is_empty());
        self.settings = RoomSettings {
            arrange,
            pick: pick_value.to_string(),
            rounds: rounds.min(MAX_ROUNDS_SETTING),
        };
        self.settings.arrange = battle_arrange(self.settings.arrange.as_deref());
        self.send_settings(core, None);
        if self.round.phase == Phase::Idle {
            self.send_candidate(core);
        }
    }

    /// Ready and next-round steps that follow from the state (docs/battle.md 19.3, 19.4). Called
    /// after every input.
    pub(super) fn auto_step(&mut self, core: &mut Core, now: Instant) {
        self.sync_block(core, now);
        let blocked = self.ready_blocked(core).is_some();
        let round = &self.round;
        if round.phase == Phase::Confirm
            && !blocked
            && !round.ready.contains(&self.me)
            && round.have.get(&self.me) == Some(&true)
            && self.members.len() >= 2
        {
            // Only the proposer's reservation (19.3); "ready" is otherwise pressed by hand.
            if round.ready_on_confirm {
                self.round.ready_on_confirm = false;
                self.ui_ready_auto(core, now);
            }
        } else if round.phase == Phase::Finished
            && core.auto_flow
            && !self.match_over()
            && self.me_is_player()
            && core.link_connected
            && core.scene == "select"
        {
            // A spectator stays on the result until the next `propose` arrives.
            self.ui_next_round(core);
        }
    }

    /// The development flag `--auto-ready`: ready and next round without looking at the scene.
    pub(super) fn auto_ready(&mut self, core: &mut Core, now: Instant) {
        match self.round.phase {
            Phase::Confirm if !self.round.ready.contains(&self.me) => {
                self.ui_ready(core, now, true);
            }
            Phase::Finished => self.ui_next_round(core),
            _ => {}
        }
    }

    // ----- link events --------------------------------------------------------------------------------------

    /// The player's first `hello` arrived: send what the round needs.
    pub(super) fn on_link_connected(&mut self, core: &mut Core, now: Instant) {
        match self.round.phase {
            Phase::Proposed if self.round.have.get(&self.me) != Some(&true) => {
                self.query_chart(core, now);
            }
            Phase::Countdown => self.begin_link(core),
            _ => {}
        }
    }

    pub(super) fn on_link_disconnected(&mut self, core: &mut Core, now: Instant) {
        if let Some(rec) = self.rec.as_mut() {
            rec.link_drops += 1;
        }
        if matches!(self.round.phase, Phase::Countdown | Phase::Playing) {
            self.round.meta.link_dropped = true;
        }
        match self.round.phase {
            Phase::Idle => self.send_candidate(core),
            Phase::Proposed => {
                if self.round.have.get(&self.me) != Some(&false) {
                    self.set_have_me(core, now, false);
                }
            }
            Phase::Playing => {
                let round = self.round_no;
                let mut ended = None;
                if let Some(rec) = self.me_rec()
                    && !rec.side.is_final
                    && rec.side.aborted_at.is_none()
                {
                    rec.side.aborted_at = Some(now);
                    ended = Some(rec.side.play_id.unwrap_or(0));
                }
                if let Some(play_id) = ended {
                    self.round.meta.aborted = true;
                    self.send(
                        core,
                        PeerMessage::PlayEnd { round, play_id, reason: "aborted".to_string() },
                    );
                }
            }
            Phase::Confirm | Phase::Countdown | Phase::Finished => {}
        }
    }

    pub(super) fn on_link_event(&mut self, core: &mut Core, now: Instant, event: LinkEvent) {
        match event {
            LinkEvent::Select { chart } => {
                core.select = chart.map(clean_chart);
                if self.round.phase == Phase::Idle {
                    self.send_candidate(core);
                }
            }
            LinkEvent::ChartStatus { request_id, sha256, available } => {
                let matches = self.round.query_id == Some(request_id)
                    && matches!(self.round.phase, Phase::Proposed | Phase::Confirm)
                    && self.round.chart.as_ref().is_some_and(|c| same_sha(&c.sha256, &sha256));
                if matches {
                    self.set_have_me(core, now, available);
                }
            }
            LinkEvent::StartResult { request_id, ok, error } => {
                if self.round.start_request == Some(request_id)
                    && matches!(self.round.phase, Phase::Countdown | Phase::Playing)
                {
                    self.round.start_error = if ok {
                        None
                    } else {
                        Some(truncate_chars(&error.unwrap_or_default(), 32))
                    };
                    if !ok {
                        self.round.meta.start_error = self.round.start_error.clone();
                        self.release_own(core, "start_failed");
                    }
                }
            }
            LinkEvent::PlayStart(start) => self.on_my_play_start(core, clean_play_start(start)),
            LinkEvent::Judges { play_id, events } => self.on_my_judges(core, play_id, events),
            LinkEvent::Tick(tick) => self.on_my_tick(core, now, clean_tick(tick)),
            LinkEvent::PlayEnd { play_id, reason } => {
                let round_no = self.round_no;
                let playing = self.round.phase == Phase::Playing;
                if let Some(rec) = self.me_rec()
                    && playing
                    && rec.side.play_id == Some(play_id)
                    && !rec.side.is_final
                {
                    if reason == "aborted" {
                        rec.side.aborted_at = Some(now);
                        self.round.meta.aborted = true;
                    }
                    let reason = truncate_chars(&reason, 16);
                    self.send(core, PeerMessage::PlayEnd { round: round_no, play_id, reason });
                }
            }
            LinkEvent::Result(result) => self.on_my_result(core, clean_result(result)),
            LinkEvent::StartReady { request_id } => {
                let round = self.round_no;
                if self.round.phase == Phase::Playing
                    && let Some(sync) = self.round.sync.as_mut()
                    && sync.request_id == Some(request_id)
                    && !sync.me_ready
                {
                    sync.me_ready = true;
                    self.round.start_ready.insert(self.me);
                    self.send(core, PeerMessage::StartReady { round });
                    self.check_release(core, now);
                }
            }
            LinkEvent::Hello { .. }
            | LinkEvent::Scene { .. }
            | LinkEvent::Options { .. }
            | LinkEvent::Unknown => {}
        }
    }

    fn on_my_play_start(&mut self, core: &mut Core, start: PlayStart) {
        let Some(chart) = self.round.chart.as_ref() else { return };
        if !matches!(self.round.phase, Phase::Countdown | Phase::Playing)
            || !same_sha(&chart.sha256, &start.chart.sha256)
            || !self.me_is_player()
        {
            return;
        }
        if self.round.recs.get(&self.me).is_some_and(|rec| rec.side.is_final) {
            return;
        }
        if self.round.phase == Phase::Countdown {
            self.round.set_phase(Phase::Playing);
            if let Some(go) = self.round.go.as_mut() {
                go.started = true;
            }
        }
        self.round.start_error = None;
        if let Some(rec) = self.me_rec() {
            rec.side = Side::from_start(&start);
            rec.start_at = Some(Instant::now());
        }
        let round = self.round_no;
        // The other players do not draw this play: the notes are never sent (docs/battle-arena.md
        // 12).
        let mut forwarded = start;
        forwarded.notes.clear();
        self.send(core, PeerMessage::PlayStart { round, start: forwarded });
    }

    fn on_my_judges(&mut self, core: &mut Core, play_id: u64, events: Vec<JudgeEvent>) {
        let playing = self.round.phase == Phase::Playing;
        let Some(rec) = self.me_rec() else { return };
        if !playing || rec.side.play_id != Some(play_id) || rec.side.is_final {
            return;
        }
        for event in &events {
            rec.side.track.apply(event);
        }
        rec.events += events.len() as u64;
        let round = self.round_no;
        for chunk in events.chunks(JUDGES_PER_MESSAGE) {
            self.send(core, PeerMessage::Judges { round, play_id, events: chunk.to_vec() });
        }
    }

    fn on_my_tick(&mut self, core: &mut Core, now: Instant, tick: Tick) {
        let playing = self.round.phase == Phase::Playing;
        let Some(rec) = self.me_rec() else { return };
        if !playing || rec.side.play_id != Some(tick.play_id) || rec.side.is_final {
            return;
        }
        rec.side.gauge = tick.gauge;
        self.round.me_tick = Some((tick.time_us, now));
        // Only a round of exactly 2 players uses the opponent's `tick` (the gauge and the field,
        // docs/battle.md 22). The count is the one fixed at `go` (`round.players` does not shrink
        // when a member leaves), not the own `LinkMode`.
        if self.round.players.len() != 2 {
            return;
        }
        let round = self.round_no;
        self.send(core, PeerMessage::Tick { round, tick });
    }

    fn on_my_result(&mut self, core: &mut Core, result: bms_battle_proto::PlayResult) {
        let playing = self.round.phase == Phase::Playing;
        let Some(rec) = self.me_rec() else { return };
        if !playing || rec.side.play_id != Some(result.play_id) || rec.side.is_final {
            return;
        }
        rec.side.gauge = result.gauge;
        rec.side.result = Some(result.clone());
        rec.side.is_final = true;
        rec.side.aborted_at = None;
        let round = self.round_no;
        self.send(core, PeerMessage::Result { round, result });
        self.check_finish(core);
    }

    // ----- relay: members -----------------------------------------------------------------------------------

    /// Someone came in. A member that arrives while a round runs takes part from the next one.
    pub(super) fn on_member_joined(&mut self, core: &mut Core, id: u8, name: &str) {
        if id == self.me || !(1..=MAX_SEATS).contains(&id) {
            return;
        }
        let running = matches!(
            self.round.phase,
            Phase::Proposed | Phase::Confirm | Phase::Countdown | Phase::Playing
        );
        self.members.insert(id, Member::new(clean_name(name), running));
        self.peer_log.joined(id);
        self.send_hello(core, Some(id));
        if self.is_host() {
            self.send_settings(core, Some(id));
            self.send_match_state(core, Some(id));
        }
        if self.picker_seat() == self.me && self.round.phase == Phase::Idle {
            self.send_candidate(core);
        }
    }

    /// Someone left or was disconnected (docs/battle-arena.md 13.7).
    pub(super) fn on_member_left(&mut self, core: &mut Core, now: Instant, id: u8) {
        if id == self.me || !self.members.contains_key(&id) {
            return;
        }
        let was_host = self.host() == id;
        self.members.remove(&id);
        self.peer_log.left(id);
        self.round.have.remove(&id);
        self.round.ready.remove(&id);
        let mid_round = matches!(self.round.phase, Phase::Countdown | Phase::Playing);
        if let Some(rec) = self.round.recs.get_mut(&id)
            && mid_round
        {
            rec.departed = true;
            self.round.meta.member_left = true;
            if !rec.left {
                // The values it had stay as its result.
                rec.left = true;
                rec.side.is_final = true;
                rec.side.aborted_at = None;
                if self.round.link == LinkMode::Arena {
                    core.link_cap(cap::ARENA, LinkCommand::ArenaPlayerLeft { seat: id });
                }
            }
        }
        let round = self.round_no;
        let picker_left = self.round.picker == Some(id);
        let alone = self.members.len() < 2;
        match self.round.phase {
            Phase::Proposed | Phase::Confirm => {
                if alone {
                    self.drop_round(core);
                } else if was_host || picker_left {
                    // The new host (or the host, when the picker left) withdraws the proposal.
                    if self.is_host() {
                        self.send(core, PeerMessage::Cancel { round });
                        self.drop_round(core);
                    }
                } else if self.round.phase == Phase::Proposed {
                    self.check_confirm(core, now);
                } else {
                    self.check_go(core, now);
                }
            }
            Phase::Countdown => {
                if alone || was_host {
                    if self.is_host() {
                        self.send(core, PeerMessage::Cancel { round });
                    }
                    self.drop_round(core);
                } else if self.active_players().len() < 2 {
                    self.drop_round(core);
                }
            }
            Phase::Playing => {
                self.check_release(core, now);
                self.check_finish(core);
            }
            Phase::Idle | Phase::Finished => {
                if was_host && self.round.phase == Phase::Idle {
                    self.send_candidate(core);
                }
            }
        }
    }

    // ----- relay: peer messages -------------------------------------------------------------------------------

    pub(super) fn on_peer(
        &mut self,
        core: &mut Core,
        now: Instant,
        from: u8,
        message: PeerMessage,
    ) {
        if from == self.me || !self.members.contains_key(&from) {
            return;
        }
        let round_no = self.round_no;
        match message {
            PeerMessage::Hello { caps, engine, app, version, build, .. } => {
                if let Some(member) = self.members.get_mut(&from) {
                    member.sync = caps.iter().any(|cap| cap == "sync_start");
                    member.arm_lr2 = caps.iter().any(|c| c == cap::ARM_LR2);
                    member.arm_lr2_srandom = caps.iter().any(|c| c == cap::ARM_LR2_SRANDOM);
                    member.engine = engine
                        .map(|engine| truncate_chars(engine.trim(), MAX_ENGINE_CHARS))
                        .filter(|engine| !engine.is_empty());
                    member.app = app
                        .map(|app| truncate_chars(app.trim(), MAX_APP_CHARS))
                        .filter(|app| !app.is_empty());
                    self.peer_log.hello(
                        from,
                        PeerInfo {
                            build,
                            version: truncate_chars(version.trim(), 32),
                            app: member.app.clone(),
                            engine: member.engine.clone(),
                            caps: caps.iter().take(8).map(|c| truncate_chars(c, 32)).collect(),
                        },
                    );
                }
            }
            PeerMessage::Settings { arrange, pick: pick_value, rounds } => {
                if from == self.host()
                    && !self.is_host()
                    && let Some(pick_value) = read_pick(&pick_value)
                {
                    self.settings = RoomSettings {
                        arrange: arrange
                            .map(|a| truncate_chars(a.trim(), MAX_ARRANGE_CHARS))
                            .filter(|a| !a.is_empty()),
                        pick: pick_value.to_string(),
                        rounds: rounds.min(MAX_ROUNDS_SETTING),
                    };
                }
            }
            PeerMessage::MatchState { session, round, phase, firsts, picker } => {
                if from == self.host() && (self.awaiting_state || self.round.observer) {
                    self.adopt_match_state(session, round, &phase, &firsts, picker);
                }
            }
            PeerMessage::Candidate { chart } => {
                if let Some(member) = self.members.get_mut(&from) {
                    member.candidate = chart.map(clean_chart);
                }
            }
            PeerMessage::Propose { round, chart } => {
                self.on_peer_propose(core, now, from, round, chart)
            }
            PeerMessage::Cancel { round } => {
                if round == round_no
                    && matches!(
                        self.round.phase,
                        Phase::Proposed | Phase::Confirm | Phase::Countdown
                    )
                    && (self.round.picker == Some(from) || from == self.host())
                {
                    self.drop_round(core);
                } else if self.round.observer && from == self.host() && round == round_no {
                    self.enter_idle(core);
                }
            }
            PeerMessage::Have { round, available } => {
                if round == round_no && matches!(self.round.phase, Phase::Proposed | Phase::Confirm)
                {
                    self.round.have.insert(from, available);
                    self.check_confirm(core, now);
                    self.check_go(core, now);
                }
            }
            PeerMessage::Ready { round, ready } => {
                if round == round_no && matches!(self.round.phase, Phase::Proposed | Phase::Confirm)
                {
                    if ready {
                        self.round.ready.insert(from);
                    } else {
                        self.round.ready.remove(&from);
                    }
                    self.check_go(core, now);
                }
            }
            PeerMessage::Go { round, seed, bms_random_seed, delay_ms, players } => {
                let players: Vec<u8> = players
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|seat| self.members.contains_key(seat))
                    .collect::<BTreeSet<u8>>()
                    .into_iter()
                    .collect();
                if from == self.host()
                    && !self.is_host()
                    && round == round_no
                    && matches!(self.round.phase, Phase::Proposed | Phase::Confirm)
                    && players.len() >= 2
                {
                    let delay_ms = delay_ms.min(MAX_GO_DELAY_MS);
                    self.enter_countdown(core, now, seed, bms_random_seed, delay_ms, players);
                }
            }
            PeerMessage::PlayStart { round, start } => {
                self.on_peer_play_start(core, from, round, clean_play_start(start));
            }
            PeerMessage::Judges { round, play_id, events } => {
                self.on_peer_judges(core, now, from, round, play_id, &events);
            }
            PeerMessage::Tick { round, tick } => self.on_peer_tick(core, now, from, round, tick),
            PeerMessage::PlayEnd { round, play_id, reason } => {
                if round == round_no
                    && matches!(self.round.phase, Phase::Countdown | Phase::Playing)
                    && reason == "aborted"
                    && let Some(rec) = self.round.recs.get_mut(&from)
                    && !rec.left
                    && !rec.side.is_final
                    && (rec.side.play_id == Some(play_id)
                        || (rec.side.play_id.is_none() && play_id == 0))
                {
                    rec.side.aborted_at = Some(now);
                    self.round.meta.aborted = true;
                }
            }
            PeerMessage::Result { round, result } => {
                self.on_peer_result(core, from, round, clean_result(result));
            }
            PeerMessage::StartReady { round } => {
                if round == round_no
                    && matches!(self.round.phase, Phase::Countdown | Phase::Playing)
                {
                    self.round.start_ready.insert(from);
                    self.check_release(core, now);
                }
            }
            PeerMessage::Release { round, lead_ms } => {
                if from == self.host()
                    && !self.is_host()
                    && round == round_no
                    && self.round.phase == Phase::Playing
                    && let Some(sync) = self.round.sync.as_mut()
                    && sync.request_id.is_some()
                    && !sync.released
                {
                    sync.released = true;
                    core.link(LinkCommand::ReleaseStart { lead_ms });
                }
            }
            PeerMessage::Ping { id } => self.send_to(core, from, PeerMessage::Pong { id }),
            PeerMessage::Pong { id } => {
                let ping = &mut self.round.ping;
                if let Some(&(_, at)) = ping.sent.iter().find(|(sent_id, _)| *sent_id == id) {
                    let rtt = now.saturating_duration_since(at);
                    let best = ping.rtt.entry(from).or_insert(rtt);
                    *best = (*best).min(rtt);
                    if let Some(rec) = self.rec.as_mut() {
                        rec.rtts_ms.push(u64::try_from(rtt.as_millis()).unwrap_or(u64::MAX));
                    }
                }
            }
            PeerMessage::Player { .. } | PeerMessage::Unknown => {}
        }
    }

    /// Takes over what the host knows about the match (a joiner).
    fn adopt_match_state(
        &mut self,
        session: String,
        round: u32,
        phase: &str,
        firsts: &BTreeMap<String, u32>,
        picker: Option<u8>,
    ) {
        self.awaiting_state = false;
        if valid_session_id(&session) {
            self.session = session;
        }
        self.round_no = round.max(1);
        let phase = match phase {
            "proposed" => Phase::Proposed,
            "confirm" => Phase::Confirm,
            "countdown" => Phase::Countdown,
            "playing" => Phase::Playing,
            "finished" => Phase::Finished,
            _ => Phase::Idle,
        };
        self.rounds_done = if phase == Phase::Finished { self.round_no } else { self.round_no - 1 };
        for (seat, count) in firsts {
            if let Some(member) =
                seat.parse::<u8>().ok().and_then(|seat| self.members.get_mut(&seat))
            {
                member.firsts = *count;
            }
        }
        if let Some(seat) = picker.filter(|seat| (1..=MAX_SEATS).contains(seat)) {
            self.nominal_picker = seat;
        }
        // A round that is running is not mine: only its end is seen.
        self.round = ArenaRound { phase, observer: phase != Phase::Idle, ..ArenaRound::default() };
    }

    fn on_peer_propose(
        &mut self,
        core: &mut Core,
        now: Instant,
        from: u8,
        round: u32,
        chart: ChartInfo,
    ) {
        if self.round.observer && self.round.phase != Phase::Idle {
            // Joined during a round: the proposal of the next round brings the room back in step.
            if (round == self.round_no + 1 || round == 1) && from == self.next_picker_seat() {
                if round == 1 {
                    self.reset_match();
                }
                self.round_no = round;
                self.nominal_picker = from;
                self.round = ArenaRound::default();
                self.clear_late();
            }
        } else if self.round.phase == Phase::Finished
            && round == self.next_number()
            && from == self.next_picker_seat()
        {
            // The picker already went on to the next round.
            self.advance_round(core);
        }
        if round != self.round_no || from != self.picker_seat() || self.round.phase != Phase::Idle {
            tracing::debug!("ignoring propose for round {round}");
            return;
        }
        self.round = ArenaRound {
            chart: Some(clean_chart(chart)),
            picker: Some(from),
            ..ArenaRound::default()
        };
        self.clear_late();
        self.begin_have(core, now);
    }

    fn on_peer_play_start(&mut self, core: &mut Core, from: u8, round: u32, start: PlayStart) {
        if round != self.round_no || !matches!(self.round.phase, Phase::Countdown | Phase::Playing)
        {
            return;
        }
        if let Some(chart) = &self.round.chart
            && !same_sha(&chart.sha256, &start.chart.sha256)
        {
            tracing::debug!("ignoring play_start for another chart");
            return;
        }
        let mode = self.round.link;
        let me_name = self.me_name.clone();
        let Some(rec) = self.round.recs.get_mut(&from) else { return };
        if rec.left || rec.side.is_final {
            return;
        }
        let restart = rec.side.play_id.is_some();
        let (name, total_notes) = (rec.name.clone(), start.total_notes);
        rec.side = Side::from_start(&start);
        rec.start_at = Some(Instant::now());
        match mode {
            LinkMode::Arena if restart => {
                core.link_cap(cap::ARENA, LinkCommand::ArenaPlayerRestart { seat: from });
            }
            LinkMode::Duel => {
                self.round.gauge_sent = None;
                self.round.gauge_pending = None;
                core.link_cap(
                    cap::OPPONENT,
                    LinkCommand::OpponentBegin {
                        name,
                        total_notes,
                        self_name: Some(me_name).filter(|name| !name.is_empty()),
                    },
                );
            }
            LinkMode::Arena | LinkMode::Off => {}
        }
    }

    fn on_peer_judges(
        &mut self,
        core: &mut Core,
        now: Instant,
        from: u8,
        round: u32,
        play_id: u64,
        events: &[JudgeEvent],
    ) {
        if round != self.round_no || !matches!(self.round.phase, Phase::Countdown | Phase::Playing)
        {
            return;
        }
        let mode = self.round.link;
        let mixed = self.mixed_engine(core);
        // The own chart time now, from the latest own `tick` (docs/battle.md 21.4).
        let own = self
            .round
            .recs
            .get(&self.me)
            .filter(|mine| !mine.side.is_final)
            .map(|mine| mine.side.time_offset_us);
        let own_us = self.round.me_tick.zip(own).map(|((tick_us, tick_at), own_offset)| {
            let offset = if mixed { own_offset } else { 0 };
            JudgeLag::own_time_us(tick_us, tick_at, now, offset)
        });
        let Some(rec) = self.round.recs.get_mut(&from) else { return };
        if rec.left || rec.side.play_id != Some(play_id) || rec.side.is_final {
            return;
        }
        let before = rec.side.track.past_notes();
        for event in events {
            rec.side.track.apply(event);
        }
        rec.events += events.len() as u64;
        if let Some(own_us) = own_us {
            let theirs = if mixed { rec.side.time_offset_us } else { 0 };
            for event in events {
                rec.lag.record(own_us, event.time_us - theirs);
            }
        }
        let after = rec.side.track.past_notes();
        if after > before {
            let codes = rec.side.track.codes()[before as usize..after as usize].to_vec();
            match mode {
                LinkMode::Arena => core.link_cap(
                    cap::ARENA,
                    LinkCommand::OpponentJudges { start_index: before, codes, seat: Some(from) },
                ),
                LinkMode::Duel => core.link_cap(
                    cap::OPPONENT,
                    LinkCommand::OpponentJudges { start_index: before, codes, seat: None },
                ),
                LinkMode::Off => {}
            }
        }
        if mode == LinkMode::Duel && !events.is_empty() {
            core.link_cap(cap::OPPONENT, LinkCommand::OpponentEvents { events: events.to_vec() });
        }
    }

    fn on_peer_tick(&mut self, core: &mut Core, now: Instant, from: u8, round: u32, tick: Tick) {
        if round != self.round_no || !matches!(self.round.phase, Phase::Countdown | Phase::Playing)
        {
            return;
        }
        let mode = self.round.link;
        let Some(rec) = self.round.recs.get_mut(&from) else { return };
        if rec.left || rec.side.play_id != Some(tick.play_id) || rec.side.is_final {
            return;
        }
        let tick = clean_tick(tick);
        rec.side.gauge = tick.gauge;
        if mode == LinkMode::Duel {
            self.forward_gauge(core, now, &tick);
        }
    }

    fn on_peer_result(
        &mut self,
        core: &mut Core,
        from: u8,
        round: u32,
        result: bms_battle_proto::PlayResult,
    ) {
        if round != self.round_no || !matches!(self.round.phase, Phase::Countdown | Phase::Playing)
        {
            return;
        }
        let mode = self.round.link;
        let Some(rec) = self.round.recs.get_mut(&from) else { return };
        if rec.left || rec.side.play_id != Some(result.play_id) || rec.side.is_final {
            return;
        }
        rec.side.gauge = result.gauge;
        let clear = result.clear;
        rec.side.result = Some(result);
        rec.side.is_final = true;
        rec.side.aborted_at = None;
        match mode {
            LinkMode::Arena => {
                core.link_cap(cap::ARENA, LinkCommand::OpponentResult { clear, seat: Some(from) })
            }
            LinkMode::Duel => {
                self.round.gauge_pending = None;
                core.link_cap(cap::OPPONENT, LinkCommand::OpponentResult { clear, seat: None });
            }
            LinkMode::Off => {}
        }
        self.check_finish(core);
    }

    // ----- the gauge of a two player round (like a 1v1) -----------------------------------------------------

    fn forward_gauge(&mut self, core: &mut Core, now: Instant, tick: &Tick) {
        let sent = self.round.gauge_sent.as_ref();
        let type_changed = sent.is_none_or(|last| last.gauge_type != tick.gauge_type);
        let spaced =
            sent.is_none_or(|last| now.saturating_duration_since(last.at) >= GAUGE_REPEAT_INTERVAL);
        let sample = PendingGauge {
            time_us: tick.time_us,
            gauge: tick.gauge,
            gauge_type: tick.gauge_type.clone(),
        };
        if type_changed || spaced {
            self.send_gauge(core, now, sample);
        } else {
            self.round.gauge_pending = Some(sample);
        }
    }

    fn send_gauge(&mut self, core: &mut Core, now: Instant, sample: PendingGauge) {
        self.round.gauge_pending = None;
        self.round.gauge_sent =
            Some(ForwardedGauge { at: now, gauge_type: sample.gauge_type.clone() });
        core.link_cap(
            cap::OPPONENT,
            LinkCommand::OpponentGauge {
                time_us: sample.time_us,
                gauge: sample.gauge,
                gauge_type: sample.gauge_type,
            },
        );
    }

    fn flush_gauge(&mut self, core: &mut Core, now: Instant) {
        if self.round.link != LinkMode::Duel
            || !matches!(self.round.phase, Phase::Countdown | Phase::Playing)
        {
            return;
        }
        let due =
            self.round.gauge_pending.is_some()
                && self.round.gauge_sent.as_ref().is_none_or(|last| {
                    now.saturating_duration_since(last.at) >= GAUGE_REPEAT_INTERVAL
                });
        if due && let Some(sample) = self.round.gauge_pending.take() {
            self.send_gauge(core, now, sample);
        }
    }

    // ----- timers ------------------------------------------------------------------------------------------------------

    pub(super) fn poll(&mut self, core: &mut Core, now: Instant) {
        self.flush_gauge(core, now);
        self.poll_sync(core, now);
        if self.round.phase == Phase::Proposed {
            self.check_confirm(core, now);
        }
        if self.round.phase == Phase::Countdown {
            let due = self.round.go.as_ref().is_some_and(|go| !go.started && now >= go.starts_at);
            if due {
                self.start_play(core, now);
            }
        }
        if self.round.phase == Phase::Playing {
            let settle = core.params.abort_settle;
            let mode = self.round.link;
            let mut quit = Vec::new();
            for rec in self.round.recs.values_mut() {
                if let Some(at) = rec.side.aborted_at
                    && !rec.side.is_final
                    && now.saturating_duration_since(at) >= settle
                {
                    rec.side.is_final = true;
                    rec.side.aborted_at = None;
                    rec.left = true;
                    quit.push(rec.seat);
                }
            }
            for seat in quit {
                if mode == LinkMode::Arena && seat != self.me {
                    core.link_cap(cap::ARENA, LinkCommand::ArenaPlayerLeft { seat });
                }
            }
            self.check_release(core, now);
            self.check_finish(core);
        }
    }

    pub(super) fn next_deadline(&self, core: &Core) -> Option<Instant> {
        let mut deadline: Option<Instant> = None;
        let mut consider = |t: Instant| deadline = Some(deadline.map_or(t, |d| d.min(t)));
        let round = &self.round;
        if round.phase == Phase::Proposed
            && !round.have_timeout_fired
            && let Some(at) = round.proposed_at
        {
            consider(at + HAVE_TIMEOUT);
        }
        if round.phase == Phase::Countdown {
            if let Some(go) = round.go.as_ref().filter(|go| !go.started) {
                consider(go.starts_at);
            }
            if let Some(at) = round.ping.next_at {
                consider(at);
            }
        }
        if matches!(round.phase, Phase::Countdown | Phase::Playing)
            && round.gauge_pending.is_some()
            && let Some(last) = round.gauge_sent.as_ref()
        {
            consider(last.at + GAUGE_REPEAT_INTERVAL);
        }
        if round.phase == Phase::Playing {
            if let Some(sync) = round.sync.as_ref() {
                if let Some(at) = sync.own_release_at {
                    consider(at);
                }
                for &(_, at) in &sync.pending {
                    consider(at);
                }
                if self.is_host() && !sync.released {
                    consider(sync.sent_at + START_RELEASE_TIMEOUT);
                }
            }
            for rec in round.recs.values() {
                if let Some(at) = rec.side.aborted_at.filter(|_| !rec.side.is_final) {
                    consider(at + core.params.abort_settle);
                }
            }
        }
        deadline
    }
}

/// `"rotate"` / `"host"`; `"alternate"` (a 1v1 word) reads as `"rotate"` (docs/battle-arena.md 12).
fn read_pick(value: &str) -> Option<&'static str> {
    match value {
        pick::ROTATE | pick::ALTERNATE => Some(pick::ROTATE),
        pick::HOST => Some(pick::HOST),
        _ => None,
    }
}
