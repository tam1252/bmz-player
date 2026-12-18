# 公開の中継サーバーと、記録の収集

対戦ツール（bms-battle）を多くの人に使ってもらうための、2つの仕組みの仕様です。

- **公開の中継サーバー**: 利用者が cloudflared を入れなくても、6文字の部屋コードだけで対戦できるようにします。
- **記録の収集**: 対戦で起きた不具合を開発者が調べられるように、ツールの記録を開発者のサーバーへ集めます。

対戦そのものの仕様は [battle.md](battle.md)、プレイヤーとツールの間の通信は [battle-link-protocol.md](battle-link-protocol.md) を参照してください。
この文書は、[battle.md](battle.md) の5節（relay）と12節（かんたん接続）を拡張します。

状態: 実装中です。サーバーは、自宅の Raspberry Pi に置き、Cloudflareの固定トンネルで `battle.example.net` として公開します（10節、16節）。設置はこれからです。

## 1. 範囲

この仕様で扱うもの:

- `bms-battle relay` に、公開して動かすための動作（接続の制限、運用の記録、記録の受け取り）を足す
- ツールが、公開の中継サーバーを最初に使うようにする
- ツールが、対戦の記録を開発者のサーバーへ送る（利用者が許可した場合だけ）
- 利用者が自分で不具合を報告する機能
- 開発者が、集まった記録を手元へ取り込むコマンド

扱わないもの（別の仕様で扱う）:

- 3人以上の部屋（アリーナ）。部屋は2人のままです
- 切断したあと、同じ部屋へ戻る機能
- プレイヤー（BMZ Player、OpenLR2）自身のログの収集
- 利用者の登録、ログイン、ランキング

プレイヤー側（BMZ Player、OpenLR2）の変更はありません。変更はすべて `bms-battle` と `bms-battle-proto` の中です。

## 2. 全体像

```
利用者A                                             利用者B
プレイヤー ⇄ bms-battle ─┐                 ┌─ bms-battle ⇄ プレイヤー
                          │  wss://…/room   │
                          ├────────────────►│   対戦の内容（中継するだけ。保存しない）
                          │                 │
                          │  wss://…/report │
                          └───────►  公開サーバー（bms-battle relay --public）
                                      ├ relay/    運用の記録（接続、部屋、制限）
                                      └ reports/  ツールから届いた記録
                                            ▲
                          開発者  ──────────┘  wss://…/admin（合言葉つき）
                          bms-battle reports pull で手元へ取り込む
```

- 公開サーバーは、いまの `bms-battle relay` に `--public` をつけて起動したものです。別のプログラムは作りません。
- 通信はすべてWebSocketです。ツールにHTTPクライアントを足さないためです。暗号化（TLS）は、サーバーの前に置くもの（ホスティングの機能、Caddy等）に任せます。
- 公開サーバーが使えないときは、いまの方法（内蔵中継とトンネル）へ自動で切り替わります。公開サーバーが止まっても対戦はできます。

## 3. 用語

| 用語 | 意味 |
|---|---|
| 公開サーバー | 開発者が動かす `bms-battle relay --public`。中継、記録の受け取り、取り込みの3つを受け持つ |
| ビルド番号 | ツールの版を表す整数。`bms_battle_proto::TOOL_BUILD`。この仕様の実装で `1` とし、配布するたびに1つ上げる |
| 運用の記録 | 公開サーバーが自分で書く記録。接続と部屋の出来事だけで、対戦の内容と名前は含まない |
| 対戦の記録 | ツールが部屋を出るときに作る要約（7.3節）。利用者が許可した場合だけ送る |
| 報告 | 利用者が「問題を報告する」から自分で送る記録。対戦の記録より詳しい |
| 対戦番号 | 1つの部屋につき1つ決める16桁の16進数。2人の記録を突き合わせるために使う。名前や部屋コードからは作らない |

ビルド番号を別に持つ理由: ツールの `version` は本体（BMZ Player）と同じ値で、対戦ツールだけを直しても変わらないためです。

## 4. 公開サーバー

### 4.1 起動

```
bms-battle relay --bind ADDR [--public] [--data-dir DIR] [--client-ip-header NAME] [--info-file PATH]
```

| 引数 | 内容 |
|---|---|
| `--public` | 公開用の動作にする。4.3節の制限、4.5節の運用の記録、8節の受け取りが有効になる |
| `--data-dir DIR` | 記録を置くフォルダ。`--public` では必須。なければ作る |
| `--client-ip-header NAME` | 接続元のIPアドレスを、このHTTPヘッダーから読む（例 `Fly-Client-IP`）。値にコンマがあれば最後の要素を使う。指定がなければ、接続のアドレスを使う |
| `--info-file PATH` | お知らせと、必要なビルド番号を書いたJSON（4.4節）。60秒ごとに更新日時を見て、変わっていれば読み直す |

- 環境変数 `BMZ_BATTLE_ADMIN_TOKEN` に32文字以上の合言葉があるときだけ、取り込み用の `/admin`（9節）を有効にします。
- `--public` なしの動作は、いまと変わりません。内蔵中継も `--public` なしです。
- `--data-dir` なしで `--public` を指定した場合は、起動せずにエラーを出します。

### 4.2 エンドポイント

| パス | `--public` なし | `--public` あり |
|---|---|---|
| `GET /health` | `ok` | `ok` |
| `GET /room`（WebSocket） | いまの中継 | 制限つきの中継 |
| `GET /info` | 404 | 4.4節の内容をJSONで返す（人が見るためと、監視のため） |
| `GET /report`（WebSocket） | 404 | 記録の受け取り（8節） |
| `GET /admin`（WebSocket） | 404 | 合言葉が設定されていれば取り込み（9節）。なければ404 |

`--public` では、`Origin` ヘッダーつきのWebSocket接続を403で断ります（ウェブページから使われないようにするため）。ツールは `Origin` を送りません。

### 4.3 制限（`--public` のときだけ）

IPアドレスごと:

| 対象 | 上限 | 超えたとき |
|---|---|---|
| 同時の接続 | 8本 | 新しい接続を `rate_limited` で閉じる |
| 新しい接続 | 1分に30回 | 同上 |
| 部屋の作成 | 10分に10回 | `rate_limited` を返す（接続は保つ） |
| 存在しない部屋への入室 | 10分に20回 | `rate_limited` を返して接続を閉じ、以後10分は入室を受け付けない（部屋コードの総当たりを防ぐ） |

接続ごと:

| 対象 | 上限 | 超えたとき |
|---|---|---|
| 受け取るフレーム | 10秒に4000個（[battle.md](battle.md) 21.5節。もとは600個） | `rate_limited` を返して接続を閉じる |
| 受け取るバイト数 | 10秒に4 MiB | 同上（17.2節で、配る量で数える上限に置き換えます） |

サーバー全体:

| 対象 | 上限 | 超えたとき |
|---|---|---|
| 接続 | 5000本 | 新しい接続を `server_full` で閉じる |
| 部屋 | 2000 | `create` に `server_full` を返す |
| 1人だけの部屋 | 30分 | `room_expired` を返して部屋を消す |
| 部屋の寿命 | 6時間 | 同上（2人とも） |

- 上限は定数にします。変更は実装の修正で行います。
- 「閉じる」は、`error` を1つ送ってから接続を閉じる、という意味です。
- 数え方は、時間の枠を区切って数える単純な方法でかまいません（厳密な移動平均は求めません）。

### 4.4 中継プロトコルへの追加

`protocol` は `1` のままです。古いツールと古い中継は、知らない項目を無視します。

**`create` / `join` に `client` を追加（省略可）**

```jsonc
{ "type": "create", "protocol": 1, "name": "…",
  "client": { "app": "bmz-battle", "build": 1, "version": "0.5.3", "os": "windows" } }
```

**`info` の問い合わせ（新規）**

部屋に入る前でも送れます。

```jsonc
// ツール → サーバー
{ "type": "info" }
// サーバー → ツール
{ "type": "info",
  "service": "bmz-battle-relay", "build": 1, "public": true, "reports": true,
  "min_build": 1,              // これより古いツールは create / join できない
  "latest_build": 1,           // 配布している最新
  "download_url": "https://…", // 最新の入手先。なければ ""
  "notice": "" }               // お知らせ（200文字まで）。なければ ""
```

- `--public` なしの中継と古い中継は、`info` に `error: bad_request` を返します。ツールは「情報なし」として扱い、失敗にしません。
- `min_build` / `latest_build` / `download_url` / `notice` は `--info-file` の内容です。ファイルがなければ、`min_build` と `latest_build` はサーバー自身のビルド番号、ほかは空です。
- ファイルの読み込みに失敗した場合は、直前の内容を使い続け、運用の記録に残します。

**追加する `error` の符号**

