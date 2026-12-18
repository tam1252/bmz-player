# 遠隔対戦（Battle Link / bms-battle）仕様

離れた場所にいる2人が、それぞれのBMZで同じ譜面を同時にプレイし、互いのスコアをリアルタイムに見る機能です。
この文書はデモ版（1対1）の仕様です。実装とテストはこの文書を基準にします。
不足や矛盾を見つけたら、実装で埋めずに仕様の担当へ戻してください（[AGENTS.md](../AGENTS.md) 7節）。

## 1. 全体像

```
 BMZ(自分) ──link(WS, loopback)── bms-battle(自分) ══relay(WS)══ bms-battle(相手) ──link── BMZ(相手)
                                      │
                                      └─ ブラウザUI / OBSオーバーレイ (http://127.0.0.1:39079/)
```

| 部品 | 場所 | 役割 |
|---|---|---|
| `bms-battle-proto` | `crates/bms-battle-proto` | linkとrelayのメッセージ型、スコア計算、相手の判定列の保持。依存はserde系だけ |
| Battle Link | `crates/bmz-player`（本体パッチ） | 外部ツールへ選曲・プレイ・判定を送り、seed固定・選曲開始・相手スコアを受け取る |
| `bms-battle` | `crates/bms-battle` | 外部ツール本体。部屋とラウンドの進行、ローカルサーバー、UI配信、中継サーバー（`relay`サブコマンド） |
| UI | `crates/bms-battle/ui/` | ビルド不要の素のHTML / CSS / JS。バイナリへ埋め込む |

将来はbms-battleの部屋・ラウンド進行をBMZ本体へ内蔵します。そのため、進行ロジックはUIやHTTPから独立したモジュール（`session`）に置きます。

### 公式0.5.3との互換

- 本体パッチは公式0.5.3（ブランチ `import/official-v0.5.3`）の上に作り、ブランチ名は `feature/battle-link` です。
  RianMod（`integration/v0.5.3`）へはmergeで取り込みます。RianMod固有のコードに依存しません。
- 対戦相手との互換はlinkとrelayのプロトコル番号（`protocol: 1`）で判定します。公式版にこのパッチを当てた本体と、RianModにmergeした本体は対戦できます。
- 既定では無効で、無効時は接続も送信も行いません。既存のoraja_helper連携・OBS連携・IRには手を入れません。

## 2. 用語

| 用語 | 意味 |
|---|---|
| link | BMZとbms-battleの間のローカルWebSocket |
| relay | 2つのbms-battleをつなぐ中継サーバー。部屋の管理と転送だけを行う |
| ホスト / ゲスト | 部屋を作った側 / 入った側。seedの発行と開始の合図はホストが行う |
| ラウンド | 1曲ぶんの対戦。提案 → 所持確認 → 準備 → 開始 → プレイ → 結果 |
| 判定列 | スコア対象ノーツの判定を処理順に並べた列。`ScoreState.ghost`と同じ符号（PGREAT=0, GREAT=1, GOOD=2, BAD=3, POOR=4） |
| 配置 | RANDOM等を適用した後の譜面 |

## 3. `bms-battle-proto`

`#![forbid(unsafe_code)]`。依存は `serde` / `serde_json` / `sha2` のみ（workspace依存を使う）。
`layout_hash(notes: &[LayoutNote]) -> String` をここに1つだけ実装し、本体とbms-battleの両方がこれを使います。
ノーツごとに `time_us`（i64 LE）、`lane`（u8）、`kind`（u8）、`end_time_us`（i64 LE）を順に連結してSHA-256を取り、16進64桁小文字にします。

### 3.1 共通型

```rust
pub const PROTOCOL: u32 = 1;
pub const DEFAULT_LINK_PORT: u16 = 39079;
pub const DEFAULT_RELAY_PORT: u16 = 39080;

/// 16進64桁小文字のSHA-256。
pub type Sha256Hex = String;

pub struct ChartInfo {
    pub sha256: Sha256Hex,
    pub md5: String,            // 16進32桁小文字。不明なら空
    pub title: String,          // subtitleを含めない
    pub subtitle: String,
    pub artist: String,
    pub key_mode: String,       // "7k" "5k" "14k" "10k" "9k" 等。本体の表記を小文字にする
    pub level: Option<u32>,     // 譜面のPLAYLEVEL
}

/// 配置譜面の1ノーツ。JSONでは配列 [id, time_us, lane, kind, end_time_us]。
pub struct LayoutNote { pub id: u32, pub time_us: i64, pub lane: u8, pub kind: u8, pub end_time_us: i64 }
// kind: 0 = 単ノーツ, 1 = LN（end_time_usが終点。0以外）。地雷・不可視・ダミーは含めない。LN終点は独立したノーツにしない。

/// 判定1件。JSONでは配列 [seq, time_us, lane, judge, side, delta_us, advances, note_id]。
pub struct JudgeEvent {
    pub seq: u64,        // 本体のSkinRuntimeEvent.sequence
    pub time_us: i64,    // 譜面時刻
    pub lane: u8,
    pub judge: u8,       // 0 PGREAT / 1 GREAT / 2 GOOD / 3 BAD / 4 POOR(見逃し) / 5 空POOR
    pub side: u8,        // 0 ちょうど / 1 FAST / 2 SLOW
    pub delta_us: i64,   // 符号つき。正がSLOW
    pub advances: bool,  // スコア対象ノーツを1つ進めたか（JudgementEvent.advances_score）
    pub note_id: Option<u32>,
}
```

`LayoutNote` と `JudgeEvent` は手書きのSerialize / Deserializeで配列にします（通信量を抑えるため）。
それ以外は `#[derive(Serialize, Deserialize)]` で、フィールド名はsnake_caseです。
未知のフィールドは無視し、未知の `type` は受信側で読み捨てます（`#[serde(other)]` 相当の `Unknown` を持つ）。

### 3.2 `PlayTrack`（判定列の保持とスコア計算）

相手（と自分）の1プレイを保持します。BMZ本体・bms-battleの両方が使います。

```rust
pub struct PlayTrack { /* codes: Vec<u8>, prefix_ex: Vec<u32>, combo, max_combo, bp, empty_poor ... */ }

impl PlayTrack {
    pub fn new(total_notes: u32) -> Self;
    pub fn total_notes(&self) -> u32;
    /// advances == true の判定を符号0..=4で追加する。
    pub fn push_code(&mut self, code: u8);
    /// JudgeEventを適用する。advancesならpush_code、空POOR(5)は件数だけ数える。
    pub fn apply(&mut self, event: &JudgeEvent);
    /// start_index番目からcodesを書き込む。すでに持っている範囲は上書きせず、欠けがあればfalseを返して何もしない。
    pub fn append_at(&mut self, start_index: u32, codes: &[u8]) -> bool;
    pub fn past_notes(&self) -> u32;
    pub fn ex_score(&self) -> u32;                 // PGREAT*2 + GREAT
    /// 先頭n件までのEXスコア。nがpast_notesを超えたらpast_notes時点の値。
    pub fn ex_score_at(&self, n: u32) -> u32;
    pub fn max_ex_score(&self) -> u32;             // total_notes * 2
    pub fn combo(&self) -> u32;                    // PG/GR/GDで+1、BAD/POORで0。空POORでは切らない
    pub fn max_combo(&self) -> u32;
    pub fn bp(&self) -> u32;                       // BAD + POOR + 空POOR
    pub fn counts(&self) -> [u32; 6];              // 符号0..=5の件数
    pub fn codes(&self) -> &[u8];
}
```

`ex_score_at` はO(1)にします（累積和を持つ）。

### 3.3 linkメッセージ

WebSocketのテキストフレームに、1フレーム1メッセージのJSONを載せます。`type` で種別を表します（`#[serde(tag = "type", rename_all = "snake_case")]`）。

BMZ → bms-battle（`LinkEvent`）:

| type | フィールド | 送るタイミング |
|---|---|---|
| `hello` | `protocol`, `app`（`"bmz-player"`）, `version`, `player_name`（省略可。プロファイルの表示名。15.2節） | 接続直後に1回 |
| `scene` | `scene`: `"select"` / `"decide"` / `"play"` / `"result"` / `"other"` | 画面の区分が変わったとき。接続直後にも現在値を送る |
| `select` | `chart: Option<ChartInfo>` | 選曲画面でカーソルの譜面が300ms変わらなかったとき。譜面以外の行では `null` |
| `chart_status` | `request_id`, `sha256`, `available: bool` | `query_chart` への返答 |
| `start_result` | `request_id`, `ok: bool`, `error: Option<String>` | `start_chart` への返答。errorは `"not_in_select"` / `"chart_not_found"` / `"busy"` / `"failed"` |
| `play_start` | 下記 `PlayStart` | 対象プレイのセッションを設置したとき（oraja_helperの `song_play` と同じ位置） |
| `judges` | `play_id`, `events: Vec<JudgeEvent>` | プレイ中、新しい判定があるフレームごと |
| `tick` | `play_id`, `time_us`, `ex`, `combo`, `max_combo`, `past_notes`, `gauge: f32`, `keys: u32` | プレイ中、最大30回/秒。`keys` は押下中レーンのビット（bit n = lane n） |
| `play_end` | `play_id`, `reason`: `"finished"` / `"quick_retry"` / `"aborted"` | oraja_helperの `song_play_end` と同じ位置。Resultへ進むなら `finished` |
| `result` | `play_id`, `ex`, `max_combo`, `bp`, `counts: [u32; 6]`, `clear: u8`（0〜10のランプ）, `gauge: f32`, `score_rate: f32`（0〜100） | Resultへ入るとき |

```rust
pub struct PlayStart {
    pub play_id: u64,              // 本体プロセス内で単調増加
    pub chart: ChartInfo,
    pub total_notes: u32,          // スコア対象ノーツ数（scored_total_notes）
    pub arrange: String,           // "off" "mirror" "random" ... CLIの --arrange と同じ表記
    pub arrange_2p: String,
    pub double_option: String,     // "off" "flip" "battle" "battle-auto-scratch"
    pub seed: u64,                 // P1 + P2 * 2^24
    pub armed: bool,               // この開始に arm のseedを使ったか
    pub ln_policy: String,         // score keyのLN policy表記
    pub rule_mode: String,
    pub gauge: String,             // ゲージ種別の表記
    pub end_time_us: i64,
    pub lane_count: u8,            // 表示に使うレーン数（notesのlaneの最大+1）
    pub scratch_lanes: Vec<u8>,    // スクラッチのレーン番号
    pub layout_hash: String,       // 下のnotesの並びに対する layout_hash() の値
    pub notes: Vec<LayoutNote>,    // time_us昇順、同時刻はlane昇順
}
```

対象プレイはoraja_helperの `helper_play_allowed` と同じです（Viewer・PRACTICE・スコア保存無効・全自動・リプレイは対象外）。
対象外のプレイでは `play_start` 以降を送りません。`scene` と `select` は常に送ります。

bms-battle → BMZ（`LinkCommand`）:

| type | フィールド | 動作 |
|---|---|---|
| `hello` | `protocol`, `app`（`"bmz-battle"`）, `version` | 接続直後に1回。`protocol` が違えばBMZは切断し、警告を1回ログに出す |
| `arm` | `seed: u64`, `bms_random_seed: u64`, `arrange: Option<String>` | 次回以降のプレイ開始に配置seedを固定する。`disarm` か切断まで有効 |
| `disarm` | なし | seed固定を解除する |
| `query_chart` | `request_id: u64`, `sha256` | ライブラリに再生可能な譜面があるかを返す |
| `start_chart` | `request_id: u64`, `sha256` | 選曲画面にいれば、その譜面を通常の決定と同じ経路で開始する |
| `opponent_begin` | `name: String`, `total_notes: u32`, `self_name: Option<String>`（省略可。部屋での自分の名前。15.2節） | 相手の表示を始める。前の相手データは捨てる |
| `opponent_judges` | `start_index: u32`, `codes: Vec<u8>` | 相手の判定列を追記する（`PlayTrack::append_at`） |
| `opponent_end` | なし | 相手の表示をやめ、通常のTARGETへ戻す |

## 4. Battle Link（BMZ本体パッチ）

### 4.1 設定とUI

- `AppConfig` に `battle_link_enabled: bool`（既定 `false`）と `battle_link_port: u16`（既定 `39079`）を追加します。どちらも `#[serde(default)]` です。
- BMZ メニュー「連携・録画」に「対戦ツール連携」の節を追加し、有効のチェックボックスとポート番号を置きます。全OSで表示します。
- 文言は6言語のftlへ追加します。日本語と英語は下記、ほかの言語は英語と同じ文言を入れます。

| key | ja | en |
|---|---|---|
| `settings-battle-link-enabled` | 対戦ツール連携 | Battle tool link |
| `settings-battle-link-port` | 接続先ポート | Port |
| `settings-battle-link-hint` | bms-battle を起動しておくと、同じPCの対戦ツールへ自動でつながります。 | Connects to bms-battle running on this PC. |

- [settings.md](settings.md) の該当箇所と、この文書へのリンクを更新します。

### 4.2 接続

- 有効な間、`ws://127.0.0.1:{port}/link` へクライアントとして接続します。OBS連携（`ObsController::spawn`）と同じく、`tokio::spawn` したタスクが `tokio-tungstenite` で通信します。
- 接続できない・切れた場合は2秒おきに再接続します。失敗は最初の1回だけinfoで、以後はdebugで記録します。
- window thread → タスクは容量1024の有界チャネル（`try_send`、満杯なら捨ててdebugログ）。タスク → window threadは `std::sync::mpsc` で、window threadが毎フレーム `try_recv` で取り出します。
- 判定・音声・描画スレッドからは通信しません。gameplay専用スレッドには手を入れません。
- 無効化または設定変更（ポート）でタスクを止め、`arm` と相手の表示を解除します。切断時も同じく解除します。
- 実装は `crates/bmz-player/src/battle_link.rs`（通信）と `crates/bmz-player/src/app/battle_link.rs`（appとの接続）に置きます。

### 4.3 送信

- `scene`: `view_state()` 相当の区分から決めます。Select / Decide / Play / Result 以外は `other` です。
- `select`: `publish_helper_selection` と同じ呼び出し位置で、独自の300ms待ちを持ちます（oraja_helperの1秒待ちとは独立）。
- `play_start`: `publish_helper_play` と同じ位置で、`active.running.session.chart`（配置後の `Arc<PlayableChart>`）から `notes` を作ります。window threadで作ります。
- `judges`: window threadが受け取る `RenderSnapshot.skin_events` から、`Judgement` かつ `affects_score` のものを取り出します。
  `sequence` で重複を除き、直前に送った `sequence` より大きいものだけを送ります。プレイ開始（`play_start`）で基準を初期化します。
  G-BATTLEの相手側の判定（`affects_score == false`）は送りません。
- `tick`: `consume_running_play_snapshot` で得た `RenderSnapshot` から作り、前回の送信から33ms以上たっていれば送ります。
- `play_end` / `result`: `publish_helper_play_end` / `publish_helper_result` と同じ位置です。

実装者への確認事項: `skin_events` がスキンの種類や設定によって空になる経路がある場合は、実装せずに仕様の担当へ報告してください。
その場合はgameplayスレッドの `runtime.advance()` 直後で `frame.judgements` を取り出す方式へ仕様を改めます。

### 4.4 seedの固定（`arm`）

- `arm` を受け取ると、app状態に `ArmedBattleSeed { seed, bms_random_seed, arrange }` を保持します。
- `play_start_options_with_freq`（`app/play_flow/launch/poll.rs`）で、CLIの `--seed` と同じ形で適用します。
  - `arrange_seed = seed & 0xffffff`、`arrange_seed_2p = (seed >> 24) & 0xffffff`、`bms_random_seed = bms_random_seed`
  - `random_trainer_seed = None`、`legacy_arrange_seed = false`
  - `arrange` が `Some` なら1P側の配置オプションをその値にします（表記はCLIの `--arrange`）。`None` ならプレイヤーの設定のままです。
  - S-RANDOMの補正方式は本体の既定値（`s_random_correction` の既定に対応するscheme）に、H-RANDOMのしきい値は `DEFAULT_H_RANDOM_THRESHOLD_MS` に固定します。
- 固定中はライバルの譜面再現（`apply_rival_play_overrides`）を行いません（CLI seed指定時と同じ扱い）。
- CLIの `--seed` が指定されている場合はCLIを優先し、`arm` を無視します。
- 固定中のプレイもスコア保存・IR送信は通常どおりです。保存するseedは実際に使った値です。
- クイックリトライでも同じseedを使います。

### 4.5 譜面の確認と開始

- `query_chart`: `available_chart_id_by_sha256` で確認し、`chart_status` を返します。
- `start_chart`: Select画面で、ほかの開始処理が進行中でなければ、`available_chart_id_by_sha256` → `start_chart(chart_id)` と同じ経路（Decideを経由）で開始します。
  カーソルやフォルダは動かしません。Select以外では `not_in_select` を返します。
- PRACTICE等、対象外のセッションモードが選ばれている場合もそのまま開始します（対戦の成立は `play_start` が届くかどうかでbms-battleが判断します）。

### 4.6 相手の表示

- `opponent_begin` から `opponent_end` までの間、`PlayTrack` に相手の判定列を保持します。
- プレイ中は毎フレーム、`apply_running_play_target_to_snapshot`（`screens/play_loop.rs`）で次を設定します。
  - `snapshot.target_ex_score = Some(相手の現在のEXスコア)`
  - `snapshot.projected_target_ex_score = Some(track.ex_score_at(自分のpast_notes))`
  - ライバル名（`rival_name`）を相手の名前にします。
- `RenderSnapshot` と `SkinDrawState` に `projected_target_ex_score: Option<u32>` を追加します（`projected_best_ex_score` と同じ流れ）。
  値がある場合、次の計算で「最終ターゲット × 進行率」の代わりに使います。値がなければ従来どおりです。
  - グラフ114（`state_values/graph.rs`）
  - 数値153等の `projected_score_at_progress(target, …)`（`state_values/number/state.rs`、`number/result.rs`）
  - LR2の `lr2_target_ghost_ex`（`state_values/number/lr2.rs`）
- 相手がまだ届いていない位置では、相手の現在値と比べます（`ex_score_at` の仕様どおり）。
- Resultでは、ターゲットのEXスコアを相手の最終（その時点の）EXスコアにします。
- 相手の表示中でも、自分のスコア・判定・ゲージ・保存には影響しません。

### 4.7 本体側のテスト

`cargo test -p bmz-player --locked battle_link` で実行できる名前にします。

- 設定の既定値と、旧設定ファイル（項目なし）の読み込み。
- `arm` 中の `PlayStartOptions`（seedの分割、`random_trainer_seed`、CLI seed優先、`disarm` 後に元へ戻る）。
- `PlayableChart` から `notes` と `layout_hash` を作る処理（LNの終点、地雷と不可視の除外、並び順）。
- `skin_events` からの判定抽出（重複除去、`affects_score == false` の除外、空POORの符号）。
- 相手の表示中のターゲット値（相手が先行 / 遅れている / 未受信）。
- ループバックの模擬サーバーへ接続し、`hello` の交換・再接続・無効化で切断することの確認。
- `bmz-render`: `projected_target_ex_score` がある場合とない場合のグラフ114・数値153。

## 5. relay

`bms-battle relay --bind 0.0.0.0:39080` で起動します。部屋の管理と転送だけを行い、対戦の内容は解釈しません。

- エンドポイントは `GET /room`（WebSocket）と `GET /health`（`ok` を返す）です。
- 1接続は1部屋にだけ所属できます。部屋は2人までです。
- 部屋コードは紛らわしい文字（0 O 1 I L）を除いた英大文字と数字の6文字で、relayが発行します。
- テキストフレームは64 KiB以下、ただし `relay` の `data` を含むフレームは1 MiBまで受け付けます。超えた接続は閉じます。
- 30秒間なにも届かない接続にはPingを送り、さらに30秒応答がなければ閉じます。
- 2人ともいなくなった部屋は消します。

クライアント → relay（`RelayRequest`）:

| type | フィールド | 動作 |
|---|---|---|
| `create` | `protocol`, `name` | 部屋を作り、`created` を返す |
| `join` | `protocol`, `room`, `name` | 部屋に入る。成功なら自分へ `joined`、相手へ `peer_joined` |
| `relay` | `data: serde_json::Value` | 同じ部屋の相手へ `peer` として転送する。相手がいなければ捨てる |
| `leave` | なし | 部屋を出る。相手へ `peer_left` |

relay → クライアント（`RelayResponse`）:

| type | フィールド |
|---|---|
| `created` | `room` |
| `joined` | `room`, `peer_name` |
| `peer_joined` | `name` |
| `peer_left` | なし（切断でも送る） |
| `peer` | `data` |
| `error` | `code`: `"protocol_mismatch"` / `"room_not_found"` / `"room_full"` / `"not_in_room"` / `"bad_request"` |

名前は前後の空白を除き、1〜24文字（Unicodeスカラー値）に切り詰めます。空なら `bad_request` です。

将来、同じプロトコルをCloudflare Workers（Durable Objects）へ移せるよう、relayに状態を持つ処理（seed発行、時刻合わせ等）を置きません。

公開して動かすための動作（`--public`: 接続の制限、運用の記録、記録の受け取り）は [battle-public-relay.md](battle-public-relay.md) で定めます。

## 6. bms-battle

### 6.1 起動と設定

| コマンド | 動作 |
|---|---|
| `bms-battle` | ローカルサーバーを起動し、既定のブラウザでUIを開く |
| `bms-battle --no-open` | ブラウザを開かない |
| `bms-battle --port 39079` | ローカルサーバーのポート（linkとUIで共通） |
| `bms-battle relay --bind ADDR` | 中継サーバーを起動する |
| `bms-battle sim --port 39079 [--name NAME] [--skill 0.0..1.0]` | 開発用。BMZの代わりにlinkへつなぎ、合成譜面を自動でプレイする |

