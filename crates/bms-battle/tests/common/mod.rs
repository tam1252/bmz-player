//! Shared helpers for the in-process end-to-end tests: one relay, two bms-battle apps on port 0,
//! hand-written fake BMZ link clients and UI clients. Every wait has a timeout.
#![allow(dead_code)]

pub mod arena;
pub mod tunnel;

use bms_battle::ServerHandle;
use bms_battle::server::{self, AppOptions};
use bms_battle::session::SessionParams;
use bms_battle_proto::{
    ChartInfo, JudgeEvent, LayoutNote, LinkEvent, PROTOCOL, PlayResult, PlayStart, layout_hash,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

pub const WAIT: Duration = Duration::from_secs(5);

pub type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn connect_ws(url: &str) -> Ws {
    let (ws, _) = timeout(WAIT, connect_async(url))
        .await
        .expect("connect timed out")
        .expect("connect failed");
    ws
}

pub fn chart() -> ChartInfo {
    ChartInfo {
        sha256: "ab".repeat(32),
        md5: String::new(),
        title: "Song A".to_string(),
        subtitle: String::new(),
        artist: "Artist".to_string(),
        key_mode: "7k".to_string(),
        level: Some(12),
    }
}

pub fn chart_json() -> Value {
    serde_json::to_value(chart()).expect("chart json")
}

pub fn notes(count: u32) -> Vec<LayoutNote> {
    (0..count)
        .map(|i| LayoutNote {
            id: i,
            time_us: 1_000_000 + i64::from(i) * 250_000,
            lane: (i % 7 + 1) as u8,
            kind: 0,
            end_time_us: 0,
        })
        .collect()
}

pub fn play_start(play_id: u64, total: u32) -> PlayStart {
    let notes = notes(total);
    PlayStart {
        play_id,
        chart: chart(),
        total_notes: total,
        arrange: "off".to_string(),
        arrange_2p: "off".to_string(),
        double_option: "off".to_string(),
        seed: 0,
        armed: true,
        ln_policy: "ln".to_string(),
        rule_mode: "normal".to_string(),
        gauge: "normal".to_string(),
        end_time_us: 3_000_000,
        lane_count: 8,
        scratch_lanes: vec![0],
        layout_hash: layout_hash(&notes),
        lane_hash: None,
        time_offset_us: None,
        mirror: false,
        lr2_seed: None,
        notes,
    }
}

fn ex_of(code: u8) -> u32 {
    match code {
        0 => 2,
        1 => 1,
        _ => 0,
    }
}

/// A hand-written BMZ: a client of `/link` that speaks the BMZ side of the protocol.
pub struct FakeBmz {
    ws: Ws,
    buffered: VecDeque<Value>,
    /// `caps` sent in `hello`. Empty by default: the fake BMZ takes the legacy start path
    /// (section 14 is off). A test that wants the held start sets `"start_hold"` with `set_caps`.
    pub caps: Vec<String>,
    /// `engine` sent in `hello` (None: the field is left out, as an older BMZ does).
    pub engine: Option<String>,
}

impl FakeBmz {
    pub async fn connect(port: u16) -> FakeBmz {
        let ws = connect_ws(&format!("ws://127.0.0.1:{port}/link")).await;
        FakeBmz { ws, buffered: VecDeque::new(), caps: Vec::new(), engine: None }
    }

    /// Sends a text frame that is not a link event (for the frames that cannot be read).
    pub async fn send_raw(&mut self, text: &str) {
        timeout(WAIT, self.ws.send(Message::Text(text.to_string())))
            .await
            .expect("send timed out")
            .expect("send failed");
    }

    /// Sets the capabilities this fake BMZ announces in its next `hello` (see `open_select`).
    pub fn set_caps(&mut self, caps: &[&str]) {
        self.caps = caps.iter().map(|c| (*c).to_string()).collect();
    }

    pub async fn send(&mut self, event: &LinkEvent) {
        let text = serde_json::to_string(event).expect("serialize link event");
        timeout(WAIT, self.ws.send(Message::Text(text)))
            .await
            .expect("send timed out")
            .expect("send failed");
    }

    /// Sends the opening messages a BMZ sends: hello, scene and the selected chart.
    pub async fn open_select(&mut self, selected: Option<ChartInfo>) {
        self.send(&LinkEvent::Hello {
            protocol: PROTOCOL,
            app: "bmz-player".to_string(),
            version: "test".to_string(),
            caps: self.caps.clone(),
            player_name: None,
            engine: self.engine.clone(),
        })
        .await;
        self.send(&LinkEvent::Scene { scene: "select".to_string() }).await;
        self.send(&LinkEvent::Select { chart: selected }).await;
    }

    async fn next_frame(&mut self) -> Value {
        loop {
            let frame = timeout(WAIT, self.ws.next())
                .await
                .expect("no link command within 5 s")
                .expect("link closed")
                .expect("link error");
            match frame {
                Message::Text(text) => {
                    return serde_json::from_str(&text).expect("link command is JSON");
                }
                Message::Ping(_) | Message::Pong(_) => continue,
                other => panic!("unexpected link frame {other:?}"),
            }
        }
    }

    /// The next command of type `ty`. Other commands read on the way are kept for later calls.
    pub async fn expect_type(&mut self, ty: &str) -> Value {
        if let Some(pos) = self.buffered.iter().position(|v| v["type"] == ty) {
            return self.buffered.remove(pos).expect("position is valid");
        }
        loop {
            let value = self.next_frame().await;
            if value["type"] == ty {
                return value;
            }
            self.buffered.push_back(value);
        }
    }

    /// All commands received within `dur` (kept in the buffer too).
    pub async fn collect_for(&mut self, dur: Duration) -> Vec<Value> {
        let deadline = Instant::now() + dur;
        let mut out = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match timeout(left, self.ws.next()).await {
                Err(_) | Ok(None) => break,
                Ok(Some(Ok(Message::Text(text)))) => {
                    out.push(serde_json::from_str(&text).expect("link command is JSON"));
                }
                Ok(Some(Ok(_))) => continue,
                Ok(Some(Err(err))) => panic!("link error: {err}"),
            }
        }
        self.buffered.extend(out.iter().cloned());
        out
    }

    /// Every command already buffered and every command received within `dur`, in arrival
    /// order. The buffer is emptied.
    pub async fn take_all_for(&mut self, dur: Duration) -> Vec<Value> {
        let mut out: Vec<Value> = self.buffered.drain(..).collect();
        out.extend(self.collect_for(dur).await);
        self.buffered.clear();
        out
    }

    /// Answers the next `query_chart` with `available`. Returns the request id.
    pub async fn answer_query(&mut self, available: bool) -> u64 {
        let query = self.expect_type("query_chart").await;
        let request_id = query["request_id"].as_u64().expect("request_id");
        let sha256 = query["sha256"].as_str().expect("sha256").to_string();
        self.send(&LinkEvent::ChartStatus { request_id, sha256, available }).await;
        request_id
    }

    /// Takes the next `start_chart` and answers it with `ok: true`. Returns the command.
    pub async fn accept_start(&mut self) -> Value {
        let start = self.expect_type("start_chart").await;
        let request_id = start["request_id"].as_u64().expect("request_id");
        self.send(&LinkEvent::StartResult { request_id, ok: true, error: None }).await;
        start
    }

    /// Plays one whole round on this BMZ after `accept_start`: play_start, judges (advancing
    /// codes plus one non-advancing empty POOR), play_end (finished) and result, then `scene: result`.
    /// `codes` are the advancing judgements (0..=4). Returns the expected EX score.
    pub async fn play_body(&mut self, play_id: u64, codes: &[u8]) -> u32 {
        self.play_body_with_clear(play_id, codes, 5).await
    }

    /// `play_body` with the clear lamp (0..=10) reported in `result`.
    pub async fn play_body_with_clear(&mut self, play_id: u64, codes: &[u8], clear: u8) -> u32 {
        let total = codes.len() as u32;
        self.send(&LinkEvent::PlayStart(play_start(play_id, total))).await;

        let mut events: Vec<JudgeEvent> = codes
            .iter()
            .enumerate()
            .map(|(i, &code)| JudgeEvent {
                seq: i as u64 + 1,
                time_us: 1_000_000 + i as i64 * 250_000,
                lane: (i % 7 + 1) as u8,
                judge: code,
                side: 0,
                delta_us: 0,
                advances: true,
                note_id: Some(i as u32),
            })
            .collect();
        events.push(JudgeEvent {
            seq: 999,
            time_us: 1_500_000,
            lane: 1,
            judge: 5,
            side: 0,
            delta_us: 0,
            advances: false,
            note_id: None,
        });
        self.send(&LinkEvent::Judges { play_id, events }).await;

        let ex: u32 = codes.iter().map(|&c| ex_of(c)).sum();
        let mut counts = [0_u32; 6];
        for &code in codes {
            counts[usize::from(code)] += 1;
        }
        counts[5] = 1;
        let bp = counts[3] + counts[4] + counts[5];
        self.send(&LinkEvent::PlayEnd { play_id, reason: "finished".to_string() }).await;
        self.send(&LinkEvent::Result(PlayResult {
            play_id,
            ex,
            max_combo: codes.len() as u32,
            bp,
            counts,
            clear,
            gauge: 60.0,
            score_rate: 50.0,
        }))
        .await;
        self.send(&LinkEvent::Scene { scene: "result".to_string() }).await;
        ex
    }

    /// `accept_start` followed by `play_body`.
    pub async fn play_out(&mut self, play_id: u64, codes: &[u8]) -> u32 {
        self.accept_start().await;
        self.play_body(play_id, codes).await
    }

    /// Opponent judge codes received so far (`opponent_begin` total and the codes of every
    /// `opponent_judges` until `want` codes arrived). Asserts that nothing more arrives.
    pub async fn opponent_codes(&mut self, want: usize) -> (u32, Vec<u8>) {
        let begin = self.expect_type("opponent_begin").await;
        let total = begin["total_notes"].as_u64().expect("total_notes") as u32;
        let mut codes = Vec::new();
        while codes.len() < want {
            let judges = self.expect_type("opponent_judges").await;
            let start_index = judges["start_index"].as_u64().expect("start_index") as usize;
            assert_eq!(start_index, codes.len(), "opponent_judges must be contiguous");
            for code in judges["codes"].as_array().expect("codes") {
                codes.push(code.as_u64().expect("code") as u8);
            }
        }
        let extra = self.collect_for(Duration::from_millis(150)).await;
        let extra_codes: Vec<&Value> =
            extra.iter().filter(|v| v["type"] == "opponent_judges").collect();
        assert!(
            extra_codes.is_empty(),
            "more opponent_judges than the peer played: {extra_codes:?}"
        );
        (total, codes)
    }
}

