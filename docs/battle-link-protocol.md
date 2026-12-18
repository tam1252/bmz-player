# Battle Link 連携仕様（プレイヤー共通）

BMSプレイヤーと対戦ツール `bms-battle` をつなぐ「link」の仕様を、BMZ Player以外のプレイヤーでも実装できる形でまとめた文書です。
BMZ Player側の実装と対戦ツールの動作は [battle.md](battle.md) にあります。この文書と battle.md が食い違う場合は、メッセージの形はこの文書、BMZの内部動作は battle.md を正とします。

この文書で「プレイヤー」は、linkを実装したBMSプレイヤー（BMZ Player、OpenLR2など）を指します。

## 1. 全体

```
プレイヤー ⇄ (link: 同じPCの中のWebSocket) ⇄ bms-battle ⇄ (中継) ⇄ 相手のbms-battle ⇄ 相手のプレイヤー
```

- プレイヤーが実装するのはlinkだけです。部屋、招待コード、中継、相手との通信はすべてbms-battleが受け持ちます。
- 対戦する2人のプレイヤーは、同じ種類でなくても構いません。ただし5節の制約があります。

## 2. 接続

- プレイヤーがクライアントとして `ws://127.0.0.1:{port}/link` へ接続します。既定のポートは `39079` です。TLSは使いません。
- 接続できない・切れた場合は、2秒おきに接続し直します。
- 1フレーム1メッセージのJSONを、WebSocketのテキストフレームで送ります。文字コードはUTF-8です。
- どのメッセージも `type`（スネークケースの文字列）で種別を表します。
- **知らない `type` のメッセージと、知らないフィールドは読み捨てます。** 省略できるフィールドが届かない場合は、各表の「ない場合」の動作にします。これが互換性の基本です。
- 接続直後に、双方が `hello` を1回送ります。`protocol` は現在 `1` です。相手の `protocol` が自分と違う場合は切断します。
- 通信は、判定・音声・描画の処理を止めない場所で行います（別スレッドと待ち行列など）。送信が詰まった場合は、古いものから捨てて構いません。

## 3. プレイヤー → bms-battle

### 3.1 一覧

| type | 必須 | 内容 |
|---|---|---|
| `hello` | 必須 | 自己紹介と対応機能 |
| `scene` | 必須 | 画面の区分 |
| `select` | 必須 | 選曲画面でカーソルの乗っている譜面 |
| `play_start` | 必須 | プレイの開始（配置後の譜面） |
| `judges` | 必須 | 判定 |
| `tick` | 必須 | 定期的な状態 |
| `play_end` | 必須 | プレイの終了 |
| `result` | 必須 | 最終結果 |
| `chart_status` | `query_chart` 対応時 | 譜面の所持 |
| `start_result` | `start_chart` 対応時 | 開始命令の結果 |
| `start_ready` | `start_hold` 対応時 | 開始待ちに入った |

### 3.2 `hello`

| フィールド | 型 | 内容 |
|---|---|---|
| `protocol` | 整数 | `1` |
| `app` | 文字列 | プレイヤーの名前。BMZ Playerは `"bmz-player"`、OpenLR2は `"openlr2"` |
| `version` | 文字列 | 版の表記（表示用） |
| `engine` | 文字列（省略可） | 配置と判定の系統。`"bmz"` / `"lr2"`。ない場合は `"bmz"` |
| `caps` | 文字列の配列（省略可） | 対応機能（3.3節）。ない場合は空 |
| `player_name` | 文字列（省略可） | プレイヤー側の表示名。対戦ツールの名前欄が空のときに使われる |

### 3.3 対応機能（`caps`）

bms-battleは、プレイヤーが宣言した機能に対応する命令だけを送ります。

