//! Battle Link: bms-battle (遠隔対戦ツール) との通信と、window threadから独立して
//! テストできる純粋なロジック。仕様は docs/battle.md 4節。
//!
//! 通信は `tokio::spawn` したタスクだけが行う。window threadは `try_send` / `try_recv` だけを
//! 使い、判定・音声・描画スレッドからは通信しない。appとの接続は `app/battle_link.rs`。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, mpsc as std_mpsc};
use std::time::{Duration, Instant};

use bms_battle_proto::{
    ChartInfo, JudgeEvent, LayoutNote, LinkCommand, LinkEvent, PROTOCOL, PlayResult as LinkResult,
    PlayTrack, Tick, cap, lane_hash, layout_hash,
};
use bmz_chart::model::{NoteKind, PlayableChart};
use bmz_core::clear::GaugeType;
use bmz_core::judge::{Judge, TimingSide};
use bmz_core::lane::{KeyMode, LANE_COUNT, Lane};
use bmz_gameplay::judge::model::JudgementEvent;
use bmz_gameplay::session::{
    RemoteGaugeSample, RemoteOpponentEvent, SkinRuntimeEvent, SkinRuntimeEventKind,
};
use bmz_render::snapshot::RenderSnapshot;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async_with_config;
use tokio_tungstenite::tungstenite::Message;

use crate::screens::play_start::{BattleTarget, PlayStartOptions, RemoteOpponentLayout};

use crate::select_options::{ArrangeOption, SessionMode};

mod arena;
pub use arena::*;

/// window thread → タスクの有界チャネル容量。
const OUTBOUND_CAPACITY: usize = 1024;
/// 再接続の間隔。
const RECONNECT_DELAY: Duration = Duration::from_secs(2);
/// 接続とWebSocketハンドシェイクの待ち時間。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// `select` を送るまでにカーソルが動かない時間。
pub const SELECT_DEBOUNCE: Duration = Duration::from_millis(300);
/// `tick` の最小間隔。
pub const TICK_INTERVAL: Duration = Duration::from_millis(33);
/// 1フレームで処理するタスクからのメッセージ数の上限。
pub const MAX_INBOUND_PER_FRAME: usize = 256;

// ---------------------------------------------------------------------------
// 通信
// ---------------------------------------------------------------------------

/// タスク → window thread。
#[derive(Debug, Clone, PartialEq)]
pub enum Inbound {
    /// WebSocketがつながり、`hello` を送った。
    Connected,
    /// つながっていた接続が切れた（または `hello` のprotocol違いで切った）。
    Disconnected,
    Command(LinkCommand),
    /// `release_start`, with the moment the task received it (docs/battle.md 21.2): chart time 0
    /// is `received_at + lead_ms`, whenever the window thread takes the message in.
    ReleaseStart {
        lead_ms: u32,
        received_at: Instant,
    },
}

/// `ws://127.0.0.1:{port}/link` へ接続するクライアントのwindow thread側の取っ手。
/// dropするとタスクは接続を閉じて終了する。
pub struct BattleLinkClient {
    tx: mpsc::Sender<LinkEvent>,
    rx: std_mpsc::Receiver<Inbound>,
    port: u16,
    player_name: PlayerNameSlot,
}

/// `hello` の `player_name` に入れるプロファイルの表示名（docs/battle.md 15.3）。
/// タスクが接続するたびに読むので、変えると次の接続の `hello` から新しい名前になる。
type PlayerNameSlot = Arc<std::sync::Mutex<Option<String>>>;

/// プロファイルの表示名を `player_name` にできる形へ整える。前後の空白を除き、空なら `None`。
pub fn normalize_player_name(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

impl BattleLinkClient {
    pub fn spawn(port: u16, player_name: Option<String>) -> Option<Self> {
        Self::spawn_url_named(link_url(port), RECONNECT_DELAY, player_name)
    }

    /// `spawn` の接続先と再接続間隔を差し替えられる版（テスト用）。`hello` に表示名は入れない。
    pub fn spawn_url(url: String, reconnect_delay: Duration) -> Option<Self> {
        Self::spawn_url_named(url, reconnect_delay, None)
    }

    /// `spawn_url` に、最初の `hello` から入れる表示名を足した版。
    pub fn spawn_url_named(
        url: String,
        reconnect_delay: Duration,
        player_name: Option<String>,
    ) -> Option<Self> {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            tracing::warn!("battle link needs a tokio runtime; not started");
            return None;
        };
        let port = url_port(&url);
        let (tx, outbound) = mpsc::channel(OUTBOUND_CAPACITY);
        let (inbound_tx, rx) = std_mpsc::channel();
        let player_name: PlayerNameSlot = Arc::new(std::sync::Mutex::new(player_name));
        handle.spawn(run_link(url, outbound, inbound_tx, reconnect_delay, player_name.clone()));
        Some(Self { tx, rx, port, player_name })
    }

    /// 次に送る `hello` の表示名を差し替える。つながっている接続の `hello` は変わらない。
    pub fn set_player_name(&self, name: Option<String>) {
        if let Ok(mut slot) = self.player_name.lock()
            && *slot != name
        {
            *slot = name;
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// 満杯なら捨てる。window threadをブロックしない。
    pub fn send(&self, event: LinkEvent) {
        if let Err(error) = self.tx.try_send(event) {
            tracing::debug!(%error, "battle link queue unavailable; event discarded");
        }
    }

    pub fn try_recv(&self) -> Option<Inbound> {
        self.rx.try_recv().ok()
    }
}

pub fn link_url(port: u16) -> String {
    format!("ws://127.0.0.1:{port}/link")
}

fn url_port(url: &str) -> u16 {
    url.rsplit_once(':')
        .and_then(|(_, rest)| rest.split('/').next())
        .and_then(|port| port.parse().ok())
        .unwrap_or(0)
}

pub fn hello_event() -> LinkEvent {
    hello_event_with(None)
}

/// 表示名つきの `hello`（docs/battle.md 15.3）。
pub fn hello_event_with(player_name: Option<String>) -> LinkEvent {
    LinkEvent::Hello {
        protocol: PROTOCOL,
        app: "bmz-player".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        caps: [
            cap::QUERY_CHART,
            cap::START_CHART,
            cap::START_HOLD,
            cap::ARM_SEED,
            cap::OPPONENT,
            cap::OPTIONS,
            cap::ARM_MIRROR,
            cap::ARM_LR2,
            cap::ARM_LR2_SRANDOM,
            cap::ARENA,
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
        player_name,
        engine: Some("bmz".to_string()),
    }
}

enum SessionEnd {
    /// window thread側が捨てられた。再接続しない。
    Shutdown,
    /// 切れた。再接続する。
    Lost,
}

/// Connects to the tool. `TCP_NODELAY` is on: a small message must not wait for the previous one
/// to be acknowledged (docs/battle.md 21.2).
pub(crate) async fn connect(
    url: &str,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    Box<tokio_tungstenite::tungstenite::Error>,
> {
    connect_async_with_config(url, None, true).await.map(|(ws, _)| ws).map_err(Box::new)
}

async fn run_link(
    url: String,
    mut outbound: mpsc::Receiver<LinkEvent>,
    inbound: std_mpsc::Sender<Inbound>,
    reconnect_delay: Duration,
    player_name: PlayerNameSlot,
) {
    let mut failure_logged = false;
    let mut mismatch_logged = false;
    loop {
        let connected = tokio::select! {
            result = tokio::time::timeout(CONNECT_TIMEOUT, connect(&url)) => result,
            // 接続待ちの間にwindow thread側が捨てられたら終わる。
            None = outbound.recv() => return,
        };
        match connected {
            Ok(Ok(ws)) => {
                failure_logged = false;
                match run_session(ws, &mut outbound, &inbound, &mut mismatch_logged, &player_name)
                    .await
                {
                    SessionEnd::Shutdown => return,
                    SessionEnd::Lost => {
                        if inbound.send(Inbound::Disconnected).is_err() {
                            return;
                        }
                    }
                }
            }
            failure => {
                let reason = match failure {
                    Ok(Err(error)) => error.to_string(),
                    _ => "timed out".to_string(),
                };
                if failure_logged {
                    tracing::debug!(%url, %reason, "battle link connection failed");
                } else {
                    failure_logged = true;
                    tracing::info!(%url, %reason, "battle link connection failed; retrying");
                }
            }
        }
        // 再接続を待つ間に来たイベントは古いので捨てる。
        let wait = tokio::time::sleep(reconnect_delay);
        tokio::pin!(wait);
        loop {
            tokio::select! {
                _ = &mut wait => break,
                event = outbound.recv() => {
                    if event.is_none() {
                        return;
                    }
                }
            }
        }
    }
}

async fn run_session<S>(
    ws: tokio_tungstenite::WebSocketStream<S>,
    outbound: &mut mpsc::Receiver<LinkEvent>,
    inbound: &std_mpsc::Sender<Inbound>,
    mismatch_logged: &mut bool,
    player_name: &PlayerNameSlot,
) -> SessionEnd
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut sink, mut stream) = ws.split();
    let name = player_name.lock().ok().and_then(|slot| slot.clone());
    if send_event(&mut sink, &hello_event_with(name)).await.is_err() {
        return SessionEnd::Lost;
    }
    // 接続前に積まれた古いイベントは捨てる。以後はwindow threadが `Connected` を見て送り直す。
    while outbound.try_recv().is_ok() {}
    if inbound.send(Inbound::Connected).is_err() {
        return SessionEnd::Shutdown;
    }
    loop {
        tokio::select! {
            message = stream.next() => {
                // Taken before anything else: this is the moment `release_start` counts from.
                let received_at = Instant::now();
                let Some(Ok(message)) = message else {
                    return SessionEnd::Lost;
                };
                match message {
                    Message::Text(text) => {
                        let Ok(command) = serde_json::from_str::<LinkCommand>(&text) else {
                            tracing::debug!("battle link: unparsable message ignored");
                            continue;
                        };
                        if let LinkCommand::Hello { protocol, .. } = &command {
                            if *protocol != PROTOCOL {
                                if !*mismatch_logged {
                                    *mismatch_logged = true;
                                    tracing::warn!(
                                        theirs = protocol,
                                        ours = PROTOCOL,
                                        "bms-battle protocol mismatch; disconnecting"
                                    );
                                }
                                let _ = sink.send(Message::Close(None)).await;
                                return SessionEnd::Lost;
                            }
                            continue;
                        }
                        let message = match command {
                            LinkCommand::ReleaseStart { lead_ms } => {
                                Inbound::ReleaseStart { lead_ms, received_at }
                            }
                            command => Inbound::Command(command),
                        };
                        if inbound.send(message).is_err() {
                            return SessionEnd::Shutdown;
                        }
                    }
                    Message::Ping(payload) => {
                        if sink.send(Message::Pong(payload)).await.is_err() {
                            return SessionEnd::Lost;
                        }
                    }
                    Message::Close(_) => return SessionEnd::Lost,
                    _ => {}
                }
            }
            event = outbound.recv() => {
                let Some(event) = event else {
                    let _ = sink.send(Message::Close(None)).await;
                    return SessionEnd::Shutdown;
                };
                if send_event(&mut sink, &event).await.is_err() {
                    return SessionEnd::Lost;
                }
            }
        }
    }
}

async fn send_event<K>(sink: &mut K, event: &LinkEvent) -> Result<(), ()>
where
    K: futures_util::Sink<Message> + Unpin,
{
    let Ok(text) = serde_json::to_string(event) else {
        return Ok(());
    };
    sink.send(Message::Text(text)).await.map_err(|_| ())
}

// ---------------------------------------------------------------------------
// 状態（armと相手）
// ---------------------------------------------------------------------------

/// `arm` で固定するseed。`disarm` か切断まで有効。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmedBattleSeed {
    pub seed: u64,
    pub bms_random_seed: u64,
    pub arrange: Option<ArrangeOption>,
    /// `arm.mirror`: mirror the key lanes left to right (docs/battle.md 17.5).
    pub mirror: bool,
    /// `arm.opponent`: how the opponent's chart is built.
    pub opponent: Option<ArmedOpponent>,
    /// `arm.lr2_seed` (1..=32766): decide the `#RANDOM` branches and the layout the LR2 way
    /// (docs/battle.md 20.4). `seed` and `bms_random_seed` are not used for those then.
    pub lr2_seed: Option<u32>,
}

/// `arm.lr2_seed` values the LR2 resolver takes (docs/battle.md 20.2).
pub const LR2_SEED_RANGE: std::ops::RangeInclusive<u32> = 1..=32766;

/// `arm.opponent` (docs/battle.md 17.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArmedOpponent {
    pub arrange: ArrangeOption,
    pub mirror: bool,
}