/// A UI client of `/ui` that keeps the latest state snapshot.
pub struct Ui {
    ws: Ws,
    pub state: Value,
}

impl Ui {
    pub async fn connect(port: u16) -> Ui {
        let mut ui =
            Ui { ws: connect_ws(&format!("ws://127.0.0.1:{port}/ui")).await, state: Value::Null };
        ui.wait_for("first state", |s| !s.is_null()).await;
        ui
    }

    pub async fn send(&mut self, command: Value) {
        timeout(WAIT, self.ws.send(Message::Text(command.to_string())))
            .await
            .expect("send timed out")
            .expect("send failed");
    }

    /// Waits until a state snapshot satisfies `pred` (the latest snapshot is checked first).
    pub async fn wait_for(&mut self, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        self.wait_for_within(WAIT, what, pred).await
    }

    pub async fn wait_for_within(
        &mut self,
        limit: Duration,
        what: &str,
        pred: impl Fn(&Value) -> bool,
    ) -> Value {
        if pred(&self.state) {
            return self.state.clone();
        }
        let deadline = Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let frame = match timeout(left, self.ws.next()).await {
                Ok(frame) => frame,
                Err(_) => panic!("timed out waiting for {what}; last state: {}", self.state),
            };
            match frame {
                Some(Ok(Message::Text(text))) => {
                    let value: Value = serde_json::from_str(&text).expect("ui message is JSON");
                    if value["type"] == "state" {
                        self.state = value;
                        if pred(&self.state) {
                            return self.state.clone();
                        }
                    }
                }
                Some(Ok(_)) => continue,
                other => panic!("ui connection ended while waiting for {what}: {other:?}"),
            }
        }
    }

    /// Every state snapshot received within `dur` (the latest is kept in `state`).
    pub async fn observe(&mut self, dur: Duration) -> Vec<Value> {
        let deadline = Instant::now() + dur;
        let mut out = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match timeout(left, self.ws.next()).await {
                Err(_) | Ok(None) => break,
                Ok(Some(Ok(Message::Text(text)))) => {
                    let value: Value = serde_json::from_str(&text).expect("ui message is JSON");
                    if value["type"] == "state" {
                        self.state = value.clone();
                        out.push(value);
                    }
                }
                Ok(Some(Ok(_))) => continue,
                Ok(Some(Err(err))) => panic!("ui error: {err}"),
            }
        }
        out
    }
}

