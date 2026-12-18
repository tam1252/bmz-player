# 対戦ツールの改名（bmz-battle → bms-battle）

対戦ツールの名前を `bmz-battle` から `bms-battle` に変えます。この文書は、変える範囲と、変えないものを決めます。

## 1. 方針

- 利用者に見える名前と、プログラムの中の名前を変えます。
- 通信の中身は変えません。古い版と新しい版は、これまでどおりつながります。
- 公開中継サーバー（Raspberry Pi）の上の名前は変えません。動いている中継には手を入れません。
- 動作は変えません。例外は、古い設定ファイルの読み継ぎ（3節）だけです。

## 2. 変えるもの

### 2.1 crate とフォルダー

| いま | 変えたあと |
|---|---|
| `crates/bmz-battle/`（crate `bmz-battle`） | `crates/bms-battle/`（crate `bms-battle`） |
| `crates/bmz-battle-proto/`（crate `bmz-battle-proto`） | `crates/bms-battle-proto/`（crate `bms-battle-proto`） |

- フォルダーは `git mv` で動かします（履歴を残すため）。
- Rustの中の `bmz_battle` は `bms_battle` に、`bmz_battle_proto` は `bms_battle_proto` に変えます。
- ルートの `Cargo.toml`、`crates/bmz-player/Cargo.toml`、各crateの `Cargo.toml`、`Cargo.lock` を合わせます。`Cargo.lock` は手で書き換えず、ビルドで更新します。依存の版が変わっていないことを `git diff Cargo.lock` で確かめます（変わるのは2つのcrateの名前だけ）。
- 実行ファイルの名前は `bms-battle`（Windowsでは `bms-battle.exe`）になります。

### 2.2 利用者に見える名前

| いま | 変えたあと |
|---|---|
| `bmz-battle.json`（設定ファイル） | `bms-battle.json` |
| `bmz-battle.log`、`bmz-battle.log.1` | `bms-battle.log`、`bms-battle.log.1` |
| `bmz-battle-report-YYYYMMDD-HHMMSS.json` | `bms-battle-report-YYYYMMDD-HHMMSS.json` |
| 使い方の表示（`--help`）の中の `bmz-battle` | `bms-battle` |
| ログの文（`bmz-battle listening on …` など） | `bms-battle …` |
| BMZ Playerの設定画面の説明文（`settings-battle-link-hint`、6言語） | `bms-battle` |
| ログの対象名 `OWN_TARGET = "bmz_battle"` | `"bms_battle"`（crate名に合わせる。合わせないと自分のログが出なくなる） |
| シミュレーターの曲のアーティスト名 `"bmz-battle sim"` | `"bms-battle sim"` |
| テスト用の一時フォルダーの名前（`bmz-battle-test-…`） | `bms-battle-test-…` |
| 画面の見本データ（`ui/assets/app.js` の `example.com/bmz-battle/latest`、`D:\\bmz-battle\\…`） | `bms-battle` |

### 2.3 ビルドのときの環境変数

- `BMZ_BATTLE_PUBLIC_RELAYS` は `BMS_BATTLE_PUBLIC_RELAYS` に変えます。
- 古い名前も読みます。新しい名前が設定されていなければ、古い名前の値を使います。どちらもなければ、これまでどおり空です。

### 2.4 文書とコメント

- `docs/` の文書（`battle.md`、`battle-guide.md`、`battle-link-protocol.md`、`battle-public-relay.md`、`battle-arena.md`、`battle-openlr2.md`、`settings.md`）、ソースのコメント、`deploy/relay/` の3つのファイルの中の `bmz-battle` を `bms-battle` に変えます。
- ただし、4節の「変えないもの」にあたる箇所は、文書の中でもそのままにします。

## 3. 古い設定ファイルの読み継ぎ

すでに使っている人の設定が消えないようにします。

