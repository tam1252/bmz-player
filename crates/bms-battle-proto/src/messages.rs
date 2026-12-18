//! Link (section 3.3), relay (section 5) and peer (section 6.3) messages.

use crate::{ChartInfo, JudgeEvent, LayoutNote, Sha256Hex};
use serde::{Deserialize, Serialize};

/// Relay `error.code` values.
pub mod error_code {
    pub const PROTOCOL_MISMATCH: &str = "protocol_mismatch";
    pub const ROOM_NOT_FOUND: &str = "room_not_found";
    pub const ROOM_FULL: &str = "room_full";
    pub const NOT_IN_ROOM: &str = "not_in_room";
    pub const BAD_REQUEST: &str = "bad_request";
    /// A limit of the public relay was exceeded (docs/battle-public-relay.md 4.3).
    pub const RATE_LIMITED: &str = "rate_limited";
    /// A server-wide limit of the public relay was reached.
    pub const SERVER_FULL: &str = "server_full";
    /// The room timed out.
    pub const ROOM_EXPIRED: &str = "room_expired";
    /// `client.build` is older than the relay's `min_build`.
    pub const CLIENT_TOO_OLD: &str = "client_too_old";
}

/// Who is talking to a relay (`create` / `join` `client`, docs/battle-public-relay.md 4.4).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClientInfo {
    #[serde(default)]
    pub app: String,
    #[serde(default)]
    pub build: u32,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub os: String,
}

impl ClientInfo {
    /// The description of this tool.
    pub fn this_tool(version: &str) -> Self {
        Self {
            // Wire value: stays "bmz-battle" after the rename (docs/battle-rename.md 4.1).
            app: "bmz-battle".to_string(),
            build: crate::TOOL_BUILD,
            version: version.to_string(),
            os: std::env::consts::OS.to_string(),
        }
    }
}

/// Start of a play (BMZ -> bms-battle `play_start`, and the body of the peer `play_start`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayStart {
    /// Monotonic within a BMZ process.
    pub play_id: u64,
    pub chart: ChartInfo,
    /// Number of score-target notes (`scored_total_notes`).
    pub total_notes: u32,
    /// `"off"`, `"mirror"`, `"random"` ... same spelling as the CLI `--arrange`.
    pub arrange: String,
    pub arrange_2p: String,
    /// `"off"`, `"flip"`, `"battle"`, `"battle-auto-scratch"`.
    pub double_option: String,
    /// `P1 + P2 * 2^24`.
    pub seed: u64,
    /// Whether the seed of an `arm` was used.
    pub armed: bool,
    pub ln_policy: String,
    pub rule_mode: String,
    pub gauge: String,
    pub end_time_us: i64,
    /// Lane count for display (max lane + 1).
    pub lane_count: u8,
    pub scratch_lanes: Vec<u8>,
    /// See [`crate::layout_hash`].
    pub layout_hash: Sha256Hex,
    /// See [`crate::lane_hash`]. Independent of time; used to compare layouts across engines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane_hash: Option<Sha256Hex>,
    /// How far the times of this play are shifted after the head of the chart (0 when absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_offset_us: Option<i64>,
    /// The key lanes were mirrored left to right for the 2P side (section 17.6). `arrange` keeps
    /// the chosen option's name and `notes` hold the lanes actually played. Absent means false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub mirror: bool,
    /// The LR2 seed (1..=32766) the play decided its `#RANDOM` branches and layout with
    /// (`arm.lr2_seed`, section 20.2). Absent when none was used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lr2_seed: Option<u32>,
    /// Ascending by `time_us`, ties ascending by lane.
    pub notes: Vec<LayoutNote>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// The arrangement the opponent's chart is built with (`arm.opponent`, section 17.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArmOpponent {
    /// Same spelling as `arm.arrange`.
    pub arrange: String,
    /// The opponent's key lanes are mirrored left to right (its 2P side).
    #[serde(default)]
    pub mirror: bool,
}

