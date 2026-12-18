//! Battle Link とappの接続（docs/battle.md 4節）。window threadだけで動き、
//! 通信はタスクへの `try_send` と毎フレームの `try_recv` だけで行う。
use super::*;
use crate::battle_link::{
    ArenaState, ArmedBattleSeed, BattleLinkClient, Inbound, JudgeSequencer, LinkState,
    MAX_INBOUND_PER_FRAME, OpponentState, ReadyGate, SELECT_DEBOUNCE, SelectDebounce, TickLimiter,
};
use bms_battle_proto::{JudgeEvent, LinkCommand, LinkEvent, PlayStart, PlayTrack};

/// ポート変更が止まってから接続し直すまでの待ち（DragValueの操作中に張り直さない）。
const PORT_SETTLE: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct BattleLinkRuntime {
    client: Option<BattleLinkClient>,
    connected: bool,
    pending_port: Option<(u16, Instant)>,
    link: LinkState,
    scene_sent: Option<&'static str>,
    select: SelectDebounce,
    next_play_id: u64,
    current_play: Option<u64>,
    /// `finished` で終えたプレイ。Resultへ入るときの `result` に使う。
    finished_play: Option<u64>,
    judges: JudgeSequencer,
    tick: TickLimiter,
    /// The own judge track of the play, built from the judges that are taken out of the snapshot to
    /// be sent (docs/battle.md 21.3). Not touched by the judging thread.
    own_track: PlayTrack,
    /// Commands that need the app (`query_chart`, `start_chart`), taken in by [`Self::intake`] and
    /// handled by `poll_battle_link`.
    deferred: Vec<LinkCommand>,
    /// 進行中のプレイが、相手を2P側へ `Remote` で表示するプレイか（docs/battle.md 11.3）。
    remote_play: bool,
    /// The arrangement option last sent as `options` on this connection (docs/battle.md 17.3).
    options_sent: Option<crate::select_options::ArrangeOption>,
}

impl BattleLinkRuntime {
    /// Sends `options` when the connection is new or the selected arrangement option changed
    /// since the last one sent on this connection. Does nothing while disconnected.
    pub(super) fn publish_options(&mut self, arrange: crate::select_options::ArrangeOption) {
        if !self.connected || self.options_sent == Some(arrange) {
            return;
        }
        self.options_sent = Some(arrange);
        self.send(LinkEvent::Options {
            arrange: crate::battle_link::arrange_to_cli(arrange).to_string(),
        });
    }

    pub(super) fn armed(&self) -> Option<&ArmedBattleSeed> {
        self.link.armed.as_ref()
    }

    pub(super) fn opponent(&self) -> Option<&OpponentState> {
        self.link.opponent.as_ref()
    }

    /// The arena (3 or more players), from `arena_begin` until the Result is left.
    pub(super) fn arena(&self) -> Option<&ArenaState> {
        self.link.arena.as_ref()
    }

    /// 相手の表示中にスキンへ渡す自分の名前（docs/battle.md 15.3）。アリーナでは
    /// `arena_begin` の `self_name`（docs/battle-arena.md 3）。
    pub(super) fn self_name(&self) -> Option<&str> {
        self.opponent()
            .and_then(|opponent| opponent.self_name.as_deref())
            .or_else(|| self.arena().and_then(|arena| arena.self_name.as_deref()))
    }

    /// READYへ入る条件がほかにすべて揃った。開始待ちなら待たせ、`start_ready` を1回送る。
    /// 進んでよければ true（docs/battle.md 14.2）。
    pub(super) fn ready_gate_open(&mut self, now: Instant) -> bool {
        match self.link.start_hold.at_ready_gate(now) {
            ReadyGate::Proceed => true,
            ReadyGate::Hold { send_ready } => {
                if let Some(request_id) = send_ready {
                    tracing::info!(request_id, "battle link: start_ready sent");
                    self.send(LinkEvent::StartReady { request_id });
                }
                false
            }
        }
    }