- ローカルサーバーは `127.0.0.1` だけにbindします。
- 設定は実行ファイルと同じフォルダの `bms-battle.json` に保存します（`name`、`relay_url`、`port`、`note_speed`）。書き込めない場合は保存せず、UIに1回知らせます。
- 名前を変える前の `bmz-battle.json` が同じフォルダにあり、`bms-battle.json` がない場合は、`bmz-battle.json` を読みます。保存はいつも `bms-battle.json` に書き、`bmz-battle.json` は書き換えません。`--config` で場所を指定した場合は、指定された場所だけを使います（`docs/battle-rename.md` 3節）。
- `relay_url` の既定は空です。空のままでは部屋を作れず、UIが入力を促します。`ws://` と `wss://` を受け付けます。

### 6.2 ローカルサーバー

| パス | 内容 |
|---|---|
| `GET /` | UI |
| `GET /overlay` | OBS用の表示（背景透過、スコアグラフと勝敗だけ） |
| `GET /assets/*` | 埋め込んだCSS / JS |
| `GET /link` | BMZとのWebSocket。`Origin` ヘッダーつきの接続は拒否する（403） |
| `GET /ui` | UIとのWebSocket。`Origin` が `http://127.0.0.1:{port}` か `http://localhost:{port}` 以外なら拒否する（403） |

- linkは同時に1接続だけ受け付けます。2本目が来たら古い方を閉じます。
- UIは複数接続できます（ブラウザとOBS）。

### 6.3 部屋とラウンドの進行（`session`）

2人の間のメッセージはrelayの `relay.data` に載せます（`PeerMessage`、`type` つきJSON）。

| type | 送る側 | フィールド | 意味 |
|---|---|---|---|
| `hello` | 両方 | `protocol`, `version`, `name` | 相手が入った直後に交換する |
| `settings` | ホスト | `arrange: Option<String>`, `pick: "alternate" / "host"`, `rounds: u32` | 部屋の設定。入室直後と変更時 |
| `candidate` | 選曲者 | `chart: Option<ChartInfo>` | 選曲者がBMZでいま選んでいる譜面 |
| `propose` | 選曲者 | `round: u32`, `chart: ChartInfo` | この譜面で対戦すると決めた |
| `cancel` | 選曲者 | `round` | 提案を取り下げる |
| `have` | 両方 | `round`, `available: bool` | 自分のBMZがその譜面を持っているか |
| `ready` | 両方 | `round`, `ready: bool` | 準備OK / 取り消し |
| `go` | ホスト | `round`, `seed: u64`, `bms_random_seed: u64`, `delay_ms: u32` | 開始の合図 |
| `play_start` | 両方 | `round`, `PlayStart` の全フィールド | 自分のプレイが始まった |
| `judges` | 両方 | `round`, `play_id`, `events` | 自分の判定 |
| `tick` | 両方 | `round`, `play_id`, `time_us`, `ex`, `combo`, `max_combo`, `past_notes`, `gauge`, `keys` | 自分の状態 |
| `play_end` | 両方 | `round`, `play_id`, `reason` | |
| `result` | 両方 | `round`, `play_id`, `ex`, `max_combo`, `bp`, `counts`, `clear`, `gauge`, `score_rate` | |

ラウンドの状態:

```
Idle ─propose→ Proposed ─両者have=true→ Confirm ─両者ready→ Countdown ─delay経過→ Playing ─両者の結果確定→ Finished ─→ Idle
```

- **選曲者**: `pick` が `alternate` ならラウンド1はホスト、以後は交互です。`host` なら常にホストです。
- **Idle**: 選曲者のbms-battleは、BMZの `select` を `candidate` として相手へ送ります。選曲者がUIで「この曲で対戦する」を押すと `propose` を送り、Proposedへ進みます。
- **Proposed**: 両方のbms-battleが自分のBMZへ `query_chart` を送り、結果を `have` で交換します。
  BMZとつながっていない側は `available: false` です。どちらかが `false` ならUIに未所持を表示し、選曲者の `cancel` を待ちます。
- **Confirm**: 両者がUIで「準備OK」を押すと `ready` を送ります。取り消せます。
- **Countdown**: 両者がreadyになった時点で、ホストが `go` を送ります。`seed` は48ビット、`bms_random_seed` は64ビットの乱数、`delay_ms` は3000です。
  両者はCountdownに入った時点で自分のBMZへ `arm`（`arrange` は部屋の設定）を送り、`go` の送受信時点から `delay_ms` 後に `start_chart` を送ります。
  `opponent_begin` は相手の `play_start` を受け取った時点で送ります（相手のノーツ数がそこで初めて分かるため）。
  ゲストは自分の `ready` の状態にかかわらず、Confirmで届いた `go` を受け付けます。
  Countdown中に自分のlinkが切れた場合は、`cancel` を送ってIdleへ戻ります。
  `start_result` が `ok: false` の場合はUIに理由を出します。プレイヤーが自分でその譜面を開始しても対戦は成立します。
- **Playing**: 自分のBMZの `play_start` のうち、`chart.sha256` が提案と一致するものだけを採用して相手へ転送します。
  - 相手の `judges` を受け取るたびに、自分のBMZへ `opponent_judges` を送ります（`advances` の判定だけ、符号0..=4）。
  - 新しい `play_id` の `play_start` が届いたら、その側のトラックを作り直します（クイックリトライ）。自分のBMZへは `opponent_begin` を送り直します。
  - 両者の `layout_hash` が一致すれば「同じ配置」、違えば「配置が違います」とUIに表示します。違っても対戦は続けます。
- **結果の確定**: 各プレイヤーについて、`result` が届いたらその値で確定します。`play_end` が `aborted` で届き、5秒以内に新しい `play_start` がなければ、その時点のトラックの値で確定します。
  相手が部屋を出た場合は、相手をその時点の値で確定します。
- **Finished**: EXスコアが高い方の勝ち、同点は引き分けです。勝ち数を集計し、自分のBMZへ `disarm` と `opponent_end` を送ります。
  UIに結果を表示し、「次の曲へ」を押した側はIdleへ戻ります。押していない側は、次のラウンドの `propose` が届いた時点でIdleへ進みます。
  `rounds`（既定3、0は無制限、最大99）に達したら試合の勝敗を表示し（`room.match_winner`）、「次の曲へ」で勝ち数・履歴・ラウンド番号を初期化します。
- 相手が部屋を出たら、進行中のラウンドを確定させてIdleへ戻します。部屋は残り、新しい相手を待てます。
  ホストが出た場合はゲストがホストになります。新しい相手が入ったら試合を初期化します。
- 自分のBMZとのlinkが切れても部屋には残ります。UIに接続の案内を出します。Playing中に切れた場合は、自分を `aborted` として扱います。
- `cancel` を送れるのは選曲者で、ProposedとConfirmの間だけです。届いた `cancel` はProposed / Confirm / Countdownで受け付けます。
- 部屋の設定を変えられるのはIdleとFinishedの間だけです。
- `play_start` のノーツは200,000件までです。転送するJSONが約900 KBを超える場合は `notes` を空にして送ります（相手のプレイ画面は表示されませんが、スコアの比較は続きます）。
- 名前が空のときは `Player` とします。部屋コードは大文字小文字を区別しません。

### 6.4 UIとのWebSocket（`/ui`）

サーバー → UI:

| type | 内容 |
|---|---|
| `state` | 下記の `UiState` の全フィールドを `type` と同じ階層に並べる。変化があるたび、最大20回/秒 |
| `opp_play_start` | 相手の `PlayStart` の全フィールドを同じ階層に並べる（`notes` を含む） |
| `opp_judges` | `events`: 相手の判定の配列 |
| `opp_tick` | 相手の `tick` の全フィールドを同じ階層に並べる |

```jsonc
// UiState
{
  "version": "0.1.0",
  "link": "connected",            // "connected" | "disconnected"
  "bmz_scene": "select",
  "relay": "connected",           // "idle" | "connecting" | "connected" | "error"
  "relay_error": null,            // 文言ではなく符号: "unreachable" | "protocol_mismatch" | "room_not_found" | "room_full" | ...
  "config": { "name": "", "relay_url": "", "note_speed": 1.0 },
  "config_save_error": false,     // 設定の書き込みに失敗したらtrue。次に成功するまで維持
  "room": null,                   // 部屋の外ではnull
  // 部屋の中:
  // "room": {
  //   "code": "K7M2QX", "role": "host" | "guest",
  //   "me": { "name": "..." }, "peer": { "name": "..." } | null,
  //   "settings": { "arrange": null, "pick": "alternate", "rounds": 3 },
  //   "wins": { "me": 1, "peer": 0, "draws": 0 },
  //   "picker": "me" | "peer",
  //   "candidate": ChartInfo | null,          // 選曲者がいま選んでいる譜面
  //   "round": {
  //     "number": 2, "phase": "idle" | "proposed" | "confirm" | "countdown" | "playing" | "finished",
  //     "chart": ChartInfo | null,
  //     "have": { "me": true, "peer": null }, // nullは未回答
  //     "ready": { "me": false, "peer": false },
  //     "countdown_ms": 0,                    // 残り時間
  //     "start_error": null,                  // 自分のBMZのstart_resultが失敗したときのerror。play_startが届くかラウンドが終われば消す
  //     "same_layout": true | false | null,
  //     "me":   { "playing": true, "ex": 0, "max_ex": 0, "past_notes": 0, "total_notes": 0, "combo": 0, "max_combo": 0, "bp": 0, "gauge": 0.0, "counts": [0,0,0,0,0,0], "final": false },
  //     "peer": { ...同じ形... },
  //     "diff_at_same_note": 0,               // 自分 − 相手（同じノーツ位置で比較）
  //     "winner": null                        // "me" | "peer" | "draw"
  //   },
  //   "history": [ { "number": 1, "chart": ChartInfo, "me_ex": 0, "peer_ex": 0, "max_ex": 0, "winner": "me" } ]
  // }
}
```

UI → サーバー（`type` つきJSON）: `set_config { name?, relay_url?, note_speed? }`、`create_room`、`join_room { code }`、`leave_room`、
`set_settings { arrange, pick, rounds }`（ホストのみ）、`propose`（選曲者のみ。現在の `candidate` を提案する）、`cancel`、`ready { ready }`、`next_round`。
受け付けられない操作は無視し、`state` を送り直します。

`phase` が `finished` になった時点で、`wins` と `history` にはそのラウンドが入っています。
UIは `wins.me + wins.peer + wins.draws >= settings.rounds`（`rounds` が0でないとき）で試合終了と判断します。

### 6.5 `sim`（開発用の模擬プレイヤー）

BMZなしで動作とUIを確認するためのものです。linkへ接続し、BMZと同じメッセージを送ります。

- 起動すると `hello`、`scene: select`、固定の合成譜面3つのうち1つの `select` を送ります。`query_chart` には常に `available: true` を返します。
- `start_chart` を受け取ると、1.5秒後に `play_start` を送り、`arm` のseedから決まる配置で合成譜面（7鍵+スクラッチ、約600ノーツ、約60秒、LNを数本含む）をプレイします。
  同じseedなら同じ `layout_hash` になります。
- `--skill` に応じた確率で判定を出し、`judges` と `tick` を実時間で送り、最後に `play_end`（`finished`）と `result` を送って `scene: select` へ戻ります。
- `opponent_*` は受け取って件数をログに出すだけです。

**`--follow`（手本のプレイヤーに合わせて進む）**

模擬プレイヤーは実際の譜面を知らないので、自前の合成譜面の時刻で判定を出します。前奏のある曲でも開始の直後から点が増え、
実際のプレイヤーの画面では、降ってくるノーツと関係なく相手の点が動いて見えます。`--follow` を付けると、
同じ部屋の「手本」のプレイヤーの進み具合に合わせて判定を出します。

- 手本: アリーナの部屋では、自分以外の参加者のうち席の番号がいちばん小さい人。1対1の部屋では相手。
- 進み具合は、自分がつないでいる対戦ツールの `/ui` の状態から読みます（手本の `past_notes` と `total_notes`）。link のメッセージは増やしません。
- `start_chart`、`hold`、`start_ready`、`release_start` への応答は、`--follow` なしのときと同じです。
- `play_start` は、手本の `total_notes` が分かった時点で送ります（`total_notes` は手本と同じ値）。
  `play_start` を送るはずだった時点（`start_chart` から1.5秒後。`hold` の有無によらない）から10秒たっても分からなければ、`--follow` なしの動き（自前の合成譜面）に切り替えます。
  `hold` つきでも解除を待たずに数えるのは、解除が全員の準備のあとに来るためです。
- 手本がやり直した（`past_notes` が減った）ときは、手本が追いつくまで判定を出しません。自分は戻りません。
- `/ui` につながらないあいだは、最後に読めた値で止まります。10秒つながらなければ、自前の合成譜面の動きに切り替えます。
- ノーツ数を手本に合わせるため、合成譜面を切り詰めるか延ばします。そのため `layout_hash` は、`--follow` なしのときと違う値になることがあります。
- 手本の `past_notes` が増えた分だけ、自分の次のノーツに判定を出します。判定の種類は、いままでどおり `--skill` で決めます。
- 自分のノーツを最後まで処理したら、`play_end`（`finished`）と `result` を送ります。
  手本が先に終わった（確定した）ときは、残りのノーツを見逃しとして処理してから終わります。

## 7. UI

外部ツールの画面です。相手のプレイ画面はここに表示します。

### 7.1 画面

1つのページを状態で切り替えます。

1. **入口**（部屋の外）: 名前、中継サーバーのURL、「部屋を作る」「部屋に入る」（コード入力）。BMZとの接続状態。
2. **部屋**（Idle〜Confirm）: 2人の名前と勝ち数、選曲者の表示、候補の譜面、提案・所持確認・準備の操作、部屋の設定（ホストだけ変更可）、これまでのラウンド。
3. **対戦中**（Countdown〜Playing）: スコアグラフ、スコア差、相手のプレイ画面。
4. **ラウンド結果**（Finished）: 両者のスコア・判定内訳・勝敗、「次の曲へ」。

`/overlay` はスコアグラフ・名前・勝ち数だけを背景透過で表示します（1920×1080に置く想定で、幅480px）。

### 7.2 スコアグラフ（この画面の主役）

- 2本の縦棒（左が自分、右が相手）で、高さは `ex / max_ex` です。
- 棒の背後に、ランクの線を引きます: AAA（8/9）、AA（7/9）、A（6/9）。線の端にランク名を置きます。
- 2本の間に、同じノーツ位置でのスコア差（`diff_at_same_note`）を大きな数字で出します。自分が勝っていれば自分の色、負けていれば相手の色です。符号を必ずつけます（`+12` / `−8` / `±0`）。
- 棒の下に、現在のEXスコア、スコアレート（小数2桁）、コンボ、BPを並べます。
- 進行（`past_notes / total_notes`）を、棒の横の細い目盛りで示します。

### 7.3 相手のプレイ画面

- `<canvas>` に、相手の配置譜面（`opp_play_start.notes`）を上から下へ流します。時間に対して等速で、BPM変化や停止は再現しません。
- 現在時刻は `opp_tick.time_us` を基準に、受信からの経過時間で補間します。0.5秒以上届かなければ止めます。
- 判定された（`opp_judges` に `note_id` がある）ノーツは消します。LNは始点の判定で押下中の表示にし、終点の時刻で消します。
- レーンは `lane_count` 本で、`scratch_lanes` は幅を広くし色を変えます。鍵盤は白鍵・青鍵を交互に塗ります（7鍵なら1,3,5,7が白、2,4,6が青）。
- `keys` のビットが立っているレーンは、判定線の下を光らせます。
- 直近の判定名（PGREAT / GREAT / GOOD / BAD / POOR）とコンボを、判定線の上に表示します。FAST / SLOWも小さく添えます。
- 流れる速さは `note_speed`（0.5〜3.0、画面上のスライダー）で変えられます。相手のハイスピードは反映しません。
- 譜面データが届く前は「相手の開始を待っています」と表示します。

### 7.4 デザイン方針

題材はBMSの対戦です。鍵盤の白・青とスクラッチの赤という、プレイヤーが毎日見ている配色を画面の骨格に使います。

色（CSS変数で定義する）:

| 名前 | 値 | 用途 |
|---|---|---|
| `--cabinet` | `#1B2330` | 画面全体の背景（黒ではなく紺のスレート） |
| `--panel` | `#253146` | 区画の背景 |
| `--line` | `#3A4A63` | 区切り線、非活性の枠 |
| `--key-white` | `#EEF2F6` | 本文の文字、白鍵 |
| `--key-blue` | `#3D7DEB` | 相手（2P）の色、青鍵 |
| `--scratch-red` | `#E5484D` | 自分（1P）の色、スクラッチ |
| `--dim` | `#93A1B8` | 補足の文字 |

- 自分は常に左で赤、相手は常に右で青です。色だけに頼らず、位置と名前でも区別できるようにします。
- 判定色は使いすぎない: PGREATは `--key-white`、GREATは `#F2C94C`、GOOD以下は `--dim`、BAD / POORは `--scratch-red` より暗い `#B4474B`。

書体:

- 数字と欧文: `Bahnschrift`（Windows標準。`font-stretch: 75%〜87.5%` の細い幅を使う）、フォールバックは `"DIN Alternate", "Roboto Condensed", sans-serif`。
- 和文: `"BIZ UDPGothic", "Yu Gothic UI", "Hiragino Sans", sans-serif`。
- 数字は `font-variant-numeric: tabular-nums` で桁を揃えます。
- 大きさは 12 / 14 / 16 / 20 / 28 / 44 / 72px の7段階だけを使います。スコア差が72px、EXスコアが44pxです。
- Webフォントのダウンロードはしません（外部への通信を増やさないため）。

レイアウト:

```
入口                               部屋
┌──────────────────────────────┐  ┌───────────────────────────────────────────┐
│ BMZ対戦                      │  │ あなた  2            1  相手の名前        │
│                              │  │ ─────────────────────────────────────────  │
│ 名前  [          ]           │  │ 第3ラウンド  選曲: あなた                 │
│ 中継  [ws://...  ]           │  │                                           │
│                              │  │ 曲名                                      │
│ [部屋を作る]                 │  │ アーティスト  7KEYS ☆12                  │
│ コード [      ] [部屋に入る] │  │ [この曲で対戦する]                        │
│                              │  │                                           │
│ BMZ: つながっています        │  │ 配置 [各自の設定 ▾]  選曲 [交互 ▾]  ...   │
└──────────────────────────────┘  │ 1 曲名A   1820 − 1764  勝ち               │
                                  │ 2 曲名B   2011 − 2040  負け               │
対戦中                            └───────────────────────────────────────────┘
┌───────────────────────────────────────────────────────────┐
│ あなた 2                +12                  1 相手の名前 │
│  AAA ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─     ┌───────────────┐ │
│  AA  ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─     │ 相手のプレイ  │ │
│        ██            ██                  │ (canvas)      │ │
│        ██            ██                  │               │ │
│        ██            ██                  │               │ │
│      1234          1222                  │   PGREAT 128  │ │
│     88.12%        87.26%                 │ ═════════════ │ │
│ 曲名 / 同じ配置                          └───────────────┘ │
└───────────────────────────────────────────────────────────┘
```

- 左揃えを基本にします。対戦中だけは、スコアグラフを中央、相手のプレイ画面を右に置きます。
- 区画を同じ形の角丸カードに切り分けません。区切りは余白と `--line` の線で表します。角丸は操作部品の2pxだけで、棒グラフは角を丸めません。
- 影とグラデーションは使いません。
- 幅900px未満では、相手のプレイ画面をスコアグラフの下へ回します。

動き:

- 自動で動くのは、開始前のカウントダウン（3・2・1の数字が入れ替わる）と、棒グラフ・スコア差の更新だけです。
- 画面の切り替えにフェードやスライドをつけません。
- `prefers-reduced-motion: reduce` では棒の補間をやめ、値をそのまま表示します。

文言:

- 日本語で、ふつうの言葉を使います。操作の名前は最初から最後まで変えません（「準備OK」を押したら、状態の表示も「準備OK」）。
- ボタン: 「部屋を作る」「部屋に入る」「部屋を出る」「この曲で対戦する」「提案を取り下げる」「準備OK」「準備を取り消す」「次の曲へ」。
- 状態と案内の例:
  - BMZ未接続: 「BMZとつながっていません。BMZ メニュー → 連携・録画 で「対戦ツール連携」をオンにしてください。」
  - 中継未設定: 「中継サーバーのURLを入れてください。」
  - 中継に届かない: 「中継サーバーにつながりません。URLを確認してください。」
  - 部屋がない: 「その部屋は見つかりません。コードを確認してください。」
  - 満員: 「その部屋はすでに2人います。」
  - 相手が未所持: 「相手はこの譜面を持っていません。」 / 自分が未所持: 「この譜面がBMZのライブラリにありません。」
  - 相手待ち: 「相手が入るのを待っています。コード K7M2QX を伝えてください。」
- 避ける表現: 英大文字だけのラベル、見出しの上の小さなラベル、「·」で区切った情報の羅列、ボタン末尾の「→」、等幅フォントの小さなラベル、連番の飾り（ラウンド番号は実際の順序なので使ってよい）。

品質:

- キーボードだけで全操作でき、フォーカスが見えること（`--key-white` の2px枠）。
- 文字と背景のコントラスト比は4.5以上。
- `innerHTML` に相手や譜面由来の文字列を入れません（曲名・名前は `textContent`）。

## 8. 受け入れ条件

テスト担当はこの節を基準に、テストを追加・実行して報告します。

### 8.1 自動テスト