/// Names of the link capabilities (`hello.caps`, link protocol 3.3).
pub mod cap {
    pub const QUERY_CHART: &str = "query_chart";
    pub const START_CHART: &str = "start_chart";
    pub const START_HOLD: &str = "start_hold";
    pub const ARM_SEED: &str = "arm_seed";
    pub const ARM_LAYOUT: &str = "arm_layout";
    pub const OPPONENT: &str = "opponent";
    /// The player sends `options` (section 17.3).
    pub const OPTIONS: &str = "options";
    /// The player accepts `arm.mirror` and `arm.opponent` (section 17.5).
    pub const ARM_MIRROR: &str = "arm_mirror";
    /// The player accepts `arm.lr2_seed` and decides `#RANDOM` branches and layout the LR2 way
    /// (section 20.2).
    pub const ARM_LR2: &str = "arm_lr2";
    /// With an `arm` that has `lr2_seed` and `arrange` `s-random`, the player fixes the layout
    /// with the battle S-RANDOM (docs/battle.md 23.3). The tools also tell each other this and
    /// `arm_mirror` in the peer `hello`.
    pub const ARM_LR2_SRANDOM: &str = "arm_lr2_srandom";
    /// The player understands the arena messages (`arena_begin`, `seat` on `opponent_judges` and
    /// `opponent_result`, `arena_player_left`, `arena_player_restart`, `arena_end`;
    /// docs/battle-arena.md 6).
    pub const ARENA: &str = "arena";
}

/// One opponent of an arena as told to the player (`arena_begin.players`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArenaPlayer {
    pub seat: u8,
    pub name: String,
}

/// Periodic state (`tick`, at most 30 per second).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tick {
    pub play_id: u64,
    pub time_us: i64,
    pub ex: u32,
    pub combo: u32,
    pub max_combo: u32,
    pub past_notes: u32,
    pub gauge: f32,
    /// Pressed lanes, bit n = lane n.
    pub keys: u32,
    /// Currently selected gauge type, spelled like `PlayStart.gauge`. Changes on gauge auto shift.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gauge_type: Option<String>,
}

/// Final values of a play (`result`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayResult {
    pub play_id: u64,
    pub ex: u32,
    pub max_combo: u32,
    pub bp: u32,
    pub counts: [u32; 6],
    /// Clear lamp 0..=10.
    pub clear: u8,
    pub gauge: f32,
    /// 0..=100.
    pub score_rate: f32,
}

/// BMZ -> bms-battle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum LinkEvent {
    Hello {
        protocol: u32,
        /// `"bmz-player"`.
        app: String,
        version: String,
        /// Capabilities of this build; `"start_hold"` supports section 14 (held start).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        caps: Vec<String>,
        /// Display name of the current BMZ profile (section 15.2).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        player_name: Option<String>,
        /// `"bmz"` / `"lr2"` (absent means `"bmz"`; section 16.1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        engine: Option<String>,
    },
    Scene {
        /// `"select"` / `"decide"` / `"play"` / `"result"` / `"other"`.
        scene: String,
    },
    Select {
        chart: Option<ChartInfo>,
    },
    ChartStatus {
        request_id: u64,
        sha256: Sha256Hex,
        available: bool,
    },
    StartResult {
        request_id: u64,
        ok: bool,
        /// `"not_in_select"` / `"chart_not_found"` / `"busy"` / `"failed"`.
        #[serde(default)]
        error: Option<String>,
    },
    PlayStart(PlayStart),
    /// The arrangement option currently selected in the player's profile (1P side, spelled like
    /// `PlayStart.arrange`). Sent after `hello` and whenever it changes (section 17.3).
    Options {
        arrange: String,
    },
    Judges {
        play_id: u64,
        events: Vec<JudgeEvent>,
    },
    Tick(Tick),
    PlayEnd {
        play_id: u64,
        /// `"finished"` / `"quick_retry"` / `"aborted"`.
        reason: String,
    },
    Result(PlayResult),
    /// Every gate before READY has passed and only the held start remains (section 14.2).
    StartReady {
        request_id: u64,
    },
    #[serde(other)]
    Unknown,
}