    /// `release_start` による解除済みか（START / SELECTを押していてもREADYへ進む）。
    pub(super) fn start_hold_forces_ready(&self) -> bool {
        self.link.start_hold.forces_ready()
    }

    /// 解除後の、READYから譜面時刻0までの長さ（マイクロ秒）。
    pub(super) fn start_hold_lead_us(&self) -> Option<i64> {
        self.link.start_hold.lead_us()
    }

    /// The lead that is left at `now` for a released start (docs/battle.md 21.2).
    pub(super) fn start_hold_lead_us_at(&self, now: Instant) -> Option<i64> {
        self.link.start_hold.lead_us_at(now)
    }

    /// READYへ進んだ、またはプレイの開始に失敗した。
    pub(super) fn finish_start_hold(&mut self) {
        self.link.start_hold.finish();
    }

    /// Takes in the messages of the task, at most `MAX_INBOUND_PER_FRAME` (docs/battle.md 21.2). It
    /// runs early in the frame, before the play snapshot is made, so what arrived is used in the same
    /// frame. Only the state is updated here; the commands the app has to act on wait in
    /// `deferred`.
    pub(super) fn intake(&mut self) {
        let mut received = 0;
        while received < MAX_INBOUND_PER_FRAME
            && let Some(message) = self.client.as_ref().and_then(|c| c.try_recv())
        {
            received += 1;
            match message {
                Inbound::Connected => {
                    self.connected = true;
                    self.scene_sent = None;
                    self.options_sent = None;
                    self.select.reset();
                }
                Inbound::Disconnected => self.on_disconnected(),
                Inbound::Command(command) => {
                    if let Some(command) = self.link.apply_command(command) {
                        self.deferred.push(command);
                    }
                }
                Inbound::ReleaseStart { lead_ms, received_at } => {
                    self.link.apply_release_start(lead_ms, received_at);
                }
            }
        }
    }

    fn send(&self, event: LinkEvent) {
        if self.connected
            && let Some(client) = &self.client
        {
            client.send(event);
        }
    }

    /// 無効化・ポート変更・切断。接続を閉じ、`arm` と相手の表示を解除する。
    fn stop(&mut self) {
        self.client = None;
        self.pending_port = None;
        self.on_disconnected();
    }

    fn on_disconnected(&mut self) {
        self.connected = false;
        self.link.reset();
        self.scene_sent = None;
        self.options_sent = None;
        self.select.reset();
        self.current_play = None;
        self.finished_play = None;
    }

    /// consumeしたPlayのsnapshotに相手のターゲットを設定し、新しい判定と `tick` を送る。
    /// The own judges of this snapshot go into the own track first: the comparison with the
    /// opponent needs the own EX score at the position both have reached (docs/battle.md 21.3).
    pub(super) fn observe_play_frame(&mut self, snapshot: &mut RenderSnapshot) {
        let events = self.take_own_judges(snapshot);
        self.apply_opponent(snapshot);
        self.send_own(snapshot, events, true);
    }

    /// 終了演出中のsnapshot。ターゲット表示と、残っている判定の送信だけを行う。
    pub(super) fn observe_play_ending(&mut self, snapshot: &mut RenderSnapshot) {
        let events = self.take_own_judges(snapshot);
        self.apply_opponent(snapshot);
        self.send_own(snapshot, events, false);
    }

    fn apply_opponent(&self, snapshot: &mut RenderSnapshot) {
        if let Some(opponent) = self.opponent() {
            let settled = self.link.opponent_clear.value().is_some();
            crate::battle_link::apply_opponent_to_snapshot(
                opponent,
                Some(&self.own_track),
                settled,
                snapshot,
            );
        }
        self.apply_arena(snapshot);
    }

    /// Ranking and rival of the arena, into the target values and the snapshot's arena
    /// (docs/battle-arena.md 2.3, 2.4, 3). Also used for the READY snapshot before the play runs.
    pub(super) fn apply_arena(&self, snapshot: &mut RenderSnapshot) {
        if let Some(arena) = self.arena() {
            crate::battle_link::apply_arena_to_snapshot(arena, Some(&self.own_track), snapshot);
        }
    }