impl ArmedBattleSeed {
    /// 1P側と2P側の24ビットseed。
    pub fn arrange_seeds(&self) -> (i64, i64) {
        ((self.seed & 0xff_ffff) as i64, ((self.seed >> 24) & 0xff_ffff) as i64)
    }
}

/// 表示中の相手。
#[derive(Debug, Clone)]
pub struct OpponentState {
    pub name: String,
    /// 部屋での自分の名前（`opponent_begin` の `self_name`。docs/battle.md 15.3）。
    pub self_name: Option<String>,
    pub track: PlayTrack,
}

/// linkのうち、状態だけを変えるコマンドの適用先。
#[derive(Debug, Default)]
pub struct LinkState {
    pub armed: Option<ArmedBattleSeed>,
    pub opponent: Option<OpponentState>,
    /// The arena (3 or more players) from `arena_begin`; exclusive with `opponent`
    /// (docs/battle-arena.md 6).
    pub arena: Option<ArenaState>,
    /// `opponent_begin` 以降の `opponent_events`（2P側表示用。docs/battle.md 11.3）。
    pub opponent_events: OpponentEventBuffer,
    /// `opponent_begin` 以降の `opponent_gauge`（docs/battle.md 13.1）。
    pub opponent_gauges: OpponentGaugeBuffer,
    /// `opponent_begin` 以降の `opponent_result`（docs/battle.md 13.5）。
    pub opponent_clear: OpponentClearSlot,
    /// 開始待ち（docs/battle.md 14.2）。
    pub start_hold: StartHold,
}

impl LinkState {
    /// 無効化・設定変更・切断で `arm` と相手の表示を解除する。開始待ちも解除する
    /// （スキンの `PLAYSTART` のまま始まる）。
    pub fn reset(&mut self) {
        if self.start_hold.release_default() {
            tracing::info!("battle link: held start released (link lost or disabled)");
        }
        self.armed = None;
        self.opponent = None;
        self.arena = None;
        self.opponent_events.invalidate();
        self.opponent_gauges.invalidate();
        self.opponent_clear.invalidate();
    }

    /// 自分のプレイが始まった（クイックリトライを含む）。保持した判定とゲージを先頭から渡し直す。
    pub fn restart_remote_delivery(&mut self) {
        self.opponent_events.restart();
        self.opponent_gauges.restart();
        self.opponent_clear.restart();
    }

    /// 未送信の判定とゲージを1回の渡しにまとめて `send` に渡す。`send` が `false` を返したら
    /// どちらの位置も進めず、次の呼び出しで同じ位置から渡し直す。渡すものがなければ呼ばない。
    pub fn deliver_remote(
        &mut self,
        send: impl FnOnce(RemoteDelivery, Vec<RemoteGaugeSample>) -> bool,
    ) -> bool {
        let events = self.opponent_events.pending();
        let gauges = self.opponent_gauges.pending();
        let opponent_clear = self.opponent_clear.pending();
        if events.is_none() && gauges.is_none() && opponent_clear.is_none() {
            return false;
        }
        let mut delivery = events.unwrap_or(RemoteDelivery {
            clear: false,
            events: Vec::new(),
            opponent_clear: None,
        });
        delivery.opponent_clear = opponent_clear;
        let samples = match gauges {
            Some((clear, samples)) => {
                delivery.clear |= clear;
                samples
            }
            None => Vec::new(),
        };
        if !send(delivery, samples) {
            return false;
        }
        self.opponent_events.mark_delivered();
        self.opponent_gauges.mark_delivered();
        self.opponent_clear.delivered = self.opponent_clear.value.is_some();
        true
    }

    /// `release_start` that the task received at `received_at` (docs/battle.md 21.2).
    pub fn apply_release_start(&mut self, lead_ms: u32, received_at: Instant) {
        if self.start_hold.release_at(lead_ms, received_at) {
            tracing::info!(lead_ms, "battle link: held start released (release_start)");
        } else {
            tracing::debug!("battle link: release_start without a held start");
        }
    }