| 値 | 意味 | 対応する命令 |
|---|---|---|
| `query_chart` | 譜面の所持を答えられる | `query_chart` |
| `start_chart` | 選曲画面から譜面を開始できる | `start_chart` |
| `start_hold` | 開始を待たせられる | `start_chart` の `hold`、`release_start` |
| `arm_seed` | 自分の系統のseedで配置を固定できる | `arm` / `disarm` |
| `arm_layout` | レーンの並び順を指定して配置を固定できる（予約。7節） | `arm` の `layout` |
| `opponent` | 相手の値を受け取って表示できる | `opponent_*` |
| `options` | 現在の配置オプションを知らせる | （プレイヤーから `options` を送る） |
| `arm_mirror` | 配置の左右反転と、相手の配置の指定を受け取れる | `arm` の `mirror` / `opponent` |
| `arm_lr2` | LR2 の乱数の種で、分岐と配置を固定できる | `arm` の `lr2_seed` |
| `arm_lr2_srandom` | `lr2_seed` つきの `arm` で `arrange` が `s-random` のとき、対戦用の置き方で配置を固定できる（[battle.md](battle.md) 23.3節） | `arm` の `arrange: "s-random"` |

**例外（過去の版との互換）**: `app` が `"bmz-player"` で `engine` がない `hello` は、`caps` の内容にかかわらず、`query_chart`・`start_chart`・`arm_seed`・`opponent` に対応しているものとして扱います。`start_hold` は宣言があるときだけです。

### 3.4 `scene`

| フィールド | 内容 |
|---|---|
| `scene` | `"select"` / `"decide"` / `"play"` / `"result"` / `"other"` |

画面の区分が変わったときと、接続直後に送ります。

### 3.5 `select` と `ChartInfo`

`select` は、選曲画面でカーソルの譜面が300ミリ秒変わらなかったときに送ります。譜面以外の行では `chart` を `null` にします。

| `ChartInfo` のフィールド | 型 | 内容 |
|---|---|---|
| `sha256` | 文字列 | 譜面ファイルの生のバイト列のSHA-256（小文字16進64桁）。**譜面の同一性はこれで判定する** |
| `md5` | 文字列 | 同じバイト列のMD5（小文字16進32桁）。不明なら空 |
| `title` | 文字列 | サブタイトルを除いた曲名 |
| `subtitle` | 文字列（省略可） | |
| `artist` | 文字列（省略可） | |
| `key_mode` | 文字列 | `"7k"` `"5k"` `"14k"` `"10k"` `"9k"` など |
| `level` | 整数（省略可） | PLAYLEVEL |

SHA-256を持たないプレイヤーは、譜面ファイルを読んで計算します。計算は判定・描画を止めない場所で行い、同じファイルの結果は使い回して構いません。

### 3.6 `play_start`

対戦の対象になるプレイを始めるとき（譜面の読み込みと配置が済み、譜面が流れ始める前）に送ります。
オートプレイ、リプレイ、スコアを保存しないプレイ、練習用のモードでは送りません。その場合は `judges` 以降も送りません。

| フィールド | 型 | 内容 |
|---|---|---|
| `play_id` | 整数 | プレイごとに増える番号（同じプロセスの中で重複しない） |
| `chart` | `ChartInfo` | |
| `total_notes` | 整数 | スコアの対象になるノーツ数。EXスコアの最大は `total_notes × 2` |
| `arrange` | 文字列 | 1P側の配置。`"off"` `"mirror"` `"random"` `"r-random"` `"s-random"` `"h-random"` `"all-scratch"` など。対応する表記がなければ、そのプレイヤーの呼び名を小文字で |
| `arrange_2p` | 文字列 | 2P側の配置。シングルプレイでは `"off"` |
| `double_option` | 文字列 | `"off"` `"flip"` `"battle"` `"battle-auto-scratch"` |
| `seed` | 整数 | 配置に使ったseed。意味は `engine` ごとに決まる（BMZ: `P1 + P2 × 2^24`、LR2: 乱数のseedそのもの） |
| `armed` | 真偽 | `arm` で指定された配置を使ったか |
| `ln_policy` | 文字列 | LNの数え方の表記。LR2は `"ln"` |
| `rule_mode` | 文字列 | 判定ルールの表記。BMZは `Beatoraja` / `Lr2Oraja` / `Dx`、OpenLR2は `Lr2` |
| `gauge` | 文字列 | ゲージの種類（3.9節の表記） |
| `end_time_us` | 整数 | 最後のノーツ（LNは終点）の時刻 |
| `lane_count` | 整数 | 表示に使うレーン数（`notes` の `lane` の最大 + 1） |
| `scratch_lanes` | 整数の配列 | スクラッチのレーン番号 |
| `layout_hash` | 文字列 | `notes` から求める値（3.7節） |
| `lane_hash` | 文字列（省略可） | `notes` から求める、時刻によらない値（3.7節） |
| `time_offset_us` | 整数（省略可） | このプレイで送る時刻が、譜面の先頭を0とする時刻より、どれだけ後ろへずれているか。ない場合は0 |
| `notes` | `LayoutNote` の配列 | 配置後のノーツ。`time_us` の昇順、同時刻は `lane` の昇順 |