| 符号 | 意味 |
|---|---|
| `rate_limited` | 4.3節の上限を超えた |
| `server_full` | サーバー全体の上限に達した |
| `room_expired` | 部屋の時間切れ |
| `client_too_old` | `client.build` が `min_build` より小さい。`client` がない接続は断らない（配布済みの版を締め出さないため） |

### 4.5 運用の記録

`DIR/relay/relay-YYYY-MM-DD.jsonl`（UTC）に、1行1件のJSONで書きます。30日より古いファイルは消します。

| `event` | 項目 |
|---|---|
| `start` | `build`, `bind` |
| `conn_open` | `conn`, `ip` |
| `conn_close` | `conn`, `reason`, `secs`, `frames_in`, `bytes_in` |
| `create` | `conn`, `room`, `client` |
| `join` | `conn`, `room`, `client`, `result`（`ok` か符号） |
| `leave` | `conn`, `room`, `reason`（`leave` / `closed` / `expired`） |
| `limit` | `ip`, `kind`（上限の種類） |
| `report` | `id`, `kind`, `result` |
| `admin` | `ip`, `action`, `result` |
| `info_error` | `error`（`--info-file` を読めなかった） |

全件に `t`（UNIX時刻、ミリ秒）をつけます。

書かないもの:

- 名前
- 中継する `data` の中身（対戦の内容）
- IPアドレスそのもの。`ip` には `sha256(その日の塩 ‖ IPアドレス)` の先頭16桁を書きます。塩は起動時と日付が変わったときにメモリの中で作り直し、どこにも保存しません。同じ日の同じ接続元を数えられますが、あとからIPアドレスには戻せません

書き込みは、5秒ごとか64 KiBたまるごとにまとめて行います（SDカードなどの保存先を傷めないため）。終了するときは、残りを書いてから終わります。

部屋コードはそのまま書きます。部屋が消えたあとは使えない値で、利用者からの問い合わせ（「部屋 K7M2QX に入れなかった」）と突き合わせるためです。

## 5. ツール: 公開サーバーを使う

### 5.1 組み込むアドレス

- 公開サーバーのアドレスは、ビルド時の環境変数 `BMS_BATTLE_PUBLIC_RELAYS` で組み込みます（`wss://host/room` をコンマ区切り。先頭が優先）。
- 古い名前 `BMZ_BATTLE_PUBLIC_RELAYS` も読みます。新しい名前がなければ、古い名前の値を使います。
- 環境変数がないビルドでは一覧が空になり、この節と7節の機能はすべて無効です。動作はいまと同じになります。
- 一覧が複数あるのは、サーバーを引っ越すときのためです。同時に複数のサーバーへ部屋を分ける用途ではありません。
- 開発とテストのために、`bms-battle --public-relay URL`（複数回指定できる）と `AppOptions` で一覧を差し替えられるようにします。`--help` には開発用と書きます。

### 5.2 部屋を作るときの順番（[battle.md](battle.md) 12.3節の置き換え）

1. 設定に `relay_url` がある: その中継を使う（変更なし）。
2. 設定 `public_relay` が `true`（既定）で、一覧が空でない: 一覧の先頭から順に接続を試す（1つにつき5秒まで）。つながったら `create` する。
   - 招待コードは、**部屋コードの6文字だけ**です。`invite_scope` は `"public_relay"`。
   - `client_too_old` が返ったら、3へ進む（`public_relay.state` を `"too_old"` にする）。
   - どれにもつながらなければ、3へ進む（`public_relay.state` を `"unreachable"` にする）。
   - `rate_limited` / `server_full` は、3へ進まずに失敗として表示する。
3. いまの方法（内蔵中継 → トンネル / 公開アドレス / LAN）。

中継へつないでいる間、ツールは20秒ごとにWebSocketのPingを送ります（どの中継でも同じ）。途中の機器やサーバーが、静かな接続を切らないようにするためです。

進み具合（[battle.md](battle.md) 12.7節）の段階は、2のあいだ `["connect"]` です。3へ進んだら、その方法の段階に入れ替えます。

### 5.3 部屋に入るとき（[battle.md](battle.md) 12.2節への追加）

6文字の部屋コードだけが入力された場合:

1. `relay_url` があれば、その中継で入る（変更なし）。
2. なければ、公開サーバーの一覧を先頭から順に試す。`room_not_found` か接続の失敗なら次へ進み、最後まで見つからなければ `room_not_found` を表示する。
3. `relay_url` も一覧もなければ `bad_invite`（変更なし）。設定 `public_relay` が `false` のときも、公開サーバーは使わず `bad_invite` です。

`アドレス#部屋コード` の形の招待コードは、いままでどおり受け付けます。

### 5.4 起動時の確認（[battle.md](battle.md) 12.9節への追加）

- 起動したら、設定 `public_relay` が `true` で一覧が空でなければ、先頭から順につないで `info` を送ります（5秒まで）。結果を `UiState.public_relay` に入れて、接続を閉じます。
- `state` が `"ok"` のあいだは、起動時のトンネルの用意（12.9節）をしません。`UiState.prewarm.state` は `"off"` です。Cloudflareへの接続を作らずに済みます。
- `"unreachable"` / `"too_old"` のときは、12.9節の条件どおりに用意します。
- 「部屋を作る」を押したとき、前の確認から10分以上たっているか、`"ok"` でなければ、5.2節の2で確かめ直します（別の確認の接続は作りません）。
- 設定 `public_relay` か `relay_url` が変わったら、確認し直します。

```jsonc
// UiState に追加
"public_relay": {
  "state": "off",        // "off"（無効か一覧が空）| "checking" | "ok" | "unreachable" | "too_old"
  "notice": "",          // サーバーのお知らせ
  "update": null         // 新しい版があれば { "latest_build": 2, "download_url": "https://…" }
}
```

- `update` は、`latest_build` がツールのビルド番号より大きいときだけ入れます。
- `download_url` は `https://` で始まる場合だけ使います。それ以外は空として扱います。
- `notice` と `download_url` は、画面へ文字としてだけ出します（HTMLとして解釈しない）。

### 5.5 設定と画面

`bms-battle.json` と `UiState.config` に `public_relay: bool`（既定 `true`）を足します。`set_config` で変えられます。

「詳しい設定」:

- チェックボックス「公開サーバーを使う」
  注記: 「オフにすると、部屋を作るたびに、このPCの中で中継を起動します。」
- 一覧が空のビルドでは、この項目を出しません。

入口の画面の「部屋を作る」の横の1行（12.9節の表示と同じ場所）:

| 状態 | 文言 |
|---|---|
| `checking` | 「サーバーを確認しています」 |
| `ok` | 「すぐに部屋を作れます」 |
| `unreachable` | 12.9節の表示にする（用意の状態を出す） |
| `too_old` | 「この版では公開サーバーを使えません。新しい版に更新してください。」 |

そのほか:

- `update` があるとき、入口の画面の下に1行: 「新しい版があります。」と入手先（押すと既定のブラウザで開く）。
- `notice` が空でなければ、その下に1行で出します。
- 部屋の画面で `invite_scope` が `"public_relay"` のとき、招待コードは6文字だけを大きく出します。案内: 「相手が入るのを待っています。部屋コードを相手に伝えてください。」
- 入口の入力欄のラベルは「招待コード」のままにし、入力例の文字を「部屋コード（6文字）か、届いた招待コード」にします。
- 公開サーバーへつながらず3へ進んだとき、準備中の表示の上に1行: 「公開サーバーにつながらないため、別の方法で接続を用意しています。」

追加する `relay_error` の文言:

| 符号 | 文言 |
|---|---|
| `rate_limited` | 「サーバーが、短い間の接続を制限しています。数分待ってから、もう一度試してください。」 |
| `server_full` | 「サーバーが混み合っています。しばらく待ってから、もう一度試してください。」 |
| `room_expired` | 「部屋の時間が切れました。もう一度部屋を作ってください。」 |
| `room_not_found`（部屋コードだけで入ろうとしたとき） | 「その部屋は見つかりません。部屋コードが正しいか、相手がまだ部屋にいるか確認してください。」 |

デザインは [battle.md](battle.md) 7.4節のままです。

## 6. 相手との通信への追加

`PeerMessage::Hello` に2つ足します（どちらも省略可。古いツールは無視します）。

| 項目 | 内容 |
|---|---|
| `build` | 送り主のビルド番号 |
| `session` | 対戦番号。ホストが部屋を作るときに乱数で決め、ゲストはホストの値を使う。ホストが古い版で値がなければ、ゲストは自分で決める |

## 7. ツール: 記録を送る

公開サーバーの一覧が空のビルドでは、この節の機能はすべて無効で、画面にも出しません（`UiState.reports.available` が `false`）。
ただし7.1節のログファイルは、どのビルドでも書きます。