    /// The judges of the snapshot that were not seen yet, also added to the own track. Nothing
    /// while no play is running on a live connection.
    fn take_own_judges(&mut self, snapshot: &RenderSnapshot) -> Vec<JudgeEvent> {
        if self.current_play.is_none() || !self.connected {
            return Vec::new();
        }
        let events = self.judges.extract(&snapshot.skin_events);
        for event in &events {
            self.own_track.apply(event);
        }
        events
    }

    fn send_own(&mut self, snapshot: &RenderSnapshot, events: Vec<JudgeEvent>, tick: bool) {
        let Some(play_id) = self.current_play else {
            return;
        };
        if !self.connected {
            return;
        }
        if !events.is_empty() {
            self.send(LinkEvent::Judges { play_id, events });
        }
        if tick && self.tick.due(Instant::now()) {
            self.send(LinkEvent::Tick(crate::battle_link::tick_from_snapshot(play_id, snapshot)));
        }
    }

    /// 自分のプレイが始まった（クイックリトライを含む）。保持した相手の判定を先頭から渡し直す。
    pub(super) fn restart_remote_delivery(&mut self, remote: bool) {
        self.remote_play = remote;
        self.link.restart_remote_delivery();
    }

    /// 毎フレーム1回まで、未送信の相手の判定を判定スレッドへ渡す。受け付けられなければ
    /// 次のフレームに同じ位置から送り直す。
    pub(super) fn deliver_remote_events(
        &mut self,
        gameplay: &mut crate::gameplay_runtime::GameplayClient,
    ) {
        if !self.remote_play {
            return;
        }
        self.link.deliver_remote(|delivery, gauges| {
            gameplay.edit(move |session| {
                if delivery.clear {
                    session.clear_remote_opponent_events();
                }
                session.push_remote_opponent_events(delivery.events);
                session.push_remote_opponent_gauges(gauges);
                if let Some(clear) = delivery.opponent_clear {
                    session.set_remote_opponent_clear(Some(clear));
                }
            })
        });
    }

    pub(super) fn publish_play_end(&mut self, reason: &'static str) {
        let Some(play_id) = self.current_play.take() else {
            return;
        };
        if reason == "finished" {
            self.finished_play = Some(play_id);
        }
        self.send(LinkEvent::PlayEnd { play_id, reason: reason.to_string() });
    }
}

fn scene_name(scene: AppSceneKind) -> &'static str {
    match scene {
        AppSceneKind::Select => "select",
        AppSceneKind::Decide => "decide",
        AppSceneKind::Play => "play",
        AppSceneKind::Result => "result",
    }
}

impl WinitApp {
    /// PlayとResultでスキンへ渡す自分の名前。相手の表示中で `self_name` があればそれ、
    /// なければプロファイルの表示名（docs/battle.md 15.3）。表示だけで、保存・IR・リプレイの名前は変えない。
    pub(super) fn skin_player_name(&self) -> &str {
        self.integrations.battle_link.self_name().unwrap_or(&self.boot.profile_config.display_name)
    }

    /// Takes in the messages of the link task. Called early in the frame, before
    /// `consume_active_play` (docs/battle.md 21.2); `poll_battle_link` does the rest later.
    pub(super) fn intake_battle_link(&mut self) {
        self.drop_stale_start_hold(self.current_scene_kind(), Instant::now());
        self.integrations.battle_link.intake();
    }

    /// 開始待ちのプレイが選曲・リザルトへ戻った（キャンセル・中断）なら捨てる。30秒たっていれば解除する。
    fn drop_stale_start_hold(&mut self, scene: AppSceneKind, now: Instant) {
        let hold = &mut self.integrations.battle_link.link.start_hold;
        if matches!(scene, AppSceneKind::Select | AppSceneKind::Result) && hold.is_holding() {
            hold.cancel();
            tracing::info!("battle link: held start dropped (play cancelled)");
        }
        if hold.expire(now) {
            tracing::info!("battle link: held start released (30 s timeout)");
        }
    }