**時刻** はマイクロ秒で、1つのプレイの中では `notes`・`judges`・`tick`・`end_time_us` のすべてが同じ基準です。プレイヤーの入力遅延の補正や表示のずらしは含めません。

基準は、譜面の先頭（最初の小節の頭）を0とするのが原則です。プレイヤーの都合で全体を後ろへずらしている場合は、そのずらした量を `time_offset_us` で知らせます
（BMZ Playerは、最初のノーツが1秒より前にある譜面で、最初のノーツが1秒になるよう全体をずらしています）。
「譜面の先頭を0とする時刻」は、届いた時刻から `time_offset_us` を引いた値です。

**レーン番号**

| 番号 | 内容 |
|---|---|
| 0 | 1P側スクラッチ |
| 1〜7 | 1P側の鍵盤1〜7（5鍵は1〜5、9鍵は1〜9） |
| 8〜14 | 2P側の鍵盤1〜7（DP） |
| 15 | 2P側スクラッチ |

**`LayoutNote`** は、5要素の配列 `[id, time_us, lane, kind, end_time_us]` です。

| 要素 | 内容 |
|---|---|
| `id` | このプレイの中でノーツを指す番号。`judges` の `note_id` と対応する。値の付け方はプレイヤーの自由 |
| `time_us` | ノーツの時刻（LNは始点） |
| `lane` | レーン番号 |
| `kind` | 0 = 通常ノーツ、1 = LN |
| `end_time_us` | LNの終点の時刻。通常ノーツは0 |

地雷、不可視ノーツ、スコアの対象にならないノーツは入れません。LNの終点は別のノーツにしません。

### 3.7 配置の照合用の値

- `layout_hash`: `notes` を `(time_us, lane, kind, end_time_us)` の昇順に並べ、各ノーツについて `time_us`（8バイト、符号つき、リトルエンディアン）、`lane`（1バイト）、`kind`（1バイト）、`end_time_us`（8バイト、同じ形式）を順につないだバイト列のSHA-256（小文字16進）。
  時刻を含むので、**同じ系統（`engine`）どうしの照合**に使います。
- `lane_hash`: `notes` を同じ順に並べ、各ノーツについて `lane`（1バイト）、`kind`（1バイト）だけをつないだバイト列のSHA-256（小文字16進）。
  時刻の丸め方が違うプレイヤーどうしでも一致するので、**系統が違うときの照合**に使います。

### 3.8 `judges`

プレイ中、新しい判定があるフレームごとに送ります。

| フィールド | 内容 |
|---|---|
| `play_id` | |
| `events` | `JudgeEvent` の配列 |

**`JudgeEvent`** は、8要素の配列 `[seq, time_us, lane, judge, side, delta_us, advances, note_id]` です。

| 要素 | 内容 |
|---|---|
| `seq` | プレイの中で増え続ける番号。同じ判定を2回送らない |
| `time_us` | 判定が起きた譜面時刻 |
| `lane` | レーン番号 |
| `judge` | 0 PGREAT / 1 GREAT / 2 GOOD / 3 BAD / 4 POOR（見逃し）/ 5 空POOR |
| `side` | 0 ちょうど / 1 FAST / 2 SLOW |
| `delta_us` | 判定のずれ。正がSLOW。見逃しと空POORは0でよい |
| `advances` | スコア対象のノーツを1つ処理したら `true`。空POORは `false` |
| `note_id` | 処理したノーツの `LayoutNote.id`。空POORは `null` |