この節は2人の部屋の記録（`schema` 1）を決めます。アリーナの部屋（定員3人以上）の記録（`schema` 2、`kind` は `"arena_session"` と `"manual"`）は、作る時点・送る条件・送り方・大きさの上限をこの節と同じにして、形と `checks` だけを [battle-arena.md](battle-arena.md) 15節で決めています。

### 7.1 ツールのログ

- ツールは、実行ファイルと同じフォルダの `bms-battle.log` にログを書きます（`info` 以上）。1 MiBを超えたら `bms-battle.log.1` へ移して作り直します（1世代だけ残す）。書けない場合は書かずに続けます。
- それとは別に、直近2000行（`debug` 以上、ツール自身の出力だけ）をメモリに持ちます。報告に使います。
- どちらにも、名前、招待コード、トンネルのホスト名を `info` 以上で出しません（[battle.md](battle.md) 12.4節の決まりを全体に広げます）。

### 7.2 許可

設定 `reports`: `"ask"`（既定）/ `"on"` / `"off"`。

- `"ask"` のあいだは、入口の画面に次のカードを出します。答えるまで、何も送りません。部屋を作る・入る操作は、答えなくてもできます。

```
不具合を直すために、対戦の記録を開発者へ送ってもよいですか。

送るもの: ツールとプレイヤーの版、譜面の名前、スコアと判定の数、通信の状態、エラーの記録
送らないもの: あなたと相手の名前、招待コード、ファイルの場所

[送る]  [送らない]        送る内容を詳しく見る
```

- 「送る内容を詳しく見る」を押すと、その場で7.3節の項目を一覧にして出します（別のページは開きません）。
- 答えは「詳しい設定」のチェックボックス「対戦の記録を開発者へ送る」でいつでも変えられます。
- `"off"` でも、7.5節の報告（利用者が自分で送るもの）は使えます。

### 7.3 対戦の記録（自動）

部屋を出たとき（相手が出た、切断した、を含む）に1件作り、`reports` が `"on"` なら送ります。1ラウンドも始まらなかった部屋は、接続の失敗を含む場合だけ送ります。

```jsonc
{
  "schema": 1,
  "kind": "session",
  "session": "9f2c41d07a3be865",          // 対戦番号（6節）
  "made_at": 1795000000000,               // UNIX時刻（ミリ秒）
  "tool":   { "build": 1, "version": "0.5.3", "os": "windows", "arch": "x86_64" },
  "player": { "app": "bmz-player", "version": "0.5.3", "engine": "bmz", "caps": ["…"] },   // つながっていなければ null
  "peer":   { "build": 1, "version": "261101", "app": "openlr2", "engine": "lr2", "caps": ["…"] },
  "connection": {
    "role": "host",                        // "host" | "guest"
    "scope": "public_relay",               // invite_scope と同じ値
    "room": "K7M2QX",                      // scope が public_relay のときだけ。ほかは null
    "prepare_ms": 420,                     // 「部屋を作る / 入る」から部屋に入るまで
    "fallback": null,                      // 公開サーバーから切り替えた理由: "unreachable" | "too_old" | null
    "rtt_ms": { "min": 18, "median": 24, "max": 310 },   // 相手との往復時間（Ping）
    "relay_errors": ["connection_lost"],   // 出た符号を順に
    "link_drops": 0                        // プレイヤーとの接続が切れた回数
  },
  "room": {
    "secs": 1260,
    "settings": { "arrange": null, "pick": "alternate", "rounds": 3 },
    "side":    { "me": "1p", "peer": "2p" },
    "arrange": { "me": "random", "peer": "s-random" }
  },
  "rounds": [ {
    "number": 1,
    "chart": { "sha256": "…", "md5": "…", "title": "…", "mode": "7k", "total_notes": 1234 },
    "phases": [ ["proposed", 31000], ["confirm", 33500], ["countdown", 40100], ["playing", 43100], ["finished", 163000] ],
    "manual_start": false,
    "start_error": null,
    "start_gap_ms": 12,                    // 2人の play_start の時刻の差。どちらかがなければ null
    "judge_lag_ms": { "median": 80, "max": 140 },  // 相手の判定が届くまでの遅れ（battle.md 21.4節）。自分の tick が来る前なら null
    "same_layout": true,
    "same_layout_mirrored": true,
    "rule_notes": [],
    "me":   { "ex": 2100, "max_ex": 2468, "total_notes": 1234, "counts": [0,0,0,0,0,0], "bp": 12, "max_combo": 400,
              "gauge": 82.0, "final": true, "judge_events": 1300, "result_ex": 2100 },
    "peer": { "…同じ形…" },
    "winner": "me",
    "checks": ["result_mismatch"]          // 7.4節
  } ],
  "log": [ { "t": 163200, "level": "warn", "target": "bms_battle::session", "msg": "…" } ]
}
```

- `phases` と `log` の時刻は、部屋に入ってからのミリ秒です。
- `log` は `warn` 以上だけ、新しいものから200行までです。
- 全体は256 KiBまでです。超える場合は `log` を古いほうから削ります。
- 入れないもの: 自分と相手の名前、中継のアドレス（アドレスつきの招待コードを含む）、ファイルの場所、判定1つずつの内容。公開サーバーの部屋コードは `connection.room` に入れます（サーバーの運用の記録と突き合わせるため）。
- `log` に入れる前に、文字列の中の自分と相手の名前を `<name>` に、`\Users\…\` と `/home/…/` の次の1区切りを `<user>` に置き換えます。

### 7.4 `checks`（おかしな点の印）

アリーナの部屋の印は [battle-arena.md](battle-arena.md) 15.2節です（`member_left` を足し、人数が増えても意味が通るように決め直しています）。以下は2人の部屋の印です。

ツールが自分で気づける範囲で、ラウンドごとに印をつけます。開発者が、多くの記録の中から調べるものを選ぶために使います。

| 印 | 条件 |
|---|---|
| `result_mismatch` | プレイヤーが `result` で伝えたEXスコアと、ツールが判定から数えたEXスコアが違う |
| `total_notes_mismatch` | 2人の `total_notes` が違う |
| `final_missing_me` / `final_missing_peer` | ラウンドが `finished` になったとき、その側の `result` が届いていない。`aborted` や `relay_dropped` と同時につくことがある |
| `layout_unknown` | 2人の `play_start` が届いたのに `same_layout` が決まらなかった |
| `unknown_note_ids` | 相手の判定のうち、ノーツ番号を対応づけられなかったものがあった。2人のエンジンが違う部屋でだけ判定する（同じエンジンでは番号を変換しない） |
| `start_failed` | `start_error` が空でなかった |
| `start_gap` | 2人とも開始を揃えられるのに、`start_gap_ms` が500を超えた |
| `link_dropped` | カウントダウン中かプレイ中に、プレイヤーとの接続が切れた |
| `relay_dropped` | カウントダウン中かプレイ中に、相手との接続が切れた |
| `bad_link_message` | プレイヤーから、JSONとして読めないテキストが届いた |
| `aborted` | 曲の途中でやめた（どちらかが `final` の前にプレイを終えた） |

`connection.rtt_ms` は、往復時間を測った場合だけ入れます。いまのツールが測るのは、ホストが開始を揃えるラウンドだけです。測っていなければ `null` です。

### 7.5 報告（利用者が自分で送る）

入口と部屋の画面の下に「問題を報告する」を置きます。押すと、次の欄を出します。

```
問題を報告する

起きたこと（書かなくても送れます）
[                                        ]
[                                        ]

連絡先（返事がほしい場合だけ）
[                                        ]

送る内容を見る ▸

[送る]  [やめる]
```

- 送る内容は、7.3節と同じ形に次を足したものです（アリーナの部屋では、[battle-arena.md](battle-arena.md) 15.1節の形に足します。`schema` は 2）。`kind` は `"manual"`。部屋の外で送る場合、`rounds` は直前の部屋のものです（なければ空）。

```jsonc
  "comment": "…",                // 2000文字まで
  "contact": "…",                // 200文字まで
  "debug_log": [ { "t": 0, "level": "debug", "target": "…", "msg": "…" } ],   // メモリの2000行
  "trace": {                     // 通信の跡。中身ではなく、種類と大きさだけ
    "link": [ [163000, "in", "judge", 412] ],      // [時刻, "in"|"out", メッセージの type, バイト数]。新しいものから5000件
    "peer": [ [163010, "out", "judges", 388] ]
  }
