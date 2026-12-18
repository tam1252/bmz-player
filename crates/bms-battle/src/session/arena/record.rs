//! The match record of an arena room (docs/battle-arena.md 15.1 and 15.2): `schema` 2, kind
//! `"arena_session"`, with the report body built from it. The 1v1 counterpart is
//! `session/record.rs`; its record (`schema` 1) is not touched by anything here.

use super::rank::{self, clear_name};
use super::{ArenaRoom, ArenaRound, Rec};
use crate::session::lag;
use crate::session::{Core, PeerInfo, Phase, ReportData, same_rule_mode};
use bms_battle_proto::TOOL_BUILD;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Instant;

/// `start_gap` is set above this many milliseconds (docs/battle-arena.md 15.2).
const START_GAP_LIMIT_MS: u64 = 500;

/// Per-round facts that the round state itself does not keep.
#[derive(Default)]
pub(super) struct ArenaMeta {
    phases: Vec<(&'static str, Instant)>,
    pub(super) link_dropped: bool,
    pub(super) relay_dropped: bool,
    pub(super) bad_link: bool,
    /// A player ended its play before its `result` (its player said `aborted`, or went away).
    pub(super) aborted: bool,
    /// A player of the round left the room during the countdown or the play.
    pub(super) member_left: bool,
    pub(super) start_error: Option<String>,
}

impl ArenaRound {
    /// Moves to `phase` and notes the time (for the `phases` of a record).
    pub(super) fn set_phase(&mut self, phase: Phase) {
        if self.phase != phase || self.meta.phases.is_empty() {
            self.meta.phases.push((phase.name(), Instant::now()));
        }
        self.phase = phase;
    }

    /// The round got as far as the countdown or the play.
    fn started(&self) -> bool {
        self.meta.phases.iter().any(|(name, _)| matches!(*name, "countdown" | "playing"))
    }
}

/// One person of the room as the record lists it.
struct PeerSlot {
    seat: u8,
    /// Its `hello`; `None` when it left (or has not said it yet) before.
    info: Option<PeerInfo>,
}

/// The people that were in the room while the own tool was (docs/battle-arena.md 15.1 `peers`).
#[derive(Default)]
pub(super) struct PeerLog {
    slots: Vec<PeerSlot>,
    /// The slot of the person now on a seat.
    current: BTreeMap<u8, usize>,
}

impl PeerLog {
    /// Someone took `seat`. A later person on the same seat gets a slot of its own.
    pub(super) fn joined(&mut self, seat: u8) {
        self.current.insert(seat, self.slots.len());
        self.slots.push(PeerSlot { seat, info: None });
    }

    pub(super) fn left(&mut self, seat: u8) {
        self.current.remove(&seat);
    }

    pub(super) fn hello(&mut self, seat: u8, info: PeerInfo) {
        if let Some(&index) = self.current.get(&seat) {
            self.slots[index].info = Some(info);
        }
    }

    /// By seat, and by the order of arrival on one seat.
    fn json(&self) -> Vec<Value> {
        let mut order: Vec<(usize, &PeerSlot)> = self.slots.iter().enumerate().collect();
        order.sort_by_key(|&(index, slot)| (slot.seat, index));
        order
            .into_iter()
            .map(|(_, slot)| match &slot.info {
                Some(p) => json!({
                    "seat": slot.seat, "build": p.build, "version": p.version, "app": p.app,
                    "engine": p.engine, "caps": crate::session::caps_json(&p.caps),
                }),
                None => json!({
                    "seat": slot.seat, "build": null, "version": null, "app": null,
                    "engine": null, "caps": null,
                }),
            })
            .collect()
    }
}

impl ArenaRoom {
    pub(in crate::session) fn note_relay_dropped(&mut self) {
        if matches!(self.round.phase, Phase::Countdown | Phase::Playing) {
            self.round.meta.relay_dropped = true;
        }
    }

    pub(in crate::session) fn note_bad_link(&mut self) {
        if self.round.phase != Phase::Idle {
            self.round.meta.bad_link = true;
        }
    }

    /// Time between the first and the last `play_start` of the players, when two or more came.
    fn start_gap_ms(&self) -> Option<u64> {
        let times: Vec<Instant> = self.round.recs.values().filter_map(|rec| rec.start_at).collect();
        let (first, last) = (times.iter().min()?, times.iter().max()?);
        if times.len() < 2 {
            return None;
        }
        u64::try_from(last.saturating_duration_since(*first).as_millis()).ok()
    }