    /// 状態だけで済むコマンド（arm / disarm / opponent_*）を適用する。
    /// appの処理が要るコマンド（query_chart / start_chart）はそのまま返す。
    pub fn apply_command(&mut self, command: LinkCommand) -> Option<LinkCommand> {
        match command {
            LinkCommand::Arm { seed, bms_random_seed, arrange, mirror, opponent, lr2_seed } => {
                let arrange = arrange.as_deref().and_then(arrange_from_cli);
                // An opponent arrangement that cannot be read is treated as unknown.
                let opponent = opponent.and_then(|opponent| {
                    Some(ArmedOpponent {
                        arrange: arrange_from_cli(&opponent.arrange)?,
                        mirror: opponent.mirror,
                    })
                });
                // An `lr2_seed` out of range is ignored: the `arm` is then a plain seed `arm`.
                let lr2_seed = lr2_seed.filter(|seed| LR2_SEED_RANGE.contains(seed));
                self.armed = Some(ArmedBattleSeed {
                    seed,
                    bms_random_seed,
                    arrange,
                    mirror,
                    opponent,
                    lr2_seed,
                });
            }
            LinkCommand::Disarm => self.armed = None,
            LinkCommand::OpponentBegin { name, total_notes, self_name } => {
                self.arena = None;
                self.opponent = Some(OpponentState {
                    name,
                    self_name: self_name.as_deref().and_then(normalize_player_name),
                    track: PlayTrack::new(total_notes),
                });
                self.opponent_events.invalidate();
                self.opponent_gauges.invalidate();
                self.opponent_clear.invalidate();
            }
            LinkCommand::OpponentJudges { start_index, codes, seat: None } => {
                if let Some(opponent) = &mut self.opponent
                    && !opponent.track.append_at(start_index, &codes)
                {
                    tracing::debug!(start_index, "battle link: opponent judges have a gap");
                }
            }
            // The field of the opponent is not shown in an arena; what arrives anyway is dropped.
            LinkCommand::OpponentEvents { events } => {
                if self.arena.is_none() {
                    self.opponent_events.push(events);
                }
            }
            LinkCommand::OpponentGauge { time_us, gauge, gauge_type } => {
                if self.arena.is_none() {
                    self.opponent_gauges.push(RemoteGaugeSample {
                        time_us,
                        gauge,
                        gauge_type: gauge_type.as_deref().and_then(gauge_type_from_str),
                    });
                }
            }
            LinkCommand::OpponentResult { clear, seat: None } => {
                // Without a seat the message is the 1v1's; in an arena it is dropped.
                if self.arena.is_none() {
                    self.opponent_clear.set(clear);
                }
            }
            LinkCommand::OpponentEnd => {
                if let Some(arena) = &mut self.arena {
                    arena.ended = true;
                }
                self.opponent = None;
                self.opponent_events.invalidate();
                self.opponent_gauges.invalidate();
                self.opponent_clear.invalidate();
            }
            command @ (LinkCommand::QueryChart { .. } | LinkCommand::StartChart { .. }) => {
                return Some(command);
            }
            LinkCommand::ReleaseStart { lead_ms } => {
                self.apply_release_start(lead_ms, Instant::now());
            }
            // The arena messages (docs/battle-arena.md 6, 16). A message with a seat that arrives
            // outside an arena, or for an unknown seat, is dropped.
            LinkCommand::OpponentJudges { start_index, codes, seat: Some(seat) } => {
                if let Some(arena) = &mut self.arena {
                    arena.apply_judges(seat, start_index, &codes);
                }
            }
            LinkCommand::OpponentResult { clear, seat: Some(seat) } => {
                if let Some(arena) = &mut self.arena {
                    arena.apply_result(seat, clear);
                }
            }
            LinkCommand::ArenaBegin { self_seat, self_name, players } => {
                self.arena = ArenaState::begin(self_seat, &self_name, &players);
                if self.arena.is_none() {
                    tracing::debug!("battle link: arena_begin without other players ignored");
                }
                // Mutually exclusive with the 1v1 opponent.
                self.opponent = None;
                self.opponent_events.invalidate();
                self.opponent_gauges.invalidate();
                self.opponent_clear.invalidate();
            }
            LinkCommand::ArenaPlayerLeft { seat } => {
                if let Some(arena) = &mut self.arena {
                    arena.mark_left(seat);
                }
            }
            LinkCommand::ArenaPlayerRestart { seat } => {
                if let Some(arena) = &mut self.arena {
                    arena.restart(seat);
                }
            }
            LinkCommand::ArenaEnd => {
                if let Some(arena) = &mut self.arena {
                    arena.ended = true;
                }
            }
            LinkCommand::Hello { .. } | LinkCommand::Unknown => {}
        }
        None
    }
}

// ---------------------------------------------------------------------------
// 開始待ち（docs/battle.md 14.2）
// ---------------------------------------------------------------------------

/// 開始待ちになってから、自分で解除するまでの時間。
pub const START_HOLD_TIMEOUT: Duration = Duration::from_secs(30);
/// `release_start.lead_ms` の範囲。
pub const START_LEAD_MIN_MS: u32 = 500;
pub const START_LEAD_MAX_MS: u32 = 5000;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum HoldPhase {
    #[default]
    Idle,
    /// `hold: true` の `start_chart` を受けて開始できた。
    Holding { request_id: u64, since: Instant, ready_sent: bool },
    /// 解除済み。`lead_ms` は `release_start` のときだけ（範囲に丸め済み）。
    Released { lead_ms: Option<u32>, received_at: Instant },
}

/// READYに入る直前の判断（`maybe_start_ready_phase` が、ほかの条件をすべて満たした時点で聞く）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadyGate {
    /// READYへ進んでよい。
    Proceed,
    /// 待つ。`send_ready` は、いま送る `start_ready` の `request_id`（1回だけ）。
    Hold { send_ready: Option<u64> },
}

/// 開始待ちの状態機械。時刻は呼び出し側が渡す。
#[derive(Debug, Default)]
pub struct StartHold {
    phase: HoldPhase,
}

impl StartHold {
    /// `hold: true` の `start_chart` が開始できた。
    pub fn begin(&mut self, request_id: u64, now: Instant) {
        self.phase = HoldPhase::Holding { request_id, since: now, ready_sent: false };
    }

    pub fn is_holding(&self) -> bool {
        matches!(self.phase, HoldPhase::Holding { .. })
    }

    /// `release_start` で解除された（START / SELECTを押していても進む）。
    pub fn forces_ready(&self) -> bool {
        matches!(self.phase, HoldPhase::Released { lead_ms: Some(_), .. })
    }

    /// 解除後の、READYから譜面時刻0までの長さ（マイクロ秒）。`release_start` のときだけ。
    pub fn lead_us(&self) -> Option<i64> {
        match self.phase {
            HoldPhase::Released { lead_ms: Some(ms), .. } => Some(i64::from(ms) * 1_000),
            _ => None,
        }
    }

    /// The lead that is left at `now`: chart time 0 is the moment `release_start` was received plus
    /// `lead_ms`, so what the window thread took to notice it is taken off (docs/battle.md 21.2).
    /// Never negative.
    pub fn lead_us_at(&self, now: Instant) -> Option<i64> {
        match self.phase {
            HoldPhase::Released { lead_ms: Some(ms), received_at } => {
                let passed = i64::try_from(now.saturating_duration_since(received_at).as_micros())
                    .unwrap_or(i64::MAX);
                Some((i64::from(ms) * 1_000).saturating_sub(passed).max(0))
            }
            _ => None,
        }
    }

    /// ほかの条件がすべて満たされた。待つか、進むか。`start_ready` は1回だけ返す。
    pub fn at_ready_gate(&mut self, now: Instant) -> ReadyGate {
        self.expire(now);
        match &mut self.phase {
            HoldPhase::Holding { request_id, ready_sent, .. } => {
                let send_ready = (!*ready_sent).then_some(*request_id);
                *ready_sent = true;
                ReadyGate::Hold { send_ready }
            }
            _ => ReadyGate::Proceed,
        }
    }

    /// `release_start` received now. True only when a start was being held.
    pub fn release(&mut self, lead_ms: u32) -> bool {
        self.release_at(lead_ms, Instant::now())
    }

    /// `release_start` that the task received at `received_at`.
    pub fn release_at(&mut self, lead_ms: u32, received_at: Instant) -> bool {
        if !self.is_holding() {
            return false;
        }
        self.phase = HoldPhase::Released {
            lead_ms: Some(lead_ms.clamp(START_LEAD_MIN_MS, START_LEAD_MAX_MS)),
            received_at,
        };
        true
    }

    /// 切断・設定オフでの解除（スキンの値のまま）。
    pub fn release_default(&mut self) -> bool {
        if !self.is_holding() {
            return false;
        }
        self.phase = HoldPhase::Released { lead_ms: None, received_at: Instant::now() };
        true
    }

    /// 30秒たっていれば解除する（スキンの値のまま）。解除したら true。
    pub fn expire(&mut self, now: Instant) -> bool {
        match self.phase {
            HoldPhase::Holding { since, .. }
                if now.saturating_duration_since(since) >= START_HOLD_TIMEOUT =>
            {
                self.phase = HoldPhase::Released { lead_ms: None, received_at: now };
                true
            }
            _ => false,
        }
    }