```

- 全体は900 KiBまでです。超える場合は `trace`、`debug_log` の順に古いほうから削ります。（Workersが受け取れる1通の大きさに収めるためです）
- 名前とファイルの場所の置き換えは、7.3節と同じです。`comment` と `contact` は、利用者が書いたまま送ります。
- 「送る内容を見る」を開くと、実際に送るJSONをそのまま出します（`comment` と `contact` を除く）。
- 送れたら: 「送りました。報告番号は R-7K2M9QXA です。」と、番号の「コピー」。
- 送れなかったら: 「送れませんでした。」と、「ファイルに保存する」。押すと、実行ファイルと同じフォルダに `bms-battle-report-YYYYMMDD-HHMMSS.json`（時刻はUTC）を書き、その場所を表示します。書けなかった場合は `manual.file_error` を `true` にします。

### 7.6 送り方

- 送り先は、公開サーバーの一覧の先頭のアドレスの、パスを `/report` に替えたものです。対戦に公開サーバーを使わなかった場合（トンネル等）でも、同じ送り先へ送ります。
- つないだら、テキストフレームを1つ送ります。

```jsonc
// ツール → サーバー
{ "type": "report", "client": { "app": "bmz-battle", "build": 1 }, "report": { … } }
// サーバー → ツール
{ "type": "saved", "id": "R-7K2M9QXA" }
{ "type": "error", "code": "too_large" }   // "too_large" | "rate_limited" | "bad_request" | "storage_full"
```

- 返事を10秒待ちます。返事が来たら接続を閉じます。
- 送るフレームは1 MiB未満にします。
- 対戦の記録（自動）は、画面の操作を止めずに裏で送ります。失敗しても画面には出しません。
- 送る前に、実行ファイルと同じフォルダの `reports-pending/` へ1件1ファイルで書き、送れたら消します。ラウンドが終わるたびに書き直すので、ツールが途中で落ちても、次の起動で送れます。
- 起動したとき、`reports` が `"on"` なら、残っているファイルを送ります。3回失敗したもの、20件を超えた古いもの、14日より古いものは消します。`"off"` に変えたら、残っているファイルをすべて消します。
- フォルダに書けない場合は、メモリから1回だけ送ります。

```jsonc
// UiState に追加
"reports": {
  "available": true,
  "consent": "ask",                     // "ask" | "on" | "off"
  "manual": null                        // 報告の状態: { "state": "sending" | "sent" | "failed", "id": "R-…", "file": "…" }
}
```

UI → サーバー: `set_config { public_relay?, reports? }`、`preview_report`（サーバーが `report_preview { json }` を返す）、`send_report { comment, contact }`、`save_report_file { comment, contact }`。

## 8. 公開サーバー: 記録を受け取る

`GET /report`（WebSocket）。

- 最初のテキストフレームだけを読みます。5秒以内に届かなければ閉じます。
- 大きさ: `report.kind` が `"session"` か `"arena_session"` なら256 KiB、`"manual"` なら1 MiBまで。超えたら `too_large`。
- 受け取る組み合わせは、`report.schema` が `1` の `session` / `manual` と、`2` の `arena_session` / `manual` です（`schema` 2 は [battle-arena.md](battle-arena.md) 15.4節）。そうでなければ `bad_request`。中身のほかの項目は検査しません（ツールの版が上がっても受け取れるように）。
- IPアドレスごとに1時間20件まで。超えたら `rate_limited`。
- 番号は `R-` に、部屋コードと同じ文字の8文字をつなげたものです。
- 保存先: `DIR/reports/YYYY-MM-DD/<番号>.json`（UTC）。中身:

```jsonc
{ "id": "R-7K2M9QXA", "received_at": 1795000000000, "client": { … }, "report": { … } }
```

- 同時に、`DIR/reports/index.jsonl` へ1行足します: `id`、`received_at`、`kind`、`session`、ツールのビルド番号、2人の `engine`、`checks` の一覧（全ラウンド分をまとめたもの）、`comment` があるかどうか。`schema` 2 の行では、`engines` が人数分になり、`capacity` が付きます（[battle-arena.md](battle-arena.md) 15.4節）。
- IPアドレスは保存しません（運用の記録にも、`report` の行には接続元を書きません）。
- 90日より古い日付のフォルダは消します。`reports/` 全体が1 GiBを超えたら、古い日付から消します。消しても足りないときは `storage_full` を返します（`index.jsonl` の大きさも数えます）。
- `index.jsonl` は、消した分の行を1日に1回取り除きます。

## 9. 開発者: 記録を手元へ取り込む

### 9.1 サーバー側（`/admin`）

- 最初のフレーム `{ "type": "auth", "token": "…" }` が、環境変数の合言葉と一致した接続だけを受け付けます。比較は、長さと内容から時間の差が出ない方法で行います。
- 一致しなければ `{ "type": "error", "code": "unauthorized" }` を返して閉じます。IPアドレスごとに1時間5回失敗したら、以後1時間は断ります。
- 合言葉は、ログにも運用の記録にも書きません。
- 締め出している間は、正しい合言葉でも断ります。

| 要求 | 返事 |
|---|---|
| `{ "type": "list", "after": "R-…" \| null, "limit": 500 }` | `{ "type": "list", "items": [ index.jsonl の行 … ], "more": bool }`。`after` より後に届いたものを古い順に |
| `{ "type": "get", "id": "R-…" }` | `{ "type": "report", "item": { 8節の保存内容 } }` か `error: not_found` |
| `{ "type": "relay_log", "date": "2026-11-25", "offset": 0 }` | `{ "type": "relay_log", "date": "…", "offset": 0, "data": "…", "next": 12345 \| null }`。1回に512 KiBまで |
| `{ "type": "stats" }` | `{ "type": "stats", "connections": n, "rooms": n, "reports_bytes": n, "uptime_secs": n }` |

書き換えと削除の要求はありません。読むだけです。

### 9.2 取り込むコマンド

```
bms-battle reports pull --server wss://HOST/admin --token-file PATH --out DIR [--relay-log-days N]
bms-battle reports summary --dir DIR [--since YYYY-MM-DD]
```

- `pull`: 前回の続きから新しい記録を取り込み、`DIR/reports/YYYY-MM-DD/<番号>.json` と `DIR/index.jsonl` に書きます。どこまで取り込んだかは `DIR/.cursor` に持ちます。`--relay-log-days N`（既定3）で、直近N日の運用の記録を `DIR/relay/` へ取り込みます。
- 合言葉は、引数ではなくファイルから読みます（コマンドの履歴に残さないため）。ファイルの前後の空白は除きます。
- `summary`: 取り込んだ `index.jsonl` から、件数を表にして出します。ビルド番号ごと、種類（`session`、`arena_session`、`manual`）ごと、`engine` の組ごと（並べ替えてから `+` でつなぐ。アリーナの記録は人数分）、`checks` の印ごと、報告（`manual`）の一覧（番号、日時、`comment` の先頭40文字）。
- 取り込み先は、Gitの管理外の場所を使います（例 `D:\BMS\battle-reports`）。

## 10. サーバーの置き場所

必要なもの: 止まらずに動く場所、`wss://` で届く名前、数GBの保存場所。通信量は小さく（対戦1つで毎秒数KB）、CPUもほとんど使いません。

| 候補 | 費用の目安 | 長所 | 短所 |
|---|---|---|---|
| **Fly.io（東京）** | 月2〜3ドル + 保存1 GBあたり月0.15ドル | 名前（`*.fly.dev`）と暗号化がついてくる。このプログラムをそのまま動かせる。日本から近い | クレジットカードの登録が要る。無料枠は試用だけ |
| 国内のVPS | 月500〜1000円ほど | 料金が固定。自由がきく | 名前と暗号化（Caddy等）を自分で用意する。OSの更新も自分で行う |
| 自宅のPC + Cloudflareの固定トンネル | ドメイン代だけ（年1500円ほど） | サーバー代がかからない | PCをつけたままにする必要がある。ドメインが要る |
| Cloudflare Workers + Durable Objects | 無料枠あり（1日10万リクエスト。受信メッセージは20個で1リクエスト） | 管理するサーバーがない | 中継を別の言語で書き直す必要がある。記録の保存先も別に要る |

**決定（2026-11-25）: 自宅の Raspberry Pi 3 に置き、Cloudflareの固定トンネルで公開します。** アドレスは `wss://battle.example.net/room` です。設置は16節で定めます。

- 理由: 利用者がドメイン（`example.net`）と Raspberry Pi を持っていて、追加の費用がかからない。Rustのサーバーをそのまま動かせる。1日の上限がない。
- `example.net` のDNSをCloudflare（無料の契約）へ移します。2026-11-25の時点で、このドメインはお名前.comの初期のページを指しているだけで、ほかの用途には使われていません（外から見える範囲で確認）。
- Workers版（15節）は、あとで移す場合の案として残します。いまは実装しません。ドメインが前にあるので、移しても配布済みのツールはそのまま使えます。

- cloudflared のクイックトンネルは、起動のたびにアドレスが変わるので、配布するツールに組み込めません。固定のトンネルには独自のドメインが要ります。
- 費用は2026-11-25に調べた公開情報によります。

自分でサーバーを動かす人のために用意するもの:

