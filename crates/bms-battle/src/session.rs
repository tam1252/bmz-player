//! Room and round progression (docs/battle.md 6.3), independent of UI, HTTP and sockets.
//!
//! [`Session`] is a pure state machine. It consumes [`Input`]s (link events from the own BMZ,
//! relay responses, UI commands) and a caller-supplied `now`, and returns [`Output`]s (link
//! commands, relay requests, UI stream messages, config saves). Time and random numbers are
//! injected, so the 3 s countdown and the 5 s abort settle can be tested without waiting.

use crate::config::{self, Config};
use crate::logging::Secret;
use crate::public_relay::{self, ProbeResult};
use crate::truncate_chars;
use bms_battle_proto::{
    ArmOpponent, ChartInfo, ClientInfo, JudgeEvent, LayoutNote, LinkCommand, LinkEvent, PROTOCOL,
    PeerMessage, PlayResult, PlayStart, PlayTrack, RelayRequest, RelayResponse, TOOL_BUILD, Tick,
    cap, error_code, lane_hash, layout_hash, lr2_seed_from_go_seed,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

mod arena;
mod lag;
mod record;
use arena::ArenaRoom;
pub use arena::{
    UiArenaHistory, UiArenaHistoryPlayer, UiArenaInfo, UiArenaMember, UiArenaPlayer, UiArenaRoom,
    UiArenaRound,
};
use lag::JudgeLag;
pub use lag::UiJudgeLag;
pub use record::{Attempt, ManualAction, PeerInfo, ReportData, ReportEvent, RoomRecord};
use record::{RoundMeta, caps_json, empty_manual_body};

/// `relay_error` of a room with 3 or more members that the relay cannot make: its `created` came
/// without `capacity` (docs/battle-arena.md 11.1), or its `info` says it has no `arena` feature.
pub const ARENA_UNSUPPORTED: &str = "arena_unsupported";

/// Maximum notes kept from one `play_start` (link or peer).
pub const MAX_NOTES: usize = 200_000;
/// Maximum judge events kept for replaying the opponent to a late UI.
const MAX_JUDGE_LOG: usize = 400_000;
/// Judge events per forwarded `judges` message (keeps relay frames well below 1 MiB).
const JUDGES_PER_MESSAGE: usize = 2000;
/// A forwarded `play_start` larger than this drops its notes (relay frame limit is 1 MiB).
const MAX_PEER_PLAY_START_BYTES: usize = 900_000;
const MAX_ROUNDS_SETTING: u32 = 99;
const MAX_ARRANGE_CHARS: usize = 32;
const MAX_GO_DELAY_MS: u32 = 10_000;
const MAX_ROOM_CODE_CHARS: usize = 12;
/// Most relay messages kept for later while a room is being entered (`peer`, `member_joined`,
/// `member_left` that arrive before `joined` / `created`).
const MAX_EARLY_RELAY: usize = 512;

/// Random-number source for the seeds (injectable).
pub type SeedFn = Box<dyn FnMut() -> u64 + Send>;

/// Tunables of a [`Session`].
#[derive(Debug, Clone)]
pub struct SessionParams {
    /// `delay_ms` of the `go` message sent by the host (spec: 3000).
    pub go_delay_ms: u32,
    /// Time after an `aborted` `play_end` without a new `play_start` before the play is
    /// finalized from its track (spec: 5 s).
    pub abort_settle: Duration,
    /// Own version string, sent in `hello` messages and shown in the UI state.
    pub version: String,
}

impl Default for SessionParams {
    fn default() -> Self {
        Self {
            go_delay_ms: 3000,
            abort_settle: Duration::from_secs(5),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// UI -> server commands.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiCommand {
    SetConfig {
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        relay_url: Option<String>,
        #[serde(default)]
        note_speed: Option<f32>,
        #[serde(default)]
        tunnel: Option<String>,
        #[serde(default)]
        public_url: Option<String>,
        #[serde(default)]
        prewarm: Option<bool>,
        /// `"1p"` / `"2p"` (docs/battle.md 17.2).
        #[serde(default)]
        side: Option<String>,
        /// Use the public relay (docs/battle-public-relay.md 5.5).
        #[serde(default)]
        public_relay: Option<bool>,
        /// `"ask"` / `"on"` / `"off"` (docs/battle-public-relay.md 7.2).
        #[serde(default)]
        reports: Option<String>,
        /// Go on by itself (docs/battle.md 19.4).
        #[serde(default)]
        auto_flow: Option<bool>,
        /// Members of the room to create, 2 to 8 (docs/battle-arena.md 14.2).
        #[serde(default)]
        capacity: Option<u8>,
    },
    /// Builds the report that would be sent and shows it (`report_preview`).
    PreviewReport,
    SendReport {
        #[serde(default)]
        comment: String,
        #[serde(default)]
        contact: String,
    },
    SaveReportFile {
        #[serde(default)]
        comment: String,
        #[serde(default)]
        contact: String,
    },
    CreateRoom {
        /// Members of the room, 2 to 8; absent uses the saved `capacity`
        /// (docs/battle-arena.md 14.6).
        #[serde(default)]
        capacity: Option<u8>,
    },
    JoinRoom {
        code: String,
    },
    LeaveRoom,
    SetSettings {
        #[serde(default)]
        arrange: Option<String>,
        /// `"alternate"` / `"host"` in a 1v1 room, `"rotate"` / `"host"` in an arena room.
        pick: String,
        rounds: u32,
    },
    /// The host starts the round with the players that are ready (docs/battle-arena.md 14.6).
    StartNow,
    Propose {
        /// Also get ready once the round reaches the confirm phase (docs/battle.md 19.3).
        #[serde(default)]
        ready: bool,
    },
    Cancel,
    Ready {
        ready: bool,
    },
    NextRound,
    #[serde(other)]
    Unknown,
}

/// Inputs of the state machine.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum Input {
    /// A BMZ connected to `/link`.
    LinkConnected,
    LinkDisconnected,
    /// An event from the own BMZ.
    Link(LinkEvent),
    /// The relay connection was established.
    RelayOpened,
    /// The relay connection could not be established (`code`: `"unreachable"` ...).
    RelayFailed(String),
    /// The relay connection was lost.
    RelayClosed,
    Relay(RelayResponse),
    Ui(UiCommand),
    /// Result of persisting the config (`Some(message)` on failure).
    ConfigSaved(Option<String>),
    /// Whether a tunnel program was found (docs/battle.md 12.4).
    TunnelAvailable(bool),
    /// The embedded relay is up (answer to [`Output::EmbeddedStart`]). `connect_url` is where
    /// this tool connects, `invite_url` is what goes in front of `#ROOM` in the invite code.
    EmbeddedReady {
        connect_url: String,
        invite_url: String,
        scope: InviteScope,
    },
    /// Setting up the embedded relay failed (`"tunnel_failed"` / `"relay_bind_failed"`).
    EmbeddedFailed(String),
    /// The embedded setup moved on to another stage (docs/battle.md 12.7).
    EmbeddedStage(EmbeddedStage),
    /// The tunnel program ended while the embedded endpoint was up; it has been torn down.
    EmbeddedClosed,
    /// Answer to [`Output::EmbeddedRecheck`].
    EmbeddedRechecked(bool),
    /// The relay client is about to make connection attempt `n` of `max` (only reported for
    /// retried connections, from the second attempt on).
    RelayAttempt {
        n: u32,
        max: u32,
    },
    /// Startup options of the server layer (docs/battle.md 12.8, 12.9). Without it the session
    /// neither prewarms nor auto-readies.
    Setup(SessionOptions),
    /// Answer to [`Output::PublicProbe`].
    PublicProbed {
        id: u64,
        result: ProbeResult,
    },
    /// The player sent something that is not a message.
    LinkBadMessage,
    /// Result of sending a report the user asked for (`Ok(number)`).
    ManualReport(Result<String, ()>),
    /// Result of saving a report to a file (`Ok(path)`).
    ReportFileSaved(Result<String, ()>),
}

/// Startup options that are not part of the saved [`Config`].
#[derive(Debug, Clone)]
pub struct SessionOptions {
    /// Allow preparing the embedded relay and tunnel at startup (also needs `config.prewarm`).
    pub prewarm: bool,
    /// Send ready at Confirm and next-round after a finished round by itself (development).
    pub auto_ready: bool,
    /// A prepared endpoint older than this is probed once before a room is created on it.
    pub prewarm_recheck_after: Duration,
    /// The public relays (docs/battle-public-relay.md 5.1); empty switches the public relay and
    /// the reports off.
    pub public_relays: Vec<String>,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            prewarm: false,
            auto_ready: false,
            prewarm_recheck_after: Duration::from_secs(600),
            public_relays: Vec::new(),
        }
    }
}

/// Stage of the embedded setup, reported by the server layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbeddedStage {
    Relay,
    Tunnel,
    /// Waiting this long before the first probe.
    Settle(Duration),
    Probe,
}

/// Who can reach the relay behind an invite code (`UiState.room.invite_scope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteScope {
    /// A configured (or invite-given) relay.
    Relay,
    Tunnel,
    Public,
    Lan,
    /// A public relay of the build: the invite code is the room code alone.
    PublicRelay,
}

impl InviteScope {
    pub fn as_str(self) -> &'static str {
        match self {
            InviteScope::Relay => "relay",
            InviteScope::Tunnel => "tunnel",
            InviteScope::Public => "public",
            InviteScope::Lan => "lan",
            InviteScope::PublicRelay => "public_relay",
        }
    }
}

/// What the embedded relay should be set up for (decided by the session, executed by the server).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedPlan {
    /// Try a tunnel (config `tunnel` is `"auto"`); the server skips it when no program is found.
    pub tunnel: bool,
    /// Config `public_url`, if set.
    pub public_url: Option<String>,
}

/// Length of a room code.
pub const ROOM_CODE_LEN: usize = 6;

/// A parsed "join room" input (docs/battle.md 12.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinTarget {
    /// A bare room code (upper case): use the configured relay.
    Code(String),
    /// An invite code: connect to `url` (for this connection only) and join `code`.
    Invite { url: String, code: String },
}

fn clean_room_code(code: &str) -> Option<String> {
    (code.len() == ROOM_CODE_LEN && code.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| code.to_ascii_uppercase())
}

/// Parses what the user typed into the invite field: an invite code `ws(s)://...#ROOM` or a bare
/// 6-character room code. Surrounding whitespace is ignored. `None` for anything else, including
/// empty input and over-long input.
pub fn parse_join_input(input: &str) -> Option<JoinTarget> {
    let input = input.trim();
    if input.is_empty() || input.len() > config::RELAY_URL_MAX_CHARS * 4 + 1 + ROOM_CODE_LEN {
        return None;
    }
    match input.rsplit_once('#') {
        None => clean_room_code(input).map(JoinTarget::Code),
        Some((url, code)) => {
            if url.chars().count() > config::RELAY_URL_MAX_CHARS || !config::is_ws_url(url) {
                return None;
            }
            Some(JoinTarget::Invite { url: url.to_string(), code: clean_room_code(code)? })
        }
    }
}

/// Messages pushed to every `/ui` connection besides `state`. Serialized flat, e.g.
/// `{"type":"opp_judges","play_id":1,"events":[...]}`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum UiStream {
    OppPlayStart(PlayStart),
    OppJudges {
        play_id: u64,
        events: Vec<JudgeEvent>,
    },
    OppTick(Tick),
    /// The report that would be sent (`json` is its text), answer to `preview_report`.
    ReportPreview {
        json: String,
    },
}

impl UiStream {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// Outputs of the state machine.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Output {
    /// Command for the own BMZ (dropped by the server while no link is connected).
    Link(LinkCommand),
    /// Open a relay connection to this URL; [`Input::RelayOpened`] / [`Input::RelayFailed`] follow.
    RelayConnect(String),
    /// Request for the relay (sent over the open connection).
    Relay(RelayRequest),
    /// Close the relay connection (after flushing queued requests).
    RelayDisconnect,
    Ui(UiStream),
    /// Persist this config.
    SaveConfig(Config),
    /// Start the embedded relay (and tunnel); [`Input::EmbeddedReady`] / [`Input::EmbeddedFailed`]
    /// follow.
    EmbeddedStart(EmbeddedPlan),
    /// Stop the embedded relay and tunnel (also while still starting).
    EmbeddedStop,
    /// Probe `invite_url` (the public address of the kept endpoint) once;
    /// [`Input::EmbeddedRechecked`] follows.
    EmbeddedRecheck {
        invite_url: String,
    },
    /// Disconnect everyone from the embedded relay but keep it (and the tunnel) running.
    EmbeddedReset,
    /// Like [`Output::RelayConnect`], to one relay of the public list (one attempt, 5 s).
    RelayConnectPublic(String),
    /// Ask the public relays for `info` in order; [`Input::PublicProbed`] with the same `id`
    /// follows.
    PublicProbe {
        id: u64,
        urls: Vec<String>,
    },
    /// A report for the server layer to finish, store or send.
    Report(ReportEvent),
}

// ---------------------------------------------------------------------------------------------
// UiState (docs/battle.md 6.4)
// ---------------------------------------------------------------------------------------------

/// What the UIs get as `state`. In an arena room `state.room` has the shape of
/// [`UiArenaRoom`] (docs/battle-arena.md 14.6) and `room` below is `None`; the 1v1 `room` keeps
/// its shape.
#[derive(Debug, Clone, PartialEq)]
pub struct UiState {
    pub version: String,
    pub link: &'static str,
    pub bmz_scene: String,
    pub relay: &'static str,
    pub relay_error: Option<String>,
    pub config: UiConfig,
    /// True once a config write has failed (until a write succeeds).
    pub config_save_error: bool,
    /// True when a tunnel program (cloudflared) was found.
    pub tunnel_available: bool,
    /// Progress of the connection being prepared; `null` unless `relay` is `"preparing"` or
    /// `"connecting"` (docs/battle.md 12.7).
    pub relay_progress: Option<UiProgress>,
    pub prewarm: UiPrewarm,
    /// Suggested wait before asking for a tunnel again after it was refused for rate limiting
    /// (10 minutes counted down from that failure); `null` when there is no such wait.
    pub tunnel_retry_after_ms: Option<u64>,
    /// Display name of the connected BMZ profile (docs/battle.md 15.4); `null` when unknown.
    pub bmz_player_name: Option<String>,
    /// `app` of the connected player's `hello` (cleaned); `null` when no player is connected.
    pub player_app: Option<String>,
    pub public_relay: UiPublicRelay,
    pub reports: UiReports,
    /// Whether the relay a new room would be made on has rooms of 3 or more members
    /// (docs/battle-arena.md 11.1): `"yes"` (the embedded relay, or an `info` with the `arena`
    /// feature), `"no"` (an `info` without it) or `"unknown"` (an address the user typed, or no
    /// answer yet).
    pub arena_relay: &'static str,
    /// The 1v1 room.
    pub room: Option<UiRoom>,
    /// The arena room; serialized as `room`.
    pub arena: Option<UiArenaRoom>,
}