    /// 開始待ちのプレイが取り消された。状態を捨てる。
    pub fn cancel(&mut self) {
        self.phase = HoldPhase::Idle;
    }

    /// READYへ進んだ。状態を捨てる。
    pub fn finish(&mut self) {
        self.phase = HoldPhase::Idle;
    }
}

// ---------------------------------------------------------------------------
// 2P側への相手表示（docs/battle.md 11節）
// ---------------------------------------------------------------------------

/// 保持する `opponent_events` の上限。超えたぶんは捨てる。
pub const OPPONENT_EVENT_CAP: usize = 200_000;

/// 判定スレッドへ渡す1回ぶん。`clear` なら先に未適用の待ち行列を捨てる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteDelivery {
    pub clear: bool,
    pub events: Vec<RemoteOpponentEvent>,
    /// The clear lamp the opponent sent (`opponent_result`), when not yet delivered.
    pub opponent_clear: Option<u8>,
}

/// `opponent_result` の保持と渡し位置（`OpponentEventBuffer` と同じ規則）。
#[derive(Debug, Default)]
pub struct OpponentClearSlot {
    value: Option<u8>,
    delivered: bool,
}

impl OpponentClearSlot {
    pub fn set(&mut self, clear: u8) {
        self.value = Some(clear.min(10));
        self.delivered = false;
    }

    pub fn invalidate(&mut self) {
        self.value = None;
        self.delivered = false;
    }

    pub fn restart(&mut self) {
        self.delivered = false;
    }

    pub fn value(&self) -> Option<u8> {
        self.value
    }

    fn pending(&self) -> Option<u8> {
        self.value.filter(|_| !self.delivered)
    }
}

pub fn remote_opponent_event(event: &JudgeEvent) -> RemoteOpponentEvent {
    RemoteOpponentEvent {
        time_us: event.time_us,
        lane: event.lane,
        judge: event.judge,
        side: event.side,
        delta_us: event.delta_us,
        advances: event.advances,
        note_id: event.note_id,
    }
}

/// `opponent_begin` 以降の判定の保持と、判定スレッドへの渡し位置。
/// 渡し位置は自分のプレイ開始（`restart`）で先頭へ戻し、受け付けられなかった渡しは
/// 同じ位置から送り直す。
#[derive(Debug, Default)]
pub struct OpponentEventBuffer {
    events: Vec<JudgeEvent>,
    delivered: usize,
    clear_pending: bool,
}

impl OpponentEventBuffer {
    /// 保持を捨てる（`opponent_begin` の送り直し・`opponent_end`・切断）。
    /// 判定スレッドの未適用ぶんも次の渡しで捨てる。
    pub fn invalidate(&mut self) {
        self.events.clear();
        self.delivered = 0;
        self.clear_pending = true;
    }

    pub fn push(&mut self, mut events: Vec<JudgeEvent>) {
        let room = OPPONENT_EVENT_CAP.saturating_sub(self.events.len());
        events.truncate(room);
        self.events.extend(events);
    }

    /// 自分のプレイが始まった（クイックリトライを含む）。保持を先頭から渡し直す。
    pub fn restart(&mut self) {
        self.delivered = 0;
        self.clear_pending = false;
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// 次に渡す先頭の位置。
    pub fn delivered(&self) -> usize {
        self.delivered
    }

    /// 未送信ぶんをまとめて `send` に渡す。`send` が `false` を返したら位置を進めず、
    /// 次の呼び出しで同じ位置から渡し直す。渡すものがなければ `send` を呼ばない。
    pub fn deliver(&mut self, send: impl FnOnce(RemoteDelivery) -> bool) -> bool {
        let Some(delivery) = self.pending() else { return false };
        if !send(delivery) {
            return false;
        }
        self.mark_delivered();
        true
    }

    /// 次の渡しの内容。渡すものがなければ `None`。位置は進めない。
    fn pending(&self) -> Option<RemoteDelivery> {
        if !self.clear_pending && self.delivered >= self.events.len() {
            return None;
        }
        Some(RemoteDelivery {
            clear: self.clear_pending,
            events: self.events[self.delivered..].iter().map(remote_opponent_event).collect(),
            opponent_clear: None,
        })
    }

    /// `pending` の内容が受け付けられた。
    fn mark_delivered(&mut self) {
        self.delivered = self.events.len();
        self.clear_pending = false;
    }
}

/// 保持する `opponent_gauge` の上限。超えたぶんは捨てる。
pub const OPPONENT_GAUGE_CAP: usize = 20_000;

/// `opponent_begin` 以降のゲージの保持と、判定スレッドへの渡し位置（`OpponentEventBuffer` と同じ規則）。
#[derive(Debug, Default)]
pub struct OpponentGaugeBuffer {
    samples: Vec<RemoteGaugeSample>,
    delivered: usize,
    clear_pending: bool,
}

impl OpponentGaugeBuffer {
    pub fn invalidate(&mut self) {
        self.samples.clear();
        self.delivered = 0;
        self.clear_pending = true;
    }

    pub fn push(&mut self, sample: RemoteGaugeSample) {
        if self.samples.len() < OPPONENT_GAUGE_CAP {
            self.samples.push(sample);
        }
    }

    pub fn restart(&mut self) {
        self.delivered = 0;
        self.clear_pending = false;
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn delivered(&self) -> usize {
        self.delivered
    }

    /// `(clear, 未送信ぶん)`。渡すものがなければ `None`。
    fn pending(&self) -> Option<(bool, Vec<RemoteGaugeSample>)> {
        if !self.clear_pending && self.delivered >= self.samples.len() {
            return None;
        }
        Some((self.clear_pending, self.samples[self.delivered..].to_vec()))
    }

    fn mark_delivered(&mut self) {
        self.delivered = self.samples.len();
        self.clear_pending = false;
    }
}

const ALL_GAUGE_TYPES: [GaugeType; 9] = [
    GaugeType::AssistEasy,
    GaugeType::Easy,
    GaugeType::Normal,
    GaugeType::Hard,
    GaugeType::ExHard,
    GaugeType::Hazard,
    GaugeType::Class,
    GaugeType::ExClass,
    GaugeType::ExHardClass,
];

/// `PlayStart.gauge` / `Tick.gauge_type` の表記（`GaugeType::as_str`）から種類を引く。知らない表記は `None`。
pub fn gauge_type_from_str(name: &str) -> Option<GaugeType> {
    ALL_GAUGE_TYPES.into_iter().find(|gauge_type| gauge_type.as_str() == name)
}

/// `RenderSnapshot.gauge_type`（`GaugeType as i32`）から種類を引く。範囲外は `None`。
pub fn gauge_type_from_index(index: i32) -> Option<GaugeType> {
    usize::try_from(index).ok().and_then(|index| ALL_GAUGE_TYPES.get(index).copied())
}

/// 2P側表示の判断に使う、プレイ開始時点の状態。
#[derive(Debug, Clone, Copy)]
pub struct RemoteOpponentContext {
    /// `arm` 中。
    pub armed: bool,
    /// 設定 `battle_link_opponent_side`。
    pub enabled: bool,
    /// コース中。
    pub in_course: bool,
    /// 譜面そのもののキーモード。
    pub source_key_mode: KeyMode,
}

/// このプレイで相手を2P側へ表示するか（docs/battle.md 11.1）。
/// 対象は、`arm` 中・設定オン・通常のセッションの7鍵または5鍵のシングルプレイ。
/// すでに `apply_remote_opponent` を通ったオプション（G-BATTLE + `Remote`）も対象に数える。
pub fn remote_opponent_eligible(
    options: &PlayStartOptions,
    context: &RemoteOpponentContext,
) -> bool {
    let remote_target = options.battle_target.as_ref().is_some_and(BattleTarget::is_remote);
    let session_ok = match options.session_mode {
        SessionMode::Normal => true,
        SessionMode::GBattle => remote_target,
        _ => false,
    };
    context.armed
        && context.enabled
        && !context.in_course
        && matches!(context.source_key_mode, KeyMode::K5 | KeyMode::K7)
        && session_ok
        && (options.battle_target.is_none() || remote_target)
        && options.replay_player.is_none()
        && !options.autoplay
        && !options.key_mode_conversion.applies_to(context.source_key_mode)
        && !options.double_option.normalize_for_key_mode(context.source_key_mode).is_battle()
}

/// 対象のプレイなら、そのプレイに限りG-BATTLE表示と `Remote` の相手にする。
/// 対象外になった `Remote` の相手（`arm` の解除など）は外す。プロファイルは書き換えない。
/// 何度呼んでも結果は変わらない。対象なら true。
pub fn apply_remote_opponent(
    options: &mut PlayStartOptions,
    context: &RemoteOpponentContext,
) -> bool {
    if remote_opponent_eligible(options, context) {
        options.session_mode = SessionMode::GBattle;
        if options.battle_target.is_none() {
            options.battle_target = Some(BattleTarget::remote());
        }
        return true;
    }
    if options.battle_target.as_ref().is_some_and(BattleTarget::is_remote) {
        options.battle_target = None;
        if options.session_mode == SessionMode::GBattle {
            options.session_mode = SessionMode::Normal;
        }
    }
    false
}

/// CLIの `--arrange` と同じ表記（大文字小文字は区別しない）。
pub fn arrange_from_cli(value: &str) -> Option<ArrangeOption> {
    Some(match value.to_ascii_lowercase().as_str() {
        "off" => ArrangeOption::Normal,
        "mirror" => ArrangeOption::Mirror,
        "random" => ArrangeOption::Random,
        "r-random" => ArrangeOption::RRandom,
        "s-random" => ArrangeOption::SRandom,
        "spiral" => ArrangeOption::Spiral,
        "h-random" => ArrangeOption::HRandom,
        "all-scratch" => ArrangeOption::AllScratch,
        "random-ex" => ArrangeOption::RandomEx,
        "s-random-ex" => ArrangeOption::SRandomEx,
        "f-random" => ArrangeOption::FRandom,
        "mf-random" => ArrangeOption::MFRandom,
        _ => return None,
    })
}

/// `arrange_from_cli` の逆。
pub fn arrange_to_cli(option: ArrangeOption) -> &'static str {
    match option {
        ArrangeOption::Normal => "off",
        ArrangeOption::Mirror => "mirror",
        ArrangeOption::Random => "random",
        ArrangeOption::RRandom => "r-random",
        ArrangeOption::SRandom => "s-random",
        ArrangeOption::Spiral => "spiral",
        ArrangeOption::HRandom => "h-random",
        ArrangeOption::AllScratch => "all-scratch",
        ArrangeOption::RandomEx => "random-ex",
        ArrangeOption::SRandomEx => "s-random-ex",
        ArrangeOption::FRandom => "f-random",
        ArrangeOption::MFRandom => "mf-random",
    }
}

pub fn double_option_to_cli(option: crate::select_options::DoubleOption) -> &'static str {
    use crate::select_options::DoubleOption::*;
    match option {
        Off => "off",
        Flip => "flip",
        Battle => "battle",
        BattleAutoScratch => "battle-auto-scratch",
    }
}