| 番号 | 対象 | 条件 |
|---|---|---|
| A1 | proto | 全メッセージ型がJSONで往復する。`LayoutNote` と `JudgeEvent` は配列になる。未知の `type` と未知のフィールドで失敗しない |
| A2 | proto | `PlayTrack`: EXスコア、`ex_score_at`（範囲外を含む）、コンボ、BP、`append_at`（重複・欠け） |
| A3 | relay | 作成 → 入室 → 双方向の転送 → 退出の通知。3人目は `room_full`。存在しない部屋は `room_not_found`。`protocol` 違いは `protocol_mismatch` |
| A4 | relay | 切断で相手へ `peer_left` が届く。2人とも抜けた部屋のコードは再び `room_not_found` になる |
| A5 | bms-battle | relayと2つのbms-battleを同一プロセスで起動し、模擬link（テスト用クライアント）2つで1ラウンドを最後まで進める。両者の `arm` のseedが一致し、`start_chart` が両方に届く |
| A6 | bms-battle | A5で、片方の `judges` が他方のlinkへ `opponent_judges` として届き、判定列が一致する |
| A7 | bms-battle | 片方が譜面を持たない場合、Confirmへ進まない。`cancel` でIdleへ戻る |
| A8 | bms-battle | クイックリトライ（新しい `play_id`）でトラックが作り直される。`aborted` 後5秒で確定する（時間は差し替え可能にして待たない） |
| A9 | bms-battle | `/link` は `Origin` つきで403、`/ui` は別オリジンで403 |
| A10 | bms-battle | `sim` 2つとrelayで3ラウンドの試合が終わり、勝ち数の合計がラウンド数と一致する。同じseedで `layout_hash` が一致する |
| A11 | bmz-player | 4.7節のテスト |
| A12 | 全体 | `cargo fmt --check`、対象crateの `cargo clippy --all-targets --locked -- -D warnings` が通る |

### 8.2 実機で確認すること（自動テストの対象外）

- BMZ 2台（または2プロファイル）での対戦。同じseedのRANDOM・S-RANDOMで配置が一致すること。
- スキンのターゲットグラフとスコア差に相手が反映されること（default / 普段使いのスキン）。
- 回線越し（別ネットワーク）での遅延と切断時の挙動。
- OBSのブラウザソースでの `/overlay` の表示。

## 9. デモ版でやらないこと

- 3人以上の部屋、公開マッチング、観戦。
- 不正対策（送られてきたスコアをそのまま信用します）。
- 相手のハイスピード・BGA・スキンの再現。
- 譜面ファイルの受け渡し。
- Cloudflare Workers版のrelay（プロトコルは移せる形にしておきます）。
- BMZ本体の画面内での部屋操作（内蔵時に行います）。

## 10. 使い方（デモ版）

1. どちらか一方（または第三者）が中継サーバーを起動します。相手から届く場所で動かしてください（ポート開放、VPS、トンネル等）。

   ```powershell
   bms-battle relay --bind 0.0.0.0:39080
   ```

2. 2人とも `bms-battle` を起動します。ブラウザに画面が開くので、名前と中継サーバーのURL（例: `ws://203.0.113.10:39080/room`）を入れます。
3. 2人ともBMZを起動し、BMZ メニュー → 連携・録画 で「対戦ツール連携」をオンにします。画面下の「BMZ: つながっています」を確認します。
4. 片方が「部屋を作る」を押し、表示されたコードを相手に伝えます。相手はコードを入れて「部屋に入る」を押します。
5. 選曲する側がBMZの選曲画面で譜面にカーソルを合わせ、ツールの「この曲で対戦する」を押します。
6. 2人とも「準備OK」を押すと、3秒後に両方のBMZでその譜面が始まります。BMZは選曲画面にしておいてください。
7. プレイ中は、BMZのターゲットのグラフとスコア差に相手が反映されます。ツールの画面には、スコアグラフと相手のプレイ画面が出ます。
8. OBSで配信に重ねる場合は、ブラウザソースに `http://127.0.0.1:39079/overlay` を指定します。

同じ配置で対戦するには、部屋の「配置」でRANDOMやS-RANDOMを選びます。「各自の設定」の場合は、2人が同じ配置オプションを選んでいれば同じ配置になります。
LNモードや鍵盤数の変換が違うとノーツが変わるため、ツールに「配置が違います」と表示されます。

## 11. 2P側への相手表示（7鍵・5鍵）

対戦中、BMZのバトル用プレイ画面（2面）の2P側に相手のプレイを流します。
G-BATTLEの表示の仕組みを使い、相手側をリプレイではなく、届いた判定で動かします。

### 11.1 対象と設定

- 対象は、`arm` 中に始まる7鍵または5鍵のシングルプレイです。DP、9鍵、鍵盤数の変換をかけたプレイ、D-BATTLEは対象外で、10節までの動作のままです。
  プロファイルのセッションモードがNORMALのときだけ対象です。PRACTICE・AUTOPLAY・AUTOPLAY BATTLE・G-BATTLEを選んでいる場合、コース、リプレイは対象外です。
- `AppConfig` に `battle_link_opponent_side: bool`（既定 `true`、`#[serde(default = ...)]`）を追加します。
  「対戦ツール連携」の節に「相手のプレイを2P側に表示する」のチェックボックスを置きます（en: `Show the opponent on the 2P side`、keyは `settings-battle-link-opponent-side`）。
- オフの場合と対象外のプレイでは、相手はターゲット（4.6節）としてだけ表示します。
- オンで対象のプレイでも、ターゲットへの反映（4.6節）は続けます。スキンのスコアグラフは、この値で自分と相手を比べます。

### 11.2 プレイの開始

`arm` 中かつ設定がオンで、対象のプレイを開始するとき、そのプレイに限り次のようにします。プロファイルの設定は書き換えません。

- セッションモードをG-BATTLEとして扱い、バトル用のスキン（`battle7` / `battle5`）と2面の表示を使います。スキンの枠が空なら従来どおり通常のスキンで表示され、2P側は見えません。
- 相手側は新しい再生方式 `Remote` で作ります（`BattleTargetPlayback::Remote`）。
  - 相手の譜面は、自分と同じ配置オプション・seed・`bms_random_seed` で作ります。ノーツ番号は自分の譜面と一致します。
  - リプレイも自動演奏も持ちません。
  - 2P側の描画は相手の譜面と相手の判定状態から行います（`display_uses_primary_arrangement = false`）。
  - 表示用の判定を出します（`publish_display_judgements = true`）。
- スコアの保存、IR送信、oraja_helperへの通知、linkへの送信（`play_start` 等）は、通常のプレイと同じ扱いです。
  `play_start` の `notes` と `total_notes` には、2P側のノーツを含めません。
- ライバルの譜面再現とG-BATTLEの相手選択は使いません（`arm` 中は従来どおり無効）。

### 11.3 相手の判定の受け渡し

- linkに `opponent_events` を追加します（bms-battle → BMZ）。フィールドは `events: Vec<JudgeEvent>` です。
  bms-battleは、相手の `judges` を受け取るたびに、従来の `opponent_judges` に加えて `opponent_events` を送ります（空POORを含む全件）。
  `opponent_begin` の送り直し（相手のクイックリトライ）で、それまでの `opponent_events` は無効になります。
- BMZはwindow threadで、`opponent_begin` 以降の `opponent_events` をすべて保持します。上限は200,000件で、超えたぶんは捨てます。
- 自分のプレイが始まるたび（クイックリトライを含む）に、保持している判定を先頭から判定スレッドへ渡し直します。プレイ中に届いたぶんは、その都度渡します。
- 受け渡しには `GameplayClient::edit` を使います。1フレームに1回まで、未送信ぶんをまとめて渡します。受け付けられなかった（`false`）場合は、次のフレームで同じ位置から送り直します。
  判定スレッドでの処理は、受け取った配列を待ち行列へ移すだけにします（ブロックする処理や確保の多い処理を置かない）。
- 4.2節の「gameplay専用スレッドには手を入れません」は、この節の受け渡しを例外とします。

### 11.4 判定スレッドでの適用

- 受け取った判定は、`time_us` の昇順で待ち行列に置きます。同じ時刻のものは届いた順です。
  1回に渡された配列の取り込みは、順序によらず O(n log n + 待ち行列の長さ) で終えます。
- 毎フレーム、`time_us` が自分の譜面時刻以下の判定を、古い順に相手側へ適用します。
  相手が先に進んでいる場合は、自分の譜面位置に合わせて表示されます。相手が遅れている場合は、届いた時点で表示されます。
- 1件の適用で行うこと:
  - `note_id` があれば、相手の譜面のそのノーツを判定済みにします。
  - 読み捨てる判定: 存在しない `note_id`、空POOR以外で `note_id` がないもの、相手の鍵盤にないレーン、範囲外の判定符号・`side`。
    読み捨てても、ほかの判定の適用は続けます。重複の除去は行いません。
  - 表示用の判定は、適用した時点の譜面時刻で出します（遅れて届いた判定も表示されます）。
  - 相手側のスコア（EX・コンボ・判定数）とゲージに反映します。ゲージは相手の `PlayStart.gauge` ではなく、自分と同じ種類で計算します。
    地雷とHCNのゲージ増減は届かないため、相手のゲージ表示は実際とずれることがあります。
  - 2P側のレーンへ表示用の判定（判定文字・コンボ・FAST/SLOW・ボム）を出します。
- `Remote` の相手には、手元の判定エンジンによる見逃しPOORを発生させません。判定が届いていないノーツは、時刻で画面から消えるだけです。
- `Remote` の相手は、自分のプレイの終了条件に関わりません。相手の判定がすべて届いていなくても、自分のリザルトは通常どおり確定します。
- LNの押下中の表示は再現しません（LNは通常の見た目で流れ、終点の判定が届いた時点で判定文字が出ます）。
- 相手の押鍵（キービーム）は表示しません。
- `opponent_end` または切断では、待ち行列を空にします。進行中のプレイの2P側は、そのまま判定なしで流れます。

### 11.5 スキン

- 同梱のdefaultスキンにはバトル用のスキンがありません。この節の表示には、利用者のバトル用スキンが必要です。
- 2面の間のスコアグラフは、既存のグラフ種別で作れます: 110（自分の現在値）と114（相手の現在値。4.6節の値）。スコア差は数値153です。
  2P側のEX・コンボ・判定数は、既存の2P / RIVALの参照（数値271・275・276・280〜289、LR2の2P参照）で表示できます。
- 第三者製スキンをもとにしたバトル用スキンは、利用者の手元だけで使うものとし、このリポジトリには含めません。

### 11.6 テスト

| 番号 | 対象 | 条件 |
|---|---|---|
| B1 | proto | `opponent_events` がJSONで往復する |
| B2 | bms-battle | 相手の `judges` が、`opponent_judges` と `opponent_events` の両方として自分のlinkへ届く。`opponent_events` は空POORを含み、`note_id` が保たれる |
| B3 | bmz-gameplay | `Remote` の相手: 譜面時刻より先の判定は適用されず、時刻が来ると適用される。適用後のEX・コンボ・判定数が判定列と一致する |
| B4 | bmz-gameplay | `Remote` の相手: 判定が届かないノーツが判定線を過ぎても、見逃しPOORにならない |
| B5 | bmz-gameplay | `Remote` の相手がいても、自分の全ノーツを処理すればリザルトが確定する |
| B6 | bmz-gameplay | 存在しない `note_id`、範囲外のレーン、不正な判定符号を含む配列で壊れない |
| B7 | bmz-player | `arm` 中・設定オン・7鍵SPで、開始オプションがG-BATTLE表示と `Remote` の相手になる。設定オフ、`arm` なし、DPではならない。プロファイルのセッションモードは変わらない |
| B8 | bmz-player | 保持した判定の渡し直し: プレイ開始で先頭から、`edit` が拒否されたら同じ位置から |
| B9 | 既存 | G-BATTLE・AUTOPLAY BATTLEの既存テストが通る |

## 12. かんたん接続

中継サーバーを別に用意したりURLを打ち込んだりせずに、「部屋を作る」と「招待コードを貼る」だけで対戦を始められるようにします。

### 12.1 利用者から見た流れ

- 部屋を作る側: 名前を入れて「部屋を作る」を押す。少し待つと招待コードが出るので、「コピー」を押して相手に送る。
- 入る側: 名前を入れ、受け取った招待コードを貼って「部屋に入る」を押す。
- 中継サーバーのURL欄は「詳しい設定」の中へ移します。従来どおりURLを設定した場合は、その中継サーバーを使います。

### 12.2 招待コード

- 形式は `<中継サーバーのURL>#<部屋コード>` です。例: `wss://example-words.trycloudflare.com/room#K7M2QX`
- 「部屋に入る」の入力欄は、次のどれでも受け付けます。前後の空白は除きます。
  - 招待コード（`#` を含む）: URL部分へ接続して、その部屋に入ります。URLは `ws://` か `wss://` で始まるものだけ受け付けます。
  - 6文字の部屋コードだけ: 設定済みの中継サーバーで入ります（従来の動作）。
- 招待コードで入った場合、そのURLは今回の接続にだけ使い、設定の `relay_url` は書き換えません。
- 招待コードでの接続に失敗した場合は、2秒おきに最大6回まで試してから `unreachable` にします（相手側で名前解決が遅れることがあるため）。
- 部屋コードだけを入れたのに `relay_url` が空の場合と、形が正しくない入力は、`relay_error: "bad_invite"` にします。
- ゲスト側の `invite_scope` は常に `"relay"` です。
- 部屋の中では、`UiState.room.invite` に招待コードを入れます。ホストは発行した招待コード、ゲストは自分が入力した招待コードです。

### 12.3 部屋を作るときの中継サーバーの決め方

「部屋を作る」で、上から順に当てはまるものを使います。
公開の中継サーバーを組み込んだビルドでは、1と2の間に公開サーバーが入ります（[battle-public-relay.md](battle-public-relay.md) 5.2節）。

1. 設定に `relay_url` がある: その中継サーバーを使います。招待コードは `relay_url#部屋コード` です。
2. `relay_url` が空: bms-battleの中で中継サーバーを起動し（内蔵中継）、自分はそこへ `ws://127.0.0.1:{port}/room` でつなぎます。相手に伝えるアドレスは次の順で決めます。
   1. **トンネル**: 設定 `tunnel` が `"auto"`（既定）で、`cloudflared` が見つかる場合。12.4節。内蔵中継は `127.0.0.1` にだけbindします。
   2. **公開アドレス**: 設定 `public_url`（例 `ws://203.0.113.10:39080/room`）がある場合。ポート開放済みの人向けです。内蔵中継は `0.0.0.0:39080` にbindします。
   3. **同じLAN内**: どちらもない場合。このPCのLANアドレスで `ws://192.168.x.x:39080/room` を作り、`UiState.room.invite_scope` を `"lan"` にします。内蔵中継は `0.0.0.0:39080` にbindします。
- 内蔵中継は、部屋を出るかツールを終了すると止めます。
- 準備中は `UiState.relay` を `"preparing"` にします。失敗したら `relay: "error"` と `relay_error` に符号を入れます（`tunnel_failed` / `relay_bind_failed`）。
- `UiState.room.invite_scope`: `"relay"`（設定した中継）/ `"tunnel"` / `"public"` / `"lan"`。

### 12.4 トンネル（cloudflared）

外から届くアドレスを、ポート開放なしで一時的に用意します。Cloudflareのクイックトンネル（アカウント不要）を使います。

- `cloudflared` は同梱しません。実行ファイルを、bms-battleと同じフォルダ、またはPATHの通った場所に置いてもらいます。見つからなければトンネルは使いません。
- 起動するコマンド: `cloudflared tunnel --no-autoupdate --url http://127.0.0.1:{内蔵中継のport}`
- 標準出力と標準エラーを読み、最初に現れた `https://<名前>.trycloudflare.com` を取り出します。招待コードのURLは `wss://<名前>.trycloudflare.com/room` です。
- `api.trycloudflare.com` はエラー文に現れるアドレスなので、トンネルのURLとして扱いません。
- URLが出てから名前解決できるようになるまで、2〜3秒かかります。それより早く問い合わせると「存在しない」という結果が最大60秒キャッシュされるため、URLを得てから6秒待ち、そのあと `wss://<名前>.trycloudflare.com/room` へ実際に接続できるまで2秒おきに試します。つながってから招待コードを表示し、それまでは `relay: "preparing"` のままです。
- 30秒以内にURLが得られない場合、URLを得てから90秒以内に接続を確認できない場合、途中で子プロセスが終了した場合は、子プロセスを止めて `tunnel_failed` にします。その場合は12.3節の2.2 / 2.3へは進まず、失敗として表示します（利用者が設定を見直せるように）。
- 部屋を出る、ツールを終了する、相手との試合が終わって部屋を閉じる、のいずれでも子プロセスを止めます。ツールが異常終了しても子プロセスが残らないようにします（Windowsでは `kill_on_drop` とジョブオブジェクト等）。
- Cloudflareは、同じ回線から短い間に何本もクイックトンネルを作ると、新しいトンネルの発行を一時的に断ります（cloudflared が「status 429」と出して終了する）。
  この場合は自動で作り直さず（作り直しを繰り返すと、断られる期間が延びるため）、`tunnel_failed` とは別の符号 `tunnel_rate_limited` で失敗を伝えます。
  `UiState.tunnel_retry_after_ms` に、断られてから10分を数え下げた残り時間を入れます（断られていなければ `null`）。その間も「部屋を作る」は押せますが、起動時の用意（12.9節）は自動ではやり直しません。
  10分たつと `null` に戻ります。待っている間は、設定を変えても起動時の用意をやり直しません。
  「status 429」の判定は、429を1つの数として読みます（4290等は対象外）。出力が途中で切れて届いても、行としてつなげて判定します。
  文言: 「Cloudflareが、新しい接続を一時的に受け付けていません。短い間に何度も接続を作ると起きます。10分ほど待ってから、もう一度「部屋を作る」を押してください。」
- cloudflared の出力と、接続確認1回ごとの結果は、debugで記録します（招待コードやホスト名をinfo以上には出さない）。
- 名前解決の確認は、OSの名前解決を使う前に、`trycloudflare.com` の権威サーバーへ直接問い合わせて行います（早すぎる問い合わせの結果がキャッシュされるのを避けるため）。権威サーバーへ問い合わせられない場合は、待ち時間を4秒延ばして代えます。
- トンネルを通るのは、対戦の内容（名前、譜面名、判定、スコア）です。「詳しい設定」に、トンネル使用時はCloudflareを経由する旨を1行で書きます。
- 設定 `tunnel` は `"auto"` か `"off"` です。

### 12.5 設定とUIの変更

`bms-battle.json` に追加: `tunnel`（既定 `"auto"`）、`public_url`（既定は空）。`UiState.config` にも同じ項目を出します。
`UiState` に追加: `tunnel_available: bool`（cloudflaredが見つかるか）。

UI → サーバー: `set_config` に `tunnel?`、`public_url?` を追加。`join_room { code }` の `code` に招待コードを渡せます。

入口の画面:

```
名前  [            ]

[部屋を作る]

招待コード [                          ] [部屋に入る]

詳しい設定 ▸        （開くと: 中継サーバーのURL、公開アドレス、トンネルを使う）
BMZ: つながっています
```

部屋の画面（相手を待っている間）:

```
相手が入るのを待っています。招待コードを相手に送ってください。

wss://example-words.trycloudflare.com/room#K7M2QX   [コピー]
```

文言:

- 準備中: 「接続を準備しています。」
- `invite_scope` が `lan` のとき: 「この招待コードは、同じネットワーク内の相手にだけ届きます。離れた相手と対戦するには、cloudflared を入れるか、詳しい設定で公開アドレスを指定してください。」
- `tunnel_failed`: 「外からつながるアドレスを用意できませんでした。cloudflared が起動できるか確認してください。」
- `relay_bind_failed`: 「中継を起動できませんでした。ポート39080をほかのプログラムが使っていないか確認してください。」
- 招待コードの形が正しくない: 「招待コードの形が正しくありません。相手から届いた文字列をそのまま貼ってください。」（`relay_error: "bad_invite"`）
- コピーした直後: ボタンの文字を1.5秒だけ「コピーしました」にします。
- トンネルの注記: 「トンネルを使うと、対戦の内容はCloudflareのサーバーを経由します。」

デザインは7.4節のままです。新しい部品（招待コードの表示、コピー、詳しい設定の開閉）も同じ規則で作ります。

### 12.6 テスト

| 番号 | 条件 |
|---|---|
| C1 | 招待コードの解析: 正しい形、`#` なしの6文字、`http://` 等の不正なURL、空、前後の空白 |
| C2 | `relay_url` が空・トンネルなし・`public_url` なしで部屋を作ると、内蔵中継が起動し、`invite_scope` が `lan`、招待コードが `ws://` で始まり部屋コードで終わる |
| C3 | C2の招待コードのアドレス部分を `127.0.0.1` に置き換えたものを、別のツールの `join_room` に渡すと入室でき、1ラウンドが最後まで進む。ゲスト側の `relay_url` は変わらない |
| C4 | `public_url` を設定すると、招待コードがその値で始まり、`invite_scope` が `public` |
| C5 | トンネル: 指定の文字列（`https://abc-def.trycloudflare.com` を含む行）を標準エラーに出すだけの身代わりコマンドを使い、招待コードが `wss://abc-def.trycloudflare.com/room#...`、`invite_scope` が `tunnel` になる。部屋を出ると子プロセスが終了する |
| C6 | トンネル: URLを出さない身代わりコマンドで、制限時間（テストでは短くする）後に `tunnel_failed` になり、子プロセスが終了する |
| C7 | `relay_url` を設定している場合は、内蔵中継もトンネルも起動せず、従来どおり動く（既存テストが通る） |
| C8 | 部屋を出たあと、内蔵中継のポートが解放され、もう一度部屋を作れる |

テストのために、トンネルのコマンドと引数、制限時間、内蔵中継のポート（0で自動）を `AppOptions` から差し替えられるようにします。

## 13. 相手のゲージとバトル用リザルト

### 13.1 相手のゲージ

これまで `Remote` の相手のゲージは、自分と同じ種類・GASなしで手元の判定から計算していました。
そのため、自分がGASを使っていても相手側は種類が固定で、0%になるとそのまま止まっていました。次の2段構えに改めます。

**相手が送ってくるゲージを表示する**