/// bms-battle -> BMZ.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LinkCommand {
    Hello {
        protocol: u32,
        /// `"bmz-battle"`.
        app: String,
        version: String,
    },
    Arm {
        seed: u64,
        bms_random_seed: u64,
        #[serde(default)]
        arrange: Option<String>,
        /// Mirror the key lanes left to right after the layout is decided (section 17.5).
        #[serde(default, skip_serializing_if = "is_false")]
        mirror: bool,
        /// Arrangement of the opponent's chart; absent when unknown.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opponent: Option<ArmOpponent>,
        /// LR2 seed (1..=32766). When present, the player decides `#RANDOM` branches and layout
        /// the LR2 way and does not use `seed` / `bms_random_seed` for the layout (section 20.2).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lr2_seed: Option<u32>,
    },
    Disarm,
    QueryChart {
        request_id: u64,
        sha256: Sha256Hex,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        md5: Option<String>,
    },
    StartChart {
        request_id: u64,
        sha256: Sha256Hex,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        md5: Option<String>,
        /// Hold the play just before READY until `release_start` (section 14.2).
        #[serde(default)]
        hold: bool,
    },
    /// Releases a held start; `lead_ms` (500..=5000) replaces the skin's PLAYSTART.
    ReleaseStart {
        lead_ms: u32,
    },
    OpponentBegin {
        name: String,
        total_notes: u32,
        /// The local player's name in the room (section 15.2).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        self_name: Option<String>,
    },
    OpponentJudges {
        start_index: u32,
        codes: Vec<u8>,
        /// Arena only: whose judges these are. Absent means the one opponent of a 1v1
        /// (docs/battle-arena.md 6).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seat: Option<u8>,
    },
    /// The peer's full judge events of one batch, unchanged (including empty POOR, judge 5
    /// and non-advancing events; `note_id` kept). Sent right after the matching
    /// `opponent_judges` for the same batch.
    OpponentEvents {
        events: Vec<JudgeEvent>,
    },
    /// The peer's gauge at `time_us` (chart time of the peer), derived from its `tick`.
    /// Invalidated by `opponent_begin`.
    OpponentGauge {
        time_us: i64,
        gauge: f32,
        #[serde(default)]
        gauge_type: Option<String>,
    },
    /// The peer's clear lamp (0..=10), sent when its `result` arrives. Invalidated by
    /// `opponent_begin` (section 13.5).
    OpponentResult {
        clear: u8,
        /// Arena only: whose result this is (docs/battle-arena.md 6).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seat: Option<u8>,
    },
    OpponentEnd,
    /// Arena only (3 or more players, the player has `arena`): the start of the arena. Sent
    /// instead of `opponent_begin`; `players` is everyone but the player itself
    /// (docs/battle-arena.md 6).
    ArenaBegin {
        self_seat: u8,
        self_name: String,
        players: Vec<ArenaPlayer>,
    },
    /// A player disconnected or quit during the play (docs/battle-arena.md 6).
    ArenaPlayerLeft {
        seat: u8,
    },
    /// A player began again (quick retry): drop its judge track (docs/battle-arena.md 16).
    ArenaPlayerRestart {
        seat: u8,
    },
    /// The arena is over; same meaning as `opponent_end` (docs/battle-arena.md 6).
    ArenaEnd,
    #[serde(other)]
    Unknown,
}

/// Names of the relay features (`info.features`, docs/battle-arena.md 11.1).
pub mod feature {
    /// Rooms of 3 to 8 members (`create.capacity`).
    pub const ARENA: &str = "arena";
}

/// Smallest and largest `create.capacity` (docs/battle-arena.md 11.1).
pub const MIN_CAPACITY: u8 = 2;
pub const MAX_CAPACITY: u8 = 8;