- `deploy/relay/Dockerfile`: `bms-battle` だけをLinux向けにビルドし、`relay --public --bind 0.0.0.0:8080 --data-dir /data` で起動する
- `deploy/relay/fly.toml.example`: 東京、最小の構成、`/data` に保存領域、`/health` の監視、`--client-ip-header Fly-Client-IP`
- `deploy/relay/info.example.json`: `--info-file` の例

## 11. 利用者に伝えること

[battle-guide.md](battle-guide.md) と、配布物の説明（`使い方.md`、`はじめに.txt`）に、次を書きます。

- 公開サーバーを使うと、対戦の内容（名前、譜面の名前、判定、スコア）が開発者のサーバーを通ること。サーバーは中継するだけで、対戦の内容を保存しないこと
- サーバーが記録するもの（接続と部屋の出来事、ツールの版）と、記録しないもの（名前、対戦の内容、IPアドレスそのもの）
- 対戦の記録を送るかどうかは選べること、あとから変えられること、送る内容
- 記録の保存期間（運用の記録は30日、対戦の記録と報告は90日）
- 公開サーバーを使わない方法（「詳しい設定」でオフにする）

文章は [writing-style.md](writing-style.md) に従います。

## 12. あわせて直すこと

- `bms-battle.json` の先頭にBOM（UTF-8の印）があると、設定が読めずに既定値へ戻る不具合を直します。読み込みの前にBOMを取り除きます。Windowsのメモ帳やPowerShellで保存したファイルで起きます。

## 13. テスト

サーバー（`--public`）:

| 番号 | 条件 |
|---|---|
| P1 | `--public` なしの中継は、`/info`・`/report`・`/admin` が404で、いまのテストがすべて通る |
| P2 | `--public` で、`info` の返事に `min_build` 等が入る。`--info-file` を書き換えると、読み直しのあとの返事が変わる。壊れたファイルでは前の内容のまま |
| P3 | `client.build` が `min_build` より小さい `create` / `join` は `client_too_old`。`client` なしは通る |
| P4 | 4.3節の上限のそれぞれ: 上限までは通り、超えると決めた符号が返る（テストでは上限と時間を小さく差し替える） |
| P5 | 存在しない部屋への入室を繰り返すと、以後の入室が断られる。正しい部屋コードでも断られる |
| P6 | 1人だけの部屋が時間切れで消え、`room_expired` が届く |
| P7 | `Origin` つきの接続は403 |
| P8 | `--client-ip-header` を指定すると、ヘッダーの値ごとに上限を数える。コンマ区切りは最後の要素を使う |
| P9 | 運用の記録に、決めた出来事が1行ずつ出る。名前、`data` の中身、IPアドレスそのものが、ファイルのどこにも現れない |
| P10 | `/report`: 正しい記録に番号が返り、ファイルと `index.jsonl` に入る。大きすぎる・`schema` が違う・1時間の上限超えは、それぞれの符号（`schema` 2 は [battle-arena.md](battle-arena.md) の B30） |
| P11 | 保存期間と容量の上限で、古いものから消える（日付と上限を差し替える） |
| P12 | `/admin`: 合言葉なしの起動では404。違う合言葉は `unauthorized`、5回で締め出し。正しい合言葉で `list` / `get` / `relay_log` / `stats` が返る |

ツール:

| 番号 | 条件 |
|---|---|
| P13 | 一覧が空のとき、動作と `UiState` がいまと同じ（`public_relay.state` は `"off"`、`reports.available` は `false`） |
| P14 | 一覧に動いているサーバーがあるとき、「部屋を作る」で招待コードが6文字、`invite_scope` が `"public_relay"`。内蔵中継もトンネルも起動しない |
| P15 | 別のツールが6文字だけで入室でき、1ラウンドが最後まで進む |
| P16 | 一覧のサーバーが止まっているとき、内蔵中継の方法へ切り替わって部屋ができる。`public_relay.state` は `"unreachable"` |
| P17 | 一覧の1つ目が止まっていて2つ目が動いているとき、2つ目で部屋ができ、入室側も2つ目で見つける |
| P18 | `client_too_old` で切り替わる。`rate_limited` / `server_full` では切り替わらずに失敗を表示する |
| P19 | 起動時の確認が `"ok"` のとき、トンネルを用意しない。`"unreachable"` のときは用意する |
| P20 | `latest_build` が大きいとき `update` が入る。`download_url` が `https://` でなければ空になる |
| P21 | `reports` が `"ask"` と `"off"` では、ラウンドを終えて部屋を出ても `/report` へ何も届かない |
| P22 | `"on"` で部屋を出ると1件届く。2人の記録の `session` が同じ。名前、中継のアドレス、ファイルの場所がどこにも現れない（名前を含むログを出させて確かめる）。部屋コードは、`connection.room` にだけ現れてよい |
| P23 | 7.4節の印のそれぞれが、その状況を作ったときにつく（模擬プレイヤーで作れるものすべて） |
| P24 | 送り先が止まっているとき、`reports-pending/` に残り、次の起動で届いて消える。3回失敗で消える。`"off"` に変えると消える |
| P25 | 報告: `preview_report` の内容と、実際に届く内容が一致する（`comment` と `contact` を除く）。番号が `UiState.reports.manual.id` に入る。送れないとき、ファイルに保存できる |
| P26 | 大きさの上限: 長いログと通信の跡があっても、決めた大きさに収まり、決めた順に削られる |
| P27 | `bms-battle.log` が書かれ、1 MiBで入れ替わる。名前と招待コードが現れない |
| P28 | BOMつきの `bms-battle.json` が正しく読める |
| P28b | 中継へつないでいる間、20秒ごとにPingが届く（テストでは間隔を短くする） |
| P29 | `reports pull` を2回続けて実行すると、2回目は新しいものだけを取り込む。`summary` の件数が、取り込んだ内容と合う |

画面（目視）:

| 番号 | 条件 |
|---|---|
| P30 | 許可のカード、6文字の部屋コードの表示、「問題を報告する」の欄、新しい版とお知らせの行が、[battle.md](battle.md) 7.4節の方針に合っている |

実機で確かめること（自動テストの対象外）:

- 実際に設置した公開サーバーで、離れた2人が部屋コードだけで対戦できること
- Linux向けのビルドとコンテナが動くこと
- 取り込んだ記録を使って、実際の不具合を1件たどれること

## 14. 決まっていないこと

| 項目 | 決める人 | 備考 |
|---|---|---|
| サーバーの置き場所 | 決定 | Raspberry Pi + 固定トンネル（10節、16節）。Cloudflareのアカウント、ネームサーバーの変更、ログインは利用者が行う |
| 公開サーバーのアドレス | 決定 | `wss://battle.example.net/room` |
| 配布する版で、記録の許可をどう聞くか | 利用者 | この仕様は「最初に1回聞く」。聞かずに送る形にはしない |

## 15. Workers版のサーバー（あとで移す場合の案。いまは実装しない）

Cloudflare Workers と Durable Objects で動く公開サーバーです。4節・8節・9節と同じ通信の決まりを話します。ツールからは、Rustのサーバーと区別がつきません。

### 15.1 置き場所と作り

- ソースは `deploy/worker/` に置きます。TypeScript、`wrangler` で設置します。Rustのワークスペースには入れません。
- Workerの入口が、パスで振り分けます: `/health`、`/info`、`/room`、`/report`、`/admin`。`Origin` つきのWebSocket接続は403です。
- **Durable Objectは1つだけ使います（名前 `hub`）。** すべての接続、部屋、記録をこの1つが受け持ちます。
  - 部屋ごとに分けない理由: 部屋コードは `create` のあとにサーバーが決めるので、接続した時点では行き先の部屋がわかりません。通信の決まりを変えずに済ませるためです。
  - 1つで足りる理由: 無料枠の上限のほうが先に来ます（15.4節）。利用が増えたら、分ける設計を別に考えます。
- 接続は、休止できるWebSocketの仕組み（WebSocket Hibernation API）で受けます。だれも通信していない間は、動作時間に数えられません。
  - 接続ごとの状態（接続番号、部屋コード、名前、`client`、接続元の印、開始時刻）は、接続に添付して持ちます（`serializeAttachment`）。休止から戻っても失われません。
  - 部屋の一覧は、接続につけた札（部屋コード）から作り直します。
  - 回数の制限の数え（4.3節）は、メモリにだけ持ちます。休止すると消えますが、休止はだれも通信していないときにだけ起きるので、許容します。
- 接続元のIPアドレスは `CF-Connecting-IP` から読みます。記録に書くのは4.5節と同じ印だけです。塩は保存領域に置き、日付が変わったら作り直します（休止で消えないようにするため。前日の塩は消します）。
- 部屋の時間切れ（1人だけで30分、全体で6時間）と、古い記録の削除は、アラームで行います。
- 静かな接続を切る処理（Rust版の30秒のPing）は持ちません。ツールが送るPing（5.2節）には、Cloudflareが自動で応えます。相手がいなくなった接続は、Cloudflareが閉じたときに片づけます。