- `Tick` に `gauge_type: Option<String>` を追加します（`#[serde(default)]`）。値は現在選ばれているゲージの種類で、`PlayStart.gauge` と同じ表記です。GASで種類が変わると、この値も変わります。
- linkに `opponent_gauge` を追加します（bms-battle → BMZ）。フィールドは `time_us: i64`、`gauge: f32`、`gauge_type: Option<String>` です。
- bms-battleは、相手の `tick` を `opponent_gauge` として送ります。前回送ってから100msたっていない `tick` は送らずに覚えておき、100msたった時点で最新のものを送ります（1秒あたり10回まで）。
  ゲージの種類が前回送ったものから変わった `tick` だけは、間隔に関係なくすぐ送ります。
- BMZはwindow threadで受け取り、判定（11.3節）と同じ受け渡しで判定スレッドへ渡します。`opponent_begin` で無効にする点も同じです。保持の上限は20,000件です。
- 判定スレッドでは、`time_us` が自分の譜面時刻以下のうち最新のものを「相手のゲージ」として採用します。
- 採用した値がある間、相手側のゲージ表示（値・種類・最大値・ボーダー、ゲージ関連のタイマー）はそれに従います。手元で計算したゲージは表示に使いません。
- 知らない `gauge_type`、種類のないもの、範囲外の値（負・NaN・その種類の最大値超え）は読み捨てます。それまでに採用した値があればそれを保ち、1件も採用していなければ手元の計算を表示します。

**送られてこない場合は、自分と同じGAS設定で計算する**

- 相手からゲージが1件も届いていない間は、従来どおり手元の判定から計算します。
- このとき、相手側のゲージは自分と同じ種類に加えて、自分と同じGAS設定（`gauge_auto_shift` と `bottom_shiftable_gauge`）で作ります。
- リプレイやseedを相手にする従来のG-BATTLEは変更しません。

### 13.2 リザルトでの相手の値

- 自分のプレイが終わった時点で、届いている相手の判定とゲージを、譜面時刻に関係なくすべて適用してからリザルト用の相手の値を確定します。
  これで、リザルトの相手のEXスコアは、ターゲットとして表示する値（4.6節）と一致します。
- リザルトでも、相手の値を次の参照で読めるようにします（プレイ中と同じ値の出どころ）: 数値271（EX）、275（最大コンボ）、276（BP）、280〜284（判定数）、285〜289（判定の割合）。
  LR2の2P参照（120〜136）は従来から読めます。
- 相手がいたプレイかどうかは、既存の数値1970（セッションモード。G-BATTLEは4）で判別します。勝敗は既存の条件352（勝ち）/ 353（負け）/ 354（引き分け）で判別します。
- 相手のクリアランプ、FAST / SLOW、ゲージの推移は扱いません。

### 13.3 スキン（利用者の手元のもの）

- プレイ画面（LR2版バトル用）: リフトで持ち上がった判定線の下を覆う絵（リフトカバー）を、両面に追加します。
  BMZはLR2形式のスキンにもリフトを適用しますが、覆う絵がないと、判定線だけが浮いて見えます。
- リザルト画面（Lua版）: 相手がいたプレイ（数値1970が4）のときだけ、右側のグラフ表示の代わりに相手のリザルトを並べ、中央に勝敗を出します。
  相手がいないプレイでは、従来の表示のままにします。

### 13.4 テスト

| 番号 | 対象 | 条件 |
|---|---|---|
| D1 | proto | `Tick.gauge_type` と `opponent_gauge` がJSONで往復する。`gauge_type` のない古い `tick` も読める |
| D2 | bms-battle | 相手の `tick` が `opponent_gauge` として自分のlinkへ届く。値だけが変わる `tick` は100msに1回まで。種類が変わった `tick` はすぐ届く。間引いた最後の値は、次の機会に届く |
| D3 | bmz-gameplay | `Remote` の相手: 届いたゲージは譜面時刻が来るまで採用されず、時刻が来ると値と種類が表示用の状態に反映される |
| D4 | bmz-gameplay | `Remote` の相手: ゲージが届かない場合、自分と同じGAS設定で計算され、上位ゲージが0になると下位へ移る |
| D5 | bmz-gameplay | 不正な `gauge_type`・値を読み捨て、手元の計算の表示に戻る |
| D6 | bmz-gameplay | プレイ終了時に、時刻の来ていない判定とゲージもすべて適用される |
| D7 | bmz-render | リザルトで、相手がいる場合に数値271・275・276・280〜284が相手の値を返す。相手がいない場合は従来どおり |
| D8 | bmz-player | 送信する `tick` の `gauge_type` が、現在のゲージの種類になる |
| D9 | 既存 | G-BATTLE・Battle Linkの既存テストが通る |

### 12.7 準備中の進み具合の表示

「部屋を作る」から招待コードが出るまで、トンネルを使う場合は10秒ほどかかります。その間、いま何をしているかを画面に出します。

`UiState` に `relay_progress` を追加します。`relay` が `"preparing"` または `"connecting"` の間だけ値が入り、それ以外は `null` です。

```jsonc
"relay_progress": {
  "steps": ["relay", "tunnel", "settle", "probe"],  // この接続で通る段階を順に並べたもの
  "current": "settle",                               // いまの段階
  "elapsed_ms": 5200,                                // 準備を始めてからの時間
  "remaining_ms": 4800,                              // 終わるまでの見込み。見込めない段階では null
  "attempt": null                                    // 再試行中なら { "n": 2, "max": 6 }
}
```

段階と文言:

| 段階 | 文言 | いつ |
|---|---|---|
| `relay` | 中継を起動しています | 内蔵中継を起動している間 |
| `tunnel` | 外からつながるアドレスを取得しています | cloudflared を起動し、アドレスが出るのを待っている間 |
| `settle` | アドレスが使えるようになるのを待っています | アドレスが出てから、最初の確認までの待ち時間（6秒） |
| `probe` | つながることを確認しています | 実際に接続して確かめている間 |
| `connect` | 中継サーバーにつないでいます | 設定した中継サーバーや、招待コードの相手につないでいる間 |

- `steps` は使う方法で変わります。トンネルなら `["relay","tunnel","settle","probe"]`、公開アドレスやLANなら `["relay"]`、設定した中継サーバーや招待コードでの入室なら `["connect"]` です。
- `remaining_ms` は、`settle` の残りに、後ろの段階の目安（`probe` は2秒）を足した値です。`tunnel` の段階では、アドレス取得の目安（4秒）と後ろの段階の目安を足します。目安を過ぎたら `null` にします。
- 招待コードでの入室を再試行している間は、`attempt` に何回目かを入れます。
- 画面では、段階を上から順に並べ、終わったものに印をつけ、いまの段階を強調します。`remaining_ms` があれば「あと約N秒」を添えます。`attempt` があれば「（2回目 / 6回まで）」を添えます。
- 動きは、いまの段階の印の点滅だけにします（`prefers-reduced-motion` では止める）。進み具合のバーは使いません。

### 12.8 1人確認用の自動操作（開発用）

`bms-battle --auto-ready` で起動したツールは、ラウンドがConfirmに入ると自動で「準備OK」にし、結果が出ると自動で「次の曲へ」を押します。
1人で確認するときの相手役のツールに使います。`--help` には開発用と明記します。

### 12.9 起動時に接続を用意しておく

「部屋を作る」を押してから待たなくて済むように、ツールの起動時に内蔵中継とトンネルを先に用意します。

- 条件: 設定 `prewarm` が `true`（既定）、`relay_url` が空、`tunnel` が `"auto"`、cloudflared が見つかる。1つでも外れる場合は、従来どおり「部屋を作る」を押してから準備します。
- 起動直後に、12.3節の2.1（内蔵中継 + トンネル）と同じ手順で準備を始めます。進み具合は12.7節の `relay_progress` とは別に、`UiState.prewarm` で伝えます。

```jsonc
"prewarm": {
  "state": "preparing",          // "off" | "preparing" | "ready" | "failed"
  "progress": { ... }            // preparing の間だけ。形は relay_progress と同じ
  // "reason": failed のときの理由。"tunnel_rate_limited" | "tunnel_failed" | "relay_bind_failed"
}
```

- 「部屋を作る」を押したとき:
  - `ready`: 用意済みの中継とトンネルで、すぐ部屋を作って招待コードを出します。
    ただし、用意してから10分以上たっている場合は、先に1回だけ接続を確認します（12.4節の確認と同じ）。失敗したら、トンネルを作り直します（進み具合を表示）。
  - `preparing`: 準備の続きを `relay_progress` として表示し、終わりしだい部屋を作ります。
  - `failed` / `off`: 従来どおり、その場で準備します。
- 部屋を出たあとも、中継とトンネルは止めずに残します。次の部屋をすぐ作れます。
- 招待コードで相手の部屋に入っている間も、自分のトンネルは残します（部屋を出たあとすぐ作れるように）。
- トンネルの子プロセスが途中で終了した場合は `failed` にし、次に「部屋を作る」を押したときに作り直します。自動では作り直しません。
- 設定を変えた場合（`prewarm`、`tunnel`、`relay_url`、`public_url`）は、条件を評価し直します。条件から外れたら、部屋で使っていない中継とトンネルを止めます。
- ツールを終了すると、すべて止めます。
- 用意したトンネルを通るのは、部屋を作って相手が入ってからの対戦の内容だけです。用意してあるだけの間は、対戦の内容は流れません。

設定とUI:

- `bms-battle.json` と `UiState.config` に `prewarm: bool`（既定 `true`）を追加します。`set_config` で変更できます。
- 「詳しい設定」に「起動したときに接続を用意しておく」のチェックボックスを置きます。
  注記: 「オンにすると、ツールを開いている間、Cloudflareへの接続を1本保ちます。」
- 入口の画面の「部屋を作る」の横に、状態を1行で出します。
  - `preparing`: 「接続を用意しています（あと約N秒）」
  - `ready`: 「すぐに部屋を作れます」
  - `failed`: 「接続を用意できませんでした。部屋を作るときにもう一度試します。」
  - `off`: 何も出しません。

テスト:

| 番号 | 条件 |
|---|---|
| E1 | 条件を満たして起動すると、操作なしで `prewarm.state` が `preparing` → `ready` になる（身代わりのトンネル） |
| E2 | `ready` で「部屋を作る」と、準備の待ちなしで招待コードが出る。トンネルの子プロセスは1つだけ |
| E3 | `preparing` の途中で「部屋を作る」と、準備が終わってから部屋ができる。トンネルを二重に起動しない |
| E4 | 部屋を出ても子プロセスが残り、もう一度「部屋を作る」とすぐ招待コードが出る。部屋コードは新しくなる |
| E5 | `prewarm` を `false` にすると、部屋の外では子プロセスが止まる。`true` に戻すと再び用意する |
| E6 | 子プロセスが途中で終了すると `failed` になり、次の「部屋を作る」で作り直される |
| E7 | `relay_url` を設定している場合と、cloudflared がない場合は、用意しない（`off`） |
| E8 | ツールを終了すると子プロセスが終了する |

## 14. 開始を揃える

### 14.1 背景

これまでは、2人のBMZが同じころに `start_chart` を受け取るだけで、譜面が実際に流れ始める瞬間は揃えていませんでした。
選曲からプレイ開始までの時間は、譜面の読み込み、スキンの読み込み、Decideの長さ、開始前の操作（STARTを押しながらのハイスピード調整等）で人によって数秒変わります。
相手が自分より遅れて始まると、相手の判定はその差のぶん遅れて表示されます（11.4節）。

2人とも「あとは流し始めるだけ」の状態になるまで待ち、合図で同時に流し始めるように改めます。

### 14.2 BMZ側（Battle Link）

- `hello`（BMZ → bms-battle）に `caps: Vec<String>` を追加します（`#[serde(default)]`）。この節の動作に対応する本体は `"start_hold"` を入れます。
- `start_chart` に `hold: bool` を追加します（`#[serde(default)]`、既定 `false`）。`true` の場合、そのプレイは「開始待ち」になります。
- 開始待ちのプレイは、Playの画面でREADYに入る直前で止まります。止める場所は、READYに入る条件を確認している箇所（`maybe_start_ready_phase`）で、既存の条件（スキンの読み込み、譜面の設置、BGA、START / SELECTを押している間、ロード時間）に「開始待ちが解除されている」を加えます。
  止まっている間、画面はPlayのロード中の表示のままで、ノーツは動きません。ハイスピード等の調整は、通常のロード中と同じようにできます。
- 既存の条件がすべて満たされ、開始待ちだけが残った時点で、`start_ready` を1回送ります（BMZ → bms-battle。フィールドは `request_id`: 対応する `start_chart` の値）。
  そのあとでSTART / SELECTを押し直した場合でも、送り直しません。
- `release_start` を受け取ると、開始待ちを解除します（bms-battle → BMZ。フィールドは `lead_ms: u32`）。
  - 解除後は、START / SELECTを押していてもREADYへ進みます。
  - 譜面時刻0までの時間は、スキンの `PLAYSTART` ではなく `lead_ms` にします（スキンが違っても2人で同じ長さにするため）。`lead_ms` は500〜5000に丸めます。
- 開始待ちは、次の場合にも解除します。このときはスキンの `PLAYSTART` をそのまま使います。
  - 開始待ちになってから30秒たった。
  - linkが切れた、または「対戦ツール連携」をオフにした。
- 開始待ちのプレイをキャンセルした場合（Decideのキャンセル、ロード中の中断）は、開始待ちの状態を捨てます。
- クイックリトライ、通常の選曲からのプレイ、コース、Viewer等は、開始待ちになりません。
- `start_chart` を受けた時、`start_ready` を送った時、解除した時（理由つき）を、それぞれINFOで記録します。

### 14.3 bms-battle側

- 2人の間の `hello` に `caps: Vec<String>` を追加します（`#[serde(default)]`）。自分のBMZが `"start_hold"` を持ち、ツールもこの節に対応している場合に `"sync_start"` を入れます。
  BMZとつながる前に `hello` を送っていた場合は、つながった時点で送り直します。
- **両者が `"sync_start"` を持つ場合だけ**、この節の手順を使います。どちらかが持たない場合は、従来どおりです（`hold` なしの `start_chart`）。
- Countdownの間に、ホストは回線の往復時間を測ります。`ping { id }` を1秒おきに3回送り、ゲストは同じ `id` の `pong` をすぐ返します。最小の往復時間の半分を、片道の時間とみなします。測れなかった場合は0とします。
- `delay_ms` 経過後、両者は自分のBMZへ `start_chart`（`hold: true`）を送ります。
- 自分のBMZから `start_ready` を受け取ったら、相手へ `start_ready { round }` を送ります。
- ホストは、自分と相手の両方の `start_ready` が揃った時点で、相手へ `release { round, lead_ms: 2000 }` を送り、片道の時間だけ待ってから自分のBMZへ `release_start { lead_ms: 2000 }` を送ります。
  ゲストは、`release` を受け取ったらすぐ自分のBMZへ `release_start` を送ります。
- ホストは、最初の `start_chart` を送ってから20秒たっても揃わない場合、その時点で同じ手順の `release` を行います（揃っていない側は、準備ができしだい自分で始まります）。
- 相手が部屋を出た、またはどちらかの `start_result` が失敗だった場合は、待たずに自分のBMZへ `release_start` を送ります。
- `UiState.room.round` に `start_ready: { "me": bool, "peer": bool }` を追加します。`sync_start` を使わない場合は `null` です。
  画面では、開始の合図からプレイが始まるまでの間、「読み込みを待っています」の見出しの下に、自分と相手それぞれの状態（読み込み中 / 準備できました）を出します。
- プレイ中は、相手との時間差の目安を `round.start_offset_ms` に入れます。自分のBMZの最新の `tick` の譜面時刻と、届いた相手の `tick` の譜面時刻の差です（正なら自分が先）。回線の遅延を含む目安で、対戦画面の隅に「相手との時間差 約0.1秒」のように小さく出します。
- `sim` は `hold` に対応します。`start_chart`（`hold: true`）を受けたら `start_delay` 後に `start_ready` を送り、`release_start` を待ってから `lead_ms` 後に譜面時刻0としてプレイを始めます。`hello` に `"start_hold"` を入れます。

### 14.4 テスト

| 番号 | 対象 | 条件 |
|---|---|---|
| F1 | proto | `caps`、`hold`、`start_ready`、`release_start`、`ping` / `pong`、`release` がJSONで往復する。これらのない古いメッセージも読める |
| F2 | bmz-player | 開始待ちのプレイは、ほかの条件が揃ってもREADYに入らない。揃った時点で `start_ready` を1回だけ送る |
| F3 | bmz-player | `release_start` で解除され、譜面時刻0までが `lead_ms`（範囲外は丸める）になる。30秒・切断での解除ではスキンの値のまま |
| F4 | bmz-player | `hold` なしの `start_chart`、クイックリトライ、通常のプレイは開始待ちにならない |
| F5 | bms-battle | 両者が `sync_start` のとき: 両方の `start_ready` が揃ってから `release` が出る。ホストの `release_start` は片道の時間だけ遅れる。ゲストはすぐ |
| F6 | bms-battle | 片方が20秒たっても準備できない場合、ホストは20秒で `release` を出す。相手が部屋を出たら、すぐ `release_start` |
| F7 | bms-battle | どちらかが `sync_start` を持たない場合、`hold` なしの `start_chart` になり、`release` は出ない |
| F8 | bms-battle | 2つの `sim`（読み込み時間が1秒と4秒）で1ラウンド: 2人の譜面時刻0の差が、従来は約3秒、この節の手順では0.3秒以内になる |
| F9 | 既存 | これまでのテストが通る |

### 13.5 リザルトに出す相手の値を増やす

バトル用リザルトの相手側を、スキンの2P側パネルと同じ行構成で埋められるように、相手の値を増やします。

**リザルト直前の適用**

- 13.2節の「プレイ終了時にすべて適用」に加えて、リザルト画面へ入る直前にも、その時点までに届いた相手の判定とゲージをすべて適用します。
  自分のプレイが終わってからリザルトへ入るまでの数秒の間に届いた、相手の最後の判定を取りこぼさないためです。
- リザルト画面に入ったあとに届いた相手の値は、そのリザルトには反映しません。

**相手のクリアランプを受け取る**

- linkに `opponent_result` を追加します（bms-battle → BMZ）。フィールドは `clear: u8`（0〜10のランプ）です。
  bms-battleは、相手の `result` を受け取ったら送ります。`opponent_begin` の送り直しで無効になります。
- BMZは、リザルトへ入る時点で届いていれば、相手のクリアランプとして使います。
- 届いていない場合は、手元の値から求めます: 相手が全ノーツを処理し終えていて、相手のゲージ（種類と最終値）がクリア条件を満たしていれば、そのゲージの種類に対応するランプ。
  判定数からフルコンボ・パーフェクト・MAXを判別できる場合は、そのランプ。全ノーツを処理し終えていない場合は「なし」（0）とします。

**追加する参照（BMZ拡張。リザルトとプレイ中の両方で読める）**

相手がいない場合、数値は値なし、条件は偽です。番号は、[skin.md](skin.md) のBMZ拡張refの空きから連番で割り当て、skin.mdに表を追加します。

| 内容 | 種類 | 値 |
|---|---|---|
| 相手がいる | option | `Remote` の相手、またはG-BATTLEの相手がいるプレイ / リザルトで真 |
| 相手のFASTの数 | number | 自分のFAST数（リザルトの FAST）と同じ数え方 |
| 相手のSLOWの数 | number | 同上 |
| 相手のタイミング平均 | number | 自分の TIMING AVG と同じ単位・同じ数え方。判定ごとのずれ（`delta_us`）から求める |
| 相手のタイミングのばらつき | number | 自分の TIMING STDDEV と同じ単位・同じ数え方 |
| 相手のコンボブレイク数 | number | 自分の COMBO BREAK と同じ数え方 |
| 相手の空POORの数 | number | |
| 相手のクリアランプ | number | 0〜10。自分のクリアランプの参照と同じ並び |
| 相手のゲージの種類 | number | 自分のゲージ種類の参照と同じ並び |
| 相手のゲージの最終値 | number | 整数部。自分のゲージ値の参照と同じ単位 |
| 相手が全ノーツを処理し終えた | option | |

- 自分側の値に小数部用の参照（例: タイミング平均の小数部）がある場合は、相手側にも同じ形で用意します。
- 従来のG-BATTLE（リプレイの相手）でも、同じ参照が読めるようにします（リプレイから求まる値）。求まらない値は値なしで構いません。

**テスト**

| 番号 | 対象 | 条件 |
|---|---|---|
| G1 | proto / bms-battle | `opponent_result` がJSONで往復し、相手の `result` を受け取ると自分のlinkへ届く |
| G2 | bmz-gameplay | `Remote` の相手: 判定列（FAST / SLOW・ずれつき）から、FAST / SLOW数、タイミング平均・ばらつき、コンボブレイク数、空POOR数が、手計算と一致する |
| G3 | bmz-gameplay / bmz-player | リザルト直前の適用: プレイ終了後に届いた判定が、リザルト用の値に含まれる。リザルトに入ったあとの判定は含まれない |
| G4 | bmz-player | クリアランプ: `opponent_result` が届いていればその値。届いていなければ手元の値から求める（クリア / 失敗 / フルコンボ / 未完了で「なし」） |
| G5 | bmz-render | 追加した参照が、相手がいるリザルトとプレイ中で値を返し、相手がいない場合は値なし・偽になる |

## 15. 対戦中の名前

対戦中にBMZの画面へ出す名前を、2人とも「部屋に入る前に対戦ツールへ入れた名前」に揃えます。
対戦ツールの名前が空の場合は、BMZのプロファイル名を使います。

### 15.1 背景

- 相手の名前は、`opponent_begin` の `name`（相手が対戦ツールへ入れた名前）をターゲット名として表示しています。
- 自分の名前は、BMZのプロファイルの表示名のままでした。そのため、ツールの画面とBMZの画面で自分の名前が食い違います。

### 15.2 link の変更

どちらも省略できるフィールドです（`#[serde(default)]`、`None` のときは出力しない）。`protocol` は変えません。