/// `arm` のseedを開始オプションへ、CLIの `--seed` と同じ形で適用する。
pub fn apply_armed_seed(options: &mut PlayStartOptions, armed: &ArmedBattleSeed) {
    let (p1, p2) = armed.arrange_seeds();
    options.arrange_seed = Some(p1);
    options.arrange_seed_2p = Some(p2);
    options.bms_random_seed = Some(armed.bms_random_seed);
    // With an LR2 seed `#RANDOM` and RANDOM follow the LR2 resolver (docs/battle.md 20.4): the
    // existing LR2 path of the play session turns the lanes into BMZ seeds, so saves, replays
    // and retries keep working. Other options keep the seeds above.
    options.lr2_seed = armed.lr2_seed;
    options.random_trainer_seed = None;
    options.legacy_arrange_seed = false;
    if let Some(arrange) = armed.arrange {
        options.arrange = arrange;
    }
    // Both are decided by bms-battle; the layout is mirrored once the arrangement is known.
    options.side_mirror = armed.mirror;
    options.remote_opponent = armed.opponent.map(|opponent| RemoteOpponentLayout {
        arrange: opponent.arrange,
        mirror: opponent.mirror,
        seed: p1,
        seed_2p: p2,
    });
    // 両者で同じ配置になるよう、本体の既定値に固定する。
    options.s_random_scheme = crate::screens::play_session::SRandomScheme::from_correction(
        crate::config::profile_config::SRandomCorrectionConfig::default(),
    );
    // S-RANDOM with an LR2 seed is the battle S-RANDOM (docs/battle.md 23.5). The play session
    // falls back to the scheme above where it cannot lay it out (9K, a conversion, BATTLE).
    if armed.lr2_seed.is_some() && armed.arrange == Some(ArrangeOption::SRandom) {
        options.s_random_scheme = crate::screens::play_session::SRandomScheme::BattleLr2V1;
    }
    options.s_random_scheme_2p = None;
    options.h_random_threshold_ms =
        Some(crate::screens::play_session::DEFAULT_H_RANDOM_THRESHOLD_MS);
}

/// CLIの `--seed` が指定されていればそちらを優先し、`arm` は適用しない。適用したら true。
pub fn apply_armed_seed_unless_cli(
    options: &mut PlayStartOptions,
    armed: Option<&ArmedBattleSeed>,
    cli_seed: Option<u64>,
) -> bool {
    match armed {
        Some(armed) if cli_seed.is_none() => {
            apply_armed_seed(options, armed);
            true
        }
        _ => false,
    }
}

/// 実際に使った配置seedが `arm` のものか。
/// P2のseedは、そのプレイにP2の配置seedがある（DP・バトル）ときだけ比較する。
pub fn seeds_match_armed(
    armed: &ArmedBattleSeed,
    seed_p1: Option<i64>,
    seed_p2: Option<i64>,
) -> bool {
    let (p1, p2) = armed.arrange_seeds();
    seed_p1 == Some(p1) && seed_p2.is_none_or(|applied| applied == p2)
}

/// Whether the play was decided by `arm` (`play_start.armed`).
///
/// Without an LR2 seed: the applied option seeds are `arm`'s. With one (docs/battle.md 20.4):
/// the LR2 resolver was used and the arrangement is one it decides, that is OFF / MIRROR /
/// RANDOM of a single 5K / 7K / 9K play, or S-RANDOM laid out by the battle S-RANDOM
/// (docs/battle.md 23.5: the recorded scheme is `BattleLr2V1`, 5K / 7K only). Other options
/// (S-RANDOM of a 9K play ...) only take the branches from the LR2 seed and keep BMZ's own
/// layout, so the layouts of the players do not match.
pub fn play_is_armed(
    armed: &ArmedBattleSeed,
    applied: &crate::screens::play_session::AppliedArrange,
    seed_p1: Option<i64>,
    seed_p2: Option<i64>,
) -> bool {
    let Some(lr2_seed) = armed.lr2_seed else {
        return seeds_match_armed(armed, seed_p1, seed_p2);
    };
    let battle_srandom = applied.arrange == ArrangeOption::SRandom
        && applied.s_random_scheme == crate::screens::play_session::SRandomScheme::BattleLr2V1
        && matches!(applied.source_key_mode, Some(KeyMode::K5 | KeyMode::K7));
    applied.lr2_seed == Some(lr2_seed)
        && (battle_srandom
            || matches!(
                applied.arrange,
                ArrangeOption::Normal | ArrangeOption::Mirror | ArrangeOption::Random
            ))
        && !applied.double_option.is_battle()
        && matches!(applied.source_key_mode, Some(KeyMode::K5 | KeyMode::K7 | KeyMode::K9))
}

/// `PlayStart.lr2_seed`: the LR2 seed an `arm` gave and the play used for its branches.
pub fn play_lr2_seed(
    armed: Option<&ArmedBattleSeed>,
    applied: &crate::screens::play_session::AppliedArrange,
) -> Option<u32> {
    let lr2_seed = armed?.lr2_seed?;
    (applied.lr2_seed == Some(lr2_seed)).then_some(lr2_seed)
}

/// `PlayStart.seed` (P1 + P2 * 2^24)。
pub fn combined_seed(seed_p1: Option<i64>, seed_p2: Option<i64>) -> u64 {
    let p1 = seed_p1.unwrap_or(0) as u64 & 0xff_ffff;
    let p2 = seed_p2.unwrap_or(0) as u64 & 0xff_ffff;
    p1 + (p2 << 24)
}

// ---------------------------------------------------------------------------
// 相手の表示
// ---------------------------------------------------------------------------

/// 相手の現在のEXと、自分の `past_notes` 位置での相手のEX。
pub fn opponent_target(track: &PlayTrack, my_past_notes: u32) -> (u32, u32) {
    (track.ex_score(), track.ex_score_at(my_past_notes))
}