pub fn phase(state: &Value) -> &str {
    state["room"]["round"]["phase"].as_str().unwrap_or("")
}

pub async fn start_relay() -> ServerHandle {
    bms_battle::relay::start("127.0.0.1:0".parse().expect("addr")).await.expect("start relay")
}

/// One bms-battle instance: its server, a UI client and a fake BMZ.
pub struct App {
    pub server: ServerHandle,
    pub ui: Ui,
    pub bmz: FakeBmz,
}

impl App {
    pub async fn start(go_delay_ms: u32) -> App {
        let mut options = AppOptions::new(0);
        options.session = SessionParams { go_delay_ms, ..SessionParams::default() };
        let server = server::start_app(options).await.expect("start app");
        let port = server.addr().port();
        let ui = Ui::connect(port).await;
        let bmz = FakeBmz::connect(port).await;
        App { server, ui, bmz }
    }

    pub fn port(&self) -> u16 {
        self.server.addr().port()
    }

    pub async fn shutdown(self) {
        let App { server, ui, bmz } = self;
        drop(ui);
        drop(bmz);
        server.shutdown().await;
    }
}

/// One bms-battle instance without a fake BMZ (for tests that attach a sim to `/link`).
pub struct Server {
    pub handle: ServerHandle,
    pub ui: Ui,
}