    /// 毎フレーム、`publish_helper_selection` と同じ位置から呼ぶ。
    /// 設定との同期、`start_chart` などの処理、`scene` / `select` の送信を行う。
    /// タスクからのメッセージは、フレームの早い位置の [`Self::intake_battle_link`] が取り込む。
    pub(super) fn poll_battle_link(&mut self, scene: AppSceneKind) {
        let now = Instant::now();
        self.sync_battle_link_client(now);
        self.drop_stale_start_hold(scene, now);
        let commands = std::mem::take(&mut self.integrations.battle_link.deferred);
        for command in commands {
            self.handle_battle_link_command(command);
        }
        // The standings of a finished arena stay for the Result; they end with it.
        if matches!(scene, AppSceneKind::Select | AppSceneKind::Decide)
            && self.integrations.battle_link.link.arena.as_ref().is_some_and(|arena| arena.ended)
        {
            self.integrations.battle_link.link.arena = None;
        }
        if !self.integrations.battle_link.connected {
            return;
        }
        // 生きているプレイが終了処理を通らずに消えた（中断）。
        if self.play.active_play.is_none() {
            self.integrations.battle_link.publish_play_end("aborted");
        }
        let name = scene_name(scene);
        if self.integrations.battle_link.scene_sent != Some(name) {
            self.integrations.battle_link.scene_sent = Some(name);
            self.integrations.battle_link.send(LinkEvent::Scene { scene: name.to_string() });
        }
        let arrange = self.select.arrange_option;
        self.integrations.battle_link.publish_options(arrange);
        self.publish_battle_link_selection(scene, now);
    }

    fn sync_battle_link_client(&mut self, now: Instant) {
        let config = &self.boot.app_config;
        let profile_name = &self.boot.profile_config.display_name;
        let link = &mut self.integrations.battle_link;
        if !config.battle_link_enabled {
            if link.client.is_some()
                || link.link.armed.is_some()
                || link.link.opponent.is_some()
                || link.link.arena.is_some()
            {
                link.stop();
                tracing::info!("battle link disabled");
            }
            return;
        }
        let port = config.battle_link_port;
        let player_name = crate::battle_link::normalize_player_name(profile_name);
        if let Some(client) = link.client.as_ref().filter(|client| client.port() == port) {
            // プロファイルを切り替えたら、次の接続の `hello` から新しい名前にする。
            client.set_player_name(player_name);
            link.pending_port = None;
            return;
        }
        match link.pending_port {
            Some((pending, _)) if pending == port => {}
            _ => link.pending_port = Some((port, now)),
        }
        if link
            .pending_port
            .is_some_and(|(_, since)| now.saturating_duration_since(since) >= PORT_SETTLE)
        {
            link.stop();
            link.client = BattleLinkClient::spawn(port, player_name);
            tracing::info!(port, "battle link enabled");
        }
    }

    fn publish_battle_link_selection(&mut self, scene: AppSceneKind, now: Instant) {
        if scene != AppSceneKind::Select {
            self.integrations.battle_link.select.reset();
            return;
        }
        let key = self.selected_chart_row().and_then(|row| row.chart.as_ref()).map(|c| c.sha256);
        if !self.integrations.battle_link.select.observe(key, now, SELECT_DEBOUNCE) {
            return;
        }
        let chart = self
            .selected_chart_row()
            .and_then(|row| row.chart.as_ref())
            .map(crate::battle_link::chart_info_from_list_item);
        self.integrations.battle_link.send(LinkEvent::Select { chart });
    }