### 15.2 設定

`wrangler.toml` の変数と、秘密の値で持ちます。

| 名前 | 種類 | 内容 |
|---|---|---|
| `MIN_BUILD` / `LATEST_BUILD` / `DOWNLOAD_URL` / `NOTICE` | 変数 | 4.4節の `info` の内容。変えるときは設置し直す |
| `ADMIN_TOKEN` | 秘密の値 | 9節の合言葉。32文字以上。なければ `/admin` は404 |

`info` の `service` は `"bmz-battle-relay"`、`build` はWorkers版のソースに書いたビルド番号です。

### 15.3 記録の保存

Durable Objectの保存領域（SQLite）に置きます。

| 表 | 内容 |
|---|---|
| `relay_log(t, day, line)` | 運用の記録。`line` は4.5節の1行のJSON。30日で消す |
| `reports(id, received_at, day, kind, session, build, engines, checks, has_comment, bytes)` | 9.1節の `list` が返す項目 |
| `report_parts(id, n, data)` | 記録の本体。1行に入る大きさに上限があるため、512 KiBごとに分けて入れる |

- 保存期間と容量の上限は8節と同じです（90日、1 GiB）。
- 9.1節の `relay_log` は、その日の行を時刻順に改行でつないで返します。`offset` は行の番号として扱います（返事の `next` も行の番号）。取り込むコマンドは `next` をそのまま次の `offset` に使うので、どちらのサーバーでも動きます。

### 15.4 無料枠と、超えたとき

2026-11-25に調べた公開情報による値です。実装の前に、公式の文書で確かめ直します。

| 枠 | 上限 | 意味 |
|---|---|---|
| リクエスト | 1日10万 | 受信メッセージは20個で1リクエスト。1日におよそ200万メッセージ |
| 動作時間 | 1日13,000 GB秒 | 1つのDurable Objectが1日じゅう動いても収まる |
| 保存 | 5 GB | 記録の上限1 GiBより大きい |

- 枠を超えると、その日の残りは接続が失敗します。ツールは内蔵中継とトンネルへ切り替わります（5.2節）。対戦の記録は `reports-pending/` に残り、次の起動で送られます。
- 1ラウンドのメッセージ数は、2026-11-30に模擬対戦で数えました（[battle.md](battle.md) 22.1節）。120秒の曲で、2人ぶん約6,400通（約320リクエスト）です。このままだと、1日におよそ200〜300ラウンドです。
- ツールが送る回数は、[battle.md](battle.md) 22節で減らします（3人以上のラウンドの `tick` だけをやめます。2人のラウンドは変えず、判定もまとめません）。変更後の見込みは、同22.4節にあります。

実装者が先に確かめること（結果を報告に書く。仕様と合わなければ、実装せずに戻す）:

- Workersが受け取れるWebSocketの1通の大きさの上限。1 MiB未満なら、4.4節と7.5節の大きさを見直す
- 保存領域の1行の大きさの上限（`report_parts` の分け方がそれに収まるか）
- 無料の契約で、SQLiteの保存領域つきのDurable Objectとアラームが使えること
- 上の表の3つの値

### 15.5 設置（利用者が行う操作を含む）

1. 利用者が、Cloudflareの無料アカウントを用意する。
2. `deploy/worker/` で `npx wrangler login`（ブラウザでのログインは利用者が行う）。
3. `npx wrangler deploy`。表示されたアドレス（`https://…workers.dev`）を控える。
4. `npx wrangler secret put ADMIN_TOKEN` で合言葉を入れる。合言葉は、取り込み用のファイルにも保存する（Gitの管理外）。
5. `BMS_BATTLE_PUBLIC_RELAYS=wss://…workers.dev/room` を設定して、ツールをビルドし直す。

手順は `deploy/worker/README.md` にも書きます。

### 15.6 テスト

| 番号 | 条件 |
|---|---|
| W1 | Workers版を手元で起動し（`wrangler dev`）、13節のP2・P3・P5・P6・P7・P10・P12と同じ条件が通る（上限と時間は、テスト用の変数で小さくする） |
| W2 | Rustのツール2つを `--public-relay ws://127.0.0.1:{port}/room` で手元のWorkers版へつなぎ、P14・P15・P22・P25と同じ条件が通る |
| W3 | `bms-battle reports pull` と `summary` が、手元のWorkers版を相手に動く（P29） |
| W4 | 休止から戻ったあとも、部屋の2人の間で中継が続く（手元で休止を起こせない場合は、状態を添付と札から作り直す関数の単体テストで代える） |
| W5 | 模擬対戦1ラウンドで、サーバーが受け取ったメッセージの数を数える（15.4節に書く） |

実際に設置したサーバーでの確認は、13節の「実機で確かめること」に含めます。

## 16. Raspberry Pi への設置

### 16.1 構成

```
ツール ── wss://battle.example.net/room ──► Cloudflare ══ 固定トンネル ══► cloudflared ──► 127.0.0.1:8080  bms-battle relay --public
                                                                        （Raspberry Pi の中）
```

- 対象は Raspberry Pi 3（RAM 1 GB）、32ビットの Raspberry Pi OS です。64ビットのOSでも同じ手順で動くようにします。
- ルーターの設定（ポート開放）は要りません。自宅のIPアドレスは、利用者にも相手にも見えません。
- サーバーは `127.0.0.1` にだけbindします。外から届くのは cloudflared を通った通信だけなので、`--client-ip-header CF-Connecting-IP` を信用できます。
- 暗号化はCloudflareが受け持ちます。サーバーは暗号化なしのHTTPを話します。
- Cloudflareは、通信のない接続を100秒ほどで切ります。ツールが20秒ごとに送るPing（5.2節）で保ちます。

### 16.2 実行ファイル

- 向き先は `armv7-unknown-linux-gnueabihf`（32ビットのOS）です。64ビットのOSなら `aarch64-unknown-linux-gnu` です。
- 作り方は、Raspberry Pi の上でビルドする方法を第一にします（`rustup` を入れ、`cargo build --release --locked -p bms-battle`）。OSの部品の版が合わない問題を避けられます。メモリが足りない場合に備えて、手順に一時的なスワップの増やし方を書きます。
- 手元のPCで別の機種向けにビルドする方法は、うまくいけば手順に足します。必須ではありません。
- 実装者が先に確かめること: 32ビットARMで `bms-battle` がビルドできること（暗号化の部品 `ring` を含む）。できない場合は、原因と回避の案を報告します。

### 16.3 用意するファイル（`deploy/pi/`）

| ファイル | 内容 |
|---|---|
| `bmz-battle-relay.service` | systemdの設定。専用の利用者 `bmzrelay` で動かす。`relay --public --bind 127.0.0.1:8080 --data-dir /var/lib/bmz-battle --client-ip-header CF-Connecting-IP --info-file /etc/bmz-battle/info.json`。合言葉は `/etc/bmz-battle/env`（所有者だけが読める）から環境変数で渡す。落ちたら自動で起動し直す。起動時に自動で始まる |
| `cloudflared-config.example.yml` | `battle.example.net` を `http://127.0.0.1:8080` へ送る設定。ほかの名前への要求は404 |
| `info.example.json` | `--info-file` の例 |
| `README.md` | 設置、更新、止め方、記録の場所、確かめ方を、押す順・打つ順に書いた手順書（日本語） |

### 16.4 手順（利用者が行う操作に ★）

1. ★ Cloudflareの無料アカウントを作り、`example.net` を追加する。
2. ★ お名前.comで、`example.net` のネームサーバーをCloudflareが示した2つに替える。Cloudflareの画面で「有効」になるのを待つ。
3. Raspberry Pi で、OSの種類を確かめる（`uname -m`、`getconf LONG_BIT`、`cat /etc/os-release`）。
4. Raspberry Pi に cloudflared（32ビットARM向け）を入れる。
5. ★ `cloudflared tunnel login`（表示されたアドレスをブラウザで開き、`example.net` を選ぶ）。
6. `cloudflared tunnel create bms-battle`、設定ファイルを置く、`cloudflared tunnel route dns bms-battle battle.example.net`、`cloudflared service install`。
7. サーバーをビルドして `/usr/local/bin/bmz-battle` に置く。合言葉を作って `/etc/bmz-battle/env` に入れる。systemdの設定を置いて有効にする。
8. 手元のPCから `https://battle.example.net/health` が `ok` を返すことを確かめる。
9. `BMS_BATTLE_PUBLIC_RELAYS=wss://battle.example.net/room` を設定して、ツールをビルドし直す。
10. 合言葉を、手元のPCの取り込み用のファイル（Gitの管理外）に保存する。

Raspberry Pi の上での操作（3、4、6、7）は、利用者がSSHで入って手順書のとおりに打ちます。

### 16.5 保存先と容量