    /// Differences of the players' rules (like the 1v1 `rule_notes`).
    fn rule_notes(&self) -> Vec<&'static str> {
        let started: Vec<&Rec> =
            self.round.recs.values().filter(|rec| rec.side.play_id.is_some()).collect();
        let mut notes = Vec::new();
        let Some(first) = started.first() else { return notes };
        if started.iter().any(|rec| rec.side.track.total_notes() != first.side.track.total_notes())
        {
            notes.push("total_notes");
        }
        if started.iter().any(|rec| !same_rule_mode(&rec.side.rule_mode, &first.side.rule_mode)) {
            notes.push("rule_mode");
        }
        notes
    }

    /// The marks of `checks` (docs/battle-arena.md 15.2) for the current round.
    fn round_checks(&self, core: &Core) -> Vec<&'static str> {
        let round = &self.round;
        let meta = &round.meta;
        let finished = round.phase == Phase::Finished;
        let mine = round.recs.get(&self.me);
        let started: Vec<&Rec> =
            round.recs.values().filter(|rec| rec.side.play_id.is_some()).collect();
        let mut checks = Vec::new();
        if mine.is_some_and(|rec| {
            rec.side.result.as_ref().is_some_and(|r| r.ex != rec.side.track.ex_score())
        }) {
            checks.push("result_mismatch");
        }
        if started
            .iter()
            .any(|rec| rec.side.track.total_notes() != started[0].side.track.total_notes())
        {
            checks.push("total_notes_mismatch");
        }
        if finished && mine.is_some_and(|rec| rec.side.result.is_none()) {
            checks.push("final_missing_me");
        }
        if finished
            && round
                .recs
                .values()
                .any(|rec| rec.seat != self.me && !rec.departed && rec.side.result.is_none())
        {
            checks.push("final_missing_peer");
        }
        if !round.recs.is_empty()
            && started.len() == round.recs.len()
            && self.same_layout(core).is_none()
        {
            checks.push("layout_unknown");
        }
        // `unknown_note_ids` is judged only where the tool maps note numbers (the 1v1 room of two
        // engines). An arena room never does, so the mark is never set here.
        if meta.start_error.is_some() {
            checks.push("start_failed");
        }
        if round.sync_planned && self.start_gap_ms().is_some_and(|gap| gap > START_GAP_LIMIT_MS) {
            checks.push("start_gap");
        }
        if meta.link_dropped {
            checks.push("link_dropped");
        }
        if meta.relay_dropped {
            checks.push("relay_dropped");
        }
        if meta.member_left {
            checks.push("member_left");
        }
        if meta.bad_link {
            checks.push("bad_link_message");
        }
        if meta.aborted {
            checks.push("aborted");
        }
        checks
    }

    /// The record entry of one player of the current round.
    fn player_json(&self, rec: &Rec, rank: Option<u32>) -> Value {
        let side = &rec.side;
        let mut value = json!({
            "seat": rec.seat,
            "rank": rank,
            "left": rec.departed,
            "ex": side.track.ex_score(),
            "max_ex": side.max_ex(),
            "total_notes": side.track.total_notes(),
            "counts": side.track.counts(),
            "bp": side.track.bp(),
            "max_combo": side.track.max_combo(),
            "gauge": side.gauge,
            "clear": side.result.as_ref().map(|r| clear_name(r.clear)),
            "final": side.is_final,
            "judge_events": rec.events,
            "result_ex": side.result.as_ref().map(|r| r.ex),
        });
        if rec.seat == self.me {
            value["me"] = json!(true);
        }
        value
    }

    /// The record entry of the current round.
    pub(super) fn round_json(&self, core: &Core) -> Value {
        let round = &self.round;
        let rec_entered = self.rec.as_ref().map_or_else(Instant::now, |r| r.entered);
        let chart = round.chart.clone().unwrap_or_default();
        let total = round
            .recs
            .get(&self.me)
            .filter(|rec| rec.side.play_id.is_some())
            .or_else(|| round.recs.values().find(|rec| rec.side.play_id.is_some()))
            .map_or(0, |rec| rec.side.track.total_notes());
        let phases: Vec<Value> = round
            .meta
            .phases
            .iter()
            .map(|(name, at)| {
                let ms = u64::try_from(at.saturating_duration_since(rec_entered).as_millis())
                    .unwrap_or(u64::MAX);
                json!([name, ms])
            })
            .collect();
        // The ranks are known once everyone's play is final (docs/battle-arena.md 13.6).
        let ranks = if round.phase == Phase::Finished {
            let values: Vec<(u8, u32)> =
                round.recs.values().map(|rec| (rec.seat, rec.side.ex())).collect();
            Some(rank::ranks(&values))
        } else {
            None
        };
        let players: Vec<Value> = round
            .recs
            .values()
            .map(|rec| {
                self.player_json(rec, ranks.as_ref().and_then(|r| r.get(&rec.seat)).copied())
            })
            .collect();
        let winners: Vec<u8> = ranks
            .iter()
            .flat_map(|ranks| ranks.iter())
            .filter(|&(_, &rank)| rank == 1)
            .map(|(&seat, _)| seat)
            .collect();
        let same_layout = self.same_layout(core);
        let lag = lag::slowest(
            round.recs.values().filter(|rec| rec.seat != self.me).map(|rec| rec.lag.ui()),
        );
        json!({
            "number": self.round_no,
            "chart": {
                "sha256": chart.sha256, "md5": chart.md5, "title": chart.title,
                "mode": chart.key_mode, "total_notes": total,
            },
            "phases": phases,
            "manual_start": round.manual_start,
            "start_error": round.meta.start_error,
            "spectating": !round.recs.contains_key(&self.me),
            "start_gap_ms": self.start_gap_ms(),
            "judge_lag_ms": lag,
            "same_layout": same_layout,
            "rule_notes": self.rule_notes(),
            "players": players,
            "winners": winners,
            "checks": self.round_checks(core),
        })
    }

    /// Stores the current round in the record (a round that got as far as the countdown).
    pub(super) fn record_round(&mut self, core: &Core) {
        if self.rec.is_none() || !self.round.started() {
            return;
        }
        let value = self.round_json(core);
        if let Some(rec) = self.rec.as_mut() {
            rec.rounds.push(value);
        }
    }

    /// The report body of this room (`kind` is `"arena_session"` or `"manual"`). A round that is
    /// still going on is included as it stands.
    pub(in crate::session) fn report_data(&self, core: &Core, kind: &str) -> Option<ReportData> {
        let rec = self.rec.as_ref()?;
        let mut rounds = rec.rounds.clone();
        if self.round.started() && self.round.phase != Phase::Finished {
            rounds.push(self.round_json(core));
        }
        let has_rounds = !rounds.is_empty();
        let public = self.invite_scope.as_str() == "public_relay";
        let failed = !rec.relay_errors.is_empty() || rec.fallback.is_some();
        let player = core.own.as_ref().map(|p| {
            json!({
                "app": p.app, "version": p.version, "engine": p.engine,
                "caps": crate::session::caps_json(&p.caps),
            })
        });
        let body = json!({
            "schema": 2,
            "kind": kind,
            "session": self.session,
            "tool": {
                "build": TOOL_BUILD,
                "version": core.params.version,
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
            },
            "player": player,
            "peers": self.peer_log.json(),
            "connection": {
                // Decided when the record is made: the host may have changed (13.7).
                "role": if self.is_host() { "host" } else { "guest" },
                "capacity": self.capacity,
                "seat": self.me,
                "scope": self.invite_scope.as_str(),
                "room": public.then(|| self.code.clone()),
                "prepare_ms": rec.prepare_ms,
                "fallback": rec.fallback,
                "rtt_ms": rec.rtt_json(),
                "relay_errors": rec.relay_errors,
                "link_drops": rec.link_drops,
            },
            "room": {
                "secs": rec.ms(Instant::now()) / 1000,
                "settings": {
                    "arrange": self.settings.arrange,
                    "pick": self.settings.pick,
                    "rounds": self.settings.rounds,
                },
                "side": { "me": core.side },
                "arrange": { "me": core.own_arrange },
            },
            "rounds": rounds,
        });
        Some(ReportData {
            instance: rec.instance.clone(),
            body,
            entered_unix_ms: rec.entered_unix_ms,
            trace: rec.trace_json(),
            secrets: Vec::new(),
            worth_sending: has_rounds || failed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(engine: &str) -> PeerInfo {
        PeerInfo {
            build: Some(1),
            version: "1.0".to_string(),
            app: None,
            engine: Some(engine.to_string()),
            caps: Vec::new(),
        }
    }

    #[test]
    fn peers_are_listed_by_seat_and_a_second_person_on_a_seat_is_another_entry() {
        let mut log = PeerLog::default();
        log.joined(3);
        log.joined(2);
        log.hello(3, info("bmz"));
        // Seat 2 leaves before its `hello`: only the seat is known.
        log.left(2);
        log.left(3);
        // Another person takes seat 3 and says hello; a `hello` of a seat nobody holds is lost.
        log.joined(3);
        log.hello(3, info("lr2"));
        log.hello(2, info("bmz"));
        let list = log.json();
        let seats: Vec<u64> = list.iter().map(|p| p["seat"].as_u64().expect("seat")).collect();
        assert_eq!(seats, [2, 3, 3]);
        assert!(
            list[0]["version"].is_null()
                && list[0]["caps"].is_null()
                && list[0]["engine"].is_null()
        );
        assert_eq!(list[1]["engine"], "bmz");
        assert_eq!(list[2]["engine"], "lr2");
    }
}