    fn handle_battle_link_command(&mut self, command: LinkCommand) {
        match command {
            LinkCommand::QueryChart { request_id, sha256, .. } => {
                let available = self.battle_link_chart_id(&sha256).is_ok_and(|id| id.is_some());
                self.integrations.battle_link.send(LinkEvent::ChartStatus {
                    request_id,
                    sha256,
                    available,
                });
            }
            LinkCommand::StartChart { request_id, sha256, hold, .. } => {
                tracing::info!(request_id, hold, "battle link: start_chart received");
                let error = self.start_chart_for_battle_link(&sha256);
                if hold && error.is_none() {
                    self.integrations.battle_link.link.start_hold.begin(request_id, Instant::now());
                }
                self.integrations.battle_link.send(LinkEvent::StartResult {
                    request_id,
                    ok: error.is_none(),
                    error: error.map(str::to_string),
                });
            }
            _ => {}
        }
    }

    fn battle_link_chart_id(&self, sha256: &str) -> Result<Option<i64>, ()> {
        let hash = crate::battle_link::parse_sha256(sha256).ok_or(())?;
        self.boot.library_db.available_chart_id_by_sha256(hash).map_err(|error| {
            tracing::debug!(%error, "battle link chart lookup failed");
        })
    }

    /// 通常の決定と同じ経路（Decideを経由）で開始する。失敗の符号を返す。
    fn start_chart_for_battle_link(&mut self, sha256: &str) -> Option<&'static str> {
        if self.viewer_mode || self.current_scene_kind() != AppSceneKind::Select {
            return Some("not_in_select");
        }
        if self.play.active_play.is_some()
            || self.play.pending_play_start.is_some()
            || self.play.pending_decide.is_some()
            || self.play.play_ending.is_some()
            || self.play.practice_session.is_some()
        {
            return Some("busy");
        }
        let chart_id = match self.battle_link_chart_id(sha256) {
            Ok(Some(chart_id)) => chart_id,
            Ok(None) => return Some("chart_not_found"),
            Err(()) => return Some("failed"),
        };
        self.start_chart(chart_id);
        // 開始できなかったときは、`start_chart` がトーストを出してSelectに留まる。
        if self.current_scene_kind() == AppSceneKind::Select && self.play.practice_session.is_none()
        {
            return Some("failed");
        }
        None
    }

    /// `install_active_play` から、`publish_battle_link_play` の前に呼ぶ。
    pub(super) fn restart_battle_link_remote_delivery(&mut self) {
        let remote = self
            .play
            .active_play
            .as_ref()
            .and_then(|active| active.running.gameplay.prepared_session())
            .is_some_and(|session| session.has_remote_opponent());
        self.integrations.battle_link.restart_remote_delivery(remote);
    }

    /// `install_active_play` の末尾（oraja_helperの `song_play` と同じ位置）から呼ぶ。
    pub(super) fn publish_battle_link_play(&mut self) {
        if self.integrations.battle_link.client.is_none() {
            return;
        }
        // 前のプレイが終了処理なしで置き換わっていたら、中断として閉じる。
        self.integrations.battle_link.publish_play_end("aborted");
        if !self.integrations.battle_link.connected {
            return;
        }
        let Some(active) = &self.play.active_play else {
            return;
        };
        let session = &active.running.session;
        if !super::oraja_helper::helper_play_allowed(
            self.viewer_mode,
            self.play.practice_session.is_some(),
            active.running.score_save_disabled,
            session.autoplay.as_ref().is_some_and(|a| a.is_full()),
            session.replay_player.is_some(),
        ) {
            return;
        }
        let prepared = active.running.gameplay.prepared_session();
        let excluded = prepared.map_or([false; LANE_COUNT], |s| s.display_only_lane_mask);
        let gauge = prepared.map_or("", |s| s.gauge.selected.as_str());
        let chart = &session.chart;
        let arrange = &active.running.applied_arrange;
        let notes = crate::battle_link::layout_notes(chart, &excluded);
        let link = &mut self.integrations.battle_link;
        link.next_play_id += 1;
        let play_id = link.next_play_id;
        // A side mirror rewrites the applied seeds; `arm`'s are the ones before that.
        let (seed_p1, seed_p2) =
            arrange.side_mirror.map_or((arrange.seed, arrange.seed_2p), |mirror| {
                (mirror.source_seed, mirror.source_seed_2p)
            });
        let armed = link.armed().is_some_and(|armed| {
            crate::battle_link::play_is_armed(armed, arrange, seed_p1, seed_p2)
        });
        let lr2_seed = crate::battle_link::play_lr2_seed(link.armed(), arrange);
        let start = PlayStart {
            play_id,
            chart: crate::battle_link::chart_info_from_playable(chart),
            total_notes: session.scored_total_notes,
            arrange: crate::battle_link::arrange_to_cli(arrange.arrange).to_string(),
            arrange_2p: crate::battle_link::arrange_to_cli(arrange.arrange_2p).to_string(),
            double_option: crate::battle_link::double_option_to_cli(arrange.double_option)
                .to_string(),
            seed: crate::battle_link::combined_seed(arrange.seed, arrange.seed_2p),
            armed,
            ln_policy: active.running.score_key.ln_policy.as_str().to_string(),
            rule_mode: active.running.score_key.rule_mode.as_str().to_string(),
            gauge: gauge.to_string(),
            end_time_us: chart.end_time.0,
            lane_count: crate::battle_link::lane_count(&notes),
            scratch_lanes: crate::battle_link::scratch_lanes(&notes),
            layout_hash: crate::battle_link::notes_layout_hash(&notes),
            lane_hash: Some(crate::battle_link::notes_lane_hash(&notes)),
            time_offset_us: crate::battle_link::time_offset_us(chart),
            mirror: arrange.side_mirror.is_some(),
            lr2_seed,
            notes,
        };
        link.current_play = Some(play_id);
        link.finished_play = None;
        link.judges.reset();
        link.own_track = PlayTrack::new(session.scored_total_notes);
        link.tick.reset();
        link.send(LinkEvent::PlayStart(start));
    }

    pub(super) fn publish_battle_link_play_end(&mut self, reason: &'static str) {
        self.integrations.battle_link.publish_play_end(reason);
    }

    /// Resultへ入るとき（oraja_helperの `song_result` と同じ位置）から呼ぶ。
    pub(super) fn publish_battle_link_result(&mut self, finished: &FinishedPlaySession) {
        let link = &mut self.integrations.battle_link;
        if let Some(play_id) = link.finished_play.take() {
            link.send(LinkEvent::Result(crate::battle_link::result_from_play(
                play_id,
                &finished.result,
            )));
        }
    }

    /// Result of an arena: the standings of the match, updated every frame as results arrive
    /// (docs/battle-arena.md 5). Display only; the saved result and the IR submission are not
    /// touched. The IR ranking shown to the skin is replaced by the match.
    pub(super) fn apply_battle_link_arena_to_scene(&self, scene: &mut AppSceneSnapshot) {
        let AppSceneSnapshot::Result(snapshot) = scene else {
            return;
        };
        let Some(arena) = self.integrations.battle_link.arena() else {
            return;
        };
        let standings = crate::battle_link::arena_standings(
            arena,
            snapshot.ex_score,
            crate::battle_link::ArenaPhase::Result,
        );
        if let Some(rival) = standings.rival() {
            snapshot.target_ex_score = Some(rival.value);
            snapshot.target_name.clone_from(&rival.name);
        }
        let elapsed_ms = (snapshot.elapsed_time.0 / 1000).clamp(0, i64::from(i32::MAX)) as i32;
        snapshot.ir = crate::battle_link::arena_ir_snapshot(
            arena,
            &standings,
            snapshot.clear_type as u8,
            elapsed_ms,
        );
        snapshot.arena = Some(standings.to_render(arena.self_seat, arena.is_settled()));
    }

    /// Resultのターゲットを、相手のその時点の最終EXスコアにする。表示だけで、保存済みの結果は変えない。
    pub(super) fn apply_battle_link_opponent_to_result(&self, finished: &mut FinishedPlaySession) {
        if let Some(opponent) = self.integrations.battle_link.opponent() {
            crate::battle_link::apply_opponent_to_result(
                opponent,
                &mut finished.summary.target_ex_score,
                &mut finished.summary.target_name,
            );
        }
    }
}

#[cfg(test)]
mod tests;