- `advances` が `true` の判定の数は、プレイを最後まで終えると `total_notes` と一致します。
- LNの始点と終点を別々に数える設定（BMZ PlayerのCN / HCN）では、1本のLNから `advances` が `true` の判定が2件出ます。
  終点の判定の `note_id` は、`notes` にない番号で構いません。受け取る側は、`notes` にない番号を `null` と同じに扱います。
- EXスコアは、`advances` が `true` の判定のうち、PGREATを2、GREATを1として合計した値です。
- 送るのは自分の判定だけです。ゴーストや相手側の判定は送りません。

### 3.9 `tick`

プレイ中、最大30回/秒で送ります。

| フィールド | 型 | 内容 |
|---|---|---|
| `play_id` | 整数 | |
| `time_us` | 整数 | 現在の譜面時刻 |
| `ex` | 整数 | 現在のEXスコア |
| `combo` / `max_combo` | 整数 | |
| `past_notes` | 整数 | 処理済みのスコア対象ノーツ数 |
| `gauge` | 小数 | 現在のゲージ（0〜100） |
| `keys` | 整数 | 押下中のレーン（ビットn = レーンn） |
| `gauge_type` | 文字列（省略可） | 現在のゲージの種類。ゲージが途中で切り替わるプレイヤーだけ |

ゲージの種類の表記: `AssistEasy` `Easy` `Normal` `Hard` `ExHard` `Hazard` `Class` `ExClass` `ExHardClass`。対応するものがなければ `Normal` とします。

### 3.10 `play_end` と `result`

| type | フィールド | 送るタイミング |
|---|---|---|
| `play_end` | `play_id`, `reason`: `"finished"` / `"quick_retry"` / `"aborted"` | プレイが終わったとき。リザルトへ進むなら `finished` |
| `result` | `play_id`, `ex`, `max_combo`, `bp`, `counts`, `clear`, `gauge`, `score_rate` | リザルトへ入るとき |

- `counts` は6要素で、`judge` の番号順（PGREAT、GREAT、GOOD、BAD、POOR、空POOR）の数です。
- `bp` は BAD + POOR + 空POOR です。
- `clear` は 0 NO PLAY / 1 FAILED / 2 ASSIST EASY / 3 LIGHT ASSIST EASY / 4 EASY / 5 NORMAL / 6 HARD / 7 EX-HARD / 8 FULL COMBO / 9 PERFECT / 10 MAX です。
- `score_rate` は 0〜100 です。

### 3.11 命令への返答

| type | フィールド | 内容 |
|---|---|---|
| `chart_status` | `request_id`, `sha256`, `available` | `query_chart` への返答。`sha256` は命令の値をそのまま返す |
| `start_result` | `request_id`, `ok`, `error` | `start_chart` への返答。`error` は `"not_in_select"` / `"chart_not_found"` / `"busy"` / `"failed"` |
| `start_ready` | `request_id` | `hold` つきの開始で、あとは開始待ちだけになった時点で1回 |

## 4. bms-battle → プレイヤー