/// A room member as listed in an arena `joined` (docs/battle-arena.md 11.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArenaMember {
    /// The seat, 1..=capacity.
    pub id: u8,
    pub name: String,
}

/// Values of `settings.pick` (docs/battle-arena.md 12). 1v1 rooms use `ALTERNATE` and `HOST`,
/// arena rooms use `ROTATE` and `HOST`.
pub mod pick {
    pub const ALTERNATE: &str = "alternate";
    pub const ROTATE: &str = "rotate";
    pub const HOST: &str = "host";
}

/// Client -> relay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RelayRequest {
    Create {
        protocol: u32,
        name: String,
        /// 2..=8. Absent or 2: a room for two; 3..=8: an arena room (docs/battle-arena.md 11.1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capacity: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client: Option<ClientInfo>,
    },
    Join {
        protocol: u32,
        room: String,
        name: String,
        /// The client understands arena rooms (docs/battle-arena.md 11.3).
        #[serde(default, skip_serializing_if = "is_false")]
        arena: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client: Option<ClientInfo>,
    },
    Relay {
        data: serde_json::Value,
        /// Arena rooms only: the seat that alone receives `data`. Absent: everyone else.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<u32>,
    },
    Leave,
    /// Asks the relay about itself; allowed before entering a room.
    Info,
    #[serde(other)]
    Unknown,
}

/// Relay -> client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RelayResponse {
    Created {
        room: String,
        /// Arena rooms only (docs/battle-arena.md 11.1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capacity: Option<u8>,
        /// Arena rooms only: the seat of the creator (always 1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        you: Option<u8>,
    },
    Joined {
        room: String,
        /// Empty (and not sent) for an arena room, which lists `members` instead.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        peer_name: String,
        /// Arena rooms only (docs/battle-arena.md 11.3).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capacity: Option<u8>,
        /// Arena rooms only: the seat given to the joiner.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        you: Option<u8>,
        /// Arena rooms only: everyone already in the room, ascending by seat.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        members: Vec<ArenaMember>,
    },
    PeerJoined {
        name: String,
    },
    PeerLeft,
    /// Arena rooms: someone entered (docs/battle-arena.md 11.3).
    MemberJoined {
        id: u8,
        name: String,
    },
    /// Arena rooms: someone left or was disconnected (docs/battle-arena.md 11.5).
    MemberLeft {
        id: u8,
    },
    Peer {
        data: serde_json::Value,
        /// Arena rooms only: the seat of the sender (docs/battle-arena.md 11.4).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<u8>,
    },
    Error {
        /// See [`error_code`].
        code: String,
    },
    /// Answer to `info` (docs/battle-public-relay.md 4.4).
    Info {
        #[serde(default)]
        service: String,
        #[serde(default)]
        build: u32,
        #[serde(default)]
        public: bool,
        #[serde(default)]
        reports: bool,
        #[serde(default)]
        min_build: u32,
        #[serde(default)]
        latest_build: u32,
        #[serde(default)]
        download_url: String,
        #[serde(default)]
        notice: String,
        /// Optional features of the relay, such as `"arena"` (see [`feature`]).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        features: Vec<String>,
    },
    #[serde(other)]
    Unknown,
}