- 記録は `/var/lib/bmz-battle/` に置きます。上限は8節のとおり（報告は1 GiBまで、運用の記録は30日）です。
- SDカードへの書き込みを抑えるため、運用の記録はまとめて書きます（4.5節）。対戦の記録と報告は、1件につき1回の書き込みです。
- systemdのログ（journal）へは、`info` 以上だけを出します。

### 16.6 確かめること（実機）

| 番号 | 条件 |
|---|---|
| R1 | Raspberry Pi でビルドでき、サービスが動く。再起動したあと、操作なしでサービスとトンネルが戻る |
| R2 | `https://battle.example.net/health` が `ok`。`/info` が内容を返す |
| R3 | 手元の2つのツールが、部屋コードだけで対戦できる（P14・P15）。離れた2人でも対戦できる |
| R4 | 運用の記録の `ip` が、接続元ごとに違う値になる（Cloudflareのアドレスで1つにまとまっていない） |
| R5 | `bms-battle reports pull` が、`wss://battle.example.net/admin` から記録を取り込める |
| R6 | サービスを止めた状態で、ツールが内蔵中継の方法へ切り替わる |
| R7 | 20分以上、相手を待つだけの部屋が切れない（Pingの確認） |

## 17. 公開サーバーを守る（自宅の回線に置く場合）

公開サーバーは、だれでも接続できます。自宅の Raspberry Pi に置いている間、守るものは次の3つです。

- 自宅の回線（通信量で埋められないこと）
- 家の中のほかの機器（中継やトンネルの部品が乗っ取られても、届かないこと）
- 取り込み用の入口（`/admin`）と、その合言葉

対戦の内容そのもの（スコアなど）は、守る対象に入れません。部屋コードを知っている人は、部屋に入れます。

### 17.1 調べて分かったこと（2026-11-30）

| 番号 | 弱い点 | 起きること |
|---|---|---|
| H1 | 接続ごとの上限が「受け取ったバイト数」だけで、10秒に4 MiB | 8人部屋では、1通が7人へ配られる。1つのIPアドレスから8接続を張れるので、計算上は1人で毎秒約180メガビットを Pi から出させられる |
| H2 | サーバー全体の上限が、接続5000本・部屋2000 | Pi 3 と家庭の回線では、上限に届く前に詰まる |
| H3 | 中継のプロセスが、家のLANへ自由に通信できる | 乗っ取られると、同じLANのPCなどへ届く |
| H4 | `/admin` が、インターネットから見える | 合言葉（32文字以上）と、5回で1時間締め出す仕組みはある。入口そのものは、だれにでも試せる |
| H5 | `cloudflared service install` の標準の入れ方では、cloudflared が root で動く | 外と直接話す部品が、いちばん強い権限を持つ |
| H6 | Cloudflare の側で、何も絞っていない | 決めたパス以外への要求も、すべて Pi まで届く |

いま守れている点（変えません）: 自宅のIPアドレスが外から見えない。ポートを開けていない。中継は `127.0.0.1` だけで待ち受ける。専用の利用者で動き、書ける場所は保存先だけ。
接続元ごとの回数の制限、部屋コードの総当たりへの対策、`Origin` つきの接続の拒否（4.2節・4.3節）。

実際の通信量（[battle.md](battle.md) 22.1節の実測）は、プレイ中で1人あたり毎秒約5 KB、待っている間はほぼ0です。
譜面の配置を送る `play_start` だけが大きく、1ノーツあたり約22〜30バイトです（2,000ノーツで約50 KB、20,000ノーツで約500 KB）。

### 17.2 配る量で数える上限（H1）

`--public` のとき、4.3節の「受け取るバイト数: 10秒に4 MiB」を、次の決まりに置き換えます。「受け取るフレーム」の上限（[battle.md](battle.md) 21.5節で10秒に4000個）は、そのまま残します。

**数え方**

- 部屋の中へ配るフレーム（`relay`）は、`フレームのバイト数 × 配る相手の数` を、送った側の使用量として数えます。配る相手の数は、その時点の、送った人以外の部屋の人数です（0人なら1として数える）。
- それ以外のフレーム（`create`、`join`、`info` など）は、フレームのバイト数をそのまま数えます。
- 1通の大きさの上限（`relay` は1 MiB、ほかは64 KiB）は変えません。

**ためておける量と、戻る速さ**（トークンバケット。使った分が、時間とともに戻る）

| 対象 | ためておける量 | 戻る速さ | 超えたとき |
|---|---|---|---|
| 接続ごと | 4 MiB | 毎秒 64 KiB | `rate_limited` を送って、その接続を閉じる |
| IPアドレスごと（その IP の全接続の合計） | 16 MiB | 毎秒 256 KiB | 同上（超えさせた接続だけを閉じる） |
| サーバー全体 | `--max-out-kib-per-sec` の30秒ぶん | `--max-out-kib-per-sec`（既定 4096） | 同上。加えて、その後10秒間、`create` に `server_full` を返す |

- 接続を張った時点では、満杯から始めます。IPアドレスごとの量は、その IP の最後の接続が閉じてから10分で忘れます。
- 数字の根拠（接続ごと）: 8人部屋で 20,000ノーツの `play_start`（約500 KB × 7人 = 約3.4 MiB）が1回で通る。プレイ中は、8人部屋でも毎秒約35 KB（判定 約5 KB × 7人）で、戻る速さの半分ほど。
- 数字の根拠（IPアドレスごと）: 同じ IP アドレスの8人（同じ家や、接続元を共有する回線）が8人部屋で対戦しても、プレイ中は合計で毎秒約280 KB の計算になり、ためてある分と合わせて1曲を通せる。ふつうの譜面（5,000ノーツまで）の `play_start` は、8人ぶん合わせて約7 MiB で、ためておける量に収まる。
- 数字の根拠（サーバー全体）: Pi での値（毎秒 1024 KiB）なら、ためておける量は約30 MiB。8人部屋の全員が 20,000ノーツの `play_start` を同時に送っても（約27 MiB）、収まる。
- この決まりで、1接続が出させられる量は、続けて毎秒約0.5メガビット、1つのIPアドレスで約2メガビットになります（いまは計算上 約180メガビット）。
- 運用の記録の `limit` の `kind` に、`out_conn`・`out_ip`・`out_server` を足します。
- 宛先を絞って送る `relay`（`to` つき）も、部屋の全員ぶんで数えます。
- サーバー全体の量を超えたあとの10秒間に断った `create` は、部屋の作成の回数（10分に10回）に数えません。

### 17.3 サーバー全体の上限を、引数で決める（H2）

`relay --public` に、次の引数を足します。指定しなければ、いままでの値です。

| 引数 | 内容 | 既定 | Pi での値 |
|---|---|---|---|
| `--max-conns N` | 接続の上限 | 5000 | 300 |
| `--max-rooms N` | 部屋の上限 | 2000 | 100 |
| `--max-out-kib-per-sec N` | サーバー全体で配る量（17.2節） | 4096 | 1024 |

- `N` は1以上の整数です。0や数でない値は、起動せずにエラーを出します。`--public` なしで指定した場合も、エラーにします。
- Pi での値は、`deploy/pi/bmz-battle-relay.service` に書きます。毎秒 1024 KiB（約8メガビット）は、2人の対戦なら同時に約100人ぶんです。
- 送信待ちの上限（1接続あたり1024通）と、書き込みの時間切れ（10秒）は変えません。受け取らない相手にたまる量は、17.2節の上限と 17.5節のメモリの上限で抑えます。

### 17.4 `/admin` を、外から使えなくする（H4）

- 引数 `--admin-local-only` を足します。指定すると、`--client-ip-header` で決めたヘッダーが**ついている**要求の `/admin` を、404 にします。
  - Cloudflare を通った要求には、必ず `CF-Connecting-IP` がつきます。ついていない要求は、Pi の中から直接届いたものです。
  - `--client-ip-header` なしで `--admin-local-only` を指定した場合は、起動せずにエラーを出します。
- Pi では、この引数をつけます。記録の取り込みは、SSH の転送を通して行います。

```
ssh -N -L 18080:127.0.0.1:8080 <利用者>@<Piの名前>
bms-battle reports pull --server ws://127.0.0.1:18080/admin --token-file <合言葉のファイル> --out <取り込み先>
```

- `reports pull` が `ws://` のアドレスを受け付けることを、実装者が確かめます（受け付けなければ、受け付けるように直します）。
- 合言葉の決まり（32文字以上、5回の失敗で1時間の締め出し）は変えません。締め出しの数えは、ヘッダーがないので、接続のアドレス（`127.0.0.1`）で行います。
- 16.6節の R5 は、「SSH の転送を通して取り込める。`https://battle.example.net/admin` は 404 になる」に替えます。

### 17.5 systemd の設定を強める（H3、H5）

**中継（`deploy/pi/bmz-battle-relay.service`）** に、次を足します。