| type | フィールド | 動作 | 必要な機能 |
|---|---|---|---|
| `hello` | `protocol`, `app`（`"bmz-battle"`）, `version` | 接続直後に1回 | なし |
| `query_chart` | `request_id`, `sha256`, `md5`（省略可） | 再生できる譜面を持っているかを `chart_status` で返す。SHA-256で引けないプレイヤーは `md5` で引く | `query_chart` |
| `start_chart` | `request_id`, `sha256`, `md5`（省略可）, `hold`（省略可） | 選曲画面にいれば、その譜面を通常の決定と同じ経路で開始する。`hold` が真なら、譜面が流れ始める直前で待つ | `start_chart` |
| `release_start` | `lead_ms` | 開始待ちを解く。`lead_ms`（500〜5000）ミリ秒後に譜面時刻0になるようにする | `start_hold` |
| `arm` | `seed`, `bms_random_seed`, `arrange`（省略可）, `layout`（省略可・予約） | 次回以降のプレイの配置を固定する。`disarm` か切断まで有効 | `arm_seed` |
| `disarm` | なし | 配置の固定を解く | `arm_seed` |
| `opponent_begin` | `name`, `total_notes`, `self_name`（省略可） | 相手の表示を始める。前の相手の値は捨てる | `opponent` |
| `opponent_judges` | `start_index`, `codes` | 相手の判定列（スコア対象のみ、`judge` の番号）を追記する | `opponent` |
| `opponent_events` | `events` | 相手の `JudgeEvent`（空POORを含む全件） | `opponent` |
| `opponent_gauge` | `time_us`, `gauge`, `gauge_type`（省略可） | 相手のゲージ | `opponent` |
| `opponent_result` | `clear` | 相手のクリアランプ | `opponent` |
| `opponent_end` | なし | 相手の表示をやめる | `opponent` |

`hello` の `app` の値 `"bmz-battle"` は、対戦ツールの名前を `bms-battle` に変えたあとも変えません。ほかのプレイヤーの実装が見ている可能性があるためです（`docs/battle-rename.md` 4.1）。

- 30秒たっても `release_start` が届かない場合、プレイヤーは自分で開始待ちを解きます。切断時も同じです。
- `opponent_events` の `note_id` は、**受け取る側のプレイヤーの `LayoutNote.id`** に置き換えて届きます（5.3節）。置き換えられなかった判定の `note_id` は `null` です。

## 5. 種類の違うプレイヤーどうしの対戦

2人の `engine` が違う部屋を「異機種の部屋」と呼びます。

### 5.1 譜面の同一性

- 譜面は `sha256` が一致すれば同じとします。プレイヤーの種類によりません。

### 5.2 配置

- seedの意味は `engine` ごとに違うので、異機種の部屋では、系統ごとのseed（`arm` の `seed`）を共有しません。
  代わりに、参加者の全員のプレイヤーが `arm_lr2` を名乗っているときは、**LR2 の乱数の種（`arm` の `lr2_seed`、1〜32766）を共有**して、
  OFF・MIRROR・RANDOM の配置と、譜面の中の分岐（`#RANDOM`）を揃えます。決まりは [battle.md](battle.md) の20節です。
  `arm_lr2` のない人がいる異機種の部屋では、bms-battleは `arm` を送りません。
- 対戦で使える配置は、正規（`off`）・`mirror`・`random`・`s-random` の4つだけです（[battle.md](battle.md) 20.6.1節）。
  部屋の「配置」の設定は、LR2 の種を共有する部屋では「各自の設定」とこの4つから選べます。
  LR2 の種を共有しない異機種の部屋では使えません（各自がプレイヤーで設定します）。
- **S-RANDOM**: 参加者の全員のプレイヤーが `arm_lr2_srandom` を名乗っているとき（ツール同士の `hello` の `caps` にも入れます）だけ、
  `arm` の `lr2_seed` から、対戦用の置き方（[battle.md](battle.md) 23.3節）で配置が揃います。縦連を避ける補正は入りません。
  1人でも名乗らない部屋では、`arm` に `arrange: "s-random"` を付けますが、並びは揃いません。
- **左右反転（`mirror`）**: プレイする側は、対戦ツールの「プレイする側」の設定で決めます（プレイヤーからは知らせません）。
  `arm_mirror` を名乗る OpenLR2-Battle の人にも、BMZ と同じ決まりで `mirror` を付けます。
  `arm_mirror` を名乗らない OpenLR2-Battle は、1P 側として扱います（[battle.md](battle.md) 23.2節）。
- 配置が同じだったかは、`lane_hash` で照合して対戦ツールに表示します。どちらかの `play_start` に `lane_hash` がなければ「不明」です。
- RANDOMの並び順を指定して揃える機能は、7節の予約です。