/// Peer-to-peer messages carried in `relay.data`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum PeerMessage {
    Hello {
        protocol: u32,
        version: String,
        name: String,
        /// `"sync_start"`: own BMZ holds starts and this tool supports section 14.
        /// `"arm_lr2"`, `"arm_mirror"` and `"arm_lr2_srandom"` say what the sender's player can
        /// do (docs/battle.md 20.3, 23.2, 23.3).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        caps: Vec<String>,
        /// Engine of the peer's player (`"bmz"` / `"lr2"`), when its player is connected.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        engine: Option<String>,
        /// Name of the peer's player (display only).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app: Option<String>,
        /// Build number of the sender's tool (docs/battle-public-relay.md 6).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        build: Option<u32>,
        /// Battle number: 16 hex digits, decided by the host (docs/battle-public-relay.md 6).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
    },
    /// Side (`"1p"` / `"2p"`) and arrangement option of the sender's player (section 17.4).
    Player {
        side: String,
        #[serde(default)]
        arrange: Option<String>,
    },
    Settings {
        #[serde(default)]
        arrange: Option<String>,
        /// `"alternate"` / `"host"` in a 1v1 room, `"rotate"` / `"host"` in an arena room
        /// (see [`pick`]; an arena reads `"alternate"` as `"rotate"`).
        pick: String,
        rounds: u32,
    },
    /// Arena rooms: the host's view of the match, sent to whoever joins (docs/battle-arena.md 12).
    MatchState {
        /// Battle number: 16 hex digits, decided by the room creator.
        session: String,
        round: u32,
        /// `"idle"` / `"proposed"` / `"confirm"` / `"countdown"` / `"playing"` / `"finished"`.
        phase: String,
        /// Number of first places by seat (the key is the seat number as text).
        #[serde(default)]
        firsts: std::collections::BTreeMap<String, u32>,
        /// The seat whose turn it is to pick in this round, as the host counts it (the rotation
        /// continues from it). Absent from older tools.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        picker: Option<u8>,
    },
    Candidate {
        chart: Option<ChartInfo>,
    },
    Propose {
        round: u32,
        chart: ChartInfo,
    },
    Cancel {
        round: u32,
    },
    Have {
        round: u32,
        available: bool,
    },
    Ready {
        round: u32,
        ready: bool,
    },
    Go {
        round: u32,
        seed: u64,
        bms_random_seed: u64,
        delay_ms: u32,
        /// Arena rooms: the seats that play this round; the others watch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        players: Option<Vec<u8>>,
    },
    PlayStart {
        round: u32,
        #[serde(flatten)]
        start: PlayStart,
    },
    Judges {
        round: u32,
        play_id: u64,
        events: Vec<JudgeEvent>,
    },
    Tick {
        round: u32,
        #[serde(flatten)]
        tick: Tick,
    },
    PlayEnd {
        round: u32,
        play_id: u64,
        reason: String,
    },
    Result {
        round: u32,
        #[serde(flatten)]
        result: PlayResult,
    },
    /// The sender's BMZ is ready to start (section 14.3).
    StartReady {
        round: u32,
    },
    /// Both are ready: start with chart time zero `lead_ms` from now.
    Release {
        round: u32,
        lead_ms: u32,
    },
    Ping {
        id: u32,
    },
    Pong {
        id: u32,
    },
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod gauge_tests {
    use super::*;

    fn tick(gauge_type: Option<&str>) -> Tick {
        Tick {
            play_id: 1,
            time_us: 2,
            ex: 3,
            combo: 4,
            max_combo: 5,
            past_notes: 6,
            gauge: 7.5,
            keys: 8,
            gauge_type: gauge_type.map(str::to_string),
        }
    }

    #[test]
    fn tick_gauge_type_round_trips_and_old_ticks_still_parse() {
        let event = LinkEvent::Tick(tick(Some("Hard")));
        let json = serde_json::to_string(&event).unwrap();
        assert!(json.contains("\"gauge_type\":\"Hard\""));
        assert_eq!(serde_json::from_str::<LinkEvent>(&json).unwrap(), event);

        let none = serde_json::to_string(&LinkEvent::Tick(tick(None))).unwrap();
        assert!(!none.contains("gauge_type"));
        let old = r#"{"type":"tick","play_id":1,"time_us":2,"ex":3,"combo":4,"max_combo":5,"past_notes":6,"gauge":7.5,"keys":8}"#;
        assert_eq!(serde_json::from_str::<LinkEvent>(old).unwrap(), LinkEvent::Tick(tick(None)));

        let peer = PeerMessage::Tick { round: 2, tick: tick(Some("Easy")) };
        let json = serde_json::to_string(&peer).unwrap();
        assert_eq!(serde_json::from_str::<PeerMessage>(&json).unwrap(), peer);
    }

    #[test]
    fn opponent_gauge_round_trips() {
        for gauge_type in [Some("Easy".to_string()), None] {
            let command = LinkCommand::OpponentGauge { time_us: -5, gauge: 61.25, gauge_type };
            let json = serde_json::to_string(&command).unwrap();
            assert!(json.contains("\"type\":\"opponent_gauge\""));
            assert_eq!(serde_json::from_str::<LinkCommand>(&json).unwrap(), command);
        }
        let missing = r#"{"type":"opponent_gauge","time_us":1,"gauge":2.0}"#;
        assert_eq!(
            serde_json::from_str::<LinkCommand>(missing).unwrap(),
            LinkCommand::OpponentGauge { time_us: 1, gauge: 2.0, gauge_type: None }
        );
    }
}