| メッセージ | 追加するフィールド | 内容 |
|---|---|---|
| `opponent_begin`（bms-battle → BMZ） | `self_name: Option<String>` | 部屋での自分の名前（`Room::me_name`） |
| `hello`（BMZ → bms-battle） | `player_name: Option<String>` | BMZの現在のプロファイルの表示名 |

古い相手はこれらのフィールドを無視します。届かない場合の動作は、これまでと同じです。

### 15.3 BMZ側

- `opponent_begin` の `self_name` を、相手の状態（`OpponentState`）と一緒に保持します。前後の空白を除き、空なら `None` として扱います。
- 相手の表示中（`opponent_begin` から `opponent_end` までの間のプレイと、そのプレイから入ったリザルト。4.6節・13.2節の相手の値と同じ条件）は、スキンへ渡す自分の名前を `self_name` にします。
  対象は、プロファイルの表示名を出しているプレイヤー名の参照すべてです（文字列ref 2 と、Luaへ渡す同じ値）。
  相手の名前（ターゲット名・ライバル名）の扱いは変えません。
- 毎フレーム渡す名前（文字列ref 2）は、`opponent_begin` が届いた時点から切り替えます。
  Luaスキンが読み込み時に受け取る名前は、読み込みの時点で `opponent_begin` が届いていれば `self_name`、まだならプロファイルの表示名です。
  相手の `play_start` が遅れて届いた場合でも、スキンは読み込み直しません（リザルトは読み込みが後なので `self_name` になります）。
- `self_name` がない場合と、相手の表示をしていないプレイ・リザルトでは、これまでどおりプロファイルの表示名です。
- 変えるのは表示だけです。プロファイル、スコア保存、IR送信、リプレイに記録する名前は変えません。
- `opponent_end`・切断・連携の無効化のあとは、次に画面を作る時点からプロファイルの表示名へ戻ります。
- `hello` に、接続時点のプロファイルの表示名を `player_name` として入れます。空なら入れません。
  プロファイルを切り替えた場合は、次に接続し直したときの `hello` から新しい名前になります。

### 15.4 bms-battle側

- `opponent_begin` を送るとき、`self_name` に `Room::me_name` を入れます。
- BMZの `hello` の `player_name` を、`clean_name` と同じ規則（前後の空白を除き24文字まで）で保持します。BMZが切断したら捨てます。
- 自分の名前の決め方（`my_name`、relayの `create` / `join`）を次の順にします。
  1. 設定の `name`（空でなければ）
  2. BMZから届いた `player_name`（あれば）
  3. `Player`
- 名前は、これまでどおり部屋を作る・入る時点の値で固定します（`Room::me_name`）。部屋の中で名前の欄を変えても、その部屋では変わりません。
- `/ws` のstateに `bmz_player_name: Option<String>` を追加します。
  UIは、名前の欄が空のとき、この値をプレースホルダーに出します（例: 「rian（BMZの名前）」）。値がなければ、これまでのプレースホルダーのままです。
  `innerHTML` は使いません。
- `sim` は `hello` に `--name` の値を `player_name` として入れます。

### 15.5 使い方の文書

[battle-guide.md](battle-guide.md) の名前の説明に、次の2点を足します。

- 対戦中は、BMZの画面でも、自分と相手の名前がツールに入れた名前になる。
- 名前の欄を空にしておくと、BMZのプロファイル名を使う。

### 15.6 テスト

| 番号 | 対象 | 条件 |
|---|---|---|
| H1 | proto | `self_name` つき・なしの `opponent_begin`、`player_name` つき・なしの `hello` がJSONで往復する。フィールドのない古いJSONも読める。`None` のときは出力に現れない |
| H2 | bms-battle | `opponent_begin` の `self_name` が、部屋に入った時点の自分の名前になる。部屋に入ったあとで設定の名前を変えても変わらない |
| H3 | bms-battle | 設定の名前が空でBMZの `player_name` がある場合、relayの `create` / `join` と相手への `hello` の名前が `player_name` になる。設定の名前があれば設定を優先する。どちらもなければ `Player` |
| H4 | bms-battle | stateの `bmz_player_name` が、BMZの `hello` で入り、BMZの切断で消える |
| H5 | bmz-player | `self_name` つきの `opponent_begin` のあと、プレイとリザルトでスキンへ渡る自分の名前が `self_name` になる。相手の名前は `name` のまま |
| H6 | bmz-player | `self_name` なし（または空白だけ）の `opponent_begin`、相手のいないプレイ、`opponent_end` のあとは、プロファイルの表示名になる |
| H7 | bmz-player | 送る `hello` に、プロファイルの表示名が `player_name` として入る |
| H8 | 既存 | これまでのテストが通る |

## 16. ほかのプレイヤーとの対戦（第0段階: 共通化）

linkを、BMZ Player以外のプレイヤー（最初の対象はOpenLR2）でも実装できるようにします。
メッセージの形と、種類の違うプレイヤーどうしの決まりは [battle-link-protocol.md](battle-link-protocol.md) にまとめました。
この節は、その文書に合わせるための `bms-battle-proto`・`bms-battle`・`bmz-player` の変更です。

この段階では、相手のプレイヤーがlinkの「必須」のメッセージを送るだけ（曲の開始は手動、相手の表示なし）でも、対戦が成立するところまでを作ります。
配置の並び順を揃える機能（`arm_layout`）は含めません。

### 16.1 proto

どれも省略できるフィールドです（`#[serde(default)]`、値がないときは出力しない）。`PROTOCOL` は `1` のままです。

| 型 | 追加 | 内容 |
|---|---|---|
| `LinkEvent::Hello` | `engine: Option<String>` | `"bmz"` / `"lr2"` |
| `PlayStart` | `lane_hash: Option<String>` | 共通仕様 3.7節 |
| `PlayStart` | `time_offset_us: Option<i64>` | 共通仕様 3.6節。ない場合は0 |
| `LinkCommand::QueryChart` / `StartChart` | `md5: Option<String>` | |
| `PeerMessage::Hello` | `engine: Option<String>`, `app: Option<String>` | 相手のプレイヤーの系統と名前（表示用） |

- `lane_hash(notes: &[LayoutNote]) -> Sha256Hex` を追加します（共通仕様 3.7節。並べ方は `layout_hash` と同じ）。
- 機能の名前を定数にします: `query_chart` `start_chart` `start_hold` `arm_seed` `arm_layout` `opponent`。

### 16.2 bmz-player

- `hello` に `engine: "bmz"` を入れ、`caps` に `query_chart` `start_chart` `start_hold` `arm_seed` `opponent` を入れます。
  アリーナの表示に対応した本体は、さらに `arena` を入れます（[battle-arena.md](battle-arena.md) 6節）。
- `play_start` に `lane_hash` を入れます。
- `play_start` に `time_offset_us` を入れます。値は、そのプレイの譜面の `metadata.start_note_margin`（マイクロ秒）です。0のときは入れません。
  **これまで送っていた時刻（`notes`、`judges`、`tick`、`end_time_us`）と `layout_hash` は変えません**（古い版のBMZとの照合を保つため）。
- `query_chart` / `start_chart` の `md5` は使いません（SHA-256で引けるため）。
- `opponent_events` の `note_id` が `null` の判定は、これまでどおり空POOR以外を読み捨てます（11.4節）。
  スコアとグラフは `opponent_judges` から求めるので、読み捨てても数値は正しく出ます。2P側のノーツの判定済み表示と判定文字だけが出ません。

### 16.3 bms-battle

**自分のプレイヤーの機能**

- 自分のプレイヤーの `hello` から、対応機能の集合を求めます（共通仕様 3.3節。`app == "bmz-player"` で `engine` がない場合の例外を含む）。
- プレイヤーがつながってから `hello` が届くまでの間は、機能を1つも持たないものとして扱い、命令を送りません。
  `hello` が届いた時点で、その時点の状態に必要な命令（`arm`、所持の確認など）を送ります。
- 機能のない命令は送りません（共通仕様 5.5節の表）。
  - `query_chart` がない: 所持の確認を省き、自分は「持っている」として `have` を送ります。
  - `start_chart` がない: 開始の合図で `start_chart` を送らず、stateに `manual_start: true` を出します。
    UIは、プレイの待ち画面に「{プレイヤー名}で、この曲を始めてください。」と譜面名を出します。
    提案された譜面と同じ `sha256` の `play_start` が届いたら、これまでの `start_result { ok: true }` のあとと同じ扱いにします。
    違う譜面の `play_start` は、これまでの「対戦と関係ないプレイ」と同じ扱いです。
  - `arm_seed` がない: `arm` / `disarm` を送りません。
  - `opponent` がない: `opponent_*` を送りません。
- `query_chart` と `start_chart` には、譜面の `md5` が分かっていれば付けます。

**異機種の部屋**

- 相手への `hello` に、自分のプレイヤーの `engine`（ない場合は `"bmz"`）と `app` を入れます。プレイヤーがつながっていない場合は入れません。
  自分のプレイヤーが接続・切断・交代したら、`hello` を送り直します（14.3節の送り直しと同じ経路）。
- 2人の `engine` が違う（相手の `engine` がない場合は `"bmz"` とみなす）間、次のようにします。
  - `arm` を送りません。`go` の `seed` は送りますが、使いません。
  - 部屋の「配置」は「各自」に固定し、UIでは選べないようにして、理由を1行で出します
    （「相手とプレイヤーの種類が違うため、配置は各自で設定します。」）。
  - 配置の照合（`same_layout`）は `lane_hash` で行います。どちらかにない場合は `null`（不明）です。
  - `opponent_events` の `note_id` を置き換えます（共通仕様 5.3節）。置き換え表は、2人の `play_start` が揃った時点で作り、
    どちらかが `play_start` を送り直したら作り直します。条件を満たさない間は `note_id` を `null` にします。
    相手の `notes` にない番号も `null` にします。
  - `opponent_events` と `opponent_gauge` の `time_us` を、自分のプレイヤーの基準へ直します（共通仕様 5.3.1節）。
  - 開始のずれの表示（`start_offset_ms`）も、2人の時刻からそれぞれの `time_offset_us` を引いてから比べます。
- 同じ系統どうしの部屋の動作は、これまでと変えません（`layout_hash` で照合、`note_id` はそのまま）。

**ルールの違いの表示**

- 2人の `play_start` が揃ったら、共通仕様 5.4節の2項目を照合し、stateの `round.rule_notes: Vec<String>` に違いの符号を入れます
  （`"total_notes"`、`"rule_mode"`）。一致していれば空です。
- 文言に使う値として、stateに `round.rule_modes`（2人の `rule_mode`）を出します。ほかにUI用として `room.mixed_engine`（異機種の部屋か）と `player_app`（自分のプレイヤーの `app`）を出します。
- UIは、プレイ画面と結果画面に、符号ごとに1行で出します。
  - `total_notes`: 「ノーツ数が違います（あなた {n} / 相手 {m}）。LNの数え方などの設定が違う可能性があります。」
  - `rule_mode`: 「判定ルールが違います（あなた {a} / 相手 {b}）。」
- 勝敗の判定は変えません。

**相手のプレイヤーの表示**

- stateの `room.peer` に `app: Option<String>` を足し、UIは相手の名前の横に小さく出します（`bmz-player` は「BMZ」、`openlr2` は「OpenLR2-Battle」、ほかはそのまま）。
  `innerHTML` は使いません。相手の `app` は24文字までに切り詰めます。

**`sim`**

- `bms-battle sim` に `--engine NAME`（既定 `bmz`）と `--caps LIST`（カンマ区切り。既定は全機能）を足します。
  `--caps none` で、必須のメッセージだけを送るプレイヤーを模擬します。この場合、`start_chart` を待たず、
  部屋の開始の合図（`sim` 自身は知らないため、起動から `--start-after-ms` で指定した時間後）に自分でプレイを始めます。
- `--engine lr2` のとき、`LayoutNote.id` を「レーンごとの連番 × 100 + レーン番号」のように、BMZと違う付け方にします（置き換えの確認用）。

### 16.4 確認した事実（実装前の調査）

- BMZの時刻は、最初のノーツが1秒より前にある譜面で、全体が後ろへずれています（`bmz-chart` の `apply_start_note_margin`。ずらした量は `metadata.start_note_margin`）。
  `LayoutNote`・`JudgeEvent`・`tick`・`end_time_us` はすべて、ずらしたあとの時刻です。
  このため、時刻そのものは変えず、ずらした量を `time_offset_us` で知らせる形にしました（16.1〜16.3節、共通仕様 3.6節・5.3.1節）。
- BMZのLNは、LN / HLNでは `advances` が真の判定が始点の番号で1件出ます。CN / HCNでは始点と終点で2件出て、終点は `notes` にない番号です。
  終点の判定は、置き換えで `null` になります（共通仕様 3.8節・5.3節）。異機種の部屋でCN / HCNを使うとノーツ数が合わなくなるため、「ノーツ数が違います」の知らせの対象になります。

実装者への確認事項: CN / HCNのプレイで、`advances` が真の判定の数が `total_notes`（`scored_total_notes`）と一致することを確かめてください。一致しない場合は報告してください（実装は進めて構いません）。

### 16.5 テスト

| 番号 | 対象 | 条件 |
|---|---|---|
| J1 | proto | 追加したフィールドつき・なしのJSONが往復し、ない古いJSONも読める。`lane_hash` は、時刻だけが違う2つの `notes` で一致し、レーンが違えば変わる |
| J2 | bmz-player | `hello` に `engine` と機能一覧が入る。`play_start` の `lane_hash` が `notes` から求めた値と一致する |
| J3 | bms-battle | `caps` が空で `app` が `bmz-player` 以外のプレイヤー: `query_chart`・`start_chart`・`arm`・`opponent_*` が1つも送られない。`app == "bmz-player"` で `engine` なし・`caps` なしの古い `hello` では、これまでどおり送られる |
| J4 | bms-battle | `start_chart` のないプレイヤー: 開始の合図で `manual_start` が真になり、提案と同じ `sha256` の `play_start` でプレイ中になる。違う譜面の `play_start` ではならない |
| J5 | bms-battle | 異機種の部屋: `arm` が送られない。`same_layout` が `lane_hash` で決まる（一致・不一致・不明）。同じ系統の部屋では `layout_hash` で決まる |
| J6 | bms-battle | 異機種の部屋で `lane_hash` が一致: `opponent_events` の `note_id` が、同じレーンの同じ順番の自分の番号に置き換わる。相手の `notes` にない番号、不一致、`play_start` 未着: `null` になる。同じ系統の部屋: そのまま |
| J6b | bms-battle / bmz-player | 異機種の部屋: `opponent_events` と `opponent_gauge` の `time_us` が「相手の時刻 − 相手の `time_offset_us` + 自分の `time_offset_us`」になる。同じ系統の部屋では変わらない。BMZの `play_start` の `time_offset_us` が譜面の `start_note_margin` と一致し、`notes` の時刻と `layout_hash` はこれまでと同じ |
| J7 | bms-battle | `rule_notes`: ノーツ数の違い、判定ルールの違い（`Lr2` と `Lr2Oraja` は一致扱い）が入る |
| J8 | bms-battle | `sim --engine lr2 --caps none` と通常の `sim` で1ラウンドが最後まで進み、勝敗が出る |
| J9 | 既存 | これまでのテストが通る |

## 17. プレイする側と、2人のオプションが違う場合

### 17.1 背景と考え方

これまでは、2人のBMZに同じseedを渡し、鍵盤番号で同じ配置にしていました。この方法には2つの穴があります。

- **プレイする側が違う場合。** 1P側（皿が左）の人と2P側（皿が右）の人では、皿の隣の鍵盤が1鍵と7鍵で逆です。
  鍵盤番号で同じ配置だと、皿から見た配置は左右逆になり、同じ譜面になりません。
- **2人の配置オプションが違う場合。** 部屋の「配置」が「各自」で、片方がRANDOM、もう片方がS-RANDOMのようなとき、
  自分の画面の2P面は「自分と同じ配置」で相手の譜面を作っていたため、相手が実際に見ている配置と違うものが映っていました。

この節では、配置を「皿から見た並び」で揃え、相手の譜面を相手の実際のオプションで作ります。

- **皿から見た並び**: 皿の隣の鍵盤を1番目として数えた位置。1P側では鍵盤kがk番目、2P側では鍵盤kが（鍵盤数 + 1 − k）番目です。
- 皿から見て同じ配置にするには、2P側の人の配置を、鍵盤の範囲で左右反転します（以下「側の反転」）。皿のレーンは動かしません。
- 側の反転をかけるのは、配置が乱数で決まるオプションのときだけです: `random` `r-random` `s-random` `spiral` `h-random` `all-scratch` `random-ex` `s-random-ex` `f-random` `mf-random`。
  `off`（正規）と `mirror` は、プレイする側によらず、選んだとおりにします（正規はどちらの側でも正規）。

対象は、同じ系統（`engine` が同じ）どうしの部屋です。異機種の部屋（16節）は `arm` を送らないので、この節の対象外です。

### 17.2 プレイする側の申告（bms-battle）

BMZ本体には「どちらの側でプレイするか」の設定がありません（皿の位置はスキンの設定です）。そのため、対戦ツールで申告します。

- 設定に `side: String`（`"1p"` / `"2p"`、既定 `"1p"`）を足し、`bms-battle.json` に保存します。`set_config` で変えられます。
- UIの入口（名前の下）に「プレイする側」を置きます。選択肢は「1P側（皿が左）」「2P側（皿が右）」です。部屋の中でも変えられます（次のラウンドから効きます）。
- 補足の1行: 「2P側を選ぶと、RANDOMなどの配置を左右反転して、相手と皿から見て同じ配置にします。」

### 17.3 配置オプションの通知（BMZ → bms-battle）

- linkに `options` を足します（BMZ → bms-battle）。フィールドは `arrange: String`（プロファイルで現在選ばれている1P側の配置オプション。表記は `play_start.arrange` と同じ）です。
  接続直後（`hello` のあと）と、値が変わったときに送ります。
- 対応機能の名前は `options` です（共通仕様 3.3節に足します）。BMZの `hello` の `caps` に入れます。

### 17.4 相手との共有（peer）

- peerに `player` を足します。フィールドは `side: String`、`arrange: Option<String>`（自分のBMZから届いた `options.arrange`。届いていなければ `None`）です。
  部屋に入ったとき（`hello` の直後）と、どちらかの値が変わったときに送ります。
- 相手から `player` が届かない場合（古い版）は、相手を「1P側、配置オプションは不明」として扱います。
- stateの `room.me` と `room.peer` に `side` と `arrange`（不明なら `null`）を出します。

### 17.5 開始のとき（bms-battle → BMZ）

開始の合図（`go`）のとき、各ツールは自分と相手の「使う配置」と「側の反転」を決めます。

- 使う配置: 部屋の「配置」が指定されていればその値。「各自」なら、その人の `arrange`（不明なら不明のまま）。
- 側の反転: その人が2P側で、使う配置が17.1節の「乱数で決まるオプション」なら真。使う配置が不明なら偽。

`arm` に、省略できるフィールドを2つ足します。

| フィールド | 型 | 内容 |
|---|---|---|
| `mirror` | `bool`（省略時は偽） | 自分の譜面に側の反転をかける |
| `opponent` | `{ arrange: String, mirror: bool }`（省略可） | 相手の譜面を作るときの配置オプションと側の反転 |

- `mirror` と `opponent` は、自分のBMZが機能 `arm_mirror` を名乗っているときだけ付けます。
- `opponent` は、相手の使う配置が分かっているときだけ付けます。
- 自分が2P側で、自分のBMZが `arm_mirror` を名乗っていない場合は、反転できません。stateに `side_unsupported: true` を出し、
  UIは部屋の画面に「このBMZは古い版のため、2P側の配置の反転に対応していません。」と出します。

### 17.6 BMZ側

- 対応機能 `arm_mirror` を名乗ります。`ArmedBattleSeed` に `mirror` と `opponent` を保持します。
- **自分の譜面**: `arm` の配置とseedで配置を決めたあと、`mirror` が真なら鍵盤の範囲（7鍵は1〜7、5鍵は1〜5）で左右反転します。皿のレーンは動かしません。
  反転の対象は11.1節と同じ（7鍵・5鍵のシングルプレイ）です。対象外のプレイでは `mirror` を無視します。
  クイックリトライでも同じ配置になります。
- **スコアの保存・リプレイ・IR送信**: 配置オプションによって2通りです（17.9節の調査結果）。
  - seedの置き換えで反転後の配置を再現できるもの（`random` `r-random` `random-ex` `f-random` `mf-random`）:
    RIVALCHART MIRRORと同じ方法で、オプションとseedを置き換えます。スコア・リプレイ・IR送信は通常どおりで、リプレイから同じ配置が再現されます。
    `f-random` と `mf-random` は反転で互いに入れ替わるため、保存と `play_start.arrange` には実際に使った名前が入ります。
  - ノーツごとに配置が決まるもの（`s-random` `spiral` `h-random` `all-scratch` `s-random-ex`）:
    seedでは反転後の配置を再現できないため、**「配置を決めたあとに鍵盤を左右反転した」ことをリプレイに記録します**。
    - リプレイのデータに、省略できる真偽値を1つ足します（名前は既存の項目の付け方に合わせる。以下「反転の印」）。
      ない場合は偽で、これまでのリプレイはそのまま読めます。
    - リプレイの再生、リザルトからのリプレイ保存（手動のスロットを含む）、クイックリトライ、リザルトからのやり直しは、
      反転の印を引き継ぎ、同じ配置になります。
    - スコアの保存とIR送信は通常どおりです。保存するオプションとseedは、反転前のものです。
    - 反転の印を知らない版（純正0.5.3や、この変更より前の版）でこのリプレイを再生すると、反転前の配置で再生され、プレイとずれます。
      IRに送ったseedからほかの人が譜面を借りた場合も、反転前の配置になります。この2点は制限として文書に書きます。
- **相手の譜面（`Remote`）**: `opponent` があれば、相手の配置オプション・同じseed・相手の側の反転で作ります。なければ、これまでどおり自分と同じ配置で作ります。
  2P面の描画、判定の適用（11.4節）、ゲージ、リザルトの相手の値は、この相手の譜面に対して行います。