/// The value an opponent is compared by while playing (docs/battle.md 21.3): the own EX score now
/// minus the difference at the position both have reached, `p = min(own processed notes, the
/// opponent's judges that arrived)`. What has not arrived yet counts as equal to the own play, so a
/// late judgement no longer makes the opponent look behind.
///
/// Unchanged from the old rule (the opponent's EX score at the own position) when the opponent is
/// ahead, when it is settled (its result is in, or it left), and when `own` does not cover the
/// own position (the own judges are not known: nothing to subtract).
pub fn compared_ex(
    own: Option<&PlayTrack>,
    my_ex: u32,
    my_past_notes: u32,
    peer: &PlayTrack,
    settled: bool,
) -> u32 {
    let old = peer.ex_score_at(my_past_notes);
    let Some(own) = own.filter(|own| own.past_notes() >= my_past_notes) else { return old };
    if settled || peer.past_notes() >= my_past_notes {
        return old;
    }
    let p = peer.past_notes();
    my_ex.saturating_sub(own.ex_score_at(p)) + peer.ex_score_at(p)
}

/// Playのsnapshotへ相手のターゲット値と名前を設定する。`own` は自分の判定の列、`settled` は
/// 相手の結果が届いたか（[`compared_ex`]）。
pub fn apply_opponent_to_snapshot(
    opponent: &OpponentState,
    own: Option<&PlayTrack>,
    settled: bool,
    snapshot: &mut RenderSnapshot,
) {
    let (current, _) = opponent_target(&opponent.track, snapshot.past_notes);
    let projected =
        compared_ex(own, snapshot.ex_score, snapshot.past_notes, &opponent.track, settled);
    snapshot.target_ex_score = Some(current);
    snapshot.projected_target_ex_score = Some(projected);
    snapshot.resolved_target_name = Some(opponent.name.clone());
}

/// Resultのターゲットを、相手のその時点の最終EXスコアにする。
pub fn apply_opponent_to_result(
    opponent: &OpponentState,
    target_ex_score: &mut Option<u32>,
    target_name: &mut String,
) {
    *target_ex_score = Some(opponent.track.ex_score());
    target_name.clone_from(&opponent.name);
}

// ---------------------------------------------------------------------------
// 選曲・譜面
// ---------------------------------------------------------------------------

pub fn chart_info(
    sha256: &[u8; 32],
    md5: &[u8; 16],
    title: &str,
    subtitle: &str,
    artist: &str,
    key_mode: &str,
    play_level: &str,
) -> ChartInfo {
    ChartInfo {
        sha256: crate::storage::common::hash_to_hex(sha256),
        md5: crate::storage::common::hash_to_hex(md5),
        title: title.to_string(),
        subtitle: subtitle.to_string(),
        artist: artist.to_string(),
        key_mode: key_mode.to_ascii_lowercase(),
        level: play_level.trim().parse().ok(),
    }
}

pub fn chart_info_from_playable(chart: &PlayableChart) -> ChartInfo {
    chart_info(
        &chart.identity.file_sha256,
        &chart.identity.file_md5,
        &chart.metadata.title,
        &chart.metadata.subtitle,
        &chart.metadata.artist,
        chart.metadata.key_mode.as_str(),
        &chart.metadata.play_level,
    )
}

pub fn chart_info_from_list_item(chart: &crate::storage::library_db::ChartListItem) -> ChartInfo {
    chart_info(
        &chart.sha256,
        &chart.md5,
        &chart.title,
        &chart.subtitle,
        &chart.artist,
        &chart.mode,
        &chart.play_level,
    )
}

/// `sha256` の16進文字列を32バイトへ。不正なら None。
pub fn parse_sha256(hex: &str) -> Option<[u8; 32]> {
    crate::storage::common::hex_to_hash::<32>(hex).ok()
}

/// カーソルの譜面が `delay` 変わらなかったときに1回だけ true を返す。
/// 譜面以外の行（`None`）も1つの状態として扱う。
#[derive(Debug, Default)]
pub struct SelectDebounce {
    pending: Option<(Option<[u8; 32]>, Instant)>,
    last_sent: Option<Option<[u8; 32]>>,
}

impl SelectDebounce {
    pub fn observe(&mut self, key: Option<[u8; 32]>, now: Instant, delay: Duration) -> bool {
        if self.pending.as_ref().is_none_or(|(pending, _)| *pending != key) {
            self.pending = Some((key, now));
            return false;
        }
        let (_, since) = self.pending.expect("pending checked above");
        if self.last_sent == Some(key) || now.saturating_duration_since(since) < delay {
            return false;
        }
        self.last_sent = Some(key);
        true
    }

    /// 選曲画面を離れた・再接続した。次に安定した時点でもう一度送る。
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

// ---------------------------------------------------------------------------
// プレイ開始（配置譜面）
// ---------------------------------------------------------------------------

/// 配置後の譜面から `LayoutNote` を作る。`excluded_lanes` は表示専用レーン（G-BATTLEの相手側）。
/// 単ノーツ・LN始点・スクラッチフリーゾーンの代表だけを含め、地雷・不可視・ダミー・LN終点・
/// フリーゾーン内部のノーツは含めない。時刻昇順、同時刻はレーン昇順。
pub fn layout_notes(chart: &PlayableChart, excluded_lanes: &[bool; LANE_COUNT]) -> Vec<LayoutNote> {
    let long_end: HashMap<_, _> = chart
        .long_notes
        .iter()
        .map(|pair| ((pair.lane, pair.start_note_id), pair.end_time.0))
        .collect();
    let free_zone_inner: HashSet<_> = chart
        .metadata
        .free_zones
        .iter()
        .flat_map(|zone| zone.inner_notes.iter().copied())
        .collect();
    let mut notes = Vec::new();
    for (lane_index, lane_notes) in chart.lane_notes.iter().enumerate() {
        if excluded_lanes[lane_index] {
            continue;
        }
        for note in lane_notes {
            if free_zone_inner.contains(&note.id) {
                continue;
            }
            let (kind, end_time_us) = match note.kind {
                NoteKind::Tap | NoteKind::FreeZoneEnd => (0, 0),
                NoteKind::LongStart => match long_end.get(&(note.lane, note.id)) {
                    Some(end) if *end != 0 => (1, *end),
                    _ => (0, 0),
                },
                _ => continue,
            };
            notes.push(LayoutNote {
                id: note.id.0,
                time_us: note.time.0,
                lane: lane_index as u8,
                kind,
                end_time_us,
            });
        }
    }
    notes.sort_by_key(|note| (note.time_us, note.lane, note.id));
    notes
}

/// 表示に使うレーン数（notesのlaneの最大 + 1）。
pub fn lane_count(notes: &[LayoutNote]) -> u8 {
    notes.iter().map(|note| note.lane + 1).max().unwrap_or(0)
}

/// 使うレーンのうちスクラッチのレーン番号。
pub fn scratch_lanes(notes: &[LayoutNote]) -> Vec<u8> {
    [Lane::Scratch, Lane::Scratch2]
        .into_iter()
        .map(|lane| lane.index() as u8)
        .filter(|lane| notes.iter().any(|note| note.lane == *lane))
        .collect()
}

pub fn notes_layout_hash(notes: &[LayoutNote]) -> String {
    layout_hash(notes)
}

/// `PlayStart.lane_hash`（docs/battle-link-protocol.md 3.7節）。
pub fn notes_lane_hash(notes: &[LayoutNote]) -> String {
    lane_hash(notes)
}

/// `PlayStart.time_offset_us`（docs/battle.md 16.2）。0のときは送らない。
pub fn time_offset_us(chart: &PlayableChart) -> Option<i64> {
    let offset = chart.metadata.start_note_margin.0;
    (offset != 0).then_some(offset)
}

// ---------------------------------------------------------------------------
// 判定・tick・result
// ---------------------------------------------------------------------------

/// 判定の符号。0 PGREAT / 1 GREAT / 2 GOOD / 3 BAD / 4 POOR(見逃し) / 5 空POOR。
pub fn judge_code(judge: Judge) -> u8 {
    match judge {
        Judge::PGreat => 0,
        Judge::Great => 1,
        Judge::Good => 2,
        Judge::Bad => 3,
        Judge::Poor => 4,
        Judge::EmptyPoor => 5,
    }
}

/// 0 ちょうど / 1 FAST / 2 SLOW。
pub fn side_code(side: TimingSide, delta_us: i64) -> u8 {
    if delta_us == 0 {
        return 0;
    }
    match side {
        TimingSide::Fast => 1,
        TimingSide::Slow => 2,
    }
}

pub fn judge_event(sequence: u64, event: &JudgementEvent) -> JudgeEvent {
    JudgeEvent {
        seq: sequence,
        time_us: event.time.0,
        lane: event.lane.index() as u8,
        judge: judge_code(event.judge),
        side: side_code(event.side, event.delta.0),
        delta_us: event.delta.0,
        advances: event.advances_score,
        note_id: event.note_id.map(|id| id.0),
    }
}

/// `RenderSnapshot.skin_events` は毎フレーム同じ履歴を含みうるので、`sequence` で重複を除く。
#[derive(Debug, Default)]
pub struct JudgeSequencer {
    last_seen: Option<u64>,
}

impl JudgeSequencer {
    /// `play_start` で基準を初期化する。
    pub fn reset(&mut self) {
        self.last_seen = None;
    }