#[cfg(test)]
mod sync_start_tests {
    use super::*;

    fn round_trip<T: Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(v: T) {
        let json = serde_json::to_string(&v).unwrap();
        assert_eq!(serde_json::from_str::<T>(&json).unwrap(), v, "{json}");
    }

    #[test]
    fn sync_start_messages_round_trip_and_old_ones_parse() {
        round_trip(LinkEvent::Hello {
            protocol: 1,
            app: "bmz-player".into(),
            version: "x".into(),
            caps: vec!["start_hold".into()],
            player_name: None,
            engine: None,
        });
        round_trip(LinkEvent::StartReady { request_id: 7 });
        round_trip(LinkCommand::StartChart {
            request_id: 1,
            sha256: "ab".into(),
            md5: None,
            hold: true,
        });
        round_trip(LinkCommand::ReleaseStart { lead_ms: 2000 });
        round_trip(PeerMessage::Hello {
            protocol: 1,
            version: "x".into(),
            name: "n".into(),
            caps: vec!["sync_start".into()],
            engine: None,
            app: None,
            build: Some(1),
            session: Some("9f2c41d07a3be865".into()),
        });
        round_trip(PeerMessage::StartReady { round: 2 });
        round_trip(PeerMessage::Release { round: 2, lead_ms: 2000 });
        round_trip(PeerMessage::Ping { id: 3 });
        round_trip(PeerMessage::Pong { id: 3 });

        let hello = r#"{"type":"hello","protocol":1,"app":"bmz-player","version":"x"}"#;
        assert!(matches!(
            serde_json::from_str::<LinkEvent>(hello).unwrap(),
            LinkEvent::Hello { caps, .. } if caps.is_empty()
        ));
        let start = r#"{"type":"start_chart","request_id":1,"sha256":"ab"}"#;
        assert!(matches!(
            serde_json::from_str::<LinkCommand>(start).unwrap(),
            LinkCommand::StartChart { hold: false, .. }
        ));
        let peer = r#"{"type":"hello","protocol":1,"version":"x","name":"n"}"#;
        assert!(matches!(
            serde_json::from_str::<PeerMessage>(peer).unwrap(),
            PeerMessage::Hello { caps, .. } if caps.is_empty()
        ));
    }
}

#[cfg(test)]
mod arena_tests {
    use super::*;
    use serde_json::json;

    fn text<T: Serialize>(value: &T) -> String {
        serde_json::to_string(value).unwrap()
    }