impl Serialize for UiState {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(untagged)]
        enum RoomRef<'a> {
            Duel(&'a UiRoom),
            Arena(&'a UiArenaRoom),
            Nothing(Option<()>),
        }
        #[derive(Serialize)]
        struct Wire<'a> {
            version: &'a str,
            link: &'static str,
            bmz_scene: &'a str,
            relay: &'static str,
            relay_error: &'a Option<String>,
            config: &'a UiConfig,
            config_save_error: bool,
            tunnel_available: bool,
            relay_progress: &'a Option<UiProgress>,
            prewarm: &'a UiPrewarm,
            tunnel_retry_after_ms: Option<u64>,
            bmz_player_name: &'a Option<String>,
            player_app: &'a Option<String>,
            public_relay: &'a UiPublicRelay,
            reports: &'a UiReports,
            arena_relay: &'static str,
            room: RoomRef<'a>,
        }
        let room = match (&self.room, &self.arena) {
            (Some(room), _) => RoomRef::Duel(room),
            (None, Some(arena)) => RoomRef::Arena(arena),
            (None, None) => RoomRef::Nothing(None),
        };
        Wire {
            version: &self.version,
            link: self.link,
            bmz_scene: &self.bmz_scene,
            relay: self.relay,
            relay_error: &self.relay_error,
            config: &self.config,
            config_save_error: self.config_save_error,
            tunnel_available: self.tunnel_available,
            relay_progress: &self.relay_progress,
            prewarm: &self.prewarm,
            tunnel_retry_after_ms: self.tunnel_retry_after_ms,
            bmz_player_name: &self.bmz_player_name,
            player_app: &self.player_app,
            public_relay: &self.public_relay,
            reports: &self.reports,
            arena_relay: self.arena_relay,
            room,
        }
        .serialize(serializer)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiUpdate {
    pub latest_build: u32,
    /// `https://` address, or empty.
    pub download_url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiPublicRelay {
    /// `"off"` / `"checking"` / `"ok"` / `"unreachable"` / `"too_old"`.
    pub state: &'static str,
    pub notice: String,
    pub update: Option<UiUpdate>,
}

/// State of a report the user sent (or tried to).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiManual {
    /// `"sending"` / `"sent"` / `"failed"`.
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Where the report was saved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Saving to a file failed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub file_error: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiReports {
    pub available: bool,
    /// `"ask"` / `"on"` / `"off"`.
    pub consent: String,
    pub manual: Option<UiManual>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiAttempt {
    pub n: u32,
    pub max: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiProgress {
    pub steps: Vec<&'static str>,
    pub current: &'static str,
    pub elapsed_ms: u64,
    pub remaining_ms: Option<u64>,
    pub attempt: Option<UiAttempt>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiPrewarm {
    /// `"off"` / `"preparing"` / `"ready"` / `"failed"`.
    pub state: &'static str,
    pub progress: Option<UiProgress>,
    /// Why the preparation failed (`state` is `"failed"`): `"tunnel_rate_limited"`,
    /// `"tunnel_failed"` or `"relay_bind_failed"`; `null` otherwise.
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiConfig {
    pub name: String,
    pub relay_url: String,
    pub note_speed: f32,
    pub tunnel: String,
    pub public_url: String,
    pub prewarm: bool,
    /// `"1p"` / `"2p"` (docs/battle.md 17.2).
    pub side: String,
    pub public_relay: bool,
    /// docs/battle.md 19.4.
    pub auto_flow: bool,
    /// Members of the room a "create room" makes, 2 to 8 (docs/battle-arena.md 14.2).
    pub capacity: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiPlayer {
    pub name: String,
    /// The player application of the peer (`hello.app`, at most 24 characters); `null` for the
    /// own side and when unknown (docs/battle.md 16.3).
    pub app: Option<String>,
    /// `"1p"` / `"2p"`; a peer that did not send `player` counts as `"1p"` (section 17.4).
    pub side: String,
    /// The arrangement option the player has selected (lower case); `null` when unknown.
    pub arrange: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiWins {
    pub me: u32,
    pub peer: u32,
    pub draws: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiPair<T> {
    pub me: T,
    pub peer: T,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiSide {
    pub playing: bool,
    pub ex: u32,
    pub max_ex: u32,
    pub past_notes: u32,
    pub total_notes: u32,
    pub combo: u32,
    pub max_combo: u32,
    pub bp: u32,
    pub gauge: f32,
    pub counts: [u32; 6],
    #[serde(rename = "final")]
    pub is_final: bool,
    /// The arrangement option the play used (`play_start.arrange`, lower case); `null` before
    /// the play has started (docs/battle.md 20.6).
    pub arrange: Option<String>,
    /// The key lanes of the play were mirrored for the 2P side.
    pub mirror: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiRound {
    pub number: u32,
    pub phase: &'static str,
    pub chart: Option<ChartInfo>,
    pub have: UiPair<Option<bool>>,
    pub ready: UiPair<bool>,
    pub countdown_ms: u64,
    pub same_layout: Option<bool>,
    /// Exactly one of the two plays mirrored its key lanes, so `same_layout` compared the mirrored
    /// lanes (section 17.7); `false` until both `play_start` have arrived.
    pub same_layout_mirrored: bool,
    pub me: UiSide,
    pub peer: UiSide,
    pub diff_at_same_note: i64,
    pub winner: Option<&'static str>,
    /// Extra: reason of a failed `start_chart` (`"not_in_select"` ...), `null` otherwise.
    pub start_error: Option<String>,
    /// Held start (section 14): which side is ready; `null` when not used.
    pub start_ready: Option<UiPair<bool>>,
    /// Own latest tick time minus the peer's just-received one (positive: self ahead).
    pub start_offset_ms: Option<i64>,
    /// Delay of the peer's judgements: median and maximum of "own chart time when the judgement
    /// arrived minus the judgement's chart time" (section 21.4); `null` before the first one.
    pub judge_lag_ms: Option<UiJudgeLag>,
    /// The own player cannot start a chart (`start_chart` missing): the play is started by hand
    /// (section 16.3).
    pub manual_start: bool,
    /// Differences in the rules of the two plays (`"total_notes"`, `"rule_mode"`); empty until
    /// both `play_start` have arrived (section 16.3).
    pub rule_notes: Vec<&'static str>,
    /// `rule_mode` of both `play_start` (for the `rule_mode` note); `null` before they arrive.
    pub rule_modes: UiPair<Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiHistory {
    pub number: u32,
    pub chart: ChartInfo,
    pub me_ex: u32,
    pub peer_ex: u32,
    pub max_ex: u32,
    pub winner: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiRoom {
    pub code: String,
    /// Invite code `<relay URL>#<room code>` (same string for host and guest).
    pub invite: String,
    /// `"relay"` / `"tunnel"` / `"public"` / `"lan"`.
    pub invite_scope: &'static str,
    pub role: &'static str,
    pub me: UiPlayer,
    pub peer: Option<UiPlayer>,
    pub settings: RoomSettings,
    /// The two players' engines differ: the layout is fixed to "each own" (section 16.3).
    pub mixed_engine: bool,
    /// "Ready" cannot be given: the own player's arrangement option (as it says it, lower case)
    /// is not one a battle can use and the room does not fix the layout (docs/battle.md
    /// 20.6.1). `null` otherwise.
    pub ready_blocked: Option<String>,
    /// Every player can fix the arrangement by an LR2 seed (`arm_lr2`) and at least one of them
    /// is an LR2 player: `arm` carries `lr2_seed` (docs/battle.md 20.3).
    pub lr2_seed_room: bool,
    /// An LR2 seed room in which every player also has `arm_lr2_srandom`: the room's S-RANDOM is
    /// the battle S-RANDOM and is aligned (docs/battle.md 23.3, 23.4).
    pub lr2_srandom_room: bool,
    /// The own side is 2P but the own BMZ cannot mirror (no `arm_mirror`; section 17.5).
    pub side_unsupported: bool,
    /// Both players' arrangement options are known and differ, so the layouts will not match
    /// (section 17.7).
    pub arrange_differs: bool,
    pub wins: UiWins,
    pub picker: &'static str,
    pub candidate: Option<ChartInfo>,
    /// Extra: winner of the finished match (`"me"` / `"peer"` / `"draw"`), `null` otherwise.
    pub match_winner: Option<&'static str>,
    pub round: UiRound,
    pub history: Vec<UiHistory>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RoomSettings {
    pub arrange: Option<String>,
    /// `"alternate"` / `"host"`.
    pub pick: String,
    /// 0 = unlimited.
    pub rounds: u32,
}

impl Default for RoomSettings {
    fn default() -> Self {
        Self { arrange: None, pick: "alternate".to_string(), rounds: 3 }
    }
}

// ---------------------------------------------------------------------------------------------
// Sanitizing of untrusted data
// ---------------------------------------------------------------------------------------------

fn clean_name(name: &str) -> String {
    truncate_chars(name.trim(), config::NAME_MAX_CHARS)
}

fn clean_chart(mut chart: ChartInfo) -> ChartInfo {
    chart.sha256 = truncate_chars(&chart.sha256, 64);
    chart.md5 = truncate_chars(&chart.md5, 32);
    chart.title = truncate_chars(&chart.title, 256);
    chart.subtitle = truncate_chars(&chart.subtitle, 256);
    chart.artist = truncate_chars(&chart.artist, 256);
    chart.key_mode = truncate_chars(&chart.key_mode, 16);
    chart
}

fn clean_play_start(mut start: PlayStart) -> PlayStart {
    start.chart = clean_chart(start.chart);
    start.notes.truncate(MAX_NOTES);
    start.scratch_lanes.truncate(64);
    start.arrange = truncate_chars(&start.arrange, 32);
    start.arrange_2p = truncate_chars(&start.arrange_2p, 32);
    start.double_option = truncate_chars(&start.double_option, 32);
    start.ln_policy = truncate_chars(&start.ln_policy, 32);
    start.rule_mode = truncate_chars(&start.rule_mode, 32);
    start.gauge = truncate_chars(&start.gauge, 32);
    start.layout_hash = truncate_chars(&start.layout_hash, 64);
    start.lane_hash = start.lane_hash.map(|hash| truncate_chars(&hash, 64));
    start
}

fn clean_f32(value: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() { value.clamp(min, max) } else { 0.0 }
}

fn clean_tick(mut tick: Tick) -> Tick {
    tick.gauge = clean_f32(tick.gauge, 0.0, 100.0);
    tick.gauge_type = tick.gauge_type.map(|t| truncate_chars(&t, 32));
    tick
}

/// docs/battle.md 14.3: the host releases a held start this long after its own `start_chart`.
const START_RELEASE_TIMEOUT: Duration = Duration::from_secs(20);
/// `lead_ms` of a released start (chart time zero this long after the release).
const START_LEAD_MS: u32 = 2000;
const PING_COUNT: u32 = 3;
const PING_INTERVAL: Duration = Duration::from_secs(1);

/// Minimum spacing of repeated (unchanged) `opponent_gauge` samples: at most 10 per second.
const GAUGE_REPEAT_INTERVAL: Duration = Duration::from_millis(100);

/// The last `opponent_gauge` forwarded to the local BMZ.
struct ForwardedGauge {
    at: Instant,
    gauge_type: Option<String>,
}

/// The newest peer gauge sample held back by the 100 ms spacing.
struct PendingGauge {
    time_us: i64,
    gauge: f32,
    gauge_type: Option<String>,
}

/// What the own player can do that the peer's tool has to know about (`caps` of the `hello` to
/// the peer; docs/battle.md 14.3, 20.3, 23.2 and 23.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct OwnAbilities {
    start_hold: bool,
    arm_lr2: bool,
    arm_mirror: bool,
    arm_lr2_srandom: bool,
}

/// `caps` of the `hello` to the peer.
fn peer_caps(own: OwnAbilities) -> Vec<String> {
    let mut caps = Vec::new();
    if own.start_hold {
        caps.push("sync_start".to_string());
    }
    if own.arm_lr2 {
        caps.push(cap::ARM_LR2.to_string());
    }
    if own.arm_mirror {
        caps.push(cap::ARM_MIRROR.to_string());
    }
    if own.arm_lr2_srandom {
        caps.push(cap::ARM_LR2_SRANDOM.to_string());
    }
    caps
}

/// The arrangement options a battle can use (docs/battle.md 20.6.1). Anything else is not
/// used in a battle.
const BATTLE_ARRANGES: [&str; 4] = ["off", "mirror", "random", "s-random"];

/// `arrange` as a battle can use it (lower case); `None` when it is not set or not one of
/// [`BATTLE_ARRANGES`] ("each player's own").
fn battle_arrange(arrange: Option<&str>) -> Option<String> {
    let arrange = arrange?.trim().to_ascii_lowercase();
    BATTLE_ARRANGES.contains(&arrange.as_str()).then_some(arrange)
}

/// The arrangement option of a player that a battle cannot use (`None` when it can, or when the
/// player did not say).
fn unusable_arrange(own: Option<&str>) -> Option<String> {
    let own = own?;
    battle_arrange(Some(own)).is_none().then(|| own.to_string())
}

/// Engine of the LR2 family (`hello.engine`).
const ENGINE_LR2: &str = "lr2";

/// Engine of a player whose `hello` has no `engine` (link protocol 3.2).
const DEFAULT_ENGINE: &str = "bmz";
const MAX_ENGINE_CHARS: usize = 16;
/// Longest `app` kept (own and peer's; display only).
const MAX_APP_CHARS: usize = 24;
const MAX_CAPS: usize = 32;

/// The player connected to `/link`, as described by its `hello`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OwnPlayer {
    app: String,
    version: String,
    engine: String,
    /// Declared capabilities, plus those an older BMZ implies (link protocol 3.3).
    caps: Vec<String>,
}

impl OwnPlayer {
    fn from_hello(app: &str, version: &str, engine: Option<&str>, declared: &[String]) -> Self {
        let engine = engine
            .map(|engine| truncate_chars(engine.trim(), MAX_ENGINE_CHARS))
            .filter(|engine| !engine.is_empty());
        let app = truncate_chars(app.trim(), MAX_APP_CHARS);
        let mut caps: Vec<String> =
            declared.iter().take(MAX_CAPS).map(|c| truncate_chars(c, 32)).collect();
        // An older BMZ (no `engine`) supports these whatever `caps` says; `start_hold` only when
        // declared.
        if app == "bmz-player" && engine.is_none() {
            for implied in [cap::QUERY_CHART, cap::START_CHART, cap::ARM_SEED, cap::OPPONENT] {
                if !caps.iter().any(|c| c == implied) {
                    caps.push(implied.to_string());
                }
            }
        }
        Self {
            app,
            version: truncate_chars(version.trim(), 32),
            engine: engine.unwrap_or_else(|| DEFAULT_ENGINE.to_string()),
            caps,
        }
    }
}

/// Judge-rule systems that count as the same (link protocol 5.4).
fn same_rule_mode(a: &str, b: &str) -> bool {
    a == b || matches!((a, b), ("Lr2", "Lr2Oraja") | ("Lr2Oraja", "Lr2"))
}

/// Peer note id -> own note id: the n-th note of a lane of the peer's `notes` is matched with the
/// n-th note of the same lane of the own `notes`, both in time order (link protocol 5.3).
fn build_note_map(theirs: &[LayoutNote], mine: &[LayoutNote]) -> HashMap<u32, u32> {
    fn by_lane(notes: &[LayoutNote]) -> BTreeMap<u8, Vec<u32>> {
        let mut sorted: Vec<&LayoutNote> = notes.iter().collect();
        sorted.sort_by_key(|note| note.time_us);
        let mut lanes: BTreeMap<u8, Vec<u32>> = BTreeMap::new();
        for note in sorted {
            lanes.entry(note.lane).or_default().push(note.id);
        }
        lanes
    }
    let mine = by_lane(mine);
    let mut map = HashMap::new();
    for (lane, their_ids) in by_lane(theirs) {
        if let Some(my_ids) = mine.get(&lane) {
            map.extend(their_ids.into_iter().zip(my_ids.iter().copied()));
        }
    }
    map
}

fn clean_result(mut result: PlayResult) -> PlayResult {
    result.clear = result.clear.min(10);
    result.gauge = clean_f32(result.gauge, 0.0, 100.0);
    result.score_rate = clean_f32(result.score_rate, 0.0, 100.0);
    result
}

fn same_sha(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Arrangement options whose layout is decided by random numbers: the 2P side mirrors these
/// (docs/battle.md 17.1). `off` and `mirror` stay as chosen.
const RANDOM_ARRANGES: [&str; 10] = [
    "random",
    "r-random",
    "s-random",
    "spiral",
    "h-random",
    "all-scratch",
    "random-ex",
    "s-random-ex",
    "f-random",
    "mf-random",
];

/// An arrangement spelling the player understands (`--arrange` names), in lower case.
fn known_arrange(arrange: &str) -> Option<String> {
    let arrange = arrange.trim().to_ascii_lowercase();
    (arrange == "off" || arrange == "mirror" || RANDOM_ARRANGES.contains(&arrange.as_str()))
        .then_some(arrange)
}

/// Lower-cased, trimmed and truncated arrangement name from a player or peer; `None` when empty.
fn clean_arrange(arrange: &str) -> Option<String> {
    let arrange = truncate_chars(arrange.trim(), MAX_ARRANGE_CHARS).to_ascii_lowercase();
    (!arrange.is_empty()).then_some(arrange)
}

/// Whether the 2P side mirrors this arrangement option (docs/battle.md 17.1).
fn mirrors_on_2p(arrange: &str) -> bool {
    RANDOM_ARRANGES.contains(&arrange)
}

/// Number of key lanes of a single-play `ChartInfo.key_mode` that a side mirror reflects.
fn mirrored_key_count(key_mode: &str) -> Option<u8> {
    match key_mode.trim().to_ascii_lowercase().as_str() {
        "7k" => Some(7),
        "5k" => Some(5),
        _ => None,
    }
}

/// `notes` with the key lanes (1..=`keys`) reflected left to right; the scratch lane stays.
fn mirror_key_lanes(notes: &[LayoutNote], keys: u8) -> Vec<LayoutNote> {
    notes
        .iter()
        .map(|note| {
            if (1..=keys).contains(&note.lane) {
                LayoutNote { lane: keys + 1 - note.lane, ..*note }
            } else {
                *note
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Internal state
// ---------------------------------------------------------------------------------------------

struct Core {
    params: SessionParams,
    rng: SeedFn,
    out: Vec<Output>,
    link_connected: bool,
    /// The connected player (from its `hello`); `None` while no `hello` has arrived.
    own: Option<OwnPlayer>,
    /// The BMZ profile name from its `hello` (cleaned); dropped when BMZ disconnects (section 15.4).
    bmz_player_name: Option<String>,
    /// The chart the own BMZ currently has selected.
    select: Option<ChartInfo>,
    next_request_id: u64,
    /// `"1p"` / `"2p"` from the config (docs/battle.md 17.2).
    side: String,
    /// The arrangement option from the player's `options` (lower case); dropped when BMZ
    /// disconnects (section 17.3).
    own_arrange: Option<String>,
    /// The build has public relays: reports are possible and the trace is kept.
    recording: bool,
    /// The user allows match records to be sent (`reports` is `"on"`).
    reports_on: bool,
    /// The scene of the own player from its last `scene` (`"other"` while unknown).
    scene: String,
    /// `auto_flow` of the config (docs/battle.md 19.4).
    auto_flow: bool,
}

impl Core {
    fn link(&mut self, command: LinkCommand) {
        self.out.push(Output::Link(command));
    }

    /// Sends `command` only when the own player supports `capability` (link protocol 5.5).
    fn link_cap(&mut self, capability: &str, command: LinkCommand) {
        if self.own_has(capability) {
            self.link(command);
        }
    }

    /// Whether the own player supports `capability`. Until the player's `hello` has arrived it has
    /// no capabilities at all (section 16.3).
    fn own_has(&self, capability: &str) -> bool {
        self.own.as_ref().is_some_and(|player| player.caps.iter().any(|c| c == capability))
    }

    /// The own player advertised `"start_hold"` (section 14.2).
    fn own_start_hold(&self) -> bool {
        self.own.as_ref().is_some_and(|player| player.caps.iter().any(|c| c == cap::START_HOLD))
    }

    /// The own player advertised `"arm_lr2"` (section 20.2).
    fn own_arm_lr2(&self) -> bool {
        self.own_has(cap::ARM_LR2)
    }

    /// The own player advertised `"arm_lr2_srandom"` (section 23.3).
    fn own_arm_lr2_srandom(&self) -> bool {
        self.own_has(cap::ARM_LR2_SRANDOM)
    }

    /// What the peer's tool is told about the own player (`caps` of the peer `hello`).
    fn own_abilities(&self) -> OwnAbilities {
        OwnAbilities {
            start_hold: self.own_start_hold(),
            arm_lr2: self.own_arm_lr2(),
            arm_mirror: self.own_has(cap::ARM_MIRROR),
            arm_lr2_srandom: self.own_arm_lr2_srandom(),
        }
    }

    /// Sends `disarm` to a player that was (or may have been) armed: with `arm_seed` or `arm_lr2`.
    fn link_disarm(&mut self) {
        if self.own_has(cap::ARM_SEED) || self.own_has(cap::ARM_LR2) {
            self.link(LinkCommand::Disarm);
        }
    }

    fn own_engine(&self) -> &str {
        self.own.as_ref().map_or(DEFAULT_ENGINE, |player| player.engine.as_str())
    }

    /// The own player is an LR2 player that cannot mirror (no `arm_mirror`): in an LR2 seed room
    /// it counts as 1P side (docs/battle.md 23.2).
    fn own_lr2_without_mirror(&self) -> bool {
        self.own_engine() == ENGINE_LR2 && !self.own_has(cap::ARM_MIRROR)
    }

    /// The `hello` for the peer: the own player's `engine` and `app` are included while a player
    /// is connected (section 16.3).
    fn peer_hello(&self, name: String, session: &str) -> PeerMessage {
        PeerMessage::Hello {
            protocol: PROTOCOL,
            version: self.params.version.clone(),
            name,
            caps: peer_caps(self.own_abilities()),
            engine: self.own.as_ref().map(|player| player.engine.clone()),
            app: self.own.as_ref().map(|player| player.app.clone()),
            build: Some(TOOL_BUILD),
            session: Some(session.to_string()),
        }
    }

    fn request_id(&mut self) -> u64 {
        self.next_request_id += 1;
        self.next_request_id
    }

    fn hello(&mut self) {
        let version = self.params.version.clone();
        self.link(LinkCommand::Hello {
            protocol: PROTOCOL,
            // Wire value: stays "bmz-battle" after the rename (docs/battle-rename.md 4.1).
            app: "bmz-battle".to_string(),
            version,
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    Me,
    Peer,
}

impl Who {
    fn name(self) -> &'static str {
        match self {
            Who::Me => "me",
            Who::Peer => "peer",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Host,
    Guest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    #[default]
    Idle,
    Proposed,
    Confirm,
    Countdown,
    Playing,
    Finished,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Proposed => "proposed",
            Phase::Confirm => "confirm",
            Phase::Countdown => "countdown",
            Phase::Playing => "playing",
            Phase::Finished => "finished",
        }
    }
}

#[derive(Default)]
struct Side {
    play_id: Option<u64>,
    track: PlayTrack,
    layout_hash: Option<String>,
    lane_hash: Option<String>,
    /// `PlayStart.time_offset_us` (0 when absent).
    time_offset_us: i64,
    rule_mode: String,
    gauge: f32,
    result: Option<PlayResult>,
    is_final: bool,
    aborted_at: Option<Instant>,
    /// `PlayStart.mirror`: the key lanes were mirrored for the 2P side (section 17.6).
    mirror: bool,
    /// `PlayStart.arrange` (lower case, `None` when empty): the option the play used (section 20.6).
    arrange: Option<String>,
}

impl Side {
    fn from_start(start: &PlayStart) -> Self {
        Self {
            mirror: start.mirror,
            arrange: clean_arrange(&start.arrange),
            play_id: Some(start.play_id),
            track: PlayTrack::new(start.total_notes),
            layout_hash: Some(start.layout_hash.clone()),
            lane_hash: start.lane_hash.clone(),
            time_offset_us: start.time_offset_us.unwrap_or(0),
            rule_mode: start.rule_mode.clone(),
            ..Self::default()
        }
    }

    fn ex(&self) -> u32 {
        self.result.as_ref().map_or_else(|| self.track.ex_score(), |r| r.ex)
    }

    fn max_ex(&self) -> u32 {
        self.track.max_ex_score()
    }

    fn ui(&self) -> UiSide {
        let total = self.track.total_notes();
        match &self.result {
            Some(r) => UiSide {
                playing: false,
                ex: r.ex,
                max_ex: self.max_ex(),
                past_notes: total,
                total_notes: total,
                combo: self.track.combo(),
                max_combo: r.max_combo,
                bp: r.bp,
                gauge: r.gauge,
                counts: r.counts,
                is_final: true,
                arrange: self.arrange.clone(),
                mirror: self.mirror,
            },
            None => UiSide {
                playing: self.play_id.is_some() && !self.is_final,
                ex: self.track.ex_score(),
                max_ex: self.max_ex(),
                past_notes: self.track.past_notes(),
                total_notes: total,
                combo: self.track.combo(),
                max_combo: self.track.max_combo(),
                bp: self.track.bp(),
                gauge: self.gauge,
                counts: self.track.counts(),
                is_final: self.is_final,
                arrange: self.arrange.clone(),
                mirror: self.mirror,
            },
        }
    }
}

/// A held start (section 14): both BMZ wait before READY until the host releases them.
struct SyncStart {
    request_id: u64,
    sent_at: Instant,
    me_ready: bool,
    /// Host: release sent; the own `release_start` goes out at `own_release_at`.
    released: bool,
    own_release_at: Option<Instant>,
}

/// Host-side round trip measurement during the countdown.
#[derive(Default)]
struct PingState {
    sent: Vec<(u32, Instant)>,
    next_at: Option<Instant>,
    rtt_min: Option<Duration>,
}

struct Go {
    seed: u64,
    bms_random_seed: u64,
    starts_at: Instant,
    started: bool,
}

#[derive(Default)]
struct Round {
    phase: Phase,
    chart: Option<ChartInfo>,
    have_me: Option<bool>,
    have_peer: Option<bool>,
    query_id: Option<u64>,
    ready_me: bool,
    ready_peer: bool,
    /// `propose` carried `ready`: get ready when the round reaches `confirm` (section 19.3).
    ready_on_confirm: bool,
    go: Option<Go>,
    start_request: Option<u64>,
    start_error: Option<String>,
    me: Side,
    peer: Side,
    peer_start: Option<PlayStart>,
    peer_events: Vec<JudgeEvent>,
    peer_tick: Option<Tick>,
    /// Reset together with `opponent_begin`.
    peer_gauge_sent: Option<ForwardedGauge>,
    peer_gauge_pending: Option<PendingGauge>,
    sync: Option<SyncStart>,
    peer_start_ready: bool,
    ping: PingState,
    me_tick_us: Option<i64>,
    /// When the tool received `me_tick_us` (the own chart time is moved on from there).
    me_tick_at: Option<Instant>,
    /// Delays of the peer's judgements (section 21.4).
    peer_lag: JudgeLag,
    start_offset_ms: Option<i64>,
    winner: Option<&'static str>,
    /// The own player cannot start a chart: the play is started by hand (section 16.3).
    manual_start: bool,
    /// `notes` of the own `play_start` (for the note id table of a mixed-engine room).
    me_notes: Vec<LayoutNote>,
    /// Peer `note_id` -> own `note_id` (mixed-engine room, section 16.3); `None` while it cannot
    /// be built (the ids are then sent as `null`).
    note_map: Option<HashMap<u32, u32>>,
    /// Facts kept for the report (docs/battle-public-relay.md 7.3).
    meta: RoundMeta,
}

/// The side mirror and the opponent's arrangement that `arm` carries (section 17.5).
struct LayoutPlan {
    own_mirror: bool,
    opponent: Option<ArmOpponent>,
}

/// Side and arrangement option of the peer's player (peer `player`; section 17.4).
#[derive(Debug, Clone, PartialEq, Eq)]
struct PeerPlayer {
    side: String,
    arrange: Option<String>,
}

struct HistoryEntry {
    number: u32,
    chart: ChartInfo,
    me_ex: u32,
    peer_ex: u32,
    max_ex: u32,
    winner: &'static str,
}

struct Room {
    code: String,
    invite: String,
    invite_scope: InviteScope,
    role: Role,
    me_name: String,
    peer_name: Option<String>,
    /// The peer's hello carried `"sync_start"`.
    peer_sync: bool,
    /// The peer's hello carried `"arm_lr2"` (the peer's player can use an LR2 seed).
    peer_arm_lr2: bool,
    /// The peer's hello carried `"arm_mirror"` (the peer's player can mirror; section 23.2).
    peer_arm_mirror: bool,
    /// The peer's hello carried `"arm_lr2_srandom"` (the peer's player can lay out the battle
    /// S-RANDOM; section 23.3).
    peer_arm_lr2_srandom: bool,
    /// An `arm` with `lr2_seed` has been sent for the current round: `disarm` is owed.
    lr2_armed: bool,
    /// `engine` of the peer's hello (absent means `"bmz"`).
    peer_engine: Option<String>,
    /// `app` of the peer's hello (cleaned, display only).
    peer_app: Option<String>,
    /// The peer's `player` (section 17.4); `None` counts as 1P side with an unknown arrangement.
    peer_player: Option<PeerPlayer>,
    settings: RoomSettings,
    wins: UiWins,
    round_no: u32,
    peer_candidate: Option<ChartInfo>,
    round: Round,
    history: Vec<HistoryEntry>,
    /// Battle number (docs/battle-public-relay.md 6): decided by the host, adopted by the guest.
    session: String,
    /// What the room remembers for a report; `None` until the room is entered.
    rec: Option<RoomRecord>,
}

/// A battle number: 16 lower case hex digits.
fn new_session_id() -> String {
    format!("{:016x}", crate::random_u64())
}

fn valid_session_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Room {
    fn new(code: String, role: Role, me_name: String, peer_name: Option<String>) -> Self {
        Self {
            session: new_session_id(),
            rec: None,
            code,
            invite: String::new(),
            invite_scope: InviteScope::Relay,
            role,
            me_name,
            peer_name,
            peer_sync: false,
            peer_arm_lr2: false,
            peer_arm_mirror: false,
            peer_arm_lr2_srandom: false,
            lr2_armed: false,
            peer_engine: None,
            peer_app: None,
            peer_player: None,
            settings: RoomSettings::default(),
            wins: UiWins { me: 0, peer: 0, draws: 0 },
            round_no: 1,
            peer_candidate: None,
            round: Round::default(),
            history: Vec::new(),
        }
    }

    fn picker_of(&self, round_no: u32) -> Who {
        let host_picks = self.settings.pick == "host" || round_no % 2 == 1;
        match (self.role, host_picks) {
            (Role::Host, true) | (Role::Guest, false) => Who::Me,
            _ => Who::Peer,
        }
    }

    fn picker(&self) -> Who {
        self.picker_of(self.round_no)
    }

    fn match_over(&self) -> bool {
        self.settings.rounds > 0 && self.history.len() as u32 >= self.settings.rounds
    }

    fn next_number(&self) -> u32 {
        if self.match_over() { 1 } else { self.round_no + 1 }
    }

    fn send(&self, core: &mut Core, message: PeerMessage) {
        if self.peer_name.is_none() {
            return;
        }
        match serde_json::to_value(&message) {
            Ok(data) => core.out.push(Output::Relay(RelayRequest::Relay { data, to: None })),
            Err(err) => tracing::warn!("cannot serialize peer message: {err}"),
        }
    }

    fn send_candidate(&self, core: &mut Core) {
        if self.picker() == Who::Me {
            let chart = core.select.clone();
            self.send(core, PeerMessage::Candidate { chart });
        }
    }

    fn reset_match(&mut self) {
        self.wins = UiWins { me: 0, peer: 0, draws: 0 };
        self.history.clear();
        self.round_no = 1;
        self.round = Round::default();
    }

    fn end_battle_link(&mut self, core: &mut Core) {
        if std::mem::take(&mut self.lr2_armed) {
            core.link_disarm();
        } else if !self.mixed_engine(core) {
            core.link_cap(cap::ARM_SEED, LinkCommand::Disarm);
        }
        core.link_cap(cap::OPPONENT, LinkCommand::OpponentEnd);
    }

    /// The two players' engines differ (a peer without `engine` counts as `"bmz"`;
    /// section 16.3).
    fn mixed_engine(&self, core: &Core) -> bool {
        core.own_engine() != self.peer_engine.as_deref().unwrap_or(DEFAULT_ENGINE)
    }

    /// Every player of the room can fix the layout by an LR2 seed and at least one of them is an
    /// LR2 player (docs/battle.md 20.3). Needs the peer's tool to have said `arm_lr2`.
    fn lr2_seed_room(&self, core: &Core) -> bool {
        self.peer_name.is_some()
            && core.own_arm_lr2()
            && self.peer_arm_lr2
            && (core.own_engine() == ENGINE_LR2 || self.peer_engine.as_deref() == Some(ENGINE_LR2))
    }

    /// An LR2 seed room (section 20.3) in which every player also has `arm_lr2_srandom`, so a
    /// room arrangement of S-RANDOM is aligned (docs/battle.md 23.3, 23.4).
    fn lr2_srandom_room(&self, core: &Core) -> bool {
        self.lr2_seed_room(core) && core.own_arm_lr2_srandom() && self.peer_arm_lr2_srandom
    }

    /// The room's arrangement setting as it takes effect: only the four options of a battle can
    /// be fixed (anything else means "each player's own", section 20.6.1).
    fn effective_arrange(&self, _core: &Core) -> Option<String> {
        battle_arrange(self.settings.arrange.as_deref())
    }

    /// An `arm` will reach the own player (docs/battle.md 20.6.1): a player that cannot be told
    /// a layout counts as "each player's own".
    fn arm_applies(&self, core: &Core) -> bool {
        self.lr2_seed_room(core) || (!self.mixed_engine(core) && core.own_has(cap::ARM_SEED))
    }

    /// The own player's arrangement option when it blocks "ready" (docs/battle.md 20.6.1): the
    /// room does not fix the layout for it and the option is not one a battle can use.
    fn ready_blocked(&self, core: &Core) -> Option<String> {
        self.peer_name.as_ref()?;
        if self.effective_arrange(core).is_some() && self.arm_applies(core) {
            return None;
        }
        unusable_arrange(core.own_arrange.as_deref())
    }

    /// The host puts a room arrangement an LR2 seed room cannot fix back to "each player's own"
    /// and tells the guest (section 20.3). Only between rounds.
    fn normalize_settings(&mut self, core: &mut Core) {
        if self.role != Role::Host || !matches!(self.round.phase, Phase::Idle | Phase::Finished) {
            return;
        }
        if self.settings.arrange.is_some()
            && battle_arrange(self.settings.arrange.as_deref()).is_none()
        {
            self.settings.arrange = None;
            self.send_settings(core);
        }
    }

    /// Sends `arm` to the own player: with an LR2 seed in an LR2 seed room, otherwise the seed
    /// `arm`, unless the player cannot use it (no `arm_seed`) or the engines differ (the seeds
    /// mean different things).
    fn arm(&mut self, core: &mut Core, seed: u64, bms_random_seed: u64) {
        if self.lr2_seed_room(core) {
            self.lr2_armed = true;
            let arrange = self.effective_arrange(core);
            let (mirror, opponent) = if core.own_has(cap::ARM_MIRROR) {
                let plan = self.layout_plan(core);
                (plan.own_mirror, plan.opponent)
            } else {
                (false, None)
            };
            core.link(LinkCommand::Arm {
                seed,
                bms_random_seed,
                arrange,
                mirror,
                opponent,
                lr2_seed: Some(lr2_seed_from_go_seed(seed)),
            });
            return;
        }
        if self.mixed_engine(core) || !core.own_has(cap::ARM_SEED) {
            return;
        }
        let arrange = self.effective_arrange(core);
        // A player that cannot mirror gets the plain `arm` of the earlier versions.
        let (mirror, opponent) = if core.own_has(cap::ARM_MIRROR) {
            let plan = self.layout_plan(core);
            (plan.own_mirror, plan.opponent)
        } else {
            (false, None)
        };
        core.link(LinkCommand::Arm {
            seed,
            bms_random_seed,
            arrange,
            mirror,
            opponent,
            lr2_seed: None,
        });
    }

    /// Tells the peer the own side and arrangement option (section 17.4). A peer that never
    /// sends this counts as 1P side with an unknown arrangement.
    fn send_player(&self, core: &mut Core) {
        let message =
            PeerMessage::Player { side: core.side.clone(), arrange: core.own_arrange.clone() };
        self.send(core, message);
    }

    /// The arrangement option each side plays with (section 17.5): the room's setting when it
    /// is set, otherwise the player's own. `None` while unknown.
    fn used_arranges(&self, core: &Core) -> (Option<String>, Option<String>) {
        let room = self.effective_arrange(core).as_deref().and_then(known_arrange);
        let own = room.clone().or_else(|| core.own_arrange.as_deref().and_then(known_arrange));
        let peer = room.or_else(|| {
            self.peer_player
                .as_ref()
                .and_then(|player| player.arrange.as_deref())
                .and_then(known_arrange)
        });
        (own, peer)
    }

    fn peer_side(&self) -> &str {
        self.peer_player.as_ref().map_or(config::SIDE_1P, |player| player.side.as_str())
    }

    /// What `arm` carries beyond the seeds (section 17.5). In an LR2 seed room (section 20.3) an
    /// LR2 player that does not advertise `arm_mirror` counts as 1P side (an OpenLR2-Battle from
    /// before section 23.2 cannot mirror); one that does is told its side like a BMZ. The
    /// opponent's arrangement is given only when the room fixes it.
    fn layout_plan(&self, core: &Core) -> LayoutPlan {
        let lr2_room = self.lr2_seed_room(core);
        let (own, peer) = self.used_arranges(core);
        let own_1p_only = lr2_room && core.own_lr2_without_mirror();
        let peer_1p_only =
            lr2_room && self.peer_engine.as_deref() == Some(ENGINE_LR2) && !self.peer_arm_mirror;
        let own_2p = core.side == config::SIDE_2P && !own_1p_only;
        let peer_2p = self.peer_side() == config::SIDE_2P && !peer_1p_only;
        let peer = if lr2_room { self.effective_arrange(core).and(peer) } else { peer };
        LayoutPlan {
            own_mirror: own_2p && own.as_deref().is_some_and(mirrors_on_2p),
            opponent: peer
                .map(|arrange| ArmOpponent { mirror: peer_2p && mirrors_on_2p(&arrange), arrange }),
        }
    }

    /// Both arrangement options are known and differ (section 17.7).
    fn arrange_differs(&self, core: &Core) -> bool {
        if self.peer_name.is_none() || self.mixed_engine(core) {
            return false;
        }
        matches!(self.used_arranges(core), (Some(own), Some(peer)) if own != peer)
    }

    /// Peer judge times in the own player's time base (link protocol 5.3.1). A room of the same
    /// engine is not corrected.
    fn for_own_time(&self, core: &Core, time_us: i64) -> i64 {
        if !self.mixed_engine(core) {
            return time_us;
        }
        time_us
            .saturating_sub(self.round.peer.time_offset_us)
            .saturating_add(self.round.me.time_offset_us)
    }

    /// Peer judge events for the own player: in a room of two engines the times are corrected and
    /// `note_id` is replaced through the note id table (or `null`).
    fn for_own_player(&self, core: &Core, events: &[JudgeEvent]) -> Vec<JudgeEvent> {
        if !self.mixed_engine(core) {
            return events.to_vec();
        }
        events
            .iter()
            .map(|event| JudgeEvent {
                time_us: self.for_own_time(core, event.time_us),
                note_id: event.note_id.and_then(|id| {
                    self.round.note_map.as_ref().and_then(|map| map.get(&id).copied())
                }),
                ..*event
            })
            .collect()
    }

    /// Builds (or drops) the peer -> own note id table once both `play_start` are known.
    fn rebuild_note_map(&mut self, core: &Core) {
        let map = (|| {
            if !self.mixed_engine(core) {
                return None;
            }
            let round = &self.round;
            let (mine, theirs) = (round.me.lane_hash.as_ref()?, round.peer.lane_hash.as_ref()?);
            round.me.play_id?;
            round.peer.play_id?;
            let peer_start = round.peer_start.as_ref()?;
            if self.layout_mirrored() {
                // Exactly one side mirrored its keys: the peer's lanes are read mirrored, as in
                // `same_layout` (section 20.3).
                let keys = mirrored_key_count(&peer_start.chart.key_mode)?;
                let theirs = mirror_key_lanes(&peer_start.notes, keys);
                if !same_sha(mine, &lane_hash(&theirs)) {
                    return None;
                }
                return Some(build_note_map(&theirs, &round.me_notes));
            }
            if !same_sha(mine, theirs) {
                return None;
            }
            Some(build_note_map(&peer_start.notes, &round.me_notes))
        })();
        self.round.note_map = map;
    }

    /// Differences of the two plays' rules (section 16.3, link protocol 5.4); empty until both
    /// `play_start` have arrived.
    fn rule_notes(&self) -> Vec<&'static str> {
        let (me, peer) = (&self.round.me, &self.round.peer);
        let mut notes = Vec::new();
        if me.play_id.is_none() || peer.play_id.is_none() {
            return notes;
        }
        if me.track.total_notes() != peer.track.total_notes() {
            notes.push("total_notes");
        }
        if !same_rule_mode(&me.rule_mode, &peer.rule_mode) {
            notes.push("rule_mode");
        }
        notes
    }

    /// Back to Idle (the current round is dropped).
    fn enter_idle(&mut self, core: &mut Core) {
        self.round = Round::default();
        self.normalize_settings(core);
        self.send_candidate(core);
    }

    /// Cancels a round that has not started playing.
    fn drop_round(&mut self, core: &mut Core) {
        let started = matches!(self.round.phase, Phase::Countdown);
        if started {
            self.record_round(core);
        }
        self.enter_idle(core);
        if started {
            self.end_battle_link(core);
        }
    }

    fn advance_round(&mut self, core: &mut Core) {
        if self.match_over() {
            self.reset_match();
        } else {
            self.round_no += 1;
        }
        self.enter_idle(core);
    }

    // ----- round flow -------------------------------------------------------------------

    fn begin_have(&mut self, core: &mut Core) {
        let round = &mut self.round;
        round.set_phase(Phase::Proposed);
        round.have_me = None;
        round.have_peer = None;
        round.query_id = None;
        round.ready_me = false;
        round.ready_peer = false;
        self.query_chart(core);
    }

    fn query_chart(&mut self, core: &mut Core) {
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
                // The player cannot answer: assume the chart is there (section 16.3).
                self.set_have_me(core, true);
            }
        } else {
            self.set_have_me(core, false);
        }
    }

    fn set_have_me(&mut self, core: &mut Core, available: bool) {
        self.round.have_me = Some(available);
        self.round.query_id = None;
        let round = self.round_no;
        self.send(core, PeerMessage::Have { round, available });
        self.check_confirm();
    }

    fn check_confirm(&mut self) {
        let round = &mut self.round;
        if round.phase == Phase::Proposed
            && round.have_me == Some(true)
            && round.have_peer == Some(true)
        {
            round.set_phase(Phase::Confirm);
            round.ready_me = false;
            round.ready_peer = false;
        }
    }

    /// Host: both ready -> send `go`.
    fn check_go(&mut self, core: &mut Core, now: Instant) {
        if self.role != Role::Host
            || self.peer_name.is_none()
            || self.round.phase != Phase::Confirm
            || !self.round.ready_me
            || !self.round.ready_peer
        {
            return;
        }
        let seed = (core.rng)() & ((1_u64 << 48) - 1);
        let bms_random_seed = (core.rng)();
        let delay_ms = core.params.go_delay_ms.min(MAX_GO_DELAY_MS);
        let round = self.round_no;
        self.send(core, PeerMessage::Go { round, seed, bms_random_seed, delay_ms, players: None });
        self.enter_countdown(core, now, seed, bms_random_seed, delay_ms);
    }

    fn enter_countdown(
        &mut self,
        core: &mut Core,
        now: Instant,
        seed: u64,
        bms_random_seed: u64,
        delay_ms: u32,
    ) {
        let round = &mut self.round;
        round.set_phase(Phase::Countdown);
        round.ready_me = true;
        round.ready_peer = true;
        round.go = Some(Go {
            seed,
            bms_random_seed,
            starts_at: now + Duration::from_millis(u64::from(delay_ms)),
            started: false,
        });
        round.start_request = None;
        round.start_error = None;
        round.me = Side::default();
        round.peer = Side::default();
        round.peer_start = None;
        round.peer_events.clear();
        round.peer_tick = None;
        round.peer_gauge_sent = None;
        round.peer_gauge_pending = None;
        round.sync = None;
        round.peer_start_ready = false;
        round.ping = PingState {
            next_at: (self.role == Role::Host && core.own_start_hold() && self.peer_sync)
                .then_some(now),
            ..PingState::default()
        };
        round.me_tick_us = None;
        round.me_tick_at = None;
        round.peer_lag = JudgeLag::default();
        round.start_offset_ms = None;
        round.winner = None;
        round.manual_start = false;
        round.me_notes.clear();
        round.note_map = None;
        self.arm(core, seed, bms_random_seed);
    }

    fn check_finish(&mut self, core: &mut Core) {
        let round = &mut self.round;
        if round.phase != Phase::Playing || !round.me.is_final || !round.peer.is_final {
            return;
        }
        let (me_ex, peer_ex) = (round.me.ex(), round.peer.ex());
        let winner = match me_ex.cmp(&peer_ex) {
            std::cmp::Ordering::Greater => {
                self.wins.me += 1;
                "me"
            }
            std::cmp::Ordering::Less => {
                self.wins.peer += 1;
                "peer"
            }
            std::cmp::Ordering::Equal => {
                self.wins.draws += 1;
                "draw"
            }
        };
        round.winner = Some(winner);
        round.start_error = None;
        round.set_phase(Phase::Finished);
        let max_ex = round.me.max_ex().max(round.peer.max_ex());
        self.history.push(HistoryEntry {
            number: self.round_no,
            chart: round.chart.clone().unwrap_or_default(),
            me_ex,
            peer_ex,
            max_ex,
            winner,
        });
        self.end_battle_link(core);
        self.record_round(core);
        if core.recording
            && core.reports_on
            && let Some(data) = self.report_data(core, "session")
        {
            core.out.push(Output::Report(ReportEvent::Snapshot(Box::new(data))));
        }
    }

    fn same_layout(&self, core: &Core) -> Option<bool> {
        let (me, peer) = (&self.round.me, &self.round.peer);
        // Different engines compare the lanes only (the times are rounded differently).
        if self.mixed_engine(core) {
            let (Some(mine), Some(theirs)) = (&me.lane_hash, &peer.lane_hash) else {
                return None;
            };
            if !self.layout_mirrored() {
                return Some(mine == theirs);
            }
            // Only one side mirrored its keys (an LR2 seed room, section 20.3): compare as seen
            // from the turntable, by mirroring the peer's keys. Without its notes this cannot be
            // told.
            let start = self.round.peer_start.as_ref().filter(|start| !start.notes.is_empty())?;
            let keys = mirrored_key_count(&start.chart.key_mode)?;
            return Some(lane_hash(&mirror_key_lanes(&start.notes, keys)) == *mine);
        }
        let (Some(mine), Some(theirs)) = (&me.layout_hash, &peer.layout_hash) else {
            return None;
        };
        if !self.layout_mirrored() {
            return Some(mine == theirs);
        }
        // Only one side mirrored its keys: compare as seen from the turntable, by mirroring
        // the peer's keys (section 17.7). Without its notes this cannot be told.
        let start = self.round.peer_start.as_ref().filter(|start| !start.notes.is_empty())?;
        let keys = mirrored_key_count(&start.chart.key_mode)?;
        Some(layout_hash(&mirror_key_lanes(&start.notes, keys)) == *mine)
    }

    /// Exactly one of the two plays mirrored its key lanes (both `play_start` are known).
    fn layout_mirrored(&self) -> bool {
        let (me, peer) = (&self.round.me, &self.round.peer);
        me.play_id.is_some() && peer.play_id.is_some() && me.mirror != peer.mirror
    }

    // ----- UI commands ----------------------------------------------------------------------

    fn ui_propose(&mut self, core: &mut Core, ready: bool) {
        if self.picker() != Who::Me || self.round.phase != Phase::Idle || self.peer_name.is_none() {
            return;
        }
        let Some(chart) = core.select.clone() else { return };
        self.round =
            Round { chart: Some(chart.clone()), ready_on_confirm: ready, ..Round::default() };
        let round = self.round_no;
        self.send(core, PeerMessage::Propose { round, chart });
        self.begin_have(core);
    }

    fn ui_cancel(&mut self, core: &mut Core) {
        if self.picker() != Who::Me || !matches!(self.round.phase, Phase::Proposed | Phase::Confirm)
        {
            return;
        }
        let round = self.round_no;
        self.send(core, PeerMessage::Cancel { round });
        self.enter_idle(core);
    }

    fn ui_ready(&mut self, core: &mut Core, now: Instant, ready: bool) {
        if self.round.phase != Phase::Confirm || self.peer_name.is_none() {
            return;
        }
        if ready && self.ready_blocked(core).is_some() {
            return;
        }
        self.round.ready_me = ready;
        if !ready {
            self.round.ready_on_confirm = false;
        }
        let round = self.round_no;
        self.send(core, PeerMessage::Ready { round, ready });
        self.check_go(core, now);
    }

    /// Ready and next-round steps that follow from the state (sections 19.3 and 19.5). Called
    /// after every input, so that any change that makes a condition true is noticed.
    fn auto_step(&mut self, core: &mut Core, now: Instant) {
        let blocked = self.ready_blocked(core).is_some();
        if blocked && self.round.phase == Phase::Confirm && self.round.ready_me {
            // The player's option became one a battle cannot use: take "ready" back
            // (section 20.6.1).
            self.round.ready_me = false;
            let round = self.round_no;
            self.send(core, PeerMessage::Ready { round, ready: false });
        }
        let round = &self.round;
        if round.phase == Phase::Confirm && !round.ready_me && self.peer_name.is_some() && !blocked
        {
            // Only the proposer's reservation (19.3); "ready" for a chart the peer proposed is
            // always pressed by hand (19.4).
            if round.ready_on_confirm {
                self.round.ready_on_confirm = false;
                self.ui_ready_auto(core, now);
            }
        } else if round.phase == Phase::Finished
            && core.auto_flow
            && !self.match_over()
            && core.link_connected
            && core.scene == "select"
        {
            self.ui_next_round(core);
        }
    }

    /// `ready` that is not the user's own choice: does not count as taking it off by hand.
    fn ui_ready_auto(&mut self, core: &mut Core, now: Instant) {
        self.round.ready_me = true;
        let round = self.round_no;
        self.send(core, PeerMessage::Ready { round, ready: true });
        self.check_go(core, now);
    }

    fn ui_next_round(&mut self, core: &mut Core) {
        if self.round.phase == Phase::Finished {
            self.advance_round(core);
        }
    }

    fn ui_set_settings(
        &mut self,
        core: &mut Core,
        arrange: Option<String>,
        pick: String,
        rounds: u32,
    ) {
        if self.role != Role::Host || !matches!(self.round.phase, Phase::Idle | Phase::Finished) {
            return;
        }
        if pick != "alternate" && pick != "host" {
            return;
        }
        let arrange =
            arrange.map(|a| truncate_chars(a.trim(), MAX_ARRANGE_CHARS)).filter(|a| !a.is_empty());
        self.settings = RoomSettings { arrange, pick, rounds: rounds.min(MAX_ROUNDS_SETTING) };
        self.settings.arrange = battle_arrange(self.settings.arrange.as_deref());
        self.send_settings(core);
        if self.round.phase == Phase::Idle {
            self.send_candidate(core);
        }
    }

    fn send_settings(&self, core: &mut Core) {
        let settings = &self.settings;
        let message = PeerMessage::Settings {
            arrange: settings.arrange.clone(),
            pick: settings.pick.clone(),
            rounds: settings.rounds,
        };
        self.send(core, message);
    }

    // ----- link events ------------------------------------------------------------------------

    fn on_link_connected(&mut self, core: &mut Core) {
        match self.round.phase {
            Phase::Proposed if self.round.have_me != Some(true) => self.query_chart(core),
            Phase::Countdown => {
                // The BMZ connected after the countdown began: arm it now.
                if let Some(go) = self.round.go.as_ref().filter(|g| !g.started) {
                    self.arm(core, go.seed, go.bms_random_seed);
                }
            }
            _ => {}
        }
    }

    fn on_link_disconnected(&mut self, core: &mut Core, now: Instant) {
        if let Some(rec) = self.rec.as_mut() {
            rec.link_drops += 1;
        }
        if matches!(self.round.phase, Phase::Countdown | Phase::Playing) {
            self.round.meta.link_dropped = true;
        }
        match self.round.phase {
            Phase::Idle => self.send_candidate(core),
            Phase::Proposed => {
                if self.round.have_me != Some(false) {
                    self.set_have_me(core, false);
                }
            }
            Phase::Countdown => {
                let round = self.round_no;
                self.send(core, PeerMessage::Cancel { round });
                self.drop_round(core);
            }
            Phase::Playing => {
                if !self.round.me.is_final && self.round.me.aborted_at.is_none() {
                    self.round.me.aborted_at = Some(now);
                    self.round.meta.aborted = true;
                    if let Some(play_id) = self.round.me.play_id {
                        let round = self.round_no;
                        self.send(
                            core,
                            PeerMessage::PlayEnd { round, play_id, reason: "aborted".to_string() },
                        );
                    }
                }
            }
            Phase::Confirm | Phase::Finished => {}
        }
    }

    fn on_link_event(&mut self, core: &mut Core, now: Instant, event: LinkEvent) {
        match event {
            LinkEvent::Select { chart } => {
                core.select = chart.map(clean_chart);
                if self.round.phase == Phase::Idle {
                    self.send_candidate(core);
                }
            }
            LinkEvent::ChartStatus { request_id, sha256, available } => {
                let matches = self.round.query_id == Some(request_id)
                    && self.round.phase == Phase::Proposed
                    && self.round.chart.as_ref().is_some_and(|c| same_sha(&c.sha256, &sha256));
                if matches {
                    self.set_have_me(core, available);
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
                        self.round.meta.start_error =
                            Some(self.round.start_error.clone().unwrap_or_default());
                        self.release_own(core, "start_failed");
                    }
                }
            }
            LinkEvent::PlayStart(start) => self.on_my_play_start(core, clean_play_start(start)),
            LinkEvent::Judges { play_id, events } => self.on_my_judges(core, play_id, events),
            LinkEvent::Tick(tick) => self.on_my_tick(core, now, clean_tick(tick)),
            LinkEvent::PlayEnd { play_id, reason } => {
                let round_no = self.round_no;
                let me = &mut self.round.me;
                if self.round.phase == Phase::Playing && me.play_id == Some(play_id) && !me.is_final
                {
                    if reason == "aborted" {
                        me.aborted_at = Some(now);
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
                    && sync.request_id == request_id
                    && !sync.me_ready
                {
                    sync.me_ready = true;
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
            || self.round.me.is_final
        {
            return;
        }
        if self.round.phase == Phase::Countdown {
            self.round.set_phase(Phase::Playing);
            if let Some(go) = self.round.go.as_mut() {
                go.started = true;
            }
        }
        self.round.meta.me_start_at = Some(Instant::now());
        self.round.start_error = None;
        self.round.me = Side::from_start(&start);
        self.round.me_notes = start.notes.clone();
        self.rebuild_note_map(core);
        let round = self.round_no;
        let mut forwarded = start;
        let size = serde_json::to_vec(&forwarded).map_or(usize::MAX, |v| v.len());
        if size > MAX_PEER_PLAY_START_BYTES {
            tracing::warn!("play_start is too large for the relay ({size} bytes); notes dropped");
            forwarded.notes.clear();
        }
        self.send(core, PeerMessage::PlayStart { round, start: forwarded });
    }

    fn on_my_judges(&mut self, core: &mut Core, play_id: u64, events: Vec<JudgeEvent>) {
        let me = &mut self.round.me;
        if self.round.phase != Phase::Playing || me.play_id != Some(play_id) || me.is_final {
            return;
        }
        for event in &events {
            me.track.apply(event);
        }
        self.round.meta.me_events += events.len() as u64;
        let round = self.round_no;
        for chunk in events.chunks(JUDGES_PER_MESSAGE) {
            self.send(core, PeerMessage::Judges { round, play_id, events: chunk.to_vec() });
        }
    }

    fn on_my_tick(&mut self, core: &mut Core, now: Instant, tick: Tick) {
        let me = &mut self.round.me;
        if self.round.phase != Phase::Playing || me.play_id != Some(tick.play_id) || me.is_final {
            return;
        }
        me.gauge = tick.gauge;
        self.round.me_tick_us = Some(tick.time_us);
        self.round.me_tick_at = Some(now);
        let round = self.round_no;
        self.send(core, PeerMessage::Tick { round, tick });
    }

    fn on_my_result(&mut self, core: &mut Core, result: PlayResult) {
        let me = &mut self.round.me;
        if self.round.phase != Phase::Playing || me.play_id != Some(result.play_id) || me.is_final {
            return;
        }
        me.gauge = result.gauge;
        me.result = Some(result.clone());
        me.is_final = true;
        me.aborted_at = None;
        let round = self.round_no;
        self.send(core, PeerMessage::Result { round, result });
        self.check_finish(core);
    }

    // ----- peer messages ------------------------------------------------------------------------

    fn on_peer(&mut self, core: &mut Core, now: Instant, message: PeerMessage) {
        let round_no = self.round_no;
        match message {
            PeerMessage::Hello { protocol, version, caps, engine, app, build, session, .. } => {
                tracing::debug!("peer hello: protocol {protocol}, version {version}");
                self.peer_sync = caps.iter().any(|cap| cap == "sync_start");
                self.peer_arm_lr2 = caps.iter().any(|c| c == cap::ARM_LR2);
                self.peer_arm_mirror = caps.iter().any(|c| c == cap::ARM_MIRROR);
                self.peer_arm_lr2_srandom = caps.iter().any(|c| c == cap::ARM_LR2_SRANDOM);
                self.peer_engine = engine
                    .map(|engine| truncate_chars(engine.trim(), MAX_ENGINE_CHARS))
                    .filter(|engine| !engine.is_empty());
                self.peer_app = app
                    .map(|app| truncate_chars(app.trim(), MAX_APP_CHARS))
                    .filter(|app| !app.is_empty());
                if let Some(rec) = self.rec.as_mut() {
                    rec.peer = Some(PeerInfo {
                        build,
                        version: truncate_chars(version.trim(), 32),
                        app: self.peer_app.clone(),
                        engine: self.peer_engine.clone(),
                        caps: caps.iter().take(8).map(|c| truncate_chars(c, 32)).collect(),
                    });
                }
                // The guest uses the host's battle number; a host without one leaves the
                // guest's own.
                if self.role == Role::Guest
                    && let Some(id) = session.filter(|id| valid_session_id(id))
                {
                    self.session = id;
                }
                self.normalize_settings(core);
            }
            PeerMessage::Player { side, arrange } => {
                self.peer_player = Some(PeerPlayer {
                    side: config::clean_side(&side),
                    arrange: arrange.as_deref().and_then(clean_arrange),
                });
            }
            PeerMessage::StartReady { round } => {
                if round == round_no
                    && matches!(self.round.phase, Phase::Countdown | Phase::Playing)
                {
                    self.round.peer_start_ready = true;
                    self.check_release(core, now);
                }
            }
            PeerMessage::Release { round, lead_ms } => {
                if self.role == Role::Guest
                    && round == round_no
                    && self.round.phase == Phase::Playing
                    && self.round.sync.as_ref().is_some_and(|s| !s.released)
                {
                    if let Some(sync) = self.round.sync.as_mut() {
                        sync.released = true;
                    }
                    core.link(LinkCommand::ReleaseStart { lead_ms });
                }
            }
            PeerMessage::Ping { id } => self.send(core, PeerMessage::Pong { id }),
            PeerMessage::Pong { id } => {
                let ping = &mut self.round.ping;
                if let Some(&(_, at)) = ping.sent.iter().find(|(sent_id, _)| *sent_id == id) {
                    let rtt = now.saturating_duration_since(at);
                    ping.rtt_min = Some(ping.rtt_min.map_or(rtt, |min| min.min(rtt)));
                    if let Some(rec) = self.rec.as_mut() {
                        rec.rtts_ms.push(u64::try_from(rtt.as_millis()).unwrap_or(u64::MAX));
                    }
                }
            }
            PeerMessage::Settings { arrange, pick, rounds } => {
                if self.role == Role::Guest && (pick == "alternate" || pick == "host") {
                    self.settings = RoomSettings {
                        arrange: arrange
                            .map(|a| truncate_chars(a.trim(), MAX_ARRANGE_CHARS))
                            .filter(|a| !a.is_empty()),
                        pick,
                        rounds: rounds.min(MAX_ROUNDS_SETTING),
                    };
                }
            }
            PeerMessage::Candidate { chart } => {
                self.peer_candidate = chart.map(clean_chart);
            }
            PeerMessage::Propose { round, chart } => {
                if self.round.phase == Phase::Finished && round == self.next_number() {
                    // The peer (picker) already went on to the next round.
                    if self.picker_of(round) == Who::Peer {
                        self.advance_round(core);
                    }
                }
                if round != self.round_no
                    || self.picker() != Who::Peer
                    || self.round.phase != Phase::Idle
                {
                    tracing::debug!("ignoring propose for round {round}");
                    return;
                }
                self.round = Round { chart: Some(clean_chart(chart)), ..Round::default() };
                self.begin_have(core);
            }
            PeerMessage::Cancel { round } => {
                if round == round_no
                    && matches!(
                        self.round.phase,
                        Phase::Proposed | Phase::Confirm | Phase::Countdown
                    )
                {
                    self.drop_round(core);
                }
            }
            PeerMessage::Have { round, available } => {
                if round == round_no && self.round.phase == Phase::Proposed {
                    self.round.have_peer = Some(available);
                    self.check_confirm();
                }
            }
            PeerMessage::Ready { round, ready } => {
                if round == round_no && self.round.phase == Phase::Confirm {
                    self.round.ready_peer = ready;
                    self.check_go(core, now);
                }
            }
            PeerMessage::Go { round, seed, bms_random_seed, delay_ms, .. } => {
                if self.role == Role::Guest
                    && round == round_no
                    && self.round.phase == Phase::Confirm
                {
                    let delay_ms = delay_ms.min(MAX_GO_DELAY_MS);
                    self.enter_countdown(core, now, seed, bms_random_seed, delay_ms);
                }
            }
            PeerMessage::PlayStart { round, start } => {
                self.on_peer_play_start(core, round, clean_play_start(start));
            }
            PeerMessage::Judges { round, play_id, events } => {
                self.on_peer_judges(core, now, round, play_id, events);
            }
            PeerMessage::Tick { round, tick } => {
                let peer = &mut self.round.peer;
                if round == round_no
                    && matches!(self.round.phase, Phase::Countdown | Phase::Playing)
                    && peer.play_id == Some(tick.play_id)
                    && !peer.is_final
                {
                    let tick = clean_tick(tick);
                    peer.gauge = tick.gauge;
                    self.round.peer_tick = Some(tick.clone());
                    // Different engines: compare the times from the head of the chart.
                    let (mine, theirs) = if self.mixed_engine(core) {
                        (self.round.me.time_offset_us, self.round.peer.time_offset_us)
                    } else {
                        (0, 0)
                    };
                    self.round.start_offset_ms = self
                        .round
                        .me_tick_us
                        .map(|me| ((me - mine) - (tick.time_us - theirs)) / 1000);
                    self.forward_gauge(core, now, &tick);
                    core.out.push(Output::Ui(UiStream::OppTick(tick)));
                }
            }
            PeerMessage::PlayEnd { round, play_id, reason } => {
                let peer = &mut self.round.peer;
                if round == round_no
                    && matches!(self.round.phase, Phase::Countdown | Phase::Playing)
                    && peer.play_id == Some(play_id)
                    && !peer.is_final
                    && reason == "aborted"
                {
                    peer.aborted_at = Some(now);
                    self.round.meta.aborted = true;
                }
            }
            PeerMessage::Result { round, result } => {
                let peer = &mut self.round.peer;
                if round == round_no
                    && matches!(self.round.phase, Phase::Countdown | Phase::Playing)
                    && peer.play_id == Some(result.play_id)
                    && !peer.is_final
                {
                    let result = clean_result(result);
                    peer.gauge = result.gauge;
                    let clear = result.clear;
                    peer.result = Some(result);
                    peer.is_final = true;
                    peer.aborted_at = None;
                    self.round.peer_gauge_pending = None;
                    core.link_cap(cap::OPPONENT, LinkCommand::OpponentResult { clear, seat: None });
                    self.check_finish(core);
                }
            }
            PeerMessage::MatchState { .. } | PeerMessage::Unknown => {}
        }
    }

    /// Forwards a peer tick as `opponent_gauge`: at most every 100 ms, except that a changed
    /// gauge type goes out at once. A held-back sample is sent by `poll` once 100 ms have passed.
    fn forward_gauge(&mut self, core: &mut Core, now: Instant, tick: &Tick) {
        let sent = self.round.peer_gauge_sent.as_ref();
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
            self.round.peer_gauge_pending = Some(sample);
        }
    }

    fn send_gauge(&mut self, core: &mut Core, now: Instant, sample: PendingGauge) {
        self.round.peer_gauge_pending = None;
        self.round.peer_gauge_sent =
            Some(ForwardedGauge { at: now, gauge_type: sample.gauge_type.clone() });
        let time_us = self.for_own_time(core, sample.time_us);
        core.link_cap(
            cap::OPPONENT,
            LinkCommand::OpponentGauge {
                time_us,
                gauge: sample.gauge,
                gauge_type: sample.gauge_type,
            },
        );
    }

    /// Sends the held-back gauge sample once it is due.
    fn flush_gauge(&mut self, core: &mut Core, now: Instant) {
        if !matches!(self.round.phase, Phase::Countdown | Phase::Playing) {
            return;
        }
        let due =
            self.round.peer_gauge_pending.is_some()
                && self.round.peer_gauge_sent.as_ref().is_none_or(|last| {
                    now.saturating_duration_since(last.at) >= GAUGE_REPEAT_INTERVAL
                });
        if due && let Some(sample) = self.round.peer_gauge_pending.take() {
            self.send_gauge(core, now, sample);
        }
    }

    fn on_peer_play_start(&mut self, core: &mut Core, round: u32, start: PlayStart) {
        if round != self.round_no
            || !matches!(self.round.phase, Phase::Countdown | Phase::Playing)
            || self.round.peer.is_final
        {
            return;
        }
        let wanted = self.round.chart.as_ref().map(|c| c.sha256.clone()).unwrap_or_default();
        if !same_sha(&wanted, &start.chart.sha256) {
            tracing::debug!("ignoring peer play_start for another chart");
            return;
        }
        self.round.peer = Side::from_start(&start);
        self.round.meta.peer_start_at = Some(Instant::now());
        self.round.peer_events.clear();
        self.round.peer_tick = None;
        self.round.peer_gauge_sent = None;
        self.round.peer_gauge_pending = None;
        self.round.peer_start = Some(start.clone());
        self.rebuild_note_map(core);
        core.link_cap(
            cap::OPPONENT,
            LinkCommand::OpponentBegin {
                name: self.peer_name.clone().unwrap_or_default(),
                total_notes: start.total_notes,
                self_name: Some(self.me_name.clone()).filter(|name| !name.is_empty()),
            },
        );
        core.out.push(Output::Ui(UiStream::OppPlayStart(start)));
    }

    /// Notes how late the judgements arrived (section 21.4): the own chart time now, taken from the
    /// latest own `tick`, minus the chart time of each judgement.
    fn record_peer_lag(&mut self, core: &Core, now: Instant, events: &[JudgeEvent]) {
        let round = &self.round;
        let (Some(tick_us), Some(tick_at)) = (round.me_tick_us, round.me_tick_at) else { return };
        if round.me.is_final {
            return;
        }
        let (mine, theirs) = if self.mixed_engine(core) {
            (round.me.time_offset_us, round.peer.time_offset_us)
        } else {
            (0, 0)
        };
        let own_us = JudgeLag::own_time_us(tick_us, tick_at, now, mine);
        for event in events {
            self.round.peer_lag.record(own_us, event.time_us - theirs);
        }
    }

    fn on_peer_judges(
        &mut self,
        core: &mut Core,
        now: Instant,
        round: u32,
        play_id: u64,
        events: Vec<JudgeEvent>,
    ) {
        let peer = &mut self.round.peer;
        if round != self.round_no
            || !matches!(self.round.phase, Phase::Countdown | Phase::Playing)
            || peer.play_id != Some(play_id)
            || peer.is_final
        {
            return;
        }
        let before = peer.track.past_notes();
        for event in &events {
            peer.track.apply(event);
        }
        self.round.meta.peer_events += events.len() as u64;
        self.record_peer_lag(core, now, &events);
        if self.mixed_engine(core) {
            let map = self.round.note_map.as_ref();
            let unmapped = events
                .iter()
                .filter(|e| e.note_id.is_some_and(|id| map.is_none_or(|m| !m.contains_key(&id))))
                .count();
            self.round.meta.unmapped_ids += u32::try_from(unmapped).unwrap_or(u32::MAX);
        }
        let peer = &mut self.round.peer;
        let after = peer.track.past_notes();
        if after > before {
            let codes = peer.track.codes()[before as usize..after as usize].to_vec();
            core.link_cap(
                cap::OPPONENT,
                LinkCommand::OpponentJudges { start_index: before, codes, seat: None },
            );
        }
        if !events.is_empty() && core.own_has(cap::OPPONENT) {
            let forwarded = self.for_own_player(core, &events);
            core.link(LinkCommand::OpponentEvents { events: forwarded });
        }
        if self.round.peer_events.len() + events.len() <= MAX_JUDGE_LOG {
            self.round.peer_events.extend_from_slice(&events);
        }
        core.out.push(Output::Ui(UiStream::OppJudges { play_id, events }));
    }

    fn on_peer_left(&mut self, core: &mut Core) {
        if matches!(self.round.phase, Phase::Countdown | Phase::Playing) {
            self.round.meta.relay_dropped = true;
        }
        self.release_own(core, "peer_left");
        self.peer_name = None;
        self.peer_sync = false;
        self.peer_arm_lr2 = false;
        self.peer_arm_mirror = false;
        self.peer_arm_lr2_srandom = false;
        self.peer_engine = None;
        self.peer_app = None;
        self.peer_player = None;
        self.peer_candidate = None;
        // A guest whose host left becomes the host of the (still open) room.
        self.role = Role::Host;
        match self.round.phase {
            Phase::Idle => {}
            Phase::Proposed | Phase::Confirm | Phase::Countdown => self.drop_round(core),
            Phase::Playing => {
                self.round.peer.is_final = true;
                self.round.peer.aborted_at = None;
                self.check_finish(core);
            }
            Phase::Finished => {}
        }
    }

    // ----- timers -------------------------------------------------------------------------------

    fn poll(&mut self, core: &mut Core, now: Instant) {
        self.flush_gauge(core, now);
        self.poll_sync(core, now);
        if self.round.phase == Phase::Countdown {
            let due = self.round.go.as_ref().is_some_and(|g| !g.started && now >= g.starts_at);
            if due {
                self.start_play(core, now);
            }
        }
        if self.round.phase == Phase::Playing {
            let settle = core.params.abort_settle;
            for side in [&mut self.round.me, &mut self.round.peer] {
                if let Some(at) = side.aborted_at
                    && !side.is_final
                    && now.saturating_duration_since(at) >= settle
                {
                    side.is_final = true;
                    side.aborted_at = None;
                }
            }
            self.check_finish(core);
        }
    }

    fn start_play(&mut self, core: &mut Core, now: Instant) {
        if let Some(go) = self.round.go.as_mut() {
            go.started = true;
        }
        self.round.set_phase(Phase::Playing);
        let Some(chart) = self.round.chart.clone() else { return };
        if core.link_connected && core.own.is_none() {
            // No `hello` yet: the player is not ready to start anything.
            self.round.start_error = Some("not_connected".to_string());
            self.round.meta.start_error = Some("not_connected".to_string());
            self.round.meta.aborted = true;
            self.round.me.aborted_at = Some(now);
            return;
        }
        if core.link_connected && !core.own_has(cap::START_CHART) {
            // The player cannot start a chart: the play is started by hand and recognised by its
            // `play_start` (section 16.3).
            self.round.manual_start = true;
        } else if core.link_connected {
            let id = core.request_id();
            self.round.start_request = Some(id);
            // Held start only when both sides can do it (section 14.3).
            let hold = core.own_start_hold() && self.peer_sync && self.peer_name.is_some();
            if hold {
                self.round.meta.sync_used = true;
                self.round.sync = Some(SyncStart {
                    request_id: id,
                    sent_at: now,
                    me_ready: false,
                    released: false,
                    own_release_at: None,
                });
            }
            let md5 = Some(chart.md5.clone()).filter(|md5| !md5.is_empty());
            core.link(LinkCommand::StartChart { request_id: id, sha256: chart.sha256, md5, hold });
        } else {
            self.round.start_error = Some("not_connected".to_string());
            self.round.meta.start_error = Some("not_connected".to_string());
            self.round.meta.aborted = true;
            self.round.me.aborted_at = Some(now);
        }
    }

    fn next_deadline(&self, core: &Core) -> Option<Instant> {
        let mut deadline: Option<Instant> = None;
        let mut consider = |t: Instant| deadline = Some(deadline.map_or(t, |d| d.min(t)));
        if self.round.phase == Phase::Countdown
            && let Some(go) = self.round.go.as_ref().filter(|g| !g.started)
        {
            consider(go.starts_at);
        }
        if matches!(self.round.phase, Phase::Countdown | Phase::Playing)
            && self.round.peer_gauge_pending.is_some()
            && let Some(last) = self.round.peer_gauge_sent.as_ref()
        {
            consider(last.at + GAUGE_REPEAT_INTERVAL);
        }
        if self.round.phase == Phase::Countdown
            && let Some(at) = self.round.ping.next_at
        {
            consider(at);
        }
        if self.round.phase == Phase::Playing
            && let Some(sync) = self.round.sync.as_ref()
        {
            if let Some(at) = sync.own_release_at {
                consider(at);
            }
            if self.role == Role::Host && !sync.released {
                consider(sync.sent_at + START_RELEASE_TIMEOUT);
            }
        }
        if self.round.phase == Phase::Playing {
            for side in [&self.round.me, &self.round.peer] {
                if let Some(at) = side.aborted_at.filter(|_| !side.is_final) {
                    consider(at + core.params.abort_settle);
                }
            }
        }
        deadline
    }

    // ----- held start (docs/battle.md 14) ----------------------------------------------------------

    /// Half of the smallest measured round trip; 0 when nothing was measured.
    fn one_way(&self) -> Duration {
        self.round.ping.rtt_min.map_or(Duration::ZERO, |rtt| rtt / 2)
    }

    /// Host: both ready -> `release` now, the own `release_start` one way later.
    fn check_release(&mut self, core: &mut Core, now: Instant) {
        if self.role == Role::Host
            && self.round.peer_start_ready
            && self.round.sync.as_ref().is_some_and(|s| s.me_ready && !s.released)
        {
            self.host_release(core, now);
        }
    }

    fn host_release(&mut self, core: &mut Core, now: Instant) {
        let one_way = self.one_way();
        let round = self.round_no;
        self.send(core, PeerMessage::Release { round, lead_ms: START_LEAD_MS });
        if let Some(sync) = self.round.sync.as_mut() {
            sync.released = true;
            sync.own_release_at = Some(now + one_way);
        }
        if one_way.is_zero() {
            self.fire_own_release(core, now);
        }
    }

    fn fire_own_release(&mut self, core: &mut Core, now: Instant) {
        if let Some(sync) = self.round.sync.as_mut()
            && sync.own_release_at.is_some_and(|at| now >= at)
        {
            sync.own_release_at = None;
            core.link(LinkCommand::ReleaseStart { lead_ms: START_LEAD_MS });
        }
    }

    /// Releases the own BMZ at once (peer left, failed start).
    fn release_own(&mut self, core: &mut Core, reason: &str) {
        if let Some(sync) = self.round.sync.as_mut()
            && !sync.released
        {
            sync.released = true;
            sync.own_release_at = None;
            tracing::info!("battle: releasing the held start ({reason})");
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
            self.send(core, PeerMessage::Ping { id });
        }
        if self.round.phase == Phase::Playing && self.round.sync.is_some() {
            self.fire_own_release(core, now);
            let timed_out = self.role == Role::Host
                && self.round.sync.as_ref().is_some_and(|s| {
                    !s.released && now.saturating_duration_since(s.sent_at) >= START_RELEASE_TIMEOUT
                });
            if timed_out {
                self.host_release(core, now);
            }
        }
    }

    // ----- UI -------------------------------------------------------------------------------------

    fn ui(&self, core: &Core, now: Instant) -> UiRoom {
        let round = &self.round;
        let diff = if round.me.is_final && round.peer.is_final {
            i64::from(round.me.ex()) - i64::from(round.peer.ex())
        } else {
            let n = round.me.track.past_notes().min(round.peer.track.past_notes());
            i64::from(round.me.track.ex_score_at(n)) - i64::from(round.peer.track.ex_score_at(n))
        };
        let countdown_ms = match (&round.go, round.phase) {
            (Some(go), Phase::Countdown) => {
                u64::try_from(go.starts_at.saturating_duration_since(now).as_millis())
                    .unwrap_or(u64::MAX)
            }
            _ => 0,
        };
        let picker = self.picker();
        let candidate = match picker {
            Who::Me => core.select.clone(),
            Who::Peer => self.peer_candidate.clone(),
        };
        let match_winner =
            (self.match_over() && round.phase == Phase::Finished).then(|| {
                match self.wins.me.cmp(&self.wins.peer) {
                    std::cmp::Ordering::Greater => "me",
                    std::cmp::Ordering::Less => "peer",
                    std::cmp::Ordering::Equal => "draw",
                }
            });
        UiRoom {
            code: self.code.clone(),
            invite: self.invite.clone(),
            invite_scope: self.invite_scope.as_str(),
            role: if self.role == Role::Host { "host" } else { "guest" },
            me: UiPlayer {
                name: self.me_name.clone(),
                app: None,
                side: core.side.clone(),
                arrange: core.own_arrange.clone(),
            },
            peer: self.peer_name.clone().map(|name| UiPlayer {
                name,
                app: self.peer_app.clone(),
                side: self.peer_side().to_string(),
                arrange: self.peer_player.as_ref().and_then(|player| player.arrange.clone()),
            }),
            settings: self.settings.clone(),
            mixed_engine: self.peer_name.is_some() && self.mixed_engine(core),
            lr2_seed_room: self.lr2_seed_room(core),
            lr2_srandom_room: self.lr2_srandom_room(core),
            ready_blocked: self.ready_blocked(core),
            // An LR2 player without `arm_mirror` in an LR2 seed room is treated as 1P side, so
            // there is nothing to warn about (section 23.2).
            side_unsupported: !(self.peer_name.is_some() && self.mixed_engine(core))
                && !(self.lr2_seed_room(core) && core.own_lr2_without_mirror())
                && core.side == config::SIDE_2P
                && core.own.is_some()
                && !core.own_has(cap::ARM_MIRROR),
            arrange_differs: self.arrange_differs(core),
            wins: self.wins.clone(),
            picker: picker.name(),
            candidate,
            match_winner,
            round: UiRound {
                number: self.round_no,
                phase: round.phase.name(),
                chart: round.chart.clone(),
                have: UiPair { me: round.have_me, peer: round.have_peer },
                ready: UiPair { me: round.ready_me, peer: round.ready_peer },
                countdown_ms,
                same_layout: self.same_layout(core),
                same_layout_mirrored: self.layout_mirrored(),
                me: round.me.ui(),
                peer: round.peer.ui(),
                diff_at_same_note: diff,
                winner: round.winner,
                start_error: round.start_error.clone(),
                // From the start signal (countdown) on, while the held start is in use.
                start_ready: match &round.sync {
                    Some(s) => Some(UiPair { me: s.me_ready, peer: round.peer_start_ready }),
                    None if round.phase == Phase::Countdown
                        && core.own_start_hold()
                        && self.peer_sync =>
                    {
                        Some(UiPair { me: false, peer: round.peer_start_ready })
                    }
                    None => None,
                },
                start_offset_ms: round.start_offset_ms,
                judge_lag_ms: round.peer_lag.ui(),
                manual_start: round.manual_start,
                rule_notes: self.rule_notes(),
                rule_modes: UiPair {
                    me: round.me.play_id.map(|_| round.me.rule_mode.clone()),
                    peer: round.peer.play_id.map(|_| round.peer.rule_mode.clone()),
                },
            },
            history: self
                .history
                .iter()
                .map(|h| UiHistory {
                    number: h.number,
                    chart: h.chart.clone(),
                    me_ex: h.me_ex,
                    peer_ex: h.peer_ex,
                    max_ex: h.max_ex,
                    winner: h.winner,
                })
                .collect(),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Create,
    Join(String),
}

/// `relay_error` / `prewarm.reason` when the tunnel service refused with HTTP 429.
pub const TUNNEL_RATE_LIMITED: &str = "tunnel_rate_limited";
/// Suggested wait after a rate-limited failure.
const TUNNEL_RETRY_AFTER: Duration = Duration::from_secs(600);
const TUNNEL_STEPS: [&str; 4] = ["relay", "tunnel", "settle", "probe"];
/// Estimated time for cloudflared to print its address / for one probe (docs/battle.md 12.7).
const TUNNEL_ESTIMATE_MS: u64 = 4000;
const PROBE_ESTIMATE_MS: u64 = 2000;

/// Which stage a preparation is in, for [`UiProgress`].
#[derive(Debug, Clone)]
struct Progress {
    steps: Vec<&'static str>,
    current: &'static str,
    started: Instant,
    stage_at: Instant,
    settle: Duration,
    attempt: Option<(u32, u32)>,
}

impl Progress {
    fn new(steps: &[&'static str], now: Instant) -> Self {
        Self {
            steps: steps.to_vec(),
            current: steps[0],
            started: now,
            stage_at: now,
            settle: Duration::from_secs(6),
            attempt: None,
        }
    }

    fn enter(&mut self, stage: &'static str, now: Instant) {
        if self.current != stage {
            self.current = stage;
            self.stage_at = now;
        }
    }

    fn on_stage(&mut self, stage: EmbeddedStage, now: Instant) {
        match stage {
            EmbeddedStage::Relay => self.enter("relay", now),
            EmbeddedStage::Tunnel => {
                self.steps = TUNNEL_STEPS.to_vec();
                self.enter("tunnel", now);
            }
            EmbeddedStage::Settle(wait) => {
                self.steps = TUNNEL_STEPS.to_vec();
                self.settle = wait;
                self.enter("settle", now);
            }
            EmbeddedStage::Probe => {
                self.steps = TUNNEL_STEPS.to_vec();
                self.enter("probe", now);
            }
        }
    }

    fn ui(&self, now: Instant) -> UiProgress {
        let ms = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        let elapsed = ms(now.saturating_duration_since(self.started));
        let in_stage = ms(now.saturating_duration_since(self.stage_at));
        let settle = ms(self.settle);
        let remaining = match self.current {
            "tunnel" => (in_stage < TUNNEL_ESTIMATE_MS)
                .then(|| TUNNEL_ESTIMATE_MS - in_stage + settle + PROBE_ESTIMATE_MS),
            "settle" => Some(settle.saturating_sub(in_stage) + PROBE_ESTIMATE_MS),
            "probe" => (in_stage < PROBE_ESTIMATE_MS).then(|| PROBE_ESTIMATE_MS - in_stage),
            _ => None,
        };
        UiProgress {
            steps: self.steps.clone(),
            current: self.current,
            elapsed_ms: elapsed,
            remaining_ms: remaining,
            attempt: self.attempt.map(|(n, max)| UiAttempt { n, max }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum EndpointPhase {
    Preparing,
    /// A kept endpoint is being probed once before use.
    Rechecking,
    Ready,
    Failed,
}

/// The embedded relay (+ tunnel), prepared at startup or on demand.
struct Endpoint {
    phase: EndpointPhase,
    connect_url: String,
    invite_url: String,
    scope: InviteScope,
    ready_at: Option<Instant>,
    progress: Progress,
    /// Failure code while `phase` is `Failed`.
    reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RelayStatus {
    Idle,
    /// The embedded relay (and tunnel) is being set up.
    Preparing,
    Connecting,
    Connected,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PState {
    Off,
    Checking,
    Ok,
    Unreachable,
    TooOld,
}

impl PState {
    fn name(self) -> &'static str {
        match self {
            PState::Off => "off",
            PState::Checking => "checking",
            PState::Ok => "ok",
            PState::Unreachable => "unreachable",
            PState::TooOld => "too_old",
        }
    }
}

/// What is known about the public relays (docs/battle-public-relay.md 5.4).
struct PublicStatus {
    state: PState,
    notice: String,
    update: Option<UiUpdate>,
    probe_id: u64,
    /// The first public relay that answered `info` does / does not have the `arena` feature;
    /// `None` while that is not known (docs/battle-arena.md 11.1).
    arena: Option<bool>,
}

/// A connection attempt that walks the public list (docs/battle-public-relay.md 5.2, 5.3).
struct PublicTry {
    index: usize,
    join: bool,
    /// Some relay of the list answered.
    reached: bool,
}

fn link_event_name(event: &LinkEvent) -> &'static str {
    match event {
        LinkEvent::Hello { .. } => "hello",
        LinkEvent::Scene { .. } => "scene",
        LinkEvent::Select { .. } => "select",
        LinkEvent::ChartStatus { .. } => "chart_status",
        LinkEvent::StartResult { .. } => "start_result",
        LinkEvent::PlayStart(_) => "play_start",
        LinkEvent::Options { .. } => "options",
        LinkEvent::Judges { .. } => "judges",
        LinkEvent::Tick(_) => "tick",
        LinkEvent::PlayEnd { .. } => "play_end",
        LinkEvent::Result(_) => "result",
        LinkEvent::StartReady { .. } => "start_ready",
        LinkEvent::Unknown => "unknown",
    }
}

fn link_command_name(command: &LinkCommand) -> &'static str {
    match command {
        LinkCommand::Hello { .. } => "hello",
        LinkCommand::Arm { .. } => "arm",
        LinkCommand::Disarm => "disarm",
        LinkCommand::QueryChart { .. } => "query_chart",
        LinkCommand::StartChart { .. } => "start_chart",
        LinkCommand::ReleaseStart { .. } => "release_start",
        LinkCommand::OpponentBegin { .. } => "opponent_begin",
        LinkCommand::OpponentJudges { .. } => "opponent_judges",
        LinkCommand::OpponentEvents { .. } => "opponent_events",
        LinkCommand::OpponentGauge { .. } => "opponent_gauge",
        LinkCommand::OpponentResult { .. } => "opponent_result",
        LinkCommand::OpponentEnd => "opponent_end",
        LinkCommand::ArenaBegin { .. } => "arena_begin",
        LinkCommand::ArenaPlayerLeft { .. } => "arena_player_left",
        LinkCommand::ArenaPlayerRestart { .. } => "arena_player_restart",
        LinkCommand::ArenaEnd => "arena_end",
        LinkCommand::Unknown => "unknown",
    }
}

/// The host part of a `ws(s)://` address.
fn host_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    rest.split(['/', '?', '#']).next().filter(|host| host.len() >= 4)
}

/// The whole state machine of one bms-battle instance.
pub struct Session {
    core: Core,
    config: Config,
    config_save_error: bool,
    relay: RelayStatus,
    relay_error: Option<String>,
    pending: Option<Pending>,
    /// Invite URL part and scope of the room being created / joined (session-only; the saved
    /// `relay_url` is never rewritten).
    pending_invite: Option<(String, InviteScope)>,
    tunnel_available: bool,
    options: SessionOptions,
    /// The embedded relay (+ tunnel), if one is being prepared, ready or failed.
    endpoint: Option<Endpoint>,
    /// A room (or a room being created) uses the endpoint.
    using_endpoint: bool,
    /// The public relays of this build (docs/battle-public-relay.md 5.1).
    public_list: Vec<String>,
    public: PublicStatus,
    public_try: Option<PublicTry>,
    /// Facts about the connection attempt in progress (for the report).
    attempt: Option<Attempt>,
    /// The report the user sent last.
    manual: Option<UiManual>,
    /// The report body of the room that ended last (for a report sent from outside a room).
    last_room: Option<ReportData>,
    owner_id: u64,
    /// Names, invite codes and addresses seen so far. They stay hidden after the room is gone
    /// (the last record of a room is finished after the room was dropped).
    sticky_secrets: Vec<Secret>,
    /// Progress of a connection to a relay (configured, from an invite, or the endpoint).
    connect_progress: Option<Progress>,
    /// When the tunnel service last refused for rate limiting.
    rate_limited_at: Option<Instant>,
    room: Option<Room>,
    /// The arena room (3 or more members); at most one of `room` and `arena` is set.
    arena: Option<ArenaRoom>,
    /// Members of the room being created (2: a plain room).
    pending_capacity: u8,
    /// Room traffic that arrived before the answer to `create` / `join`, kept for the arena room
    /// that answer makes (docs/battle-arena.md 11.3).
    early_relay: Vec<RelayResponse>,
}

impl Session {
    /// `rng` supplies every random `u64` (seeds); inject a fixed sequence in tests.
    pub fn new(mut config: Config, params: SessionParams, rng: SeedFn) -> Self {
        config.sanitize();
        Self {
            core: Core {
                params,
                rng,
                out: Vec::new(),
                link_connected: false,
                own: None,
                bmz_player_name: None,
                select: None,
                next_request_id: 0,
                side: config.side.clone(),
                own_arrange: None,
                recording: false,
                reports_on: config.reports == config::REPORTS_ON,
                scene: "other".to_string(),
                auto_flow: config.auto_flow,
            },
            config,
            config_save_error: false,
            relay: RelayStatus::Idle,
            relay_error: None,
            pending: None,
            pending_invite: None,
            tunnel_available: false,
            options: SessionOptions::default(),
            endpoint: None,
            using_endpoint: false,
            public_list: Vec::new(),
            public: PublicStatus {
                state: PState::Off,
                notice: String::new(),
                update: None,
                probe_id: 0,
                arena: None,
            },
            public_try: None,
            attempt: None,
            manual: None,
            last_room: None,
            owner_id: crate::random_u64(),
            sticky_secrets: Vec::new(),
            connect_progress: None,
            rate_limited_at: None,
            room: None,
            arena: None,
            pending_capacity: bms_battle_proto::MIN_CAPACITY,
            early_relay: Vec::new(),
        }
    }

    /// Processes one input at time `now`.
    pub fn handle(&mut self, now: Instant, input: Input) -> Vec<Output> {
        match input {
            Input::LinkConnected => {
                self.core.link_connected = true;
                self.core.select = None;
                self.core.scene = "other".to_string();
                self.core.hello();
                // The commands that need the player's capabilities wait for its `hello`.
            }
            Input::LinkDisconnected => {
                self.core.link_connected = false;
                self.core.bmz_player_name = None;
                let had_caps = self.core.own.take().is_some();
                let had_arrange = self.core.own_arrange.take().is_some();
                self.core.select = None;
                self.core.scene = "other".to_string();
                let Self { core, room, arena, .. } = self;
                if let Some(room) = room {
                    room.on_link_disconnected(core, now);
                }
                if let Some(arena) = arena {
                    arena.on_link_disconnected(core, now);
                }
                if had_caps {
                    // The hello is followed by the (now unknown) arrangement.
                    self.resend_hello();
                } else if had_arrange && let Some(room) = self.room.take() {
                    room.send_player(&mut self.core);
                    self.room = Some(room);
                }
            }
            Input::Link(event) => {
                if self.core.recording
                    && let Some(rec) = self.rec_mut()
                {
                    let size = serde_json::to_string(&event).map_or(0, |text| text.len());
                    rec.trace_link(true, link_event_name(&event), size);
                }
                if let LinkEvent::Hello { app, version, caps, player_name, engine, .. } = &event {
                    self.core.bmz_player_name =
                        player_name.as_deref().map(clean_name).filter(|name| !name.is_empty());
                    let player = OwnPlayer::from_hello(app, version, engine.as_deref(), caps);
                    let changed = self.core.own.as_ref() != Some(&player);
                    let first = self.core.own.is_none();
                    self.core.own = Some(player);
                    if changed {
                        self.resend_hello();
                        let Self { core, room, .. } = self;
                        if let Some(room) = room {
                            room.normalize_settings(core);
                        }
                    }
                    if first {
                        // Now the capabilities are known: send what the current round needs.
                        let Self { core, room, arena, .. } = self;
                        if let Some(room) = room {
                            room.on_link_connected(core);
                        }
                        if let Some(arena) = arena {
                            arena.on_link_connected(core, now);
                        }
                    }
                }
                if let LinkEvent::Options { arrange } = &event {
                    let arrange = clean_arrange(arrange);
                    if self.core.own_arrange != arrange {
                        self.core.own_arrange = arrange;
                        if let Some(room) = self.room.take() {
                            room.send_player(&mut self.core);
                            self.room = Some(room);
                        }
                    }
                }
                if let LinkEvent::Scene { scene } = &event {
                    self.core.scene = match scene.as_str() {
                        s @ ("select" | "decide" | "play" | "result") => s.to_string(),
                        _ => "other".to_string(),
                    };
                }
                let Self { core, room, arena, .. } = self;
                if let Some(room) = room {
                    room.on_link_event(core, now, event);
                } else if let Some(arena) = arena {
                    arena.on_link_event(core, now, event);
                } else if let LinkEvent::Select { chart } = event {
                    core.select = chart.map(clean_chart);
                }
            }
            Input::RelayOpened => self.on_relay_opened(),
            Input::RelayFailed(code) => {
                if self.public_try.is_some() && self.pending.is_some() {
                    self.public_next(now, &code);
                } else {
                    if let Some(attempt) = self.attempt.as_mut() {
                        attempt.relay_errors.push(truncate_chars(&code, 32));
                    }
                    self.pending = None;
                    self.relay = RelayStatus::Error;
                    self.relay_error = Some(truncate_chars(&code, 32));
                    self.lose_endpoint();
                    self.drop_room();
                }
            }
            Input::RelayClosed => {
                if self.public_try.is_some()
                    && self.pending.is_some()
                    && self.room.is_none()
                    && self.arena.is_none()
                {
                    self.public_next(now, "connection_lost");
                } else if self.room.is_some() || self.arena.is_some() || self.pending.is_some() {
                    match (self.room.as_mut(), self.arena.as_mut()) {
                        (Some(room), _) => {
                            if let Some(rec) = room.rec.as_mut() {
                                rec.relay_errors.push("connection_lost".to_string());
                            }
                            if matches!(room.round.phase, Phase::Countdown | Phase::Playing) {
                                room.round.meta.relay_dropped = true;
                            }
                        }
                        (None, Some(arena)) => {
                            if let Some(rec) = arena.rec.as_mut() {
                                rec.relay_errors.push("connection_lost".to_string());
                            }
                            arena.note_relay_dropped();
                        }
                        (None, None) => {
                            if let Some(attempt) = self.attempt.as_mut() {
                                attempt.relay_errors.push("connection_lost".to_string());
                            }
                        }
                    }
                    self.pending = None;
                    self.lose_endpoint();
                    self.relay = RelayStatus::Error;
                    self.relay_error = Some("connection_lost".to_string());
                    self.drop_room();
                } else if self.relay != RelayStatus::Error {
                    self.relay = RelayStatus::Idle;
                }
            }
            Input::Relay(response) => self.on_relay(now, response),
            Input::Ui(command) => self.on_ui(now, command),
            Input::ConfigSaved(error) => {
                if let Some(e) = &error {
                    tracing::debug!("config save failed: {e}");
                }
                self.config_save_error = error.is_some();
            }
            Input::TunnelAvailable(available) => self.tunnel_available = available,
            Input::Setup(options) => {
                self.core.recording = !options.public_relays.is_empty();
                self.public_list = options.public_relays.clone();
                self.options = options;
                self.maybe_probe();
            }
            Input::PublicProbed { id, result } => self.on_probed(now, id, result),
            Input::LinkBadMessage => {
                if let Some(room) = self.room.as_mut()
                    && room.round.phase != Phase::Idle
                {
                    room.round.meta.bad_link = true;
                }
                if let Some(arena) = self.arena.as_mut() {
                    arena.note_bad_link();
                }
            }
            Input::ManualReport(result) => {
                self.manual = Some(match result {
                    Ok(id) => {
                        UiManual { state: "sent", id: Some(id), file: None, file_error: false }
                    }
                    Err(()) => {
                        UiManual { state: "failed", id: None, file: None, file_error: false }
                    }
                });
            }
            Input::ReportFileSaved(result) => {
                let manual = self.manual.get_or_insert(UiManual {
                    state: "failed",
                    id: None,
                    file: None,
                    file_error: false,
                });
                match result {
                    Ok(path) => {
                        manual.file = Some(path);
                        manual.file_error = false;
                    }
                    Err(()) => manual.file_error = true,
                }
            }
            Input::EmbeddedStage(stage) => {
                if let Some(endpoint) = self.endpoint.as_mut()
                    && matches!(
                        endpoint.phase,
                        EndpointPhase::Preparing | EndpointPhase::Rechecking
                    )
                {
                    endpoint.progress.on_stage(stage, now);
                }
            }
            Input::EmbeddedReady { connect_url, invite_url, scope } => {
                if let Some(endpoint) = self.endpoint.as_mut()
                    && endpoint.phase == EndpointPhase::Preparing
                {
                    endpoint.phase = EndpointPhase::Ready;
                    endpoint.connect_url = connect_url;
                    endpoint.invite_url = invite_url;
                    endpoint.scope = scope;
                    endpoint.ready_at = Some(now);
                    self.connect_when_waiting(now);
                }
            }
            Input::EmbeddedFailed(code) => {
                if let Some(endpoint) = self.endpoint.as_mut()
                    && endpoint.phase == EndpointPhase::Preparing
                {
                    endpoint.phase = EndpointPhase::Failed;
                    endpoint.reason = Some(truncate_chars(&code, 32));
                    if code == TUNNEL_RATE_LIMITED {
                        self.rate_limited_at = Some(now);
                    }
                    if self.waiting_for_endpoint() {
                        self.pending = None;
                        self.relay = RelayStatus::Error;
                        self.relay_error = Some(truncate_chars(&code, 32));
                    }
                    self.using_endpoint = false;
                }
            }
            Input::EmbeddedClosed => {
                if let Some(endpoint) = self.endpoint.as_mut()
                    && matches!(endpoint.phase, EndpointPhase::Ready | EndpointPhase::Rechecking)
                {
                    endpoint.phase = EndpointPhase::Failed;
                    endpoint.reason = Some("tunnel_failed".to_string());
                    if self.waiting_for_endpoint() {
                        self.pending = None;
                        self.relay = RelayStatus::Error;
                        self.relay_error = Some("tunnel_failed".to_string());
                        self.using_endpoint = false;
                    }
                    // A hosted room notices through its relay connection closing.
                }
            }
            Input::EmbeddedRechecked(ok) => {
                if self.endpoint.as_ref().is_some_and(|e| e.phase == EndpointPhase::Rechecking) {
                    if ok {
                        if let Some(endpoint) = self.endpoint.as_mut() {
                            endpoint.phase = EndpointPhase::Ready;
                            endpoint.ready_at = Some(now);
                        }
                        self.connect_when_waiting(now);
                    } else {
                        // The old address is dead: build a new endpoint (progress is shown).
                        let plan = self.embedded_plan();
                        self.begin_endpoint(now, plan);
                    }
                }
            }
            Input::RelayAttempt { n, max } => {
                if let Some(progress) = self.connect_progress.as_mut() {
                    progress.attempt = Some((n, max));
                }
            }
        }
        self.reconcile_endpoint(now);
        self.auto_step(now);
        self.finish_outputs();
        std::mem::take(&mut self.core.out)
    }

    fn auto_step(&mut self, now: Instant) {
        let Self { core, room, arena, .. } = self;
        if let Some(room) = room {
            room.auto_step(core, now);
        }
        if let Some(arena) = arena {
            arena.auto_step(core, now);
        }
    }

    /// Notes what was sent in the room's trace, and tells the reports what to hide.
    fn finish_outputs(&mut self) {
        if self.room.is_some()
            || self.arena.is_some()
            || self.pending_invite.is_some()
            || self.endpoint.is_some()
        {
            self.remember_secrets();
        }
        if self.core.recording
            && let Some(rec) = match (self.room.as_mut(), self.arena.as_mut()) {
                (Some(room), _) => room.rec.as_mut(),
                (None, Some(arena)) => arena.rec.as_mut(),
                (None, None) => None,
            }
        {
            for output in &self.core.out {
                match output {
                    Output::Link(command) => {
                        let size = serde_json::to_string(command).map_or(0, |text| text.len());
                        rec.trace_link(false, link_command_name(command), size);
                    }
                    Output::Relay(RelayRequest::Relay { data, .. }) => {
                        let ty = data.get("type").and_then(|t| t.as_str()).unwrap_or("?");
                        rec.trace_peer(false, ty, data.to_string().len());
                    }
                    _ => {}
                }
            }
        }
        let has_report = self.core.out.iter().any(|o| {
            matches!(
                o,
                Output::Report(
                    ReportEvent::Snapshot(_) | ReportEvent::Final(_) | ReportEvent::Manual { .. }
                )
            )
        });
        if has_report {
            let secrets = self.secrets();
            for output in &mut self.core.out {
                if let Output::Report(event) = output {
                    match event {
                        ReportEvent::Snapshot(data) | ReportEvent::Final(data) => {
                            data.secrets = secrets.clone();
                        }
                        ReportEvent::Manual { data, .. } => data.secrets = secrets.clone(),
                        ReportEvent::Consent(_) => {}
                    }
                }
            }
        }
    }

    /// What must not appear in a log line: names, invite codes, relay addresses and hosts. Includes
    /// what a room that has ended held.
    pub fn secrets(&self) -> Vec<Secret> {
        let mut out = self.live_secrets();
        for secret in &self.sticky_secrets {
            if !out.contains(secret) {
                out.push(secret.clone());
            }
        }
        out
    }

    /// Remembers the current secrets so they stay hidden after the room is dropped.
    fn remember_secrets(&mut self) {
        const MAX_STICKY: usize = 64;
        for secret in self.live_secrets() {
            if !self.sticky_secrets.contains(&secret) {
                self.sticky_secrets.push(secret);
            }
        }
        let extra = self.sticky_secrets.len().saturating_sub(MAX_STICKY);
        self.sticky_secrets.drain(..extra);
    }

    fn live_secrets(&self) -> Vec<Secret> {
        let mut out = Vec::new();
        let mut add = |text: &str, replacement: &'static str| {
            if text.chars().count() >= 2 && !out.iter().any(|s: &Secret| s.text == text) {
                out.push(Secret { text: text.to_string(), replacement });
            }
        };
        add(&self.config.name, "<name>");
        if let Some(name) = &self.core.bmz_player_name {
            add(name, "<name>");
        }
        if let Some(room) = &self.room {
            add(&room.me_name, "<name>");
            if let Some(peer) = &room.peer_name {
                add(peer, "<name>");
            }
            if room.invite_scope != InviteScope::PublicRelay {
                add(&room.invite, "<invite>");
            }
        }
        if let Some(arena) = &self.arena {
            for name in arena.names() {
                add(name, "<name>");
            }
            if arena.invite_scope != InviteScope::PublicRelay {
                add(&arena.invite, "<invite>");
            }
        }
        if let Some((url, scope)) = &self.pending_invite
            && *scope != InviteScope::PublicRelay
        {
            add(url, "<relay>");
            if let Some(host) = host_of(url) {
                add(host, "<host>");
            }
        }
        if let Some(endpoint) = &self.endpoint {
            for url in [&endpoint.invite_url, &endpoint.connect_url] {
                add(url, "<relay>");
                if let Some(host) = host_of(url) {
                    add(host, "<host>");
                }
            }
        }
        for url in std::iter::once(&self.config.relay_url)
            .chain(std::iter::once(&self.config.public_url))
            .chain(self.public_list.iter())
        {
            add(url, "<relay>");
            if let Some(host) = host_of(url) {
                add(host, "<host>");
            }
        }
        out
    }

    /// Identifies this session in the log's list of secrets.
    pub fn owner_id(&self) -> u64 {
        self.owner_id
    }

    /// Advances timers (countdown start, abort settle). Call at least at [`Self::next_deadline`].
    pub fn poll(&mut self, now: Instant) -> Vec<Output> {
        let auto_ready = self.options.auto_ready;
        let Self { core, room, arena, .. } = self;
        if let Some(room) = room {
            room.poll(core, now);
            if auto_ready {
                match room.round.phase {
                    Phase::Confirm if !room.round.ready_me => room.ui_ready(core, now, true),
                    Phase::Finished => room.ui_next_round(core),
                    _ => {}
                }
            }
        }
        if let Some(arena) = arena {
            arena.poll(core, now);
            if auto_ready {
                arena.auto_ready(core, now);
            }
        }
        self.auto_step(now);
        self.finish_outputs();
        std::mem::take(&mut self.core.out)
    }

    /// The next instant at which [`Self::poll`] has something to do.
    pub fn next_deadline(&self) -> Option<Instant> {
        let one = self.room.as_ref().and_then(|room| room.next_deadline(&self.core));
        let arena = self.arena.as_ref().and_then(|arena| arena.next_deadline(&self.core));
        match (one, arena) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// The saved relay URL (empty when none is configured).
    pub fn relay_url(&self) -> &str {
        &self.config.relay_url
    }

    /// The state shown to the UIs (`countdown_ms` is computed from `now`).
    pub fn ui_state(&self, now: Instant) -> UiState {
        UiState {
            version: self.core.params.version.clone(),
            link: if self.core.link_connected { "connected" } else { "disconnected" },
            bmz_scene: self.core.scene.clone(),
            relay: match self.relay {
                RelayStatus::Idle => "idle",
                RelayStatus::Preparing => "preparing",
                RelayStatus::Connecting => "connecting",
                RelayStatus::Connected => "connected",
                RelayStatus::Error => "error",
            },
            relay_error: self.relay_error.clone(),
            config: UiConfig {
                name: self.config.name.clone(),
                relay_url: self.config.relay_url.clone(),
                note_speed: self.config.note_speed,
                tunnel: self.config.tunnel.clone(),
                public_url: self.config.public_url.clone(),
                prewarm: self.config.prewarm,
                side: self.config.side.clone(),
                public_relay: self.config.public_relay,
                auto_flow: self.config.auto_flow,
                capacity: self.config.capacity,
            },
            config_save_error: self.config_save_error,
            tunnel_available: self.tunnel_available,
            relay_progress: self.relay_progress(now),
            prewarm: self.ui_prewarm(now),
            tunnel_retry_after_ms: self.tunnel_retry_after(now),
            bmz_player_name: self.core.bmz_player_name.clone(),
            player_app: self.core.own.as_ref().map(|player| player.app.clone()),
            public_relay: UiPublicRelay {
                state: self.public.state.name(),
                notice: self.public.notice.clone(),
                update: self.public.update.clone(),
            },
            reports: UiReports {
                available: self.reports_available(),
                consent: self.config.reports.clone(),
                manual: self.manual.clone(),
            },
            arena_relay: match self.arena_relay() {
                Some(true) => "yes",
                Some(false) => "no",
                None => "unknown",
            },
            room: self.room.as_ref().map(|room| room.ui(&self.core, now)),
            arena: self.arena.as_ref().map(|arena| arena.ui(&self.core, now)),
        }
    }

    /// Whether the relay a new room would be made on has arena rooms (docs/battle-arena.md 11.1):
    /// `Some(true)` for the embedded relay (the same executable), `Some(true/false)` from the
    /// `features` of the public relay that answered `info`, `None` when it cannot be told (an
    /// address the user typed, or no answer yet).
    fn arena_relay(&self) -> Option<bool> {
        if !self.config.relay_url.is_empty() {
            return None;
        }
        if !self.public_enabled() {
            return Some(true);
        }
        match self.public.state {
            // Rooms fall back to the embedded relay when the public ones cannot be used.
            PState::Unreachable | PState::TooOld => Some(true),
            PState::Ok => self.public.arena,
            PState::Off | PState::Checking => None,
        }
    }

    /// Milliseconds left of the suggested wait after a rate-limited tunnel failure.
    fn tunnel_retry_after(&self, now: Instant) -> Option<u64> {
        let at = self.rate_limited_at?;
        let left = TUNNEL_RETRY_AFTER.checked_sub(now.saturating_duration_since(at))?;
        let ms = u64::try_from(left.as_millis()).unwrap_or(u64::MAX);
        (ms > 0).then_some(ms)
    }

    /// True while a progress display is running (its time fields change continuously).
    pub fn progress_active(&self) -> bool {
        matches!(self.relay, RelayStatus::Preparing | RelayStatus::Connecting)
            || self.tunnel_retry_after(Instant::now()).is_some()
            || (self.prewarm_eligible()
                && self.endpoint.as_ref().is_some_and(|e| {
                    matches!(e.phase, EndpointPhase::Preparing | EndpointPhase::Rechecking)
                }))
    }

    fn relay_progress(&self, now: Instant) -> Option<UiProgress> {
        match self.relay {
            RelayStatus::Preparing => self.endpoint.as_ref().map(|e| e.progress.ui(now)),
            RelayStatus::Connecting => self.connect_progress.as_ref().map(|p| p.ui(now)),
            _ => None,
        }
    }

    fn ui_prewarm(&self, now: Instant) -> UiPrewarm {
        let off = UiPrewarm { state: "off", progress: None, reason: None };
        if !self.prewarm_eligible() {
            return off;
        }
        match &self.endpoint {
            None => off,
            Some(endpoint) => match endpoint.phase {
                EndpointPhase::Preparing | EndpointPhase::Rechecking => UiPrewarm {
                    state: "preparing",
                    progress: Some(endpoint.progress.ui(now)),
                    reason: None,
                },
                EndpointPhase::Ready => UiPrewarm { state: "ready", progress: None, reason: None },
                EndpointPhase::Failed => {
                    UiPrewarm { state: "failed", progress: None, reason: endpoint.reason.clone() }
                }
            },
        }
    }

    /// Stream messages that bring a newly connected UI up to date with the opponent's play.
    pub fn ui_replay(&self) -> Vec<UiStream> {
        let mut out = Vec::new();
        let Some(room) = &self.room else { return out };
        let round = &room.round;
        if !matches!(round.phase, Phase::Countdown | Phase::Playing | Phase::Finished) {
            return out;
        }
        let (Some(start), Some(play_id)) = (&round.peer_start, round.peer.play_id) else {
            return out;
        };
        out.push(UiStream::OppPlayStart(start.clone()));
        if !round.peer_events.is_empty() {
            for chunk in round.peer_events.chunks(JUDGES_PER_MESSAGE) {
                out.push(UiStream::OppJudges { play_id, events: chunk.to_vec() });
            }
        }
        if let Some(tick) = &round.peer_tick {
            out.push(UiStream::OppTick(tick.clone()));
        }
        out
    }

    // ----- relay ----------------------------------------------------------------------------------

    fn on_relay_opened(&mut self) {
        self.relay = RelayStatus::Connected;
        self.early_relay.clear();
        if let Some(attempt) = self.public_try.as_mut() {
            attempt.reached = true;
        }
        let name = self.my_name();
        let client = Some(ClientInfo::this_tool(&self.core.params.version));
        match &self.pending {
            Some(Pending::Create) => {
                self.core.out.push(Output::Relay(RelayRequest::Create {
                    protocol: PROTOCOL,
                    name,
                    // A plain room is asked for exactly as before (no `capacity`).
                    capacity: (self.pending_capacity > bms_battle_proto::MIN_CAPACITY)
                        .then_some(self.pending_capacity),
                    client,
                }));
            }
            Some(Pending::Join(code)) => {
                // The tool does not know which kind of room the code is (docs/battle-arena.md
                // 11.3): the reply tells.
                self.core.out.push(Output::Relay(RelayRequest::Join {
                    protocol: PROTOCOL,
                    room: code.clone(),
                    name,
                    arena: true,
                    client,
                }));
            }
            None => {}
        }
    }

    fn my_name(&self) -> String {
        if !self.config.name.is_empty() {
            self.config.name.clone()
        } else if let Some(name) = &self.core.bmz_player_name {
            name.clone()
        } else {
            "Player".to_string()
        }
    }

    /// A relay message. Room traffic that arrives before the answer to `create` / `join` is kept
    /// and handled right after the room is made (docs/battle-arena.md 11.3): the relay sends
    /// `joined` first, but an older relay or a reordering must not lose a member's `hello`.
    /// A 1v1 room discards what was kept, as before. When more than [`MAX_EARLY_RELAY`] messages
    /// arrive first, the surplus is dropped (a relay that sends that much before answering is
    /// not one to build a room on).
    fn on_relay(&mut self, now: Instant, response: RelayResponse) {
        let early = matches!(
            response,
            RelayResponse::Peer { .. }
                | RelayResponse::MemberJoined { .. }
                | RelayResponse::MemberLeft { .. }
        ) && self.pending.is_some()
            && self.room.is_none()
            && self.arena.is_none();
        if early {
            if self.early_relay.len() < MAX_EARLY_RELAY {
                self.early_relay.push(response);
            } else {
                tracing::debug!("relay: too much traffic before the room; dropped one");
            }
            return;
        }
        self.on_relay_now(now, response);
        if self.arena.is_some() {
            for kept in std::mem::take(&mut self.early_relay) {
                self.on_relay_now(now, kept);
            }
        } else if self.room.is_some() || self.pending.is_none() {
            self.early_relay.clear();
        }
    }

    fn on_relay_now(&mut self, now: Instant, response: RelayResponse) {
        if self.core.recording
            && let RelayResponse::Peer { data, .. } = &response
            && let Some(rec) = self.rec_mut()
        {
            let ty = data.get("type").and_then(|t| t.as_str()).unwrap_or("?");
            rec.trace_peer(true, ty, data.to_string().len());
        }
        match response {
            RelayResponse::Created { room, capacity, you } => {
                if self.pending == Some(Pending::Create)
                    && self.room.is_none()
                    && self.arena.is_none()
                {
                    let arena_capacity = capacity.filter(|c| *c > bms_battle_proto::MIN_CAPACITY);
                    if arena_capacity.is_none()
                        && self.pending_capacity > bms_battle_proto::MIN_CAPACITY
                    {
                        // An older relay ignores `capacity` and made a room for two: leave it
                        // (docs/battle-arena.md 11.1).
                        self.pending = None;
                        self.public_try = None;
                        self.pending_invite = None;
                        self.attempt = None;
                        self.relay = RelayStatus::Error;
                        self.relay_error = Some(ARENA_UNSUPPORTED.to_string());
                        self.core.out.push(Output::Relay(RelayRequest::Leave));
                        self.core.out.push(Output::RelayDisconnect);
                        self.lose_endpoint();
                        return;
                    }
                    self.pending = None;
                    self.relay = RelayStatus::Connected;
                    self.relay_error = None;
                    self.note_public_ok();
                    if let Some(capacity) = arena_capacity {
                        let code = truncate_chars(&room, MAX_ROOM_CODE_CHARS);
                        let seat = you.filter(|seat| (1..=8).contains(seat)).unwrap_or(1);
                        let mut arena = ArenaRoom::created(code, capacity, seat, self.my_name());
                        let (invite, scope) = self.invite_for(&arena.code);
                        arena.invite = invite;
                        arena.invite_scope = scope;
                        arena.rec = Some(RoomRecord::new(self.attempt.take(), true, now));
                        self.arena = Some(arena);
                        return;
                    }
                    let mut room = Room::new(
                        truncate_chars(&room, MAX_ROOM_CODE_CHARS),
                        Role::Host,
                        self.my_name(),
                        None,
                    );
                    self.set_invite(&mut room);
                    room.rec = Some(RoomRecord::new(self.attempt.take(), true, now));
                    room.send_candidate(&mut self.core);
                    self.room = Some(room);
                }
            }
            RelayResponse::Joined { room, peer_name, capacity, you, members } => {
                if matches!(self.pending, Some(Pending::Join(_)))
                    && self.room.is_none()
                    && self.arena.is_none()
                {
                    self.pending = None;
                    self.relay = RelayStatus::Connected;
                    self.relay_error = None;
                    self.note_public_ok();
                    // A reply with `capacity` is an arena room; without it, a room for two
                    // (docs/battle-arena.md 11.3).
                    if let Some(capacity) = capacity.filter(|c| *c > bms_battle_proto::MIN_CAPACITY)
                    {
                        let Some(seat) = you.filter(|seat| (1..=8).contains(seat)) else {
                            self.relay = RelayStatus::Error;
                            self.relay_error = Some("bad_response".to_string());
                            self.core.out.push(Output::Relay(RelayRequest::Leave));
                            self.core.out.push(Output::RelayDisconnect);
                            self.lose_endpoint();
                            return;
                        };
                        let code = truncate_chars(&room, MAX_ROOM_CODE_CHARS);
                        let mut arena =
                            ArenaRoom::joined(code, capacity, seat, self.my_name(), &members);
                        let (invite, scope) = self.invite_for(&arena.code);
                        arena.invite = invite;
                        arena.invite_scope = scope;
                        arena.rec = Some(RoomRecord::new(self.attempt.take(), false, now));
                        arena.send_hello(&mut self.core, None);
                        self.arena = Some(arena);
                        return;
                    }
                    let mut room = Room::new(
                        truncate_chars(&room, MAX_ROOM_CODE_CHARS),
                        Role::Guest,
                        self.my_name(),
                        Some(clean_name(&peer_name)),
                    );
                    self.set_invite(&mut room);
                    room.rec = Some(RoomRecord::new(self.attempt.take(), false, now));
                    self.send_hello(&room);
                    room.send_candidate(&mut self.core);
                    self.room = Some(room);
                }
            }
            RelayResponse::PeerJoined { name } => {
                if self.room.is_some() {
                    let name = clean_name(&name);
                    let Self { core, room, .. } = self;
                    if let Some(room) = room {
                        // A new opponent starts a new match.
                        room.reset_match();
                        room.peer_name = Some(name);
                        room.peer_candidate = None;
                        room.peer_sync = false;
                        room.peer_arm_lr2 = false;
                        room.peer_arm_mirror = false;
                        room.peer_arm_lr2_srandom = false;
                        room.peer_engine = None;
                        room.peer_app = None;
                        room.peer_player = None;
                        if let Some(rec) = room.rec.as_mut() {
                            rec.peer = None;
                        }
                        // The name is fixed when the room is entered (docs/battle.md 15.4).
                        let hello = core.peer_hello(room.me_name.clone(), &room.session);
                        room.send(core, hello);
                        room.send_player(core);
                        if room.role == Role::Host {
                            room.send_settings(core);
                        }
                        room.send_candidate(core);
                    }
                }
            }
            RelayResponse::PeerLeft => {
                let Self { core, room, .. } = self;
                if let Some(room) = room {
                    room.on_peer_left(core);
                }
            }
            RelayResponse::MemberJoined { id, name } => {
                let Self { core, arena, .. } = self;
                if let Some(arena) = arena {
                    arena.on_member_joined(core, id, &name);
                }
            }
            RelayResponse::MemberLeft { id } => {
                let Self { core, arena, .. } = self;
                if let Some(arena) = arena {
                    arena.on_member_left(core, now, id);
                }
            }
            RelayResponse::Peer { data, from } => match serde_json::from_value::<PeerMessage>(data)
            {
                Ok(message) => {
                    let Self { core, room, arena, .. } = self;
                    if let Some(room) = room {
                        room.on_peer(core, now, message);
                    } else if let (Some(arena), Some(from)) = (arena, from) {
                        arena.on_peer(core, now, from, message);
                    }
                }
                Err(err) => tracing::debug!("ignoring malformed peer message: {err}"),
            },
            RelayResponse::Error { code } => {
                if self.pending.is_some() {
                    if let Some(attempt) = self.attempt.as_mut() {
                        attempt.relay_errors.push(truncate_chars(&code, 32));
                    }
                    if self.public_try.is_some() && self.public_error(now, &code) {
                        return;
                    }
                    self.public_try = None;
                    self.pending = None;
                    self.relay = RelayStatus::Error;
                    self.relay_error = Some(truncate_chars(&code, 32));
                    self.core.out.push(Output::RelayDisconnect);
                    self.lose_endpoint();
                } else if code == error_code::ROOM_EXPIRED
                    && (self.room.is_some() || self.arena.is_some())
                {
                    tracing::info!("relay: the room timed out");
                    if let Some(rec) = self.rec_mut() {
                        rec.relay_errors.push(code.clone());
                    }
                    self.relay = RelayStatus::Error;
                    self.relay_error = Some(truncate_chars(&code, 32));
                    self.core.out.push(Output::RelayDisconnect);
                    self.lose_endpoint();
                    self.drop_room();
                } else {
                    if let Some(rec) = self.rec_mut() {
                        rec.relay_errors.push(truncate_chars(&code, 32));
                    }
                    tracing::warn!("relay error: {code}");
                }
            }
            RelayResponse::Info { .. } | RelayResponse::Unknown => {}
        }
    }

    fn send_hello(&mut self, room: &Room) {
        let message = self.core.peer_hello(room.me_name.clone(), &room.session);
        room.send(&mut self.core, message);
        room.send_player(&mut self.core);
    }

    /// The own player's capabilities, engine or name changed: tell the peer again
    /// (sections 14.3 and 16.3).
    fn resend_hello(&mut self) {
        if let Some(room) = self.room.take() {
            self.send_hello(&room);
            self.room = Some(room);
        }
        if let Some(arena) = &self.arena {
            arena.send_hello(&mut self.core, None);
        }
    }

    /// Fills the invite code of a new room from the pending relay choice.
    fn set_invite(&mut self, room: &mut Room) {
        let (invite, scope) = self.invite_for(&room.code);
        room.invite = invite;
        room.invite_scope = scope;
    }

    /// The invite code of the room `code` and who can reach it, from the pending relay choice.
    fn invite_for(&mut self, code: &str) -> (String, InviteScope) {
        let (base, scope) = self
            .pending_invite
            .take()
            .unwrap_or_else(|| (self.config.relay_url.clone(), InviteScope::Relay));
        let invite = if scope == InviteScope::PublicRelay {
            code.to_string()
        } else {
            format!("{base}#{code}")
        };
        (invite, scope)
    }

    // ----- embedded endpoint (docs/battle.md 12.3, 12.9) -----------------------------------------

    /// Prewarm applies: allowed by the server layer, enabled in the config, and a tunnel is
    /// possible (no relay configured, `tunnel` is `"auto"`, cloudflared found).
    fn prewarm_eligible(&self) -> bool {
        self.options.prewarm
            && self.config.prewarm
            && self.config.relay_url.is_empty()
            && self.config.tunnel == config::TUNNEL_AUTO
            && self.tunnel_available
            && (!self.public_enabled()
                || matches!(self.public.state, PState::Unreachable | PState::TooOld))
    }

    fn embedded_plan(&self) -> EmbeddedPlan {
        EmbeddedPlan {
            tunnel: self.config.tunnel == config::TUNNEL_AUTO,
            public_url: Some(self.config.public_url.clone()).filter(|u| !u.is_empty()),
        }
    }

    /// Starts (or restarts) the embedded endpoint.
    fn begin_endpoint(&mut self, now: Instant, plan: EmbeddedPlan) {
        let steps: &[&'static str] =
            if plan.tunnel && self.tunnel_available { &TUNNEL_STEPS } else { &["relay"] };
        self.endpoint = Some(Endpoint {
            phase: EndpointPhase::Preparing,
            connect_url: String::new(),
            invite_url: String::new(),
            scope: InviteScope::Lan,
            ready_at: None,
            progress: Progress::new(steps, now),
            reason: None,
        });
        self.core.out.push(Output::EmbeddedStart(plan));
    }

    /// A create is waiting for the endpoint (preparing or re-checking).
    fn waiting_for_endpoint(&self) -> bool {
        self.pending == Some(Pending::Create)
            && self.using_endpoint
            && self.relay == RelayStatus::Preparing
    }

    /// Connects the waiting create to the (now ready) endpoint.
    fn connect_when_waiting(&mut self, now: Instant) {
        if !self.waiting_for_endpoint() {
            return;
        }
        let Some(endpoint) = self.endpoint.as_ref() else { return };
        self.relay = RelayStatus::Connecting;
        self.pending_invite = Some((endpoint.invite_url.clone(), endpoint.scope));
        self.connect_progress = Some(Progress::new(&["connect"], now));
        self.core.out.push(Output::RelayConnect(endpoint.connect_url.clone()));
    }

    /// Starts the endpoint when prewarm applies and there is none; stops an endpoint that is no
    /// longer wanted and not used by a room. A failed endpoint is left alone (no automatic retry).
    fn reconcile_endpoint(&mut self, now: Instant) {
        let eligible = self.prewarm_eligible();
        let cooling_down = self.tunnel_retry_after(now).is_some();
        if self.endpoint.is_none() && eligible && !cooling_down {
            self.begin_endpoint(now, EmbeddedPlan { tunnel: true, public_url: None });
        } else if self.endpoint.is_some() && !eligible && !self.using_endpoint {
            self.endpoint = None;
            self.core.out.push(Output::EmbeddedStop);
        }
    }

    /// The room that used the endpoint is gone: the endpoint is cleaned for the next room (or
    /// stopped by `reconcile_endpoint` when prewarm does not apply).
    fn release_endpoint(&mut self) {
        if self.using_endpoint {
            self.using_endpoint = false;
            if self.endpoint.as_ref().is_some_and(|e| e.phase == EndpointPhase::Ready) {
                self.core.out.push(Output::EmbeddedReset);
            }
        }
    }

    /// The endpoint broke while in use (its relay connection failed or closed): stop it. A later
    /// create (or prewarm re-evaluation) builds a new one.
    fn lose_endpoint(&mut self) {
        if self.using_endpoint {
            self.using_endpoint = false;
            if let Some(endpoint) = self.endpoint.as_mut() {
                endpoint.phase = EndpointPhase::Failed;
                endpoint.reason = Some("tunnel_failed".to_string());
            }
            self.core.out.push(Output::EmbeddedStop);
        }
    }

    /// The room is gone (left, or the relay connection is lost).
    fn drop_room(&mut self) {
        self.release_endpoint();
        self.remember_secrets();
        if let Some(room) = self.room.take() {
            if self.core.recording {
                self.last_room = room.report_data(&self.core, "manual");
                if self.core.reports_on
                    && let Some(data) = room.report_data(&self.core, "session")
                    && data.worth_sending
                {
                    self.core.out.push(Output::Report(ReportEvent::Final(Box::new(data))));
                }
            }
            if matches!(room.round.phase, Phase::Countdown | Phase::Playing) {
                let mut room = room;
                room.end_battle_link(&mut self.core);
            }
        }
        if let Some(mut arena) = self.arena.take() {
            if self.core.recording {
                self.last_room = arena.report_data(&self.core, "manual");
                if self.core.reports_on
                    && let Some(data) = arena.report_data(&self.core, "arena_session")
                    && data.worth_sending
                {
                    self.core.out.push(Output::Report(ReportEvent::Final(Box::new(data))));
                }
            }
            arena.on_drop(&mut self.core);
        }
    }

    // ----- UI commands ----------------------------------------------------------------------------

    fn on_ui(&mut self, now: Instant, command: UiCommand) {
        match command {
            UiCommand::SetConfig {
                name,
                relay_url,
                note_speed,
                tunnel,
                public_url,
                prewarm,
                side,
                public_relay,
                reports,
                auto_flow,
                capacity,
            } => {
                let mut config = self.config.clone();
                if let Some(capacity) = capacity {
                    config.capacity = capacity;
                }
                if let Some(auto_flow) = auto_flow {
                    config.auto_flow = auto_flow;
                }
                if let Some(public_relay) = public_relay {
                    config.public_relay = public_relay;
                }
                if let Some(reports) = reports {
                    config.reports = reports;
                }
                if let Some(side) = side {
                    config.side = side;
                }
                if let Some(name) = name {
                    config.name = name;
                }
                if let Some(url) = relay_url {
                    config.relay_url = url;
                }
                if let Some(speed) = note_speed {
                    config.note_speed = speed;
                }
                if let Some(tunnel) = tunnel {
                    config.tunnel = tunnel;
                }
                if let Some(url) = public_url {
                    config.public_url = url;
                }
                if let Some(prewarm) = prewarm {
                    config.prewarm = prewarm;
                }
                config.sanitize();
                if config != self.config {
                    let side_changed = config.side != self.config.side;
                    let probe_again = config.public_relay != self.config.public_relay
                        || config.relay_url != self.config.relay_url;
                    let consent_changed = config.reports != self.config.reports;
                    self.config = config.clone();
                    self.core.reports_on = self.config.reports == config::REPORTS_ON;
                    self.core.auto_flow = self.config.auto_flow;
                    self.core.out.push(Output::SaveConfig(config));
                    if probe_again {
                        self.maybe_probe();
                    }
                    if consent_changed {
                        let consent = self.config.reports.clone();
                        self.core.out.push(Output::Report(ReportEvent::Consent(consent)));
                    }
                    if side_changed {
                        // Applies from the next round; the peer learns it now (section 17.2).
                        self.core.side = self.config.side.clone();
                        if let Some(room) = self.room.take() {
                            room.send_player(&mut self.core);
                            self.room = Some(room);
                        }
                    }
                }
            }
            UiCommand::PreviewReport => {
                self.manual_report(ManualAction::Preview, String::new(), String::new());
            }
            UiCommand::SendReport { comment, contact } => {
                self.manual_report(ManualAction::Send, comment, contact);
            }
            UiCommand::SaveReportFile { comment, contact } => {
                self.manual_report(ManualAction::Save, comment, contact);
            }
            UiCommand::CreateRoom { capacity } => self.create_room(now, capacity),
            UiCommand::JoinRoom { code } => self.join_room(now, &code),
            UiCommand::LeaveRoom => {
                if self.room.is_some() || self.arena.is_some() {
                    self.core.out.push(Output::Relay(RelayRequest::Leave));
                    self.core.out.push(Output::RelayDisconnect);
                    self.drop_room();
                    self.relay = RelayStatus::Idle;
                    self.relay_error = None;
                } else if self.pending.is_some() {
                    self.pending = None;
                    self.public_try = None;
                    self.core.out.push(Output::RelayDisconnect);
                    self.release_endpoint();
                    self.relay = RelayStatus::Idle;
                }
            }
            command => {
                let Self { core, room, arena, .. } = self;
                if let Some(room) = room {
                    match command {
                        UiCommand::SetSettings { arrange, pick, rounds } => {
                            room.ui_set_settings(core, arrange, pick, rounds);
                        }
                        UiCommand::Propose { ready } => room.ui_propose(core, ready),
                        UiCommand::Cancel => room.ui_cancel(core),
                        UiCommand::Ready { ready } => room.ui_ready(core, now, ready),
                        UiCommand::NextRound => room.ui_next_round(core),
                        _ => {}
                    }
                } else if let Some(arena) = arena {
                    match command {
                        UiCommand::SetSettings { arrange, pick, rounds } => {
                            arena.ui_set_settings(core, arrange, pick, rounds);
                        }
                        UiCommand::Propose { ready } => arena.ui_propose(core, now, ready),
                        UiCommand::Cancel => arena.ui_cancel(core),
                        UiCommand::Ready { ready } => arena.ui_ready(core, now, ready),
                        UiCommand::StartNow => arena.ui_start_now(core, now),
                        UiCommand::NextRound => arena.ui_next_round(core),
                        _ => {}
                    }
                }
            }
        }
    }

    /// What the room (1v1 or arena) remembers for a record.
    fn rec_mut(&mut self) -> Option<&mut RoomRecord> {
        match (self.room.as_mut(), self.arena.as_mut()) {
            (Some(room), _) => room.rec.as_mut(),
            (None, Some(arena)) => arena.rec.as_mut(),
            (None, None) => None,
        }
    }

    fn busy(&self) -> bool {
        self.room.is_some() || self.arena.is_some() || self.pending.is_some()
    }

    fn create_room(&mut self, now: Instant, capacity: Option<u8>) {
        if self.busy() {
            return;
        }
        let capacity = capacity
            .unwrap_or(self.config.capacity)
            .clamp(bms_battle_proto::MIN_CAPACITY, bms_battle_proto::MAX_CAPACITY);
        if capacity > bms_battle_proto::MIN_CAPACITY && self.arena_relay() == Some(false) {
            // The relay is known not to have arena rooms: do not make a room for two instead
            // (docs/battle-arena.md 11.1, 14.2).
            self.relay = RelayStatus::Error;
            self.relay_error = Some(ARENA_UNSUPPORTED.to_string());
            return;
        }
        self.pending_capacity = capacity;
        self.attempt = Some(Attempt::new(now));
        if !self.config.relay_url.is_empty() {
            let url = self.config.relay_url.clone();
            self.start_relay_entry(now, Pending::Create, url, InviteScope::Relay);
            return;
        }
        if self.public_enabled() {
            self.start_public(now, false, Pending::Create);
            return;
        }
        self.create_embedded(now);
    }

    /// The embedded relay (docs/battle.md 12.3, 12.9).
    fn create_embedded(&mut self, now: Instant) {
        self.pending = Some(Pending::Create);
        self.pending_invite = None;
        self.relay = RelayStatus::Preparing;
        self.relay_error = None;
        self.using_endpoint = true;
        let recheck_after = self.options.prewarm_recheck_after;
        match self.endpoint.as_mut() {
            Some(endpoint) if endpoint.phase == EndpointPhase::Ready => {
                let old = endpoint
                    .ready_at
                    .is_some_and(|at| now.saturating_duration_since(at) >= recheck_after);
                if old && endpoint.scope == InviteScope::Tunnel {
                    endpoint.phase = EndpointPhase::Rechecking;
                    endpoint.progress = Progress::new(&TUNNEL_STEPS, now);
                    endpoint.progress.enter("probe", now);
                    let invite_url = endpoint.invite_url.clone();
                    self.core.out.push(Output::EmbeddedRecheck { invite_url });
                } else {
                    self.connect_when_waiting(now);
                }
            }
            // Preparing / Rechecking: its progress is shown and the room is made when it ends.
            Some(endpoint)
                if matches!(
                    endpoint.phase,
                    EndpointPhase::Preparing | EndpointPhase::Rechecking
                ) => {}
            _ => {
                let plan = self.embedded_plan();
                self.begin_endpoint(now, plan);
            }
        }
    }

    fn join_room(&mut self, now: Instant, input: &str) {
        if input.trim().is_empty() || self.busy() {
            return;
        }
        match parse_join_input(input) {
            Some(JoinTarget::Invite { url, code }) => {
                self.attempt = Some(Attempt::new(now));
                self.start_relay_entry(now, Pending::Join(code), url, InviteScope::Relay);
            }
            Some(JoinTarget::Code(code)) if !self.config.relay_url.is_empty() => {
                self.attempt = Some(Attempt::new(now));
                let url = self.config.relay_url.clone();
                self.start_relay_entry(now, Pending::Join(code), url, InviteScope::Relay);
            }
            // A room code alone: the public relays, in order (docs/battle-public-relay.md 5.3).
            Some(JoinTarget::Code(code)) if self.public_enabled() => {
                self.attempt = Some(Attempt::new(now));
                self.start_public(now, true, Pending::Join(code));
            }
            // A bare code needs a configured relay; without one it is as unusable as a
            // malformed invite code.
            _ => {
                self.relay = RelayStatus::Error;
                self.relay_error = Some("bad_invite".to_string());
            }
        }
    }

    /// Connects to `url` (session-only for invite codes; the saved config is untouched).
    fn start_relay_entry(
        &mut self,
        now: Instant,
        pending: Pending,
        url: String,
        scope: InviteScope,
    ) {
        self.connect_progress = Some(Progress::new(&["connect"], now));
        self.pending = Some(pending);
        self.pending_invite = Some((url.clone(), scope));
        self.relay = RelayStatus::Connecting;
        self.relay_error = None;
        self.core.out.push(Output::RelayConnect(url));
    }

    // ----- public relay (docs/battle-public-relay.md 5) -----------------------------------------

    /// The build has public relays and the user wants them.
    fn public_enabled(&self) -> bool {
        self.config.public_relay && !self.public_list.is_empty()
    }

    fn reports_available(&self) -> bool {
        !self.public_list.is_empty()
    }

    /// Asks the public relays about themselves (startup and after a setting changed).
    fn maybe_probe(&mut self) {
        self.public.update = None;
        self.public.notice.clear();
        self.public.arena = None;
        if self.public_enabled() {
            self.public.state = PState::Checking;
            self.public.probe_id += 1;
            let (id, urls) = (self.public.probe_id, self.public_list.clone());
            self.core.out.push(Output::PublicProbe { id, urls });
        } else {
            self.public.state = PState::Off;
        }
    }

    fn on_probed(&mut self, _now: Instant, id: u64, result: ProbeResult) {
        if id != self.public.probe_id || !self.public_enabled() {
            return;
        }
        self.public.update = None;
        self.public.notice.clear();
        self.public.arena = None;
        match result {
            ProbeResult::Unreachable => self.public.state = PState::Unreachable,
            ProbeResult::NoInfo => self.public.state = PState::Ok,
            ProbeResult::Info(info) => {
                self.public.arena = Some(info.arena);
                self.public.state =
                    if info.min_build > TOOL_BUILD { PState::TooOld } else { PState::Ok };
                self.public.notice = truncate_chars(&info.notice, public_relay::NOTICE_MAX_CHARS);
                self.public.update = (info.latest_build > TOOL_BUILD).then(|| UiUpdate {
                    latest_build: info.latest_build,
                    download_url: public_relay::clean_download_url(&info.download_url),
                });
            }
        }
    }

    /// A public relay worked (a room was created or joined on it).
    fn note_public_ok(&mut self) {
        if self.public_try.take().is_some() {
            self.public.state = PState::Ok;
        }
    }

    /// Starts walking the public list (`join`: with a room code; otherwise creating a room).
    fn start_public(&mut self, now: Instant, join: bool, pending: Pending) {
        self.connect_progress = Some(Progress::new(&["connect"], now));
        self.pending = Some(pending);
        self.pending_invite = Some((String::new(), InviteScope::PublicRelay));
        self.relay = RelayStatus::Connecting;
        self.relay_error = None;
        self.public_try = Some(PublicTry { index: 0, join, reached: false });
        if let Some(url) = self.public_list.first().cloned() {
            self.core.out.push(Output::RelayConnectPublic(url));
        }
    }

    /// The relay at the current position failed (could not connect, or closed): go on to the next
    /// one, or fall back / give up when the list is used up.
    fn public_next(&mut self, now: Instant, code: &str) {
        if let Some(attempt) = self.attempt.as_mut() {
            attempt.relay_errors.push(truncate_chars(code, 32));
        }
        let Some(attempt) = self.public_try.as_mut() else { return };
        attempt.index += 1;
        if let Some(url) = self.public_list.get(attempt.index).cloned() {
            self.core.out.push(Output::RelayConnectPublic(url));
            return;
        }
        let Some(done) = self.public_try.take() else { return };
        self.pending_invite = None;
        if done.join {
            self.pending = None;
            self.relay = RelayStatus::Error;
            if done.reached {
                self.relay_error = Some(error_code::ROOM_NOT_FOUND.to_string());
            } else {
                self.public.state = PState::Unreachable;
                self.relay_error = Some("unreachable".to_string());
            }
        } else {
            self.public.state = PState::Unreachable;
            self.fall_back("unreachable", now);
        }
    }

    /// The public relays cannot be used for this room: use the usual ways (5.2, step 3).
    fn fall_back(&mut self, reason: &'static str, now: Instant) {
        if let Some(attempt) = self.attempt.as_mut() {
            attempt.fallback = Some(reason);
        }
        self.pending = None;
        self.create_embedded(now);
    }

    /// An `error` from a public relay while connecting. True when it was handled here.
    fn public_error(&mut self, now: Instant, code: &str) -> bool {
        let join = self.public_try.as_ref().is_some_and(|t| t.join);
        if code == error_code::CLIENT_TOO_OLD {
            self.public.state = PState::TooOld;
            if join {
                return false;
            }
            self.public_try = None;
            self.pending_invite = None;
            self.core.out.push(Output::RelayDisconnect);
            self.fall_back("too_old", now);
            return true;
        }
        if code == error_code::ROOM_NOT_FOUND && join {
            if let Some(attempt) = self.public_try.as_mut() {
                attempt.reached = true;
            }
            self.core.out.push(Output::RelayDisconnect);
            // `public_next` notes the code again; the entry above already did.
            if let Some(attempt) = self.attempt.as_mut() {
                attempt.relay_errors.pop();
            }
            self.public_next(now, code);
            return true;
        }
        false
    }

    /// Builds the report the user asked for and hands it to the server layer.
    fn manual_report(&mut self, action: ManualAction, comment: String, contact: String) {
        if !self.reports_available() {
            return;
        }
        let data = self
            .room
            .as_ref()
            .and_then(|room| room.report_data(&self.core, "manual"))
            .or_else(|| {
                self.arena.as_ref().and_then(|arena| arena.report_data(&self.core, "manual"))
            })
            .or_else(|| self.last_room.clone())
            .unwrap_or_else(|| ReportData {
                instance: "manual".to_string(),
                body: empty_manual_body(&self.core, &new_session_id()),
                entered_unix_ms: crate::timeutil::now_ms(),
                trace: serde_json::json!({ "link": [], "peer": [] }),
                secrets: Vec::new(),
                worth_sending: true,
            });
        if action == ManualAction::Send {
            self.manual =
                Some(UiManual { state: "sending", id: None, file: None, file_error: false });
        }
        self.core.out.push(Output::Report(ReportEvent::Manual {
            data: Box::new(data),
            action,
            comment: truncate_chars(&comment, 2000),
            contact: truncate_chars(&contact, 200),
        }));
    }
}

#[cfg(test)]
mod lr2_arm_tests {
    use super::*;

    #[test]
    fn peer_hello_caps_carry_what_the_own_player_can_do() {
        assert!(peer_caps(OwnAbilities::default()).is_empty());
        assert_eq!(
            peer_caps(OwnAbilities { start_hold: true, ..OwnAbilities::default() }),
            ["sync_start"]
        );
        assert_eq!(
            peer_caps(OwnAbilities { arm_lr2: true, ..OwnAbilities::default() }),
            ["arm_lr2"]
        );
        assert_eq!(
            peer_caps(OwnAbilities { start_hold: true, arm_lr2: true, ..OwnAbilities::default() }),
            ["sync_start", "arm_lr2"]
        );
        assert_eq!(
            peer_caps(OwnAbilities {
                start_hold: true,
                arm_lr2: true,
                arm_mirror: true,
                arm_lr2_srandom: true,
            }),
            ["sync_start", "arm_lr2", "arm_mirror", "arm_lr2_srandom"]
        );
    }

    #[test]
    fn a_battle_uses_only_off_mirror_random_and_s_random() {
        for kept in ["off", "mirror", "random", "s-random", " S-RANDOM "] {
            assert!(battle_arrange(Some(kept)).is_some(), "{kept}");
        }
        for dropped in ["r-random", "h-random", "spiral", "all-scratch", "", "x"] {
            assert_eq!(battle_arrange(Some(dropped)), None, "{dropped}");
        }
        assert_eq!(battle_arrange(None), None);
        assert_eq!(battle_arrange(Some("Random")).as_deref(), Some("random"));
    }

    #[test]
    fn only_an_unusable_option_of_the_player_blocks_ready() {
        assert_eq!(unusable_arrange(None), None);
        assert_eq!(unusable_arrange(Some("s-random")), None);
        assert_eq!(unusable_arrange(Some("off")), None);
        assert_eq!(unusable_arrange(Some("h-random")).as_deref(), Some("h-random"));
    }
}