pub async fn start_server(go_delay_ms: u32) -> Server {
    let mut options = AppOptions::new(0);
    options.session = SessionParams { go_delay_ms, ..SessionParams::default() };
    let handle = server::start_app(options).await.expect("start app");
    let ui = Ui::connect(handle.addr().port()).await;
    Server { handle, ui }
}

/// Sets the name and relay URL through a UI connection.
pub async fn configure(ui: &mut Ui, name: &str, relay_url: &str) {
    // The older tests drive every step by hand; they turn the automatic steps off (docs/battle.md 19.4).
    ui.send(
        json!({"type": "set_config", "name": name, "relay_url": relay_url, "auto_flow": false}),
    )
    .await;
}

/// Host creates a room, guest joins it. Returns the room code once both UIs show the pair.
pub async fn form_room(host: &mut Ui, guest: &mut Ui, relay_url: &str) -> String {
    configure(host, "host", relay_url).await;
    host.send(json!({"type": "create_room"})).await;
    let state = host.wait_for("room code", |s| s["room"]["code"].is_string()).await;
    let code = state["room"]["code"].as_str().expect("code").to_string();

    configure(guest, "guest", relay_url).await;
    guest.send(json!({"type": "join_room", "code": code})).await;
    host.wait_for("guest joined", |s| s["room"]["peer"]["name"] == "guest").await;
    guest.wait_for("guest in room", |s| s["room"]["peer"]["name"] == "host").await;
    code
}