- 設定ファイルの既定の場所（`--config` を指定しない場合）で `bms-battle.json` がなく、同じフォルダーに `bmz-battle.json` がある場合は、`bmz-battle.json` を読みます。
- 保存は、いつも `bms-battle.json` に書きます。`bmz-battle.json` は消さず、書き換えません。
- `bms-battle.json` があれば、`bmz-battle.json` は見ません。
- `--config` で場所を指定した場合は、指定された場所だけを使います（読み継ぎなし）。
- 古いファイルから読んだときは、ログに1行出します（`tracing::info!`）。
- ログファイルと記録ファイルは、読み継ぎません（古い名前のファイルは残るだけです）。

## 4. 変えないもの

### 4.1 通信の中身

- linkの `hello` の `app` の値 `"bmz-battle"`（`bms-battle-proto` の `messages.rs`、`session.rs`、BMZ Playerのテスト、`docs/battle-link-protocol.md` の表）。ほかのプレイヤーの実装が見ている可能性があるため、そのままにします。
- 記録の `client.app` の値 `"bmz-battle"`（`reports.rs`）。サーバーに貯まった記録と形をそろえるため、そのままにします。
- シミュレーターの譜面のハッシュの元 `"bmz-battle-sim-chart-{index}"`（`sim.rs`）。変えるとハッシュが変わり、版の違うシミュレーター同士で曲が合わなくなるため、そのままにします。
- 上の3つには、理由を1行のコメントで書きます（例: `// Wire value: stays "bmz-battle" after the rename (docs/battle-rename.md 4.1).`）。

### 4.2 公開中継サーバーの上の名前

- 環境変数 `BMZ_BATTLE_ADMIN_TOKEN`、`BMZ_BATTLE_DATA`。
- `deploy/pi/` の中の、サーバーの上の名前: サービス名 `bmz-battle-relay`（ファイル名 `bmz-battle-relay.service` も）、`/usr/local/bin/bmz-battle`、`/etc/bmz-battle/`、`/var/lib/bmz-battle`、利用者 `bmzrelay`、`Description=BMZ Battle public relay`。
- `deploy/pi/README.md` は、手元のPCやビルドの側の名前だけを変えます（`-p bms-battle`、`target/release/bms-battle`、`bms-battle reports pull`、`BMS_BATTLE_PUBLIC_RELAYS`）。ビルドした `bms-battle` を `/usr/local/bin/bmz-battle` という名前で置く手順になるので、その箇所には「サーバーの上の名前は古いまま」と1文で書きます。
- `docs/battle-public-relay.md` の中でも、サーバーの上の名前はそのままにします。

### 4.3 対戦ツールの名前ではないもの

- `bmz_battle_info.lua`（スキンの側の、BMZ Playerの機能の名前）と、それを使うテスト、`notes/` の記録。
- `notes/` の過去の記録、`CHANGELOG.md` の過去の項目。
- BMZ Playerのほかのcrateの名前（`bmz-player` など）。

## 5. テスト

- 既存のテストは、名前の置き換えだけで通る状態にします。テストの意味は変えません。
- 足すテスト（`config.rs` の単体テスト、または `tests/`）:
  1. 既定の場所に `bmz-battle.json` だけがあるとき、その内容が読まれる。
  2. 両方あるとき、`bms-battle.json` の内容が読まれる。
  3. 古いファイルから読んだあとで保存すると、`bms-battle.json` ができ、`bmz-battle.json` は元の内容のまま残る。
  4. どちらもないとき、既定の値になる。
- 既定の場所は実行ファイルの隣なので、テストでは「フォルダーを受け取って、読むファイルを決める関数」を分けて、その関数を試します。

## 6. 確かめ方

- `cargo build -p bms-battle -p bms-battle-proto -p bmz-player`
- `cargo test -p bms-battle -p bms-battle-proto`
- `cargo test -p bmz-player battle`（対戦の連携のテスト）
- `cargo clippy -p bms-battle -p bms-battle-proto -- -D warnings`、`cargo fmt --check`
- `git grep -i "bmz[-_]battle"` の結果が、4節のものだけであること。