- **`play_start`**: `mirror: bool`（真のときだけ出力）を足します。`arrange` は実際に使ったオプションの名前、`notes` は反転後の実際のレーンです。
- `options` を送ります（17.3節）。

### 17.7 配置の照合と表示（bms-battle）

- 同じ系統どうしの部屋の `same_layout` は、2人の `play_start.mirror` が違う場合、相手の `notes` の鍵盤レーンを左右反転してから `layout_hash` を求め、自分の `layout_hash` と比べます。
  `mirror` が同じ場合は、これまでどおり `layout_hash` どうしを比べます。
- 表示の文言:
  - 一致・反転なし: 「同じ配置」（これまでどおり）
  - 一致・片方が反転: 「同じ配置（皿から見て同じ。2P側は左右反転）」
  - 不一致: 「配置が違います。」（これまでどおり）
- 部屋の画面（提案〜準備のあいだ）に、2人の側と配置オプションを出します。例: 「あなた 1P側・RANDOM ／ 相手 2P側・S-RANDOM」。不明な配置は出しません。
- 2人の使う配置が両方分かっていて違う場合は、その下に1行で知らせます: 「2人の配置オプションが違うため、配置は揃いません。」。開始は止めません。
- stateには、`round.same_layout_mirrored`（片方だけ反転して一致を比べたか）と `room.arrange_differs`（2人の使う配置が違うか）を出します。

### 17.8 2人のオプションが違う場合のまとめ

| 違うもの | 動作 |
|---|---|
| 配置オプション（部屋の「配置」が「各自」） | それぞれ自分のオプションでプレイする。2P面には相手の実際の配置が映る。開始前に知らせる |
| プレイする側 | 乱数で決まる配置は、2P側の人を左右反転して、皿から見て同じにする。正規とMIRRORはそのまま |
| ゲージ | 相手のゲージは、相手の種類と値で表示する（13.1節） |
| 判定ルール、LNの数え方 | プレイ画面と結果画面で知らせる（16.3節の `rule_notes`。同じ系統の部屋でも出す） |
| ハイスピード、レーンカバー、スキンなど表示の設定 | 対戦には影響しない |

### 17.9 実装者への確認事項

実装の前に本体のコードで確かめ、仕様と違っていたら実装せずに報告してください。

- ノーツ番号（`LayoutNote.id` / 判定の `note_id`）が、配置オプションと側の反転によらず、同じ譜面なら同じノーツに同じ番号が付くこと。
  （相手の譜面を相手のオプションで作っても、届いた `note_id` で正しいノーツを引けることの前提です）
- RIVALCHART MIRRORで左右反転したプレイを、リプレイがどう再現しているか（RANDOMはseedの置き換え、S-RANDOMなどはどうか）。
  側の反転でも同じ方法が使えるか。使えない配置オプションがある場合は、その一覧。
- `*-ex` や `all-scratch` など、皿のレーンを含めて入れ替える配置で、鍵盤の範囲だけを反転して問題がないか。

### 17.10 テスト

| 番号 | 対象 | 条件 |
|---|---|---|
| M1 | proto | `arm` の `mirror` / `opponent`、`options`、peerの `player`、`play_start.mirror` がJSONで往復し、ない古いJSONも読める。偽・なしのときは出力に現れない |
| M2 | bmz-player | `mirror` つきの `arm`: 7鍵のRANDOMとS-RANDOMで、反転なしの配置と比べ、すべてのノーツのレーンが 8 − 元のレーン（皿はそのまま）になる。5鍵では 6 − 元のレーン。ノーツ番号は変わらない |
| M3 | bmz-player | BMZは、`mirror` が真なら配置オプションによらず反転する（反転するかどうかの判断はツール側が行う）。DPなど対象外のプレイでは `mirror` を無視する。クイックリトライでも同じ配置になる |
| M4 | bmz-player | `opponent` つきの `arm`: 相手の譜面が、相手の配置オプションと側の反転で作られる（自分がRANDOM、相手がS-RANDOM・反転ありで、相手の譜面のレーンが期待どおり）。`opponent` なしなら自分と同じ配置 |
| M5 | bmz-player | 側の反転をかけたプレイ: 10種すべてで、スコアが保存され、保存したリプレイから同じ配置が再現される（seedで再現できる5種はseedの置き換え、残りの5種は反転の印）。反転の印のない古いリプレイは、これまでどおり読める |
| M6 | bmz-player | `options` が、接続後と配置オプションの変更時に送られる。`hello` に `options` と `arm_mirror` が入る |
| M7 | bms-battle | 使う配置と側の反転の決め方（17.5節）: 部屋の指定 / 各自、1P側 / 2P側、乱数で決まる配置 / 正規・MIRROR、不明、の組み合わせで、`arm` の `mirror` と `opponent` が期待どおり。`arm_mirror` のないBMZには付かず、2P側なら `side_unsupported` が真 |
| M8 | bms-battle | `same_layout`: 片方だけ反転した2人で、皿から見て同じ配置なら真、違えば偽。反転が同じ2人ではこれまでどおり |
| M9 | bms-battle | peerの `player` が届かない相手は、1P側・配置不明として扱われる。部屋の「配置」が「各自」なら `opponent` なし、指定ありなら `opponent` はその配置で反転なし。stateに2人の `side` と `arrange` が出る |
| M10 | bms-battle | `sim` 2つ（片方 `--side 2p`、部屋の配置RANDOM）で1ラウンド: 2人の `notes` が鍵盤の左右反転の関係になり、`same_layout` が真になる。`sim` に `--side` と `--arrange` を足す |
| M11 | 既存 | これまでのテストが通る |

## 18. 公開の中継サーバーと、記録の収集

利用者が cloudflared を入れずに6文字の部屋コードだけで対戦できるようにする公開サーバーと、
不具合を調べるための記録の収集は、[battle-public-relay.md](battle-public-relay.md) で定めます。
5節（relay）、12.2節（招待コード）、12.3節（中継サーバーの決め方）、12.9節（起動時の用意）を拡張します。

## 19. 操作を減らす

対戦のたびに利用者がツールの画面で行う操作を減らします。変えるのは `bms-battle`（ツールと画面）だけです。
BMZ本体、プレイヤーとの連携（link）、ツールどうしのやりとり（peer）、中継サーバーは変えません。
そのため、相手がこの節より前の版のツールでも、これまでどおり対戦できます。

この節のあとの、1曲ごとの操作は次のとおりです。

| 立場 | これまで | この節のあと |
|---|---|---|
| 選曲する人 | 「この曲で対戦する」→「準備OK」→（結果のあと）「次の曲へ」 | 「この曲で対戦する」だけ |
| 相手 | 「準備OK」→（結果のあと）「次の曲へ」 | 何も押さない |

### 19.1 部屋コードを入れたら、そのまま入る

入口の「招待コード」の欄の中身が、入力か貼り付けで「完成した招待コード」になったとき、「部屋に入る」を押したのと同じ処理をします。

- 完成した招待コードとは、前後の空白を除いた中身が、次のどちらかであるものです。
  - 部屋コード6文字（12.2節の文字の集合。小文字は大文字として扱う）
  - `ws://` か `wss://` で始まり、`#` のあとが部屋コード6文字のもの
- 判定は画面側で行います。中身が「完成していない」から「完成した」へ変わったときに1回だけ送ります。
  同じ中身のまま、もう一度送ることはしません（入れなかったあとに中身を変えると、また判定します）。
- 接続の用意の途中など、「部屋に入る」が押せない間は送りません。押せるようになった時点で、中身が完成していれば送ります。
- 欄で Enter を押したときも、「部屋に入る」と同じ処理をします（中身が空でなければ）。
- 「部屋に入る」ボタンは残します。

### 19.2 部屋を作ったら、コードをコピーする

この画面で「部屋を作る」を押して部屋ができ、招待コードが初めて表示されたとき、画面は招待コードをクリップボードへ書き込みます。

- 書き込めたときは、招待コードのそばに「コピーしました。相手に送ってください。」と出します。
- 書き込めなかったとき（ブラウザが許可しない場合など）は、何も出しません。エラーにもしません。「コピー」ボタンはこれまでどおり使えます。
- 1つの部屋につき1回だけ行います。ページを開き直したとき、別の画面から作られた部屋を表示したときは行いません。

### 19.3 「この曲で対戦する」は、準備OKを兼ねる

画面から届く `propose` に、省略できる `ready`（真偽、ないときは偽）を足します。画面は常に `"ready": true` を送ります。

- `ready` が真の提案では、そのラウンドが確認の段階（`confirm`）に入った時点で、提案した側を準備OKにします
  （`ready` を真で受けたときと同じ処理。相手へ `ready` を送り、ホストなら開始の判定をします）。
- 相手が譜面を持っていなかった場合は、確認の段階に入らないので、何も起きません。
- 提案を取り下げたとき、ラウンドが流れたときは、この予約も消えます。
- 確認の段階で、提案した人は「準備を取り消す」で準備OKを外せます（これまでの `ready` 偽と同じ）。外したあと、自動では戻しません。

### 19.4 自動で進める

設定 `auto_flow`（真偽）を足します。ないときは**真**として読みます。真のとき、下の (b) を行います。

**(a) 相手が決めた曲に、自動で準備OKを出す。— 廃止（2026-11-28）**

相手が決めた曲への準備OKは、**必ず手で押します**。設定によらず、自動では出しません。
利用者の希望です。曲を承諾する段階が飛ばされ、心の準備がないまま始まるためです。

- 確認の段階で、選曲したのが相手のとき、画面には「相手が曲を決めました。よければ「準備OK」を押してください。」と出します。
- 状態の `round.auto_ready` はなくします。画面の「自動で準備OKになります。」「BMZを選曲画面にすると、自動で始まります。」も出しません。
- 19.3節（「この曲で対戦する」を押した人が準備OKになる）は、手で押した結果なので、そのままです。
- 20.6.1節の「使えない配置オプションになったら準備OKを外す」は、そのままです。外れたあとは、手で押し直します。
- 開発用の `--auto-ready` は、そのままです。

**(b) 結果のあと、自動で次の曲へ進む。** ラウンドが終了の段階（`finished`）で、対戦がまだ続く（ラウンド数が残っている）とき、
自分のプレイヤーの画面の状態が、終了の段階に入ったあとに `select` になったら、「次の曲へ」を押したのと同じ処理をします。

- 終了の段階に入った時点で、すでに `select` だった場合（プレイを途中でやめて選曲に戻っていた場合など）も、同じに扱います。
- 最後のラウンドのあと（対戦の結果が出ているとき）は進めません。
- 相手が先に次の曲を提案した場合に進む動き（これまでどおり）は、設定によらず働きます。

`auto_flow` が偽のときは、(b) を行いません（19.3節は設定によらず働きます）。
開発用の `--auto-ready` は、これまでどおりです（画面の状態を見ずに、すぐ準備OKと次の曲を出す）。

設定は、入口の「詳しい設定」と、部屋の設定の並びの両方に、チェックボックス「自動で進める」で出します。
説明は「結果のあと、選曲画面に戻ると自動で次の曲へ進みます。曲の承諾（準備OK）は、毎回手で押します。」とします。
部屋の中で変えた場合は、その時点から効きます。画面からは、これまでの設定の保存（`set_config`）に `auto_flow` を足して送ります。
状態（`state`）にも `auto_flow` を入れます。

### 19.5 画面の文言

- 選曲する人のボタンは「この曲で対戦する」のまま。確認の段階では「準備を取り消す」と「提案を取り下げる」を出します。
- 相手の側には、「準備OK」ボタンのそばに「相手が曲を決めました。よければ「準備OK」を押してください。」と出します。
- 新しい文言は、いまの画面の調子（です・ます、短い文）に合わせます。見た目の部品は、いまあるものを使います。

### 19.6 テスト

| 番号 | 対象 | 条件 |
|---|---|---|
| Q1 | bms-battle | `propose` に `ready: true`: 相手が譜面を持っていれば、確認の段階に入ると同時に提案した側が準備OKになり、相手へ `ready` が届く。`ready` なしの `propose` はこれまでどおり |
| Q2 | bms-battle | `ready: true` の提案で、相手が譜面を持っていないとき、準備OKにならない。取り下げると予約が消え、次の提案（`ready` なし）で準備OKにならない |
| Q3 | bms-battle | `auto_flow` 真・選曲は相手・自分の `scene` が `select`: 確認の段階で**準備OKにならない**。手で `ready` を送ると準備OKになり、開始へ進む。状態に `auto_ready` がない |
| Q4 | bms-battle | （廃止。Q3 に含める） |
| Q5 | bms-battle | 手で準備OKにしたあと手で外すと、外れたままになる |
| Q6 | bms-battle | `auto_flow` 真: 終了の段階で `scene` が `select` になると次のラウンドへ進む。最後のラウンドのあとは進まない |
| Q7 | bms-battle | `auto_flow` 偽: Q6 の動きが起きない。設定がない古い設定ファイルは真として読まれ、保存すると `auto_flow` が書かれる |
| Q8 | bms-battle | `sim` 2つ・両方 `auto_flow` 真・3ラウンド・交互に選曲: 画面からは各ラウンドの `propose`（`ready: true`）と、選曲していない側の `ready` を送って、対戦が最後まで進む。次のラウンドへは自動で進む |
| Q9 | bms-battle | 片方が `ready` なしの `propose` と手の `ready` だけを使う（前の版の画面に相当）場合も、1ラウンドが最後まで進む |
| Q10 | 画面 | 6文字を貼ると「部屋に入る」を押さずに入る。5文字では送らない。入れなかったあと同じ中身では送り直さない |
| Q11 | 画面 | 部屋を作るとコピーの知らせが出る（書き込めない環境では出ず、エラーにもならない） |
| Q12 | 既存 | これまでのテストが通る |

## 20. プレイヤーの種類が違う部屋で、配置を揃える（第1段）

BMZ と OpenLR2-Battle が同じ部屋にいるとき（「異機種の部屋」）、これまでは配置を揃える指示（`arm`）を送っていませんでした。
乱数の作り方が違うためです。この節で、**LR2 の乱数の種を全員で共有する**方法を足し、RANDOM と、譜面の中の分岐（`#RANDOM`）を揃えます。

段の分け方（利用者と決めた順番、2026-11-27）:

| 段 | 内容 |
|---|---|
| 第1段（この節） | OFF・MIRROR・RANDOM と `#RANDOM` の分岐を揃える。BMZ の人が 2P 側のときの左右反転 |
| 第2段（23節） | OpenLR2 の人が 2P 側のときの左右反転 |
| 第3段（23節） | S-RANDOM（対戦用の置き方を新しく決め、BMZ と OpenLR2 の両方に入れる） |

### 20.1 考え方

- LR2 は、15ビットの種1つで、`#RANDOM` の分岐と RANDOM の並びの両方を決めます。
  BMZ には、同じ種から LR2 と同じ分岐・同じ並びを作る仕組みがすでにあります（`bmz-chart` の `lr2_random`、`lr2_resolver`、`arrange/lr2.rs`。
  IR のライバルの配置を再現するために使われています）。対戦でもこれを使います。
- 揃える対象は、5鍵・7鍵のシングルプレイです。皿は動かしません。
- 同じ系統どうしの部屋（BMZ どうし）の動きは、いっさい変えません。
- OpenLR2 どうしの部屋も、この節の方法を使います（OpenLR2 は、この節の方法だけに対応します）。

### 20.2 link の変更

**対応機能（`hello.caps`）**

| 値 | 意味 |
|---|---|
| `arm_lr2` | `arm` の `lr2_seed` を受け取り、LR2 の決まりで分岐と配置を固定できる |

- BMZ は、いままでの値に `arm_lr2` を足します。
- OpenLR2-Battle は `arm_lr2` を足します。`arm_seed` は名乗りません。

**`arm` に足す項目**

| 項目 | 内容 |
|---|---|
| `lr2_seed`（省略可） | 1〜32766 の整数。あるとき、プレイヤーは LR2 の決まりで分岐と配置を決める。`seed` と `bms_random_seed` は、配置には使わない |

- `lr2_seed` があるときの `arrange` は、`off` / `mirror` / `random` のどれか、または省略（各自の設定のまま）です。
- `mirror`（左右反転）は、いままでどおり、配置を決めたあとにかけます。
- `disarm` で、`lr2_seed` も捨てます。

**`play_start` に足す項目**

| 項目 | 内容 |
|---|---|
| `lr2_seed`（省略可） | そのプレイで使った LR2 の種。使っていなければ省略 |

- `armed` は、`lr2_seed` を受け取り、そのとおりに分岐と配置を決めたとき真です。
- OpenLR2 の `play_start.seed` は、いままでどおり乱数の種そのものです（`lr2_seed` と同じ値になります）。
- BMZ の `play_start.seed` は、いままでどおり BMZ の形の値です。

### 20.3 対戦ツール

**LR2 の種を使う条件**

次のすべてが成り立つラウンドで、`arm` に `lr2_seed` を付けます（「LR2 の種の部屋」）。

- 参加者のプレイヤーに、`engine` が `lr2` のものが1人以上いる（異機種の部屋、または OpenLR2 どうしの部屋）。
- 参加者の全員のプレイヤーが `arm_lr2` を名乗っている。

成り立たないとき:

- 全員が BMZ（同じ系統）なら、いままでどおりです（`arm_seed`）。
- それ以外（`arm_lr2` のない人がいる異機種の部屋）は、いままでどおり `arm` を送りません。

相手のプレイヤーの対応機能は、ツール同士の `hello` で伝えます。`caps` に、自分のプレイヤーが `arm_lr2` を持つとき `"arm_lr2"` を入れます
（`sync_start` と同じやり方。プレイヤーとつながる前に `hello` を送っていた場合は、つながった時点で送り直します）。

**種の決め方**

- `go` の `seed`（48ビット）から、全員が同じ計算で求めます: `lr2_seed = (seed mod 32766) + 1`。
  ツール同士のメッセージは増やしません。

**送る `arm`**

- `lr2_seed`: 上の値。
- `seed` / `bms_random_seed`: いままでどおり `go` の値（`lr2_seed` があるとき、プレイヤーは配置に使いません）。
- `arrange`: 部屋の「配置」の設定。「各自の設定」なら省略。
- `mirror`: 17節の決まりのとおり。自分のプレイヤーが 2P 側で、使う配置が乱数で決まるもの（`random`）のとき真。
  OpenLR2-Battle は、プレイする側の申告がないので、1P 側として扱います（第2段で変えます）。`arm_mirror` を名乗らないプレイヤーへは付けません。
- `opponent`（1対1で、相手の譜面を表示するための配置）: 部屋で配置を指定しているときだけ付けます（`arrange` は部屋の設定、`mirror` は相手側の反転）。
  「各自の設定」で相手の配置が分からないときは、付けません。
- アリーナでは、`mirror` と `opponent` を付けません（[battle-arena.md](battle-arena.md) 13.6.1節のとおり）。`lr2_seed` と `arrange` だけです。
  13.6.1節の「プレイヤーの種類が混ざっているときは `arm` を送らない」は、この節の条件が成り立つときは「`lr2_seed` つきの `arm` を送る」に変わります。

**部屋の「配置」の設定**

- LR2 の種の部屋では、選べるのは「各自の設定」「OFF」「MIRROR」「RANDOM」です。
  それ以外（S-RANDOM など）が選ばれていた場合は、「各自の設定」に戻します。
- 画面の説明: 「プレイヤーの種類が違う部屋では、RANDOM までを揃えられます。S-RANDOM などは揃いません。」
- `arm_lr2` のない人がいる異機種の部屋は、いままでどおり「各自」に固定し、いままでの説明を出します。

**配置の照合**

- LR2 の種の部屋でも、照合は `lane_hash` で行います（16節と同じ）。
- 1対1で、片方だけが左右反転しているとき（`play_start.mirror` が片方だけ真）は、相手の `notes` の鍵盤の範囲を左右反転してから `lane_hash` を計算し直して比べます。
  一致したら「同じ配置（皿から見て同じ。2P側は左右反転）」と出します。相手の `notes` がない場合（大きすぎて省かれた場合）は「不明」です。
- アリーナでは、いままでどおり全員の `lane_hash` をそのまま比べます。
- 片方だけが左右反転している1対1では、相手の判定とノーツを結び付ける対応表（相手の `note_id` → 自分の側のノーツ）も、反転したあとの並びで作ります。
  2P 側に出す相手のノーツの「処理済み」の表示が、正しいレーンに出るようにするためです。
- 画面用に、部屋の状態へ `lr2_seed_room`（真偽。LR2 の種の部屋か）を足します（1対1とアリーナ）。配置の選択肢と説明文に使います。
- OpenLR2 どうしの部屋（プレイヤーの種類は同じ）では、説明文を「この部屋では、RANDOM までを揃えられます。S-RANDOM などは揃いません。」にします。

### 20.4 BMZ

- `arm` に `lr2_seed` があるとき、プレイの開始の設定に `lr2_seed` を入れます（`apply_armed_seed`）。
  すると、`#RANDOM` の解決と RANDOM の並びが、既存の LR2 互換の経路になります。
- LR2 互換の経路が使えるのは、いままでどおり 5鍵・7鍵・9鍵のシングルで、配置が OFF / MIRROR / RANDOM のときです。
  それ以外の配置（S-RANDOM など）では、`#RANDOM` の分岐だけ LR2 の決まりにし、配置は BMZ の方式のままです（相手とは揃いません）。
- 相手の譜面（2P 側に出す相手）にも、同じ `lr2_seed` を使います（既存の受け渡しのまま）。
- 左右反転（`mirror`）は、いままでの反転の処理をそのまま使います。
- `play_start` の `armed` の判定を、LR2 互換の経路で決めた配置でも真になるように直します。`lr2_seed` を付けます。
- `lr2_seed` が 1〜32766 の外のときは、`lr2_seed` を無視して、`lr2_seed` のない `arm` として扱います。
- リプレイと保存: LR2 互換の経路は、決めた並びを BMZ の形の種に直してから使うので、保存・リプレイ・同じ配置でのリトライは、いままでの仕組みのまま再現できます。