    #[test]
    fn two_player_messages_keep_their_old_shape() {
        let create =
            RelayRequest::Create { protocol: 1, name: "a".into(), capacity: None, client: None };
        assert_eq!(text(&create), r#"{"type":"create","protocol":1,"name":"a"}"#);
        let join = RelayRequest::Join {
            protocol: 1,
            room: "R".into(),
            name: "b".into(),
            arena: false,
            client: None,
        };
        assert_eq!(text(&join), r#"{"type":"join","protocol":1,"room":"R","name":"b"}"#);
        let relay = RelayRequest::Relay { data: json!({"k": 1}), to: None };
        assert_eq!(text(&relay), r#"{"type":"relay","data":{"k":1}}"#);
        assert_eq!(
            text(&RelayResponse::Created { room: "R".into(), capacity: None, you: None }),
            r#"{"type":"created","room":"R"}"#
        );
        let joined = RelayResponse::Joined {
            room: "R".into(),
            peer_name: "a".into(),
            capacity: None,
            you: None,
            members: Vec::new(),
        };
        assert_eq!(text(&joined), r#"{"type":"joined","room":"R","peer_name":"a"}"#);
        assert_eq!(
            text(&RelayResponse::Peer { data: json!(1), from: None }),
            r#"{"type":"peer","data":1}"#
        );
        let go =
            PeerMessage::Go { round: 1, seed: 2, bms_random_seed: 3, delay_ms: 4, players: None };
        assert_eq!(
            text(&go),
            r#"{"type":"go","round":1,"seed":2,"bms_random_seed":3,"delay_ms":4}"#
        );
    }

    #[test]
    fn old_messages_still_parse() {
        let create: RelayRequest =
            serde_json::from_str(r#"{"type":"create","protocol":1,"name":"a"}"#).unwrap();
        assert!(matches!(create, RelayRequest::Create { capacity: None, .. }));
        let join: RelayRequest =
            serde_json::from_str(r#"{"type":"join","protocol":1,"room":"R","name":"b"}"#).unwrap();
        assert!(matches!(join, RelayRequest::Join { arena: false, .. }));
        let joined: RelayResponse =
            serde_json::from_str(r#"{"type":"joined","room":"R","peer_name":"a"}"#).unwrap();
        assert!(matches!(joined, RelayResponse::Joined { capacity: None, you: None, .. }));
        let info: RelayResponse = serde_json::from_str(r#"{"type":"info","service":"x"}"#).unwrap();
        assert!(matches!(info, RelayResponse::Info { features, .. } if features.is_empty()));
        let go: PeerMessage = serde_json::from_str(
            r#"{"type":"go","round":1,"seed":2,"bms_random_seed":3,"delay_ms":4}"#,
        )
        .unwrap();
        assert!(matches!(go, PeerMessage::Go { players: None, .. }));
    }

    #[test]
    fn arena_messages_round_trip() {
        let samples = [
            serde_json::to_value(RelayRequest::Create {
                protocol: 1,
                name: "a".into(),
                capacity: Some(4),
                client: None,
            })
            .unwrap(),
            serde_json::to_value(RelayRequest::Relay { data: json!({}), to: Some(3) }).unwrap(),
            serde_json::to_value(RelayResponse::MemberJoined { id: 2, name: "b".into() }).unwrap(),
            serde_json::to_value(RelayResponse::MemberLeft { id: 2 }).unwrap(),
        ];
        assert_eq!(samples[0]["capacity"], 4);
        assert_eq!(samples[1]["to"], 3);
        assert_eq!(samples[2], json!({"type": "member_joined", "id": 2, "name": "b"}));
        assert_eq!(samples[3], json!({"type": "member_left", "id": 2}));

        let joined = RelayResponse::Joined {
            room: "R".into(),
            peer_name: String::new(),
            capacity: Some(4),
            you: Some(2),
            members: vec![ArenaMember { id: 1, name: "a".into() }],
        };
        let value = serde_json::to_value(&joined).unwrap();
        assert_eq!(
            value,
            json!({"type": "joined", "room": "R", "capacity": 4, "you": 2,
                   "members": [{"id": 1, "name": "a"}]})
        );
        assert_eq!(serde_json::from_value::<RelayResponse>(value).unwrap(), joined);

        let peer = RelayResponse::Peer { data: json!({"type": "ready"}), from: Some(2) };
        assert_eq!(serde_json::from_str::<RelayResponse>(&text(&peer)).unwrap(), peer);

        let state = PeerMessage::MatchState {
            session: "9f2c41d07a3be865".into(),
            round: 2,
            phase: "idle".into(),
            firsts: [("1".to_string(), 1), ("3".to_string(), 2)].into_iter().collect(),
            picker: Some(3),
        };
        assert_eq!(serde_json::from_str::<PeerMessage>(&text(&state)).unwrap(), state);
        let go = PeerMessage::Go {
            round: 1,
            seed: 2,
            bms_random_seed: 3,
            delay_ms: 4,
            players: Some(vec![1, 3]),
        };
        assert_eq!(serde_json::from_str::<PeerMessage>(&text(&go)).unwrap(), go);
        let settings: PeerMessage =
            serde_json::from_str(r#"{"type":"settings","pick":"rotate","rounds":3}"#).unwrap();
        assert!(matches!(settings, PeerMessage::Settings { pick, .. } if pick == pick::ROTATE));
    }
}

#[cfg(test)]
mod arena_link_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn arena_link_commands_have_the_spec_shape() {
        let begin = LinkCommand::ArenaBegin {
            self_seat: 2,
            self_name: "wak".into(),
            players: vec![
                ArenaPlayer { seat: 1, name: "a".into() },
                ArenaPlayer { seat: 3, name: "b".into() },
            ],
        };
        let value = serde_json::to_value(&begin).unwrap();
        assert_eq!(
            value,
            json!({"type": "arena_begin", "self_seat": 2, "self_name": "wak",
                   "players": [{"seat": 1, "name": "a"}, {"seat": 3, "name": "b"}]})
        );
        assert_eq!(serde_json::from_value::<LinkCommand>(value).unwrap(), begin);
        for (command, expected) in [
            (
                LinkCommand::ArenaPlayerLeft { seat: 3 },
                json!({"type": "arena_player_left", "seat": 3}),
            ),
            (
                LinkCommand::ArenaPlayerRestart { seat: 3 },
                json!({"type": "arena_player_restart", "seat": 3}),
            ),
            (LinkCommand::ArenaEnd, json!({"type": "arena_end"})),
        ] {
            let value = serde_json::to_value(&command).unwrap();
            assert_eq!(value, expected);
            assert_eq!(serde_json::from_value::<LinkCommand>(value).unwrap(), command);
        }
    }

    #[test]
    fn seat_is_added_to_opponent_judges_and_result_only_when_set() {
        let judges =
            LinkCommand::OpponentJudges { start_index: 120, codes: vec![0, 1], seat: Some(1) };
        assert_eq!(
            serde_json::to_value(&judges).unwrap(),
            json!({"type": "opponent_judges", "start_index": 120, "codes": [0, 1], "seat": 1})
        );
        let plain = LinkCommand::OpponentJudges { start_index: 0, codes: vec![], seat: None };
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            json!({"type": "opponent_judges", "start_index": 0, "codes": []})
        );
        let old: LinkCommand =
            serde_json::from_str(r#"{"type":"opponent_judges","start_index":3,"codes":[4]}"#)
                .unwrap();
        assert_eq!(old, LinkCommand::OpponentJudges { start_index: 3, codes: vec![4], seat: None });
        let result = LinkCommand::OpponentResult { clear: 6, seat: Some(3) };
        assert_eq!(
            serde_json::to_value(&result).unwrap(),
            json!({"type": "opponent_result", "clear": 6, "seat": 3})
        );
        let old: LinkCommand =
            serde_json::from_str(r#"{"type":"opponent_result","clear":6}"#).unwrap();
        assert_eq!(old, LinkCommand::OpponentResult { clear: 6, seat: None });
    }

    #[test]
    fn match_state_picker_is_optional() {
        let old: PeerMessage = serde_json::from_str(
            r#"{"type":"match_state","session":"9f2c41d07a3be865","round":1,"phase":"idle"}"#,
        )
        .unwrap();
        assert!(matches!(old, PeerMessage::MatchState { picker: None, .. }));
        assert_eq!(cap::ARENA, "arena");
    }
}
