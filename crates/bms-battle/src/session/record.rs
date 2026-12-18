//! What a room remembers for a report (docs/battle-public-relay.md 7.3 to 7.5), and the report
//! body built from it. The log, the clock and the comment are added by the server layer.

use super::{Core, Phase, Room, Round, Side};
use crate::logging::Secret;
use bms_battle_proto::TOOL_BUILD;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::time::Instant;

/// Entries kept per trace (`link` and `peer`).
pub const TRACE_MAX: usize = 5000;
const MAX_CAPS_SHOWN: usize = 16;

/// A report waiting to be finished and sent by the server layer.
#[derive(Debug, Clone, PartialEq)]
pub struct ReportData {
    /// Identifies the room instance (the name of its pending file).
    pub instance: String,
    /// The report without `made_at`, `log`, `debug_log`, `comment` and `contact`; `trace` is in
    /// [`Self::trace`] so a `session` report does not carry it.
    pub body: Value,
    /// UNIX time (ms) of the moment the room was entered; `log` times count from here.
    pub entered_unix_ms: u64,
    /// `{ "link": [...], "peer": [...] }` (only a `manual` report carries it).
    pub trace: Value,
    /// Strings to hide in log lines.
    pub secrets: Vec<Secret>,
    /// A `session` report is worth sending (a round was played or a connection failed).
    pub worth_sending: bool,
}