### 20.5 OpenLR2-Battle

[battle-openlr2.md](battle-openlr2.md) 9節に書きます。

### 20.6 使った配置オプションの表示

各プレイヤーが実際に使った配置オプションを、対戦ツールの画面に出します。もとの値は、各自の `play_start.arrange` です。

- 1対1の対戦中と結果: 自分と相手の名前の近くに、それぞれの配置オプションを出します。
- アリーナの対戦中の順位の表と、結果の表: 名前の右に列を1つ足して出します。見出しは「配置」です。
- 表記: `off` → `正規`（いまの画面の表記に合わせます）、`mirror` → `MIRROR`、`random` → `RANDOM`、`r-random` → `R-RANDOM`、`s-random` → `S-RANDOM`、`h-random` → `H-RANDOM`、`all-scratch` → `ALL-SCR`。
  ほかの値は、英大文字にしてそのまま出します。値がまだない（プレイが始まっていない）ときは空欄です。
- 左右反転がかかっている人は、表記の後ろに「（反転）」を付けます。
- 画面との通信: 1対1の `round.me` / `round.peer` と、アリーナの `round.players[]` と `history[].players[]` に、`arrange`（文字列か null）と `mirror`（真偽）を足します。
- BMZ と OpenLR2 の画面（プレイ中の名前の一覧、リザルト）に出すかどうかは、この節では決めません（確認事項）。

### 20.6.1 対戦で使える配置オプション（2026-11-27、利用者の指示）

対戦で使える配置オプションを、**正規（OFF）・MIRROR・RANDOM・S-RANDOM の4つだけ**にします。
R-RANDOM、H-RANDOM、ALL-SCR など、ほかの配置オプションは、対戦では使えません。プレイヤーの種類によらず、すべての部屋（1対1、アリーナ）に当てはめます。

- 部屋の「配置」の選択肢は、「各自の設定」「正規」「MIRROR」「RANDOM」「S-RANDOM」です。ほかの値が設定に残っていた場合は、「各自の設定」に戻します。
  LR2 の種の部屋では、S-RANDOM も選べます（揃うのは第3段ができてからです。それまでは、S-RANDOM を選ぶと、各自の方式の S-RANDOM になり、並びは揃いません。画面に「S-RANDOM は、プレイヤーの種類が違う部屋ではまだ揃いません。」と出します）。
  20.3節の「選べるのは OFF・MIRROR・RANDOM」は、この項で改めます。
- 部屋の配置が「各自の設定」のとき、自分のプレイヤーで選んでいる配置オプション（プレイヤーが `options` で知らせる値）が4つ以外なら、**準備OKを出せません**。
  - 「準備OK」のボタンを押せなくし、「自動で進める」の自動の準備OKも出しません。「この曲で対戦する」に付く準備OKの予約も、この状態では効きません。
  - 画面に「この配置オプション（H-RANDOM など、実際の名前）は対戦では使えません。プレイヤーで、正規・MIRROR・RANDOM・S-RANDOM のどれかにしてください。」と出します。
  - プレイヤーで4つのどれかに変えると（`options` が届くと）、すぐに準備OKを出せるようになります。自動の準備OKも、その時点で出ます。
- 部屋の配置を指定しているとき（正規・MIRROR・RANDOM・S-RANDOM）は、プレイヤーの配置オプションはその指定で置き換わるので、準備OKは止めません。
  ただし、プレイヤーが配置の指定を受け取れない場合（`arm_seed` も `arm_lr2` もない）は、「各自の設定」のときと同じに扱います。
- 配置オプションを知らせないプレイヤー（`options` を名乗らない。OpenLR2-Battle など）は、止めません。
  OpenLR2-Battle は、H-RANDOM と ALL-SCR のプレイを、もともと対戦に出しません。
- 準備OKのあとでプレイヤーの配置オプションを4つ以外に変えた場合は、準備OKを取り消します。開始の合図のあとに変えた場合は、止めません（そのプレイは、変える前の配置で始まっています）。
- アリーナでは、準備OKを出せない人は、そのラウンドは見学になります（[battle-arena.md](battle-arena.md) 13.2節のとおり。全員を待たせません）。

### 20.7 テスト

| 番号 | 対象 | 確かめること |
|---|---|---|
| R1 | proto | `arm.lr2_seed`、`play_start.lr2_seed`、`cap` の `arm_lr2` が JSON で往復する。これらのない古いメッセージも読める |
| R2 | bms-battle | `lr2_seed = (seed mod 32766) + 1`。0 にならず、32766 を超えない |
| R3 | bms-battle | BMZ と `sim --engine lr2`（どちらも `arm_lr2` あり）の部屋で、両方へ同じ `lr2_seed` の `arm` が届く。`arrange` は部屋の設定 |
| R4 | bms-battle | 片方に `arm_lr2` がない異機種の部屋では、`arm` を送らない（いままでどおり）。BMZ どうしの部屋では `lr2_seed` を付けない（いままでどおり） |
| R5 | bms-battle | （R17 に置き換え） |
| R6 | bms-battle | 2P 側の BMZ へ `mirror: true` が付く（配置が RANDOM のとき）。OFF / MIRROR では付かない。アリーナでは付かない |
| R7 | bms-battle | 片方だけ反転した1対1で、相手の `notes` を反転して `lane_hash` を比べ、「同じ配置」と判断する |
| R8 | bmz-player | `lr2_seed` つきの `arm` のあとのプレイで、RANDOM の並びが LR2 の決まり（既存の `lr2_random` のテストの期待値）になる。`#RANDOM` のある譜面で、分岐と並びが LR2 の決まりになる |
| R9 | bmz-player | `lr2_seed` つきで `mirror: true` のとき、並びが R8 の左右反転になる |
| R10 | bmz-player | `play_start` に `armed: true` と `lr2_seed` が入る。範囲外の `lr2_seed` は無視する |
| R11 | bmz-player | `lr2_seed` つきでプレイしたリプレイを再生すると、同じ配置になる |
| R12 | bms-battle | 使った配置オプションが、1対1とアリーナの状態（`arrange`、`mirror`）に入る |
| R13 | 画面 | 配置オプションが 20.6節の表記で出る |
| R15 | bms-battle | 部屋の配置が「各自の設定」で、自分のプレイヤーの配置オプションが4つ以外のとき、準備OKを出せない（手でも、自動でも、予約でも）。4つのどれかに変えると出せる。部屋で配置を指定しているときは止めない。`options` を知らせないプレイヤーは止めない |
| R16 | bms-battle | 準備OKのあとで4つ以外に変えると、準備OKが取り消される。アリーナでは、その人は見学になり、残りで進む |
| R17 | bms-battle | 部屋の配置に4つ以外が残っていたら「各自の設定」に戻る。LR2 の種の部屋でも S-RANDOM を選べる |
| R18 | bms-battle | 片方だけ反転した異機種の1対1で、相手の判定の `note_id` が、反転したあとの自分の側のノーツに結び付く |
| R14 | 既存 | これまでのテストが通る |

実際の実行ファイルで確かめること（自動テストの対象外）:

- BMZ と OpenLR2-Battle を同じ部屋に入れ、RANDOM で、両方の `lane_hash` が一致する（7鍵と5鍵、`#RANDOM` のある譜面とない譜面）。
- BMZ を 2P 側にして、「同じ配置（皿から見て同じ。2P側は左右反転）」と出る。

### 20.8 確認事項

1. 使った配置オプションを、BMZ と OpenLR2 の画面（プレイ中の名前の一覧、リザルト）にも出すか。
2. ゲージの種類も、あわせて表示するか（プレイ中の値として届いています）。

## 21. 相手のスコアの遅れを減らす

相手が判定を出してから、自分の画面に相手のスコアが出るまでの遅れを減らします。
回線の遅れそのものは消せません。減らすのは、途中で「待っている」時間と、遅れのせいで相手が不利に見える偏りです。

### 21.1 調べて分かったこと（2026-11-27、60Hz の画面での計算）

| 区間 | いまの遅れ（目安〜最悪） | 原因 |
|---|---|---|
| 送る側の BMZ: 判定 → 対戦ツール | 約10ms 〜 約25ms | 判定を、描画のフレームごとにまとめて送る |
| 送る側の OpenLR2: 判定 → 対戦ツール | 約13ms 〜 約27ms | フレームごと。加えて、通信のスレッドが最大10ms 眠っている |
| 対戦ツール → 中継 → 相手の対戦ツール | 処理は1ms 未満。回線の時間は別 | 受け取ったらすぐ渡している。ただし、どのソケットも「小さな送信をまとめる」設定（Nagle）のまま |
| 受ける側の BMZ: 届く → 画面 | 約25ms 〜 約33ms | 届いた値を、そのフレームの絵を作り終えたあとで取り込むので、必ず次のフレームになる |
| 開始のずれ | 約40ms 〜 約80ms | ホストの開始の合図が、50ms 刻みの処理を待つ。BMZ は合図を描画のスレッドで処理するので、1〜2フレーム遅れる |

- 開始のずれは、そのまま「相手が遅れて（または進んで）見える」量になります。
- 相手の値は「自分と同じノーツの位置での相手の EX」で出しています。相手の判定が L ミリ秒遅れて届くと、
  相手は `L × 1秒あたりのノーツ数` 個ぶん遅れて見えます（100ms、毎秒20ノーツなら2ノーツ、EX で最大4点）。この偏りを打ち消す処理は、いまはありません。
- 公開の中継サーバーには「10秒に600フレームを超えた接続を切る」上限があります。1人が送るのは「判定のあるフレームの数 + 毎秒約30の `tick`」なので、
  ノーツの多い譜面を高いフレームレートでプレイすると、**いまでも上限を超えて切られる恐れがあります**（21.5節で直します）。

### 21.2 待ちを減らす

**すべてのソケットで、Nagle を無効にする（`TCP_NODELAY`）**

- BMZ → 対戦ツール（`bmz-player` の link の接続）
- 対戦ツールの待ち受け（`/link` と `/ui`）
- 対戦ツール → 中継
- 中継の待ち受け

**受ける側の BMZ: 届いた値を、同じフレームで使う**

- link から届いたメッセージの取り込み（`poll_battle_link`）を、フレームの中で、相手の値を絵に書き込む処理（`consume_active_play`）より**前**に行います。
- 取り込みの上限（1フレームに256件）は変えません。

**開始の合図**

- 対戦ツール（ホスト）: 自分のプレイヤーへ `release_start` を送る時刻を、50ms 刻みの処理に任せず、決めた時刻にちょうど送ります（その時刻に起きるようにする）。
  アリーナの、人ごとにずらして送る `release` も同じです。目標は、決めた時刻から ±5ms です。
  - Windows では、何もしないと待ちの刻みが約15.6ms なので、対戦ツールが動いている間は、OSのタイマーの精度を1ms に上げます
    （`timeBeginPeriod(1)`。終了時に戻す。`src/timer.rs`）。上げない場合、30ms の待ちが45ms 前後になりました（実測）。
    `unsafe` は、`job.rs` と同じく、このファイルの中だけに閉じ込めます。
- BMZ: `release_start` を**受け取った時刻**を、通信のタスクが受信した時点で記録し、譜面時刻0を「受け取った時刻 + `lead_ms`」に合わせます
  （OpenLR2-Battle と同じ決まり。[battle-openlr2.md](battle-openlr2.md) 8.3節）。描画のスレッドが取り出すまでの遅れを含めません。

**OpenLR2-Battle: 送るものができたら、通信のスレッドをすぐ起こす**

- 送信の待ち行列に積んだとき、通信のスレッドを起こします（最大10ms の眠りをなくす）。

### 21.3 遅れによる偏りをなくす（比べ方の変更）

いまの比べ方は、「自分のいまの EX」と「相手の、自分と同じ位置での EX（届いていなければ相手の最新の EX）」です。
相手の判定は必ず遅れて届くので、相手はいつも少し低く見えます。これを、**2人とも届いている位置で比べる**ように変えます。

- 相手 i について、比べる位置を `p_i = min(自分の処理済みノーツ数, 相手 i の届いている判定の数)` とします。
- 差は `d_i = 自分の p_i の時点の EX − 相手 i の p_i の時点の EX` です。
  自分の「p_i の時点の EX」を出すために、BMZ は自分の判定の列も持ちます（相手の列と同じ形）。
- 相手 i の「画面に出す値」は `自分のいまの EX − d_i` です。棒の高さ、順位、スコア差（153）、ターゲットの数値とグラフは、この値を使います。
  - 相手の判定がまだ届いていない分は、「自分と同じだけ取った」とみなすことになります。届いた時点で、本当の差に直ります。
  - 相手が先に進んでいるとき（相手の列のほうが長い）は、`p_i` は自分の位置なので、いままでと同じ値です。
- 棒の下の EX スコアの数字と、リザルトの値は、相手の**実際の** EX スコアです（変えません）。
- 相手が抜けた・結果が確定したあとは、いままでどおり、相手の「自分の位置での EX」（なければ最終の EX）をそのまま使います。
  確定した相手に「まだ届いていない分」はないためです。
- 順位と「比べる相手」の決まり（[battle-arena.md](battle-arena.md) 2.3節・2.4節）は、「画面に出す値」で決めます。
- 1対1の2面表示（相手のフィールド）と、対戦ツールの画面は、この節では変えません。
  対戦ツールの1対1の画面の差（`diff_at_same_note`）は、もとから「2人とも届いている位置」で比べています。
  アリーナの画面の値（`ex_at_my_note`）は、この節の「画面に出す値」と同じ決まりに変えます。

この変更で、回線の遅れがあっても、差と順位は「2人が同じ位置まで進んだ時点の本当の差」になります。
差の情報が届くのが遅れること自体は変わりません（遅れの分だけ、古い位置の差を見ています）。

### 21.4 遅れを測る

- 対戦ツールは、相手の `judges` を受け取るたびに、「自分のプレイヤーの譜面時刻（最新の `tick` から進めた値） − その判定の譜面時刻」を計算し、
  ラウンドごとの中央値と最大を持ちます。開始のずれと回線の遅れを合わせた値です。
- 画面の隅（「相手との時間差」の近く）に「スコアの遅れ 約0.08秒」のように出します。アリーナでは、いちばん遅い人の値を出します。
- 対戦の記録にも入れます（`judge_lag_ms`: 中央値、最大）。
- 開発用の模擬プレイヤーの `--follow` は、対戦ツールの画面用の情報を読むので、それだけで 25〜130ms の遅れを足します。
  画面用の情報の送信を待たずに済むよう、`--follow` のときは、手本の進み具合を読む間隔を詰めます（21.6節の確認事項）。

### 21.5 中継の上限

- 「受け取るフレーム: 10秒に600個」を、**10秒に4000個**に上げます。240Hz で毎フレーム判定を送り、`tick` を足しても超えない値です。
  - この変更は、守りを強める作業（[battle-public-relay.md](battle-public-relay.md)）のときに先に入りました。この節では、テスト（S9）だけを足しています。
    21.1節の「600フレーム」は、調べた時点の値です。
- 「受け取るバイト数: 10秒に 4MiB」は変えません。
- 公開サーバー（Pi）は、入れ替えが必要です（利用者の操作）。

### 21.6 実装者への確認事項

- BMZ で、取り込みを前に移すことで、ほかの処理（開始の待ち、相手のフィールドへの受け渡し）の順番が変わって困ることがないか。
- BMZ で、自分の判定の列を持つ場所。判定を行うスレッドには触らず、描画側で、link へ送るために取り出している判定から作れること。
- 対戦ツールの「決めた時刻にちょうど送る」を、50ms 刻みの処理を残したまま足せること（`next_deadline` がすでにあるが、使われていない）。
- `--follow` の読む間隔を詰める方法（画面用の情報の送信頻度の上限は、ブラウザ向けの決まりなので変えない）。できなければ、そのまま報告。

### 21.7 テスト

| 番号 | 対象 | 確かめること |
|---|---|---|
| S1 | bms-battle / bmz-player | 4か所のソケットで `TCP_NODELAY` が有効になっている |
| S2 | bmz-player | 届いた `opponent_judges` が、同じフレームの相手の値に入る（取り込みが先） |
| S3 | bmz-player | `release_start` の受信時刻から `lead_ms` 後が譜面時刻0になる。取り出しが遅れても変わらない |
| S4 | bms-battle | ホストの `release_start` と、アリーナのずらした `release` が、決めた時刻から ±5ms（負荷のないとき）で送られる |
| S5 | bmz-player | 21.3節の比べ方: 相手の列が自分より短いとき、差は「2人とも届いている位置」の差になる。相手が先のときは、いままでと同じ。確定した相手は、いままでと同じ |
| S6 | bmz-player | 相手の判定が一定の数だけ遅れて届く状況で、2人が同じ判定を出していれば、差が常に0になる（いままでは負になっていた） |
| S7 | bms-battle | アリーナの `ex_at_my_note` が 21.3節の値になる。`rank` / `rival` / `diff` がその値で決まる |
| S8 | bms-battle | `judge_lag_ms` が計算され、状態と記録に入る |
| S9 | 中継 | 10秒に600個を超えて送っても切られない。4000個を超えると切られる |
| S10 | 既存 | これまでのテストが通る |

OpenLR2-Battle の分（通信のスレッドを起こす）は、[battle-openlr2.md](battle-openlr2.md) の確認の表に足します。

実際の実行ファイルで確かめること:

- 公開サーバーを通した対戦で、「スコアの遅れ」の値を、この節の前と後で比べる。

## 22. 途中経過（`tick`）を中継へ送る回数を減らす

対戦ツールが中継へ送るメッセージの数を減らします。減らすのは、3人以上のラウンドの `tick` だけです。
判定（`judges`）は、いままでどおり受け取ったらすぐ送るので、相手のスコアが増えるまでの遅れは変わりません。
2人のラウンドは、何も変えません。

目的は2つです。

- 通数で料金や上限が決まる置き場所（Cloudflare Workers。[battle-public-relay.md](battle-public-relay.md) 15節）で、1日に入るラウンドを増やす。
- 公開サーバーの「10秒あたりのフレーム数」の上限（21.5節）に、余裕を持たせる。

### 22.1 測って分かったこと（2026-11-30、模擬プレイヤー）

中継、対戦ツール2つ、模擬プレイヤー2つを同じPCで動かし、対戦ツールと中継の間で数えました。値は1人ぶんです。

| 条件 | 中継へ送ったフレーム | バイト数 |
|---|---|---|
| 30秒の曲、600ノーツ | 約1,300 | 約206 KB |
| 120秒の曲、600ノーツ | 約3,180（`tick` 2,566、`judges` 600、ほか約15） | 約560 KB |
| 部屋に入って120秒待つ（プレイなし） | 4〜6 | 約0.4 KB |

- `tick` が全体の約8割です。プレイヤーは33msごとに送り、対戦ツールは1通ずつそのまま中継へ送っています。
- 模擬プレイヤーは `judges` を1ノーツ1通で送ります。`tick` は毎秒約21通でした（決まりの上限は毎秒30通）。
- BMZ と OpenLR2-Battle の実機では測っていません。

受け取った `tick` の使い道は、次のとおりです（2026-11-30 のコード）。

| 使い道 | 2人のラウンド | 3人以上のラウンド |
|---|---|---|
| 相手のゲージを自分のプレイヤーへ渡す（`opponent_gauge`。13節） | 使う。0.1秒に1回まで | 使わない |
| 対戦ツールの画面の、相手のフィールド（譜面の位置、押しているキー、コンボ） | 使う | 使わない |
| 相手との時間差（`start_offset_ms`） | 使う | 使わない |
| 相手のゲージの値を持っておく | 使う | 持つだけで、プレイヤーにも画面にも出さない |

相手のスコア、順位、差は、どちらも `judges` から計算しています。ラウンドが終わったあとのゲージは `result` に入っています。

### 22.2 決まり

対戦ツールが、自分のプレイヤーから `tick` を受け取ったときの扱いです。

**自分の側の処理は変えません。** 受け取った `tick` は、すべて、いままでどおり自分の状態（ゲージ、自分の譜面時刻）に反映します。
変えるのは、ほかの人へ送る（`PeerMessage::Tick`）かどうかだけです。

**そのラウンドでプレイする人数で分けます。** 見学の人は数えません。

| プレイする人数 | 送り方 |
|---|---|
| 2人 | いままでどおり、受け取った `tick` をすべて送る |
| 2人以外（3人以上、または1人） | 送らない |

- 2人のラウンドの `tick` は、間引きません（利用者と決めたこと、2026-11-30）。
- 1対1の部屋（アリーナでない部屋）は、常に「2人」です。1対1の処理（`session.rs`）は変えません。
- アリーナの部屋では、ラウンドの開始時に決まった人数（`round.players` の数）を使います。途中で人が抜けても、そのラウンドの間は変えません。
  - 理由: 受け取る側が「2人のラウンドか」を決めるのも開始時だけです（`LinkMode::Duel`）。送る側と受け取る側の区分を合わせます。
  - 送る側は、自分の `LinkMode` ではなく、人数で決めます。自分のプレイヤーが相手の表示に対応していなくても、相手は自分の `tick` を使うためです。
  - 開始の合図（`go`）が届く直前に人が抜けると、人数の数え方が対戦ツールの間で食い違うことがあります（3人と数えた側は送らず、2人と数えた側は相手のゲージが出ない）。そのラウンドだけのことなので、対処しません。

**通信の決まり（`PeerMessage`、link のメッセージ）は変えません。**

- 古い版の対戦ツールが相手でも動きます。3人以上のラウンドで、受け取る `tick` がなくなるだけです。古い版は、いままでどおり送ってきます。
- プレイヤー（BMZ、OpenLR2-Battle）は変えません。対戦ツールへは、いままでどおり送ります。

### 22.3 変わるもの、変わらないもの