    /// 前回より新しい `Judgement` かつ `affects_score` のイベントだけを返す。
    /// G-BATTLEの相手側（`affects_score == false`）は含めない。
    pub fn extract(&mut self, events: &[SkinRuntimeEvent]) -> Vec<JudgeEvent> {
        let mut sent = Vec::new();
        let mut newest = self.last_seen;
        for event in events {
            if self.last_seen.is_some_and(|last| event.sequence <= last) {
                continue;
            }
            newest = newest.max(Some(event.sequence));
            if let SkinRuntimeEventKind::Judgement(judgement) = &event.kind
                && judgement.affects_score
            {
                sent.push(judge_event(event.sequence, judgement));
            }
        }
        self.last_seen = newest;
        sent
    }
}

/// 前回の送信から `TICK_INTERVAL` 以上たったときだけ true。
#[derive(Debug, Default)]
pub struct TickLimiter {
    last: Option<Instant>,
}

impl TickLimiter {
    pub fn due(&mut self, now: Instant) -> bool {
        if self.last.is_some_and(|last| now.saturating_duration_since(last) < TICK_INTERVAL) {
            return false;
        }
        self.last = Some(now);
        true
    }

    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// 押下中レーンのビット（bit n = lane n）。
pub fn pressed_keys(snapshot: &RenderSnapshot) -> u32 {
    snapshot
        .keyon_started_at
        .iter()
        .enumerate()
        .filter(|(_, started)| started.is_some())
        .fold(0, |keys, (lane, _)| keys | (1 << lane))
}

pub fn tick_from_snapshot(play_id: u64, snapshot: &RenderSnapshot) -> Tick {
    Tick {
        play_id,
        time_us: snapshot.time.0,
        ex: snapshot.ex_score,
        combo: snapshot.combo,
        max_combo: snapshot.max_combo,
        past_notes: snapshot.past_notes,
        gauge: snapshot.gauge,
        keys: pressed_keys(snapshot),
        gauge_type: gauge_type_from_index(snapshot.gauge_type)
            .map(|gauge_type| gauge_type.as_str().to_string()),
    }
}

/// Resultへ入るときの `result`。`counts` は FAST + SLOW を合算した符号0..=5の件数。
pub fn result_from_play(play_id: u64, result: &bmz_gameplay::result::PlayResult) -> LinkResult {
    let judges = &result.score.judges;
    let counts = [
        judges.fast_pgreat + judges.slow_pgreat,
        judges.fast_great + judges.slow_great,
        judges.fast_good + judges.slow_good,
        judges.fast_bad + judges.slow_bad,
        judges.fast_poor + judges.slow_poor,
        judges.fast_empty_poor + judges.slow_empty_poor,
    ];
    let ex = result.score.ex_score();
    LinkResult {
        play_id,
        ex,
        max_combo: result.score.max_combo,
        bp: counts[3] + counts[4] + counts[5],
        counts,
        clear: result.clear_type as u8,
        gauge: result.gauge_value,
        score_rate: if result.total_notes == 0 {
            0.0
        } else {
            (f64::from(ex) * 50.0 / f64::from(result.total_notes)) as f32
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bmz_core::ids::NoteId;
    use bmz_core::time::TimeUs;

    fn judgement(judge: Judge, affects_score: bool, advances: bool) -> JudgementEvent {
        JudgementEvent {
            note_id: Some(NoteId(7)),
            lane: Lane::Key3,
            judge,
            side: TimingSide::Slow,
            delta: TimeUs(1500),
            time: TimeUs(2_000_000),
            affects_score,
            advances_score: advances,
        }
    }

    fn judged(sequence: u64, event: JudgementEvent) -> SkinRuntimeEvent {
        SkinRuntimeEvent { sequence, kind: SkinRuntimeEventKind::Judgement(event) }
    }

    #[test]
    fn battle_link_judge_sequencer_dedupes_and_filters() {
        let mut sequencer = JudgeSequencer::default();
        let events = vec![
            judged(0, judgement(Judge::PGreat, true, true)),
            judged(1, judgement(Judge::Great, false, false)),
            judged(2, judgement(Judge::EmptyPoor, true, false)),
        ];
        let sent = sequencer.extract(&events);
        assert_eq!(
            sent.iter().map(|e| (e.seq, e.judge, e.advances)).collect::<Vec<_>>(),
            [(0, 0, true), (2, 5, false)]
        );
        assert!(sequencer.extract(&events).is_empty());
        sequencer.reset();
        assert_eq!(sequencer.extract(&events).len(), 2);
    }

    #[test]
    fn battle_link_opponent_target_ahead_behind_and_unreceived() {
        let mut track = PlayTrack::new(4);
        // 相手: PG GR PG の3件（EX 5）。自分の進行が1 / 2 / 4件のとき。
        track.append_at(0, &[0, 1, 0]);
        assert_eq!(opponent_target(&track, 1), (5, 2));
        assert_eq!(opponent_target(&track, 2), (5, 3));
        // 相手がまだ届いていない位置では、相手の現在値と比べる。
        assert_eq!(opponent_target(&track, 4), (5, 5));
        let empty = PlayTrack::new(4);
        assert_eq!(opponent_target(&empty, 3), (0, 0));
        let mut snapshot = RenderSnapshot { past_notes: 2, ..Default::default() };
        let opponent = OpponentState { name: "peer".into(), self_name: None, track };
        apply_opponent_to_snapshot(&opponent, None, false, &mut snapshot);
        assert_eq!(snapshot.target_ex_score, Some(5));
        assert_eq!(snapshot.projected_target_ex_score, Some(3));
        assert_eq!(snapshot.resolved_target_name.as_deref(), Some("peer"));
    }

    #[test]
    fn battle_link_select_debounce_waits_for_stability() {
        let mut select = SelectDebounce::default();
        let start = Instant::now();
        let delay = SELECT_DEBOUNCE;
        let (a, b) = (Some([1; 32]), Some([2; 32]));
        assert!(!select.observe(a, start, delay));
        assert!(!select.observe(a, start + Duration::from_millis(299), delay));
        assert!(!select.observe(b, start + Duration::from_millis(299), delay));
        assert!(!select.observe(b, start + Duration::from_millis(598), delay));
        assert!(select.observe(b, start + Duration::from_millis(599), delay));
        assert!(!select.observe(b, start + Duration::from_secs(5), delay));
        // 譜面以外の行（None）も安定したら1回送る。
        assert!(!select.observe(None, start + Duration::from_secs(6), delay));
        assert!(select.observe(None, start + Duration::from_secs(7), delay));
    }

    #[test]
    fn battle_link_state_applies_arm_and_opponent_commands() {
        let mut state = LinkState::default();
        assert!(
            state
                .apply_command(LinkCommand::Arm {
                    seed: 1,
                    bms_random_seed: 2,
                    arrange: Some("S-Random".into()),
                    mirror: false,
                    opponent: None,
                    lr2_seed: None,
                })
                .is_none()
        );
        assert_eq!(state.armed.as_ref().unwrap().arrange, Some(ArrangeOption::SRandom));
        state.apply_command(LinkCommand::OpponentBegin {
            name: "p".into(),
            total_notes: 3,
            self_name: None,
        });
        state.apply_command(LinkCommand::OpponentJudges {
            start_index: 0,
            codes: vec![0, 1],
            seat: None,
        });
        assert_eq!(state.opponent.as_ref().unwrap().track.ex_score(), 3);
        let query = LinkCommand::QueryChart { request_id: 9, sha256: "x".into(), md5: None };
        assert_eq!(state.apply_command(query.clone()), Some(query));
        state.apply_command(LinkCommand::Disarm);
        assert!(state.armed.is_none());
        state.apply_command(LinkCommand::OpponentEnd);
        assert!(state.opponent.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn battle_link_client_exchanges_hello_reconnects_and_closes_on_drop() {
        use tokio::net::TcpListener;
        use tokio_tungstenite::accept_async;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let client =
            BattleLinkClient::spawn_url(link_url(port), Duration::from_millis(50)).unwrap();
        assert_eq!(client.port(), port);
        let wait_inbound = |client: &BattleLinkClient| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(message) = client.try_recv() {
                    return message;
                }
                assert!(Instant::now() < deadline, "no message from the link task");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        // 1本目: hello を受け取り、コマンドを返す。切れたら再接続する。
        let (tcp, _) = listener.accept().await.unwrap();
        let mut server = accept_async(tcp).await.unwrap();
        let hello = server.next().await.unwrap().unwrap();
        let hello: LinkEvent = serde_json::from_str(hello.to_text().unwrap()).unwrap();
        assert_eq!(hello, hello_event());
        assert_eq!(tokio::task::block_in_place(|| wait_inbound(&client)), Inbound::Connected);
        let hello = serde_json::json!({"type": "hello", "protocol": PROTOCOL, "app": "bmz-battle",
            "version": "0"});
        server.send(Message::Text(hello.to_string())).await.unwrap();
        server.send(Message::Text(r#"{"type":"disarm"}"#.into())).await.unwrap();
        assert_eq!(
            tokio::task::block_in_place(|| wait_inbound(&client)),
            Inbound::Command(LinkCommand::Disarm)
        );
        client.send(LinkEvent::Scene { scene: "select".into() });
        let scene = server.next().await.unwrap().unwrap();
        assert!(scene.to_text().unwrap().contains(r#""scene":"select""#));
        drop(server);
        assert_eq!(tokio::task::block_in_place(|| wait_inbound(&client)), Inbound::Disconnected);
        let (tcp, _) = listener.accept().await.unwrap();
        let mut server = accept_async(tcp).await.unwrap();
        assert!(server.next().await.unwrap().is_ok());
        assert_eq!(tokio::task::block_in_place(|| wait_inbound(&client)), Inbound::Connected);
        // 無効化（drop）で切断する。
        drop(client);
        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match server.next().await {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    Some(Ok(_)) => {}
                }
            }
        })
        .await;
        assert!(closed.is_ok(), "link was not closed after the client was dropped");
    }

    #[test]
    fn battle_link_armed_seed_applies_like_cli_seed() {
        let armed = ArmedBattleSeed {
            seed: 0xcdef_0012_3456,
            bms_random_seed: 99,
            arrange: Some(ArrangeOption::Mirror),
            mirror: false,
            opponent: None,
            lr2_seed: None,
        };
        let mut options = PlayStartOptions { random_trainer_seed: Some(5), ..Default::default() };
        assert!(apply_armed_seed_unless_cli(&mut options, Some(&armed), None));
        assert_eq!(options.arrange_seed, Some(0x12_3456));
        assert_eq!(options.arrange_seed_2p, Some(0xcd_ef00));
        assert_eq!(options.bms_random_seed, Some(99));
        assert_eq!(options.random_trainer_seed, None);
        assert_eq!(options.arrange, ArrangeOption::Mirror);
        let mut untouched = PlayStartOptions::default();
        assert!(!apply_armed_seed_unless_cli(&mut untouched, Some(&armed), Some(1)));
        assert!(!apply_armed_seed_unless_cli(&mut untouched, None, None));
        assert_eq!(untouched.arrange_seed, None);
    }

    #[test]
    fn battle_link_arm_keeps_an_lr2_seed_only_inside_its_range() {
        let arm = |lr2_seed| LinkCommand::Arm {
            seed: 1,
            bms_random_seed: 2,
            arrange: None,
            mirror: false,
            opponent: None,
            lr2_seed,
        };
        let mut state = LinkState::default();
        for ok in [1, 2179, 32766] {
            state.apply_command(arm(Some(ok)));
            assert_eq!(state.armed.as_ref().unwrap().lr2_seed, Some(ok));
        }
        // Out of range: the `arm` stands, as a plain seed `arm`.
        for bad in [0, 32767, u32::MAX] {
            state.apply_command(arm(Some(bad)));
            let armed = state.armed.as_ref().expect("still armed");
            assert_eq!(armed.lr2_seed, None, "{bad}");
            assert_eq!(armed.seed, 1);
        }
        state.apply_command(arm(None));
        assert_eq!(state.armed.as_ref().unwrap().lr2_seed, None);
    }

    #[test]
    fn battle_link_armed_lr2_seed_goes_to_the_play_start_options() {
        let armed = ArmedBattleSeed {
            seed: 0x0102_0304_0506,
            bms_random_seed: 7,
            arrange: Some(ArrangeOption::Random),
            mirror: true,
            opponent: None,
            lr2_seed: Some(2179),
        };
        let mut options = PlayStartOptions::default();
        apply_armed_seed(&mut options, &armed);
        assert_eq!(options.lr2_seed, Some(2179));
        assert!(options.side_mirror);
        // Without one the options keep no LR2 seed.
        let mut plain = PlayStartOptions { lr2_seed: Some(5), ..Default::default() };
        apply_armed_seed(&mut plain, &ArmedBattleSeed { lr2_seed: None, ..armed });
        assert_eq!(plain.lr2_seed, None);
    }

    #[test]
    fn battle_link_play_is_armed_by_lr2_seed_for_off_mirror_and_random_only() {
        use crate::screens::play_session::AppliedArrange;
        let armed = ArmedBattleSeed {
            seed: 1,
            bms_random_seed: 2,
            arrange: None,
            mirror: false,
            opponent: None,
            lr2_seed: Some(2179),
        };
        let applied = |arrange, lr2_seed| AppliedArrange {
            arrange,
            lr2_seed,
            source_key_mode: Some(KeyMode::K7),
            ..Default::default()
        };
        // The applied seeds are BMZ's own conversion of the LR2 lanes, not `arm`'s.
        let (p1, p2) = (Some(123), None);
        for arrange in [ArrangeOption::Normal, ArrangeOption::Mirror, ArrangeOption::Random] {
            assert!(play_is_armed(&armed, &applied(arrange, Some(2179)), p1, p2), "{arrange:?}");
        }
        for arrange in [ArrangeOption::SRandom, ArrangeOption::RRandom, ArrangeOption::HRandom] {
            assert!(!play_is_armed(&armed, &applied(arrange, Some(2179)), p1, p2), "{arrange:?}");
        }
        // The resolver was not used (not a BMS chart) or used another seed.
        assert!(!play_is_armed(&armed, &applied(ArrangeOption::Random, None), p1, p2));
        assert!(!play_is_armed(&armed, &applied(ArrangeOption::Random, Some(1)), p1, p2));
        let dp = AppliedArrange {
            source_key_mode: Some(KeyMode::K14),
            ..applied(ArrangeOption::Random, Some(2179))
        };
        assert!(!play_is_armed(&armed, &dp, p1, p2));
        assert_eq!(
            play_lr2_seed(Some(&armed), &applied(ArrangeOption::SRandom, Some(2179))),
            Some(2179)
        );
        assert_eq!(play_lr2_seed(Some(&armed), &applied(ArrangeOption::Random, None)), None);
        assert_eq!(play_lr2_seed(None, &applied(ArrangeOption::Random, Some(2179))), None);
        // Without an LR2 seed the applied seeds decide, as before.
        let seeded = ArmedBattleSeed { lr2_seed: None, ..armed };
        let (p1, p2) = seeded.arrange_seeds();
        assert!(play_is_armed(&seeded, &applied(ArrangeOption::SRandom, None), Some(p1), Some(p2)));
        assert!(!play_is_armed(
            &seeded,
            &applied(ArrangeOption::SRandom, None),
            Some(p1 + 1),
            None
        ));
    }

    #[test]
    fn battle_link_seeds_match_armed_ignores_absent_p2_seed() {
        let armed = ArmedBattleSeed {
            seed: 0xabcd_ef12_3456,
            bms_random_seed: 1,
            arrange: Some(ArrangeOption::SRandom),
            mirror: false,
            opponent: None,
            lr2_seed: None,
        };
        // SP: P2のseedが無くてもP1が一致すれば armed。
        assert!(seeds_match_armed(&armed, Some(0x12_3456), None));
        assert!(!seeds_match_armed(&armed, Some(0x12_3457), None));
        assert!(!seeds_match_armed(&armed, None, None));
        // DP / バトル: P2のseedがあれば一致を要求する。
        assert!(seeds_match_armed(&armed, Some(0x12_3456), Some(0xab_cdef)));
        assert!(!seeds_match_armed(&armed, Some(0x12_3456), Some(0xab_cdee)));
        assert!(!seeds_match_armed(&armed, Some(0x12_3456), Some(0)));
    }
}

#[cfg(test)]
mod acceptance_tests;
#[cfg(test)]
mod cross_player_acceptance_tests;
#[cfg(test)]
mod delay_tests;
#[cfg(test)]
mod gauge_acceptance_tests;
#[cfg(test)]
mod names_acceptance_tests;
#[cfg(test)]
mod opponent_result_acceptance_tests;
#[cfg(test)]
mod remote_gauge_tests;
#[cfg(test)]
mod remote_opponent_acceptance_tests;
#[cfg(test)]
mod remote_opponent_tests;
#[cfg(test)]
mod side_mirror_acceptance_tests;
#[cfg(test)]
mod start_hold_acceptance_tests;
#[cfg(test)]
mod start_hold_tests;