/// What the server layer does with a [`ReportData`].
#[derive(Debug, Clone, PartialEq)]
pub enum ReportEvent {
    /// A round ended: refresh the pending file (consent is `"on"`).
    Snapshot(Box<ReportData>),
    /// The room ended: write the pending file and send it (consent is `"on"`).
    Final(Box<ReportData>),
    /// A report asked for by the user.
    Manual { data: Box<ReportData>, action: ManualAction, comment: String, contact: String },
    /// The consent changed.
    Consent(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManualAction {
    Preview,
    Send,
    Save,
}

/// Facts about the connection attempt that led to a room.
#[derive(Debug, Clone)]
pub struct Attempt {
    pub started: Instant,
    pub fallback: Option<&'static str>,
    pub relay_errors: Vec<String>,
}

impl Attempt {
    pub fn new(now: Instant) -> Self {
        Self { started: now, fallback: None, relay_errors: Vec::new() }
    }
}

#[derive(Debug, Clone)]
pub struct PeerInfo {
    pub build: Option<u32>,
    pub version: String,
    pub app: Option<String>,
    pub engine: Option<String>,
    pub caps: Vec<String>,
}

#[derive(Debug, Clone)]
struct Trace {
    ms: u64,
    inbound: bool,
    ty: String,
    bytes: usize,
}

/// Everything remembered about one room.
pub struct RoomRecord {
    pub instance: String,
    pub entered: Instant,
    pub entered_unix_ms: u64,
    pub prepare_ms: u64,
    pub fallback: Option<&'static str>,
    pub relay_errors: Vec<String>,
    pub link_drops: u32,
    pub rtts_ms: Vec<u64>,
    pub peer: Option<PeerInfo>,
    /// Finished (or cut short) rounds.
    pub rounds: Vec<Value>,
    link_trace: VecDeque<Trace>,
    peer_trace: VecDeque<Trace>,
    host_first: bool,
}

impl RoomRecord {
    pub fn new(attempt: Option<Attempt>, host: bool, now: Instant) -> Self {
        let (prepare_ms, fallback, relay_errors) = match attempt {
            Some(a) => (
                u64::try_from(now.saturating_duration_since(a.started).as_millis())
                    .unwrap_or(u64::MAX),
                a.fallback,
                a.relay_errors,
            ),
            None => (0, None, Vec::new()),
        };
        Self {
            instance: format!("{:06x}", crate::random_u64() & 0xFF_FFFF),
            entered: Instant::now(),
            entered_unix_ms: crate::timeutil::now_ms(),
            prepare_ms,
            fallback,
            relay_errors,
            link_drops: 0,
            rtts_ms: Vec::new(),
            peer: None,
            rounds: Vec::new(),
            link_trace: VecDeque::new(),
            peer_trace: VecDeque::new(),
            host_first: host,
        }
    }

    pub(super) fn ms(&self, at: Instant) -> u64 {
        u64::try_from(at.saturating_duration_since(self.entered).as_millis()).unwrap_or(u64::MAX)
    }

    pub fn trace_link(&mut self, inbound: bool, ty: &str, bytes: usize) {
        let ms = self.ms(Instant::now());
        Self::push(&mut self.link_trace, ms, inbound, ty, bytes);
    }

    pub fn trace_peer(&mut self, inbound: bool, ty: &str, bytes: usize) {
        let ms = self.ms(Instant::now());
        Self::push(&mut self.peer_trace, ms, inbound, ty, bytes);
    }

    fn push(buf: &mut VecDeque<Trace>, ms: u64, inbound: bool, ty: &str, bytes: usize) {
        if buf.len() >= TRACE_MAX {
            buf.pop_front();
        }
        buf.push_back(Trace { ms, inbound, ty: ty.chars().take(24).collect(), bytes });
    }

    /// `{ min, median, max }` of the round trips measured; `None` when none was.
    pub(super) fn rtt_json(&self) -> Option<Value> {
        let mut rtts = self.rtts_ms.clone();
        rtts.sort_unstable();
        (!rtts.is_empty()).then(|| {
            json!({ "min": rtts[0], "median": rtts[rtts.len() / 2], "max": rtts[rtts.len() - 1] })
        })
    }

    pub(super) fn trace_json(&self) -> Value {
        let list = |buf: &VecDeque<Trace>| -> Vec<Value> {
            buf.iter()
                .map(|t| json!([t.ms, if t.inbound { "in" } else { "out" }, t.ty, t.bytes]))
                .collect()
        };
        json!({ "link": list(&self.link_trace), "peer": list(&self.peer_trace) })
    }
}

/// Per-round facts that the round state itself does not keep.
#[derive(Default)]
pub struct RoundMeta {
    phases: Vec<(&'static str, Instant)>,
    pub me_events: u64,
    pub peer_events: u64,
    pub me_start_at: Option<Instant>,
    pub peer_start_at: Option<Instant>,
    pub link_dropped: bool,
    pub relay_dropped: bool,
    pub bad_link: bool,
    pub aborted: bool,
    pub start_error: Option<String>,
    pub unmapped_ids: u32,
    pub sync_used: bool,
}

impl Round {
    /// Moves to `phase` and notes the time (for the `phases` of a report).
    pub(super) fn set_phase(&mut self, phase: Phase) {
        if self.phase != phase || self.meta.phases.is_empty() {
            self.meta.phases.push((phase.name(), Instant::now()));
        }
        self.phase = phase;
    }
}

fn side_json(side: &Side, events: u64) -> Value {
    json!({
        "ex": side.track.ex_score(),
        "max_ex": side.max_ex(),
        "total_notes": side.track.total_notes(),
        "counts": side.track.counts(),
        "bp": side.track.bp(),
        "max_combo": side.track.max_combo(),
        "gauge": side.gauge,
        "final": side.is_final,
        "judge_events": events,
        "result_ex": side.result.as_ref().map(|r| r.ex),
    })
}

pub(super) fn caps_json(caps: &[String]) -> Vec<String> {
    caps.iter().take(MAX_CAPS_SHOWN).cloned().collect()
}

impl Room {
    /// The marks of `checks` (docs/battle-public-relay.md 7.4) for the current round.
    fn round_checks(&self, core: &Core) -> Vec<&'static str> {
        let round = &self.round;
        let meta = &round.meta;
        let mut checks = Vec::new();
        let sides = [("me", &round.me), ("peer", &round.peer)];
        if sides.iter().any(|(_, s)| s.result.as_ref().is_some_and(|r| r.ex != s.track.ex_score()))
        {
            checks.push("result_mismatch");
        }
        let both_started = round.me.play_id.is_some() && round.peer.play_id.is_some();
        if both_started && round.me.track.total_notes() != round.peer.track.total_notes() {
            checks.push("total_notes_mismatch");
        }
        if round.phase == Phase::Finished {
            if round.me.result.is_none() {
                checks.push("final_missing_me");
            }
            if round.peer.result.is_none() {
                checks.push("final_missing_peer");
            }
        }
        if both_started && self.same_layout(core).is_none() {
            checks.push("layout_unknown");
        }
        if meta.unmapped_ids > 0 {
            checks.push("unknown_note_ids");
        }
        if meta.start_error.is_some() {
            checks.push("start_failed");
        }
        if meta.sync_used && self.start_gap_ms().is_some_and(|gap| gap > 500) {
            checks.push("start_gap");
        }
        if meta.link_dropped {
            checks.push("link_dropped");
        }
        if meta.relay_dropped {
            checks.push("relay_dropped");
        }
        if meta.bad_link {
            checks.push("bad_link_message");
        }
        if meta.aborted {
            checks.push("aborted");
        }
        checks
    }

    /// Time between the two `play_start` (absolute), when both arrived.
    fn start_gap_ms(&self) -> Option<u64> {
        let meta = &self.round.meta;
        let (a, b) = (meta.me_start_at?, meta.peer_start_at?);
        let gap = if a > b { a - b } else { b - a };
        u64::try_from(gap.as_millis()).ok()
    }

    /// The report entry of the current round.
    pub(super) fn round_json(&self, core: &Core) -> Value {
        let round = &self.round;
        let meta = &round.meta;
        let rec_entered = self.rec.as_ref().map_or_else(Instant::now, |r| r.entered);
        let chart = round.chart.clone().unwrap_or_default();
        let total = if round.me.play_id.is_some() {
            round.me.track.total_notes()
        } else {
            round.peer.track.total_notes()
        };
        let phases: Vec<Value> = meta
            .phases
            .iter()
            .map(|(name, at)| {
                let ms = u64::try_from(at.saturating_duration_since(rec_entered).as_millis())
                    .unwrap_or(u64::MAX);
                json!([name, ms])
            })
            .collect();
        json!({
            "number": self.round_no,
            "chart": {
                "sha256": chart.sha256, "md5": chart.md5, "title": chart.title,
                "mode": chart.key_mode, "total_notes": total,
            },
            "phases": phases,
            "manual_start": round.manual_start,
            "start_error": meta.start_error,
            "start_gap_ms": self.start_gap_ms(),
            "judge_lag_ms": round.peer_lag.ui(),
            "same_layout": self.same_layout(core),
            "same_layout_mirrored": self.layout_mirrored(),
            "rule_notes": self.rule_notes(),
            "me": side_json(&round.me, meta.me_events),
            "peer": side_json(&round.peer, meta.peer_events),
            "winner": round.winner,
            "checks": self.round_checks(core),
        })
    }

    /// Stores the current round in the room's record (a round that really started playing).
    pub(super) fn record_round(&mut self, core: &Core) {
        if self.rec.is_none() || !self.round_started() {
            return;
        }
        let value = self.round_json(core);
        if let Some(rec) = self.rec.as_mut() {
            rec.rounds.push(value);
        }
    }

    /// The round got as far as the countdown or the play.
    pub(super) fn round_started(&self) -> bool {
        self.round.meta.phases.iter().any(|(name, _)| matches!(*name, "countdown" | "playing"))
    }

    /// The report body of this room (`kind` is `"session"` or `"manual"`). A round that is still
    /// going on is included as it stands.
    pub(super) fn report_data(&self, core: &Core, kind: &str) -> Option<ReportData> {
        let rec = self.rec.as_ref()?;
        let mut rounds = rec.rounds.clone();
        let live = self.round_started() && self.round.phase != Phase::Finished;
        if live {
            rounds.push(self.round_json(core));
        }
        let has_rounds = !rounds.is_empty();
        let rtt = rec.rtt_json();
        let public = self.invite_scope.as_str() == "public_relay";
        let failed = !rec.relay_errors.is_empty() || rec.fallback.is_some();
        let peer = rec.peer.as_ref().map(|p| {
            json!({
                "build": p.build, "version": p.version, "app": p.app,
                "engine": p.engine, "caps": caps_json(&p.caps),
            })
        });
        let player = core.own.as_ref().map(|p| {
            json!({
                "app": p.app, "version": p.version, "engine": p.engine,
                "caps": caps_json(&p.caps),
            })
        });
        let body = json!({
            "schema": 1,
            "kind": kind,
            "session": self.session,
            "tool": {
                "build": TOOL_BUILD,
                "version": core.params.version,
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
            },
            "player": player,
            "peer": peer,
            "connection": {
                "role": if rec.host_first { "host" } else { "guest" },
                "scope": self.invite_scope.as_str(),
                "room": public.then(|| self.code.clone()),
                "prepare_ms": rec.prepare_ms,
                "fallback": rec.fallback,
                "rtt_ms": rtt,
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
                "side": { "me": core.side, "peer": self.peer_side() },
                "arrange": {
                    "me": core.own_arrange,
                    "peer": self.peer_player.as_ref().and_then(|p| p.arrange.clone()),
                },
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

/// The `manual` report body of a room that is gone, or of no room at all.
pub fn empty_manual_body(core: &Core, session: &str) -> Value {
    json!({
        "schema": 1,
        "kind": "manual",
        "session": session,
        "tool": {
            "build": TOOL_BUILD,
            "version": core.params.version,
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
        },
        "player": core.own.as_ref().map(|p| json!({
            "app": p.app, "version": p.version, "engine": p.engine, "caps": caps_json(&p.caps),
        })),
        "peer": null,
        "connection": null,
        "room": null,
        "rounds": [],
    })
}