| 項目 | 変わるか |
|---|---|
| 2人のラウンドのすべて（相手のゲージ、対戦ツールの画面の相手のフィールド、時間差） | 変わらない |
| 相手のスコア、差、順位（プレイヤーの画面、対戦ツールの画面） | 変わらない（`judges` から計算） |
| リザルトの相手のゲージとクリア | 変わらない（`result` から） |
| 対戦の記録の `judge_lag_ms`（21.4節） | 変わらない（自分のプレイヤーの `tick` を使う） |
| 3人以上のラウンドで、対戦ツールが持つ相手のゲージ | プレイ中は更新されず、`result` で確定する。どこにも出していないので、見た目は変わらない |

### 22.4 効き目（2026-11-30、模擬プレイヤー。120秒の曲、600ノーツ）

変更の前と後のビルドで、アリーナの部屋のラウンドを1つずつ測りました。値は1人ぶんです。

| ラウンド | 変更前 | 変更後 |
|---|---|---|
| 3人 | 約3,200フレーム（約548 KB） | 約615フレーム（約68 KB）。`tick` は0、`judges` は600 |
| 2人 | 約3,200フレーム（約547 KB） | 約3,190フレーム（約544 KB）。変わらない |

Cloudflare Workers は、受け取った20通を1リクエストと数えます。無料の枠は1日10万リクエストです（[battle-public-relay.md](battle-public-relay.md) 15.4節）。

| 対戦 | 譜面 | 変更前 | 変更後 |
|---|---|---|---|
| 3人以上（1人、1ラウンド） | 600ノーツ（実測） | 約160リクエスト | 約31リクエスト |
| 3人以上（1人、1ラウンド） | 1500ノーツ（計算） | 約205リクエスト | 約76リクエスト |
| 2人（2人ぶん、1ラウンド） | 600ノーツ（実測） | 約320リクエスト | 変わらない |
| 2人（2人ぶん、1ラウンド） | 1500ノーツ（計算） | 約410リクエスト | 変わらない |

- 1日10万リクエストに直すと、3人以上はのべ約1,300〜3,200人ぶん、2人は約245〜310ラウンドです。
- 1500ノーツの行は、`judges` が1ノーツ1通で届くとした計算です。同じフレームの判定は1通にまとまるので、実際はこれより少なくなります。
- BMZ と OpenLR2-Battle の実機では測っていません。

### 22.5 21節との関係

- 21.5節（中継の上限を10秒に4000個へ上げる）は、そのまま行います。2人のラウンドは、いままでどおりの数を送るためです。
- 21.4節の「自分のプレイヤーの譜面時刻」は、自分のプレイヤーから届く `tick` を使います。この節の変更の影響を受けません。

### 22.6 実装者への確認事項とテスト

実装者が先に確かめること（仕様と合わなければ、実装せずに戻す）:

- アリーナで、見学の人や、あとから入った人の対戦ツールが、プレイ中の `tick` を必要としていないこと（22.1節の表のとおりであること）。

| 番号 | 対象 | 確かめること |
|---|---|---|
| T1 | bms-battle（1対1） | 送った `tick` が、いままでどおり、すべて相手に届く |
| T2 | bms-battle（アリーナ、2人） | 送った `tick` が、すべて相手に届く。相手のプレイヤーへの `opponent_gauge` が届く |
| T3 | bms-battle（アリーナ、3人） | プレイ中、`tick` が中継へ1通も出ない。`judges` と `result` は届き、スコアと順位が進み、リザルトのゲージが `result` の値になる |
| T4 | bms-battle（アリーナ、3人） | 送らなかった `tick` でも、自分の状態（ゲージ）には反映される |
| T5 | bms-battle（アリーナ） | 3人で始まったラウンドの途中で1人が抜けても、そのラウンドの間は送らない。次のラウンドが2人なら、送る |
| T6 | 計測 | 22.1節と同じ方法で、3人のラウンドを数え、22.4節の表を実測の値に書き換える（2026-11-30 に実施） |
| T7 | 既存 | これまでのテストが通る |

計測の方法（T6）: 中継を `relay --public` で、対戦ツールを `--public-relay` でそれぞれ起動し、間に、通したフレームを種類ごとに数えるだけの中継ぎを置きます。
模擬プレイヤー（`sim --song-secs`）をつなぎ、画面用の接続（`/ui`）から、部屋を作る・入る・提案する・準備完了を送ります。
公開サーバーは使いません。

### 22.7 やらないこと

- `judges` をためて送ることはしません。スコアが増えるまでの遅れが増えるためです（利用者と決めたこと、2026-11-30）。
- 2人のラウンドの `tick` を間引くことはしません（同上）。

## 23. 配置を揃える（第2段・第3段）

20節の続きです。LR2 の種の部屋（20.3節）で、次の2つを足します。

| 段 | 内容 |
|---|---|
| 第2段 | OpenLR2-Battle の人が 2P 側のときに、配置を左右反転する |
| 第3段 | S-RANDOM を揃える（対戦用の置き方を決め、BMZ と OpenLR2-Battle の両方に入れる） |

同じ系統どうしの部屋（BMZ どうし）の動きは、いっさい変えません。

### 23.1 調べて分かったこと（2026-12-01）

- OpenLR2 には「2P 側でプレイする」という設定がありません。スキンの指定（`#FLIPSIDE`）で絵の位置が入れ替わるだけで、レーンの並びは変わりません。
  BMZ も、プレイする側をプレイヤーからは知らせていません。対戦ツールの「プレイする側」の設定が元です。
- OpenLR2 の S-RANDOM は、同じ時刻のノーツを置く順番が決まっていません（安定でない並べ替えの結果に任せている）。
  同じ種でも、別のプログラムで同じ並びにはできません。
- BMZ の S-RANDOM は、beatoraja の乱数と、縦連を避ける決まり（時間で判断する）を使います。LR2 の乱数を使う S-RANDOM は、どちらにもありません。
- OpenLR2 の S-RANDOM には、縦連を避ける決まりがありません。同じ時刻に同じレーンへ重ねないことと、押している LN に重ねないことだけです。

### 23.2 第2段: OpenLR2-Battle の 2P 側

**考え方**: BMZ と同じにします。プレイする側は、対戦ツールの「プレイする側」の設定で決めます。プレイヤーからは知らせません。

- OpenLR2-Battle は `arm_mirror` を名乗り、`arm.mirror` が真のとき、配置を決めたあとで鍵盤の範囲を左右反転します（[battle-openlr2.md](battle-openlr2.md) 11節）。
  `play_start` に `mirror: true` を入れます。
- 対戦ツールは、LR2 の種の部屋で、`engine` が `lr2` の人を 1P 側とみなす特別扱い（20.3節）をやめます。
  `arm_mirror` を名乗る人には、BMZ と同じ決まりで `mirror` を付けます。`arm_mirror` を名乗らない古い OpenLR2-Battle は、いままでどおり 1P 側として扱います。
  - 自分のプレイヤー: `arm_mirror` を名乗らない `lr2` のときだけ、1P 側とみなします。
  - 相手のプレイヤー: ツール同士の `hello` の `caps` に、自分のプレイヤーが `arm_mirror` を持つとき `"arm_mirror"` を入れます（`arm_lr2` と同じやり方）。
    相手の `engine` が `lr2` で、`caps` に `arm_mirror` がないときだけ、相手を 1P 側とみなします。
- 「プレイする側」を選べない表示（`side_unsupported`）も、同じ条件にします（`arm_mirror` を名乗らない `lr2` のときだけ）。
- 反転を付ける配置は、いままでどおり乱数で決まるものだけです（`random`、第3段の `s-random`）。アリーナでは付けません。
- 配置の照合（20.3節の「片方だけ反転した1対1」）と、相手の判定の結び付けは、いままでの仕組みのままで動きます（`play_start.mirror` を見ているため）。
- 開発用の模擬プレイヤー（`sim --engine lr2`）の既定の `caps` から `options` を外します（本物の OpenLR2-Battle は名乗らないため）。`arm_mirror` は残します。

### 23.3 第3段: 対戦用の S-RANDOM

**方針**

- LR2 の種（`lr2_seed`）から、LR2 と同じ乱数（20.1節）で、ノーツの行き先を決めます。乱数の列は、`#RANDOM` の分岐を決めたあとの続きを使います（RANDOM と同じ）。
- 縦連を避ける決まりは入れません。OpenLR2 の S-RANDOM と同じ性格（同じ時刻に重ねない、押している LN に重ねない）にします。
  - 時間で判断する決まりを入れると、プログラムごとの時刻の計算のわずかな違いで、並びが食い違う恐れがあります。位置だけで決めれば、食い違いません。
  - OpenLR2 の人にとって、スコアの意味がいままでの S-RANDOM と変わりません。
  - BMZ の人には、ふだんの S-RANDOM（縦連を避ける）より縦連が出やすくなります。画面に書きます（23.4節）。
- 対象は、5鍵・7鍵のシングルプレイです。皿は動かしません。

**対応機能（`hello.caps`）**

| 値 | 意味 |
|---|---|
| `arm_lr2_srandom` | `lr2_seed` つきの `arm` で `arrange` が `s-random` のとき、この節の置き方で配置を固定できる |

- BMZ と OpenLR2-Battle が名乗ります。ツール同士の `hello` の `caps` にも、自分のプレイヤーが持つとき入れます。

**置き方（決まり）**

用語:

- 鍵盤のレーンは `1`〜`K`（7鍵なら K=7、5鍵なら K=5）。皿は対象外です。
- 対象の物: 鍵盤のレーンにある、見えるノーツ（単発、LN）と地雷。LN は、始まりの位置に置かれた1つの物で、終わりの位置を持ちます。
  見えないノーツ（キー音だけのもの）は対象にしません。乱数も使いません。扱いは、各プレイヤーのいままでのままです。
- 位置: 譜面の中の位置（小節と、小節の中の分数）。時刻ではありません。同じ位置の物をまとめて「組」と呼びます。
- `GetRand(n)`: LR2 の乱数から 0〜n の整数を1つ取る（20.1節の乱数。n が 0 でも、乱数を1つ使う）。

手順: 組を、位置の小さい順に処理します。持っておく状態は「押している LN」の一覧（もとのレーン、行き先のレーン、終わりの位置）だけです。

1. 終わりの位置が、この組の位置より**前**の LN を、一覧から外します（終わりの位置がこの組と同じ LN は、まだ押しているものとします）。
2. 空いている行き先 `F` を、「`1`〜`K` のうち、一覧の LN の行き先でないレーン」を小さい順に並べたものとします。
3. この組の物があるレーン（もとのレーン）のうち、一覧の LN のもとのレーンでないものを、2つに分けます。どちらも小さい順に並べます。
   - `N`: 単発か LN が1つでもあるレーン
   - `M`: 地雷だけがあるレーン
4. `N` のレーンを小さい順に1つずつ取り、`i = GetRand(Fの個数 − 1)` として、`F` の `i` 番目（0から数える）を行き先にします。そのレーンを `F` から外します。
5. `M` のレーンにも、4 と同じことをします（`N` が全部終わってから）。
6. この組の物を、決めた行き先へ移します。同じもとのレーンにある物は、すべて同じ行き先へ移ります。
   一覧の LN のもとのレーンにある物（LN の途中に置かれた地雷など）は、その LN の行き先へ移します。乱数は使いません。
7. この組に LN があれば、一覧に足します（もとのレーン、行き先、終わりの位置）。終わりの位置が始まりの位置以下の LN は、単発として扱います。

- 4 と 5 で `F` が足りなくなることはありません（押している LN は、もとのレーンと行き先が1対1で、残りの数が同じため）。
- 左右反転（`arm.mirror`）は、上の手順のあとで、行き先 `d` を `K + 1 − d` に置き換えます。
- 乱数を使う順番: 種を入れる → `#RANDOM` の分岐 → この手順。あいだに、ほかの用途で乱数を使ってはいけません（RANDOM の並びの表も作りません）。

**基準の実装と、突き合わせ用のデータ**

- 上の手順を、`bms-battle-proto` に関数として置きます（基準の実装）。入力は「組の一覧（位置の順。組ごとに、物の一覧: もとのレーン、種類［単発・LN・地雷］、LN なら終わりの組の番号）」「K」「`GetRand` を呼ぶ関数」、
  出力は「物ごとの行き先」です。乱数そのものは引数でもらうので、`bms-battle-proto` は乱数を持ちません。
  LN の終わりの位置に、ほかの物がない場合もあるので、組の一覧には「物のない組」（LN の終わりだけがある位置）も入れられる形にします。物のない組では、乱数を使いません。
- BMZ と、模擬プレイヤー（`sim --engine lr2`）は、この関数を使います。
- 突き合わせ用のデータ（JSON）を、テストで作って保存します。中身は「入力（K、組の一覧、`lr2_seed`）と、出力（行き先）」の組を数件です。
  LN、地雷、同時押し、LN の終わりと同じ位置のノーツ、5鍵を含めます。OpenLR2-Battle の側のテストは、このデータを読んで、同じ出力になることを確かめます。
  置き場所は `crates/bms-battle-proto/tests/data/battle_srandom_v1.json` です。データは、`SRand(lr2_seed)` の直後から `GetRand` を使ったもの（`#RANDOM` のない譜面にあたる）にします。
- LR2 の乱数（`Lr2Mt19937`）は、`bms-battle-proto` に置きます（実装のときに決定、2026-12-01）。対戦ツールと模擬プレイヤーが、`bmz-chart` に頼らずに使えるようにするためです。
  `bmz-chart` は、同じ名前で再公開します（もとの使い方は変わりません）。中継サーバーのビルドに入る crate は増えません。
- データの形:

  ```
  { "format": "battle_srandom_v1", "description": 文字列,
    "cases": [ { "name": 文字列, "keys": 5 か 7, "lr2_seed": 1〜32766,
        "groups": [ [物, ...], ... ],              // 位置の小さい順。[] は、物のない位置
        "rand_args": [整数, ...],                  // GetRand に渡した引数を、呼んだ順に
        "destinations": [ [レーン, ...], ... ],     // groups と同じ形
        "destinations_mirrored": [ [レーン, ...], ... ] } ] }   // K + 1 − 行き先
  物 = {"lane": 1〜K, "kind": "single"} | {"lane": …, "kind": "ln", "end": 終わりの組の番号} | {"lane": …, "kind": "mine"}
  ```

  作り直すときは `UPDATE_BATTLE_SRANDOM_DATA=1 cargo test -p bms-battle-proto --test battle_srandom` です。

### 23.4 対戦ツール

- LR2 の種の部屋で、部屋の配置が `s-random` のとき:
  - ラウンドに参加する全員のプレイヤーが `arm_lr2_srandom` を持つなら、`arm` に `arrange: "s-random"` と `lr2_seed` を付けます。`mirror` と `opponent` は、RANDOM のときと同じ決まりです。
  - 1人でも持たないなら、いままでどおりです（`arrange` は付けるが、並びは揃わない）。
- 画面の説明（20.6.1節の「S-RANDOM は、プレイヤーの種類が違う部屋ではまだ揃いません。」）は、全員が持つときは出しません。
  代わりに「この部屋の S-RANDOM は、対戦用の置き方です。縦連を避ける補正は入りません。」と出します（BMZ の人が、ふだんと違うことに気づけるように）。
- 画面用に、部屋の状態へ `lr2_srandom_room`（真偽。全員が `arm_lr2_srandom` を持つ LR2 の種の部屋か）を足します（1対1とアリーナ）。
- 部屋の配置が「各自の設定」のときは、何も変えません（各自が S-RANDOM を選んでも、揃えません）。
- 配置の照合は、いままでどおり `lane_hash` です。

### 23.5 BMZ

- `hello` の `caps` に `arm_lr2_srandom` を足します。
- `arm` に `lr2_seed` があり、`arrange` が `s-random` のとき、5鍵・7鍵のシングルで、変換や BATTLE のないプレイなら、23.3節の置き方で配置を決めます。
  9鍵は対象外です（いままでどおり、BMZ の方式の S-RANDOM になります）。
- 位置は、譜面の位置（tick）を使います。同じ tick の物が1つの組です。
- 相手の譜面（2P 側に出す相手）にも、同じ置き方を使います。相手側の反転は `opponent.mirror` のとおりです。
- `play_start`: `armed` は、この置き方で決めたとき真。`arrange` は `s-random`。`lr2_seed` と `mirror` は、いままでどおりです。
- リプレイと保存: この置き方で決めたことを、リプレイに記録します（S-RANDOM の方式の種類に、対戦用を1つ足す。種は `lr2_seed`）。
  リプレイの再生と、同じ配置でのリトライで、同じ配置になるようにします。スコアの記録の配置オプションは、S-RANDOM です。
- 対戦以外（ふだんのプレイ、設定画面）には、この置き方を出しません。
- 見えないノーツなど、対象でない物（23.3節）の扱い: 同じ tick に対象の物があるレーンなら、その行き先へ一緒に移します。押している LN のレーンなら、その LN の行き先へ移します。
  どちらでもなければ、もとのレーンのままです。乱数は使いません。スコアと `lane_hash` には関わりません。
- 古い版の BMZ は、この置き方のリプレイを読めません（方式の名前 `battle_lr2_v1` を知らないため、読み込みで止まります。違う配置で再生されることはありません）。
- IR には、対戦用の置き方だったことは入りません。IR からその配置を写す機能（ライバルの配置の再現）では、同じ種のふだんの S-RANDOM になります（決めていない点。必要になったら決めます）。

### 23.6 OpenLR2-Battle

[battle-openlr2.md](battle-openlr2.md) 11節に書きます。

### 23.7 実装者への確認事項

- BMZ: リプレイに方式を足すとき、古い版がそのリプレイを読んだ場合の動き（読めない、または違う配置で再生される）を報告すること。
- BMZ: 相手の譜面の読み込みが、自分の譜面と別に `#RANDOM` を解決している場合、乱数の列の続きが同じになること。
- 対戦ツール: 相手の `caps` を見る場所が、1対1とアリーナで別になっているので、両方に入れること。
- 仕様のとおりにできない点があれば、近い形で実装せず、報告すること（AGENTS.md 7節）。

### 23.8 テスト

| 番号 | 対象 | 確かめること |
|---|---|---|
| T1 | proto | `caps` の `arm_lr2_srandom` と、ツール同士の `hello` の `arm_mirror` / `arm_lr2_srandom` が JSON で往復する。これらのない古いメッセージも読める |
| T2 | proto | 基準の実装: 同じ組の物が、別々の行き先になる。押している LN の行き先に、終わりの位置まで（終わりと同じ位置を含めて）ほかの物が来ない。終わりの次の組からは来られる |
| T3 | proto | 基準の実装: `GetRand` を呼ぶ回数と引数が、手順のとおり（`N` → `M` の順、`F` の個数 − 1、個数が1でも呼ぶ）。見本の入力で、決まった乱数の列から決まった出力になる |
| T4 | proto | 基準の実装: LN の途中の地雷が、LN と同じ行き先へ行き、乱数を使わない。地雷だけの組でも乱数を使う |
| T5 | proto | 突き合わせ用のデータ（`battle_srandom_v1.json`）が、基準の実装と LR2 の乱数から作ったものと一致する（データを作り直しても変わらない） |
| T6 | bms-battle | 2P 側の `lr2`（`arm_mirror` あり）へ、RANDOM と S-RANDOM のとき `mirror: true` が付く。`arm_mirror` のない `lr2` へは付かず、1P 側として扱う |
| T7 | bms-battle | 相手が 2P 側の `lr2`（`arm_mirror` あり）のとき、`opponent.mirror` が真になる。ツール同士の `hello` に `arm_mirror` が入る |
| T8 | bms-battle | 全員が `arm_lr2_srandom` を持つ LR2 の種の部屋で、`arrange: "s-random"` と `lr2_seed` の `arm` が全員へ届き、`lr2_srandom_room` が真になる。1人でも持たないと偽 |
| T9 | bms-battle | 模擬プレイヤー2つ（`--engine bmz` 相当と `--engine lr2`）の対戦で、S-RANDOM のとき `lane_hash` が一致し、「同じ配置」になる。片方が 2P 側なら「同じ配置（皿から見て同じ。2P側は左右反転）」になる |
| T10 | bmz-player | `lr2_seed` つきで `arrange: "s-random"` の `arm` のあとのプレイで、配置が、基準の実装と LR2 の乱数から求めた行き先と一致する（`#RANDOM` のある譜面を含む。LN と地雷を含む） |
| T11 | bmz-player | T10 で `mirror: true` のとき、配置が T10 の左右反転になる |
| T12 | bmz-player | `play_start` の `armed` が真、`arrange` が `s-random` になる。9鍵では偽（BMZ の方式のまま） |
| T13 | bmz-player | この置き方でプレイしたリプレイを再生すると、同じ配置になる。同じ配置でのリトライでも同じ |
| T14 | bmz-player | 相手の譜面（2P 側）の配置が、同じ置き方で決まる |
| T15 | 画面 | 23.4節の説明文が、条件のとおりに出る |
| T16 | 既存 | これまでのテストが通る。BMZ どうしの部屋の `arm` は変わらない |

模擬プレイヤー（`sim`）について: T9 のために、模擬プレイヤーは、`lr2_seed` つきで `arrange` が `s-random` の `arm` を受けたとき、
持っている見本の譜面に基準の実装と LR2 の乱数を当てて配置を作ります（`--engine bmz` 相当でも `--engine lr2` でも同じ）。`caps` に `arm_lr2_srandom` を足します。
対戦ツール（`bms-battle`）は LR2 の乱数を持たないので、`bmz-chart` の乱数だけを使えるようにします（依存を足す場合は、中継サーバーのビルドに余計なものが入らないことを確かめます。
入るなら、乱数の部分を `bms-battle-proto` へ移すなど、別の形を報告してください）。

実際の実行ファイルで確かめること（自動テストの対象外）:

- BMZ と OpenLR2-Battle を同じ部屋に入れ、S-RANDOM で `lane_hash` が一致する（7鍵と5鍵、LN のある譜面、`#RANDOM` のある譜面）。
- OpenLR2-Battle を 2P 側にして、RANDOM と S-RANDOM で「同じ配置（皿から見て同じ。2P側は左右反転）」と出る。