| 設定 | 意味 |
|---|---|
| `IPAddressDeny=any` と `IPAddressAllow=localhost` | 通信の相手を、自分自身（`127.0.0.1`、`::1`）だけにする。中継は、外へ接続しない |
| `RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX` | 使える通信の種類を絞る |
| `CapabilityBoundingSet=` と `AmbientCapabilities=`（空） | 特別な権限を、何も持たせない |
| `PrivateDevices=true`、`ProtectKernelTunables=true`、`ProtectKernelModules=true`、`ProtectKernelLogs=true`、`ProtectControlGroups=true`、`ProtectClock=true`、`ProtectHostname=true`、`ProtectProc=invisible` | システムの設定や、ほかのプロセスに触れなくする |
| `RestrictNamespaces=true`、`RestrictRealtime=true`、`RestrictSUIDSGID=true`、`LockPersonality=true`、`MemoryDenyWriteExecute=true` | 乗っ取りに使われやすい機能を止める |
| `SystemCallArchitectures=native`、`SystemCallFilter=@system-service`、`SystemCallFilter=~@privileged @resources`、`SystemCallErrorNumber=EPERM` | 使えるシステムの呼び出しを絞る。絞った呼び出しを使ったときは、プロセスを止めずにエラーを返す（cloudflared は起動時に、開けるファイル数の上限を上げようとするため） |
| `UMask=0077` | 作るファイルを、ほかの利用者から読めなくする |
| `MemoryMax=384M`、`TasksMax=256`、`LimitNOFILE=4096` | メモリ、プロセス数、開けるファイル数の上限。超えたら止まり、自動で起動し直す |

`ExecStart` には、17.3節と 17.4節の引数（`--max-conns 300 --max-rooms 100 --max-out-kib-per-sec 1024 --admin-local-only`）を足します。

**cloudflared（`deploy/pi/cloudflared-hardening.conf`。新しいファイル）**

- `/etc/systemd/system/cloudflared.service.d/hardening.conf` に置く、上書きの設定です。
- 専用の利用者 `cloudflared` で動かします（`User=`、`Group=`）。設定と資格情報（`/etc/cloudflared/`）は、この利用者だけが読めるようにします。
- 中継と同じ項目のうち、通信の相手の制限（`IPAddressDeny` / `IPAddressAllow`）以外を入れます。cloudflared は、Cloudflare と名前の解決のために、外と通信する必要があるためです。
- `MemoryMax=256M` にします。

実装者が先に確かめること（結果を報告に書く。できない項目は、外した理由を設定ファイルの注記に書く）:

- 設定の書き方が正しいこと（`systemd-analyze verify`。手元にLinuxがなければ、Pi での確認を手順書に書く）。
- Pi の32ビットのOSで、`IPAddressDeny` が効くこと（cgroup v2 と、カーネルの対応が要ります）。効かない場合の代わりの方法として、防火壁（17.6節）に「利用者 `bmzrelay` からの、自分自身あて以外の通信を捨てる」規則を書きます。
- `SystemCallFilter` と `MemoryDenyWriteExecute` をつけた状態で、中継が動くこと。

### 17.6 利用者が行う設定（手順は `deploy/pi/README.md` に書く）

手順書に「守りを強める」の章を足します。打つ順・押す順に書き、どの項目にも、確かめ方と戻し方をつけます。

**Cloudflare の画面（H6）**

| 設定 | 内容 |
|---|---|
| カスタムルール | `battle.example.net` あてで、パスが `/room`・`/report`・`/info`・`/health` 以外の要求を、ブロックする |
| レート制限のルール | `battle.example.net` あてで、同じ接続元から10秒に40回を超える要求を、10秒ブロックする |
| 入れない設定 | 「ボットファイトモード」と「攻撃を受けています（Under Attack）モード」。対戦ツールはブラウザではないので、接続できなくなる |

- 無料の契約で使えるルールの数と、選べる時間の幅は、手順書を書くときに公式の文書で確かめ直します。
- WebSocket の接続は、最初の1回が「要求」1回です。対戦ツールは、起動時と部屋を作るときに数回しか要求しないので、レート制限にはかかりません。

**Pi を、家のLANから切り離す（H3）**

次のどちらかを行います。上が確実です。

1. ルーターの「ゲスト用のネットワーク」や「機器の隔離」の機能で、Pi を、ほかの機器と通信できない側へ移す。
2. Pi の防火壁（nftables）で、家のLANあての通信を止める。例を `deploy/pi/nftables-battle.example.conf` に置く。
   - 入ってくる通信: 自分自身からのもの、返事、家のLANからの SSH だけを通す。
   - 出ていく通信: 家のLAN（`10.0.0.0/8`、`172.16.0.0/12`、`192.168.0.0/16`）あては、ルーターへの名前の解決と時刻合わせ、SSH の返事だけを通す。インターネットあては通す。
   - 手順書に、**SSH がつながらなくなったときの戻し方**（モニターとキーボードをつないで規則を消す）と、規則を入れる前に別の SSH の接続を開いたままにしておくことを書きます。

**Pi の基本**

| 項目 | 内容 |
|---|---|
| SSH | 鍵でのログインだけにする（パスワードでのログインを止める）。止める前に、鍵でログインできることを確かめる |
| OSの更新 | 自動の更新（`unattended-upgrades`）を入れる |
| 動いているもの | 待ち受けているポートを一覧にして（`ss -tlnp`）、要らないものを止める |
| journal の大きさ | 上限を決める（`SystemMaxUse=100M`） |

**止め方（いざというとき）**

- `sudo systemctl stop bmz-battle-relay` で中継を止めます。対戦ツールは、内蔵の中継とトンネルへ切り替わります。
- トンネルごと止めるときは、`sudo systemctl stop cloudflared` です。

### 17.7 やらないこと

- 部屋の中身の検査（`relay` で配る内容を、サーバーが読んで確かめること）。決まりを足すたびにサーバーを入れ替えずに済むよう、いままでどおり、中身は見ません。
- 利用者の登録や、ログイン。
- 記録の受け取り（`/report`）の上限の変更。いまの上限（1つのIPアドレスで1時間に20件、合計1 GiB、90日）のままです。

### 17.8 テスト

サーバー:

| 番号 | 条件 |
|---|---|
| H-T1 | 2人の部屋で、`relay` を送り続けると、使用量が「バイト数 × 1」で減る。ためておける量を超えると `rate_limited` で閉じ、運用の記録に `limit`（`out_conn`）が出る（テストでは量と速さを小さく差し替える） |
| H-T2 | 3人以上の部屋では、同じ `relay` が「バイト数 × 相手の数」で数えられる（2人の部屋より早く上限に届く） |
| H-T3 | 時間がたつと、使った分が戻る。満杯より多くは戻らない |
| H-T4 | 同じIPアドレスの2つの接続の合計が、IPアドレスごとの量を超えると、超えさせた接続が閉じる（`out_ip`）。もう一方は閉じない |
| H-T5 | サーバー全体の量を超えると、超えさせた接続が閉じ（`out_server`）、その後の決めた時間、`create` が `server_full` になる。時間がたつと、また作れる |
| H-T6 | 実際の1ラウンド（模擬プレイヤー2人）が、既定の値で上限にかからない。8人部屋で 20,000ノーツの `play_start` を1回送っても、かからない |
| H-T7 | `--max-conns` / `--max-rooms` / `--max-out-kib-per-sec` が効く。0、数でない値、`--public` なしの指定は、起動時のエラー |
| H-T8 | `--admin-local-only`: ヘッダーつきの `/admin` は 404。ヘッダーなしは、いままでどおり合言葉で使える。`--client-ip-header` なしの指定は、起動時のエラー |
| H-T9 | `reports pull` が、`ws://` のアドレスから取り込める |
| H-T10 | `--public` なしの中継と内蔵中継は、この節の上限を持たない。これまでのテストが通る |

実機（利用者が Pi で行う。手順書に書く）:

| 番号 | 条件 |
|---|---|
| H-R1 | `systemd-analyze security bmz-battle-relay` の評価が、入れる前より良くなる。サービスが動き、対戦ができる |
| H-R2 | 中継の利用者から、家のLANの機器へ通信できない（手順書の確かめ方で） |
| H-R3 | `https://battle.example.net/admin` と、決めていないパスが、ブロックされる。`/health` は `ok` を返す |
| H-R4 | SSH の転送を通して、記録を取り込める |
| H-R5 | 再起動のあと、操作なしで、中継とトンネルが戻る |

### 17.9 決まっていないこと

| 項目 | 決める人 | 備考 |
|---|---|---|
| Pi での上限の値（接続300、部屋100、毎秒1024 KiB） | 利用者 | 回線の上りの速さに合わせて変えられます。この仕様の値は、上りが毎秒10メガビット以上ある前提です |
| Pi の切り離し方（ルーターの機能か、Pi の防火壁か） | 利用者 | ルーターの機種によります |