### 5.3 相手の判定のノーツ番号

`LayoutNote.id` の付け方はプレイヤーごとに違うので、bms-battleが相手の番号を自分のプレイヤーの番号へ置き換えてから `opponent_events` を送ります。

- 置き換えは「同じレーンの、時刻順で同じ順番のノーツ」どうしを対応させます（相手のレーンLのn番目 → 自分のレーンLのn番目）。
- 置き換えを行う条件: 2人の `lane_hash` が一致している。一致しない場合と、どちらかの `play_start` が届いていない場合は、`note_id` を `null` にして送ります。
- 相手の `notes` にない番号（LNの終点を別に数える設定の終点）は、`null` にします。
- 同じ系統どうし（`engine` が同じ）の部屋では、置き換えずにそのまま送ります（これまでの動作）。

### 5.3.1 時刻の基準

異機種の部屋では、bms-battleが相手の時刻を自分のプレイヤーの基準へ直してから送ります（`opponent_events` の `time_us`、`opponent_gauge` の `time_us`）。

- 直した時刻 = 相手の時刻 − 相手の `time_offset_us` + 自分の `time_offset_us`
- 自分の `play_start` がまだ届いていない間は、自分の `time_offset_us` を0として直します。
- 同じ系統どうしの部屋では直しません（これまでの動作）。

### 5.4 ルールの違い

判定幅、ゲージ、LNの数え方はプレイヤーごとに違います。bms-battleは次を照合し、違う場合は対戦ツールに知らせます。勝敗の判定は変えません。

| 照合するもの | 一致とみなす条件 |
|---|---|
| ノーツ数 | `total_notes` が同じ |
| 判定ルールの系統 | `rule_mode` が同じ、または `Lr2` と `Lr2Oraja` の組み合わせ |

### 5.5 対応機能が欠けている場合

| 欠けている機能 | bms-battleの動作 |
|---|---|
| `query_chart` | 所持の確認を省き、「持っている」として進める |
| `start_chart` | 開始の合図のとき、対戦ツールに「プレイヤーで曲を始めてください」と出す。該当の `sha256` の `play_start` が届いたら、プレイ中として扱う |
| `start_hold` | 開始を揃えない（これまでの動作） |
| `arm_seed` | `arm` を送らない。部屋の「配置」は使えない |
| `opponent` | `opponent_*` を送らない。相手の様子は対戦ツールの画面で見る |

## 6. 最小の実装

対戦に参加するために必要なのは、3.1節の「必須」のメッセージを送ることだけです。
この場合、曲の開始は手で行い、相手の様子は対戦ツールの画面（またはOBS用の `/overlay`）で見ます。相手側のプレイヤーが `opponent` に対応していれば、相手の画面には自分のプレイが流れます。

## 6.1 プレイする側と配置のオプション（同じ系統どうし）

同じ系統（`engine` が同じ）のプレイヤーどうしでは、seedを共有して配置を揃えます。このとき、次の追加のやり取りがあります。詳しい決まりは [battle.md](battle.md) の17節です。

| メッセージ | 向き | フィールド | 内容 |
|---|---|---|---|
| `options` | プレイヤー → bms-battle | `arrange` | 現在選ばれている配置オプション。接続直後と、変わったときに送る |
| `arm` | bms-battle → プレイヤー | `mirror`（省略可）, `opponent: { arrange, mirror }`（省略可） | `mirror` が真なら、配置を決めたあと鍵盤の範囲で左右反転する。`opponent` は、相手の譜面を表示するときの配置 |
| `play_start` | プレイヤー → bms-battle | `mirror`（省略可） | 左右反転をかけたか |

## 7. 予約（まだ決めていないもの）

- `arm_layout`: `arm` に `layout`（1P側の鍵盤レーンの並び順）を付け、RANDOMの配置を系統によらず揃える。
  S-RANDOMなどノーツごとに決まる配置は対象外。
- 相手の押鍵（キービーム）とLN押下中の表示。
