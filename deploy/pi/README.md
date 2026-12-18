# Raspberry Pi に公開の中継サーバーを置く手順

BMZ対戦ツールの公開サーバー（`bms-battle relay --public`）を、Raspberry Pi に置く手順です。
仕様は [docs/battle-public-relay.md](../../docs/battle-public-relay.md) の16節にあります。

構成は次のとおりです。ルーターの設定（ポート開放）は要りません。

```
ツール ── wss://battle.example.net/room ──► Cloudflare ══ 固定トンネル ══► cloudflared ──► 127.0.0.1:8080  bms-battle relay --public
                                                                        （Raspberry Pi の中）
```

`★` がついた手順は、ブラウザなどでの操作が要ります。それ以外は、Raspberry Pi にSSHで入って、書かれたとおりに打ちます。

## 用意するもの

- Raspberry Pi 3（RAM 1 GB）以上。Raspberry Pi OS（32ビットでも64ビットでもよい）
- 手元のPCからSSHで入れること
- Cloudflareの無料アカウントと、`example.net` のドメイン（お名前.comで管理）

## 1. ★ Cloudflareに `example.net` を追加する

1. Cloudflareの無料アカウントを作り、`example.net` を追加します。
2. ★ お名前.comで、`example.net` のネームサーバーを、Cloudflareが示した2つに替えます。
3. Cloudflareの画面で、`example.net` が「有効」になるまで待ちます（数分から数時間かかります）。

## 2. Raspberry Pi のOSを確かめる

```
uname -m
getconf LONG_BIT
cat /etc/os-release
```

- `armv7l` と `32` なら、32ビットのOSです。以下の `arm` は `armhf` を選びます。
- `aarch64` と `64` なら、64ビットのOSです。以下の `arm` は `arm64` を選びます。

## 3. cloudflared を入れる

Cloudflareの配布ページから、OSに合うパッケージ（`cloudflared-linux-armhf.deb` か `cloudflared-linux-arm64.deb`）を取ります。

```
cd /tmp
wget https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-armhf.deb
sudo dpkg -i cloudflared-linux-armhf.deb
cloudflared --version
```

64ビットのOSでは、`armhf` を `arm64` に替えます。

## 4. トンネルを作る

1. ★ `cloudflared tunnel login` を打ちます。表示されたアドレスを手元のPCのブラウザで開き、`example.net` を選びます。
2. トンネルを作ります。表示される `<TUNNEL_ID>` を控えます。

   ```
   cloudflared tunnel create bms-battle
   ```

3. 設定ファイルを置きます。このフォルダの `cloudflared-config.example.yml` を `/etc/cloudflared/config.yml` にコピーし、`<TUNNEL_ID>` を書き換えます。
   `cloudflared tunnel create` が作った資格情報（`~/.cloudflared/<TUNNEL_ID>.json`）も `/etc/cloudflared/` へコピーします。

   ```
   sudo mkdir -p /etc/cloudflared
   sudo cp ~/.cloudflared/<TUNNEL_ID>.json /etc/cloudflared/
   sudo cp cloudflared-config.example.yml /etc/cloudflared/config.yml
   sudo nano /etc/cloudflared/config.yml
   ```

4. 名前をトンネルへ向け、サービスとして入れます。

   ```
   cloudflared tunnel route dns bms-battle battle.example.net
   sudo cloudflared --config /etc/cloudflared/config.yml service install
   sudo systemctl enable --now cloudflared
   ```

## 5. サーバーをビルドして置く

Raspberry Pi の上でビルドするのが確実です。OSの部品の版が合わない問題を避けられます。

1. Rust を入れます（すでにあれば飛ばします）。

   ```
   sudo apt update
   sudo apt install -y git build-essential
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   . "$HOME/.cargo/env"
   ```

2. メモリが足りないとビルドが途中で落ちます。スワップを一時的に2 GBに増やします（ビルドのあとで戻せます）。

   ```
   sudo dphys-swapfile swapoff
   sudo sed -i 's/^CONF_SWAPSIZE=.*/CONF_SWAPSIZE=2048/' /etc/dphys-swapfile
   sudo dphys-swapfile setup
   sudo dphys-swapfile swapon
   ```

3. ソースを取り、ビルドします（Raspberry Pi 3では30分ほどかかります）。

   ```
   git clone <このリポジトリのアドレス> bmz
   cd bmz
   cargo build --release --locked -p bms-battle -j 2
   sudo install -m 755 target/release/bms-battle /usr/local/bin/bmz-battle
   ```

   ビルドした `bms-battle` を `/usr/local/bin/bmz-battle` という名前で置きます。サーバーの上の名前（サービス名、フォルダー、利用者）は、改名の前のままです。

4. ビルドが終わったら、スワップを元に戻します（`CONF_SWAPSIZE=100` が既定です）。

   ```
   sudo sed -i 's/^CONF_SWAPSIZE=.*/CONF_SWAPSIZE=100/' /etc/dphys-swapfile
   sudo dphys-swapfile setup
   sudo dphys-swapfile swapon
   ```

## 6. 設定を置いて、サービスを始める

```
sudo useradd --system --home-dir /var/lib/bmz-battle --shell /usr/sbin/nologin bmzrelay
sudo mkdir -p /var/lib/bmz-battle /etc/bmz-battle
sudo chown bmzrelay:bmzrelay /var/lib/bmz-battle

# お知らせと、必要なビルド番号
sudo cp deploy/pi/info.example.json /etc/bmz-battle/info.json

# 合言葉（32文字以上）。取り込みコマンドで使うので、控えておく。
echo "BMZ_BATTLE_ADMIN_TOKEN=$(head -c 32 /dev/urandom | base64 | tr -d '/+=' | head -c 40)" | sudo tee /etc/bmz-battle/env
sudo chown root:root /etc/bmz-battle/env
sudo chmod 600 /etc/bmz-battle/env

sudo cp deploy/pi/bmz-battle-relay.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now bmz-battle-relay
systemctl status bmz-battle-relay
```

合言葉は `sudo cat /etc/bmz-battle/env` で見られます。

## 7. 動いているか確かめる

手元のPCで次を開きます。

- `https://battle.example.net/health` が `ok` を返すこと
- `https://battle.example.net/info` が、ビルド番号などのJSONを返すこと

Raspberry Pi を再起動して、操作なしでサービスとトンネルが戻ることも確かめます。

```
sudo reboot
```

## 8. ツールに組み込む

公開サーバーのアドレスを、ツールのビルドに組み込みます（手元のPCで）。

```
set BMS_BATTLE_PUBLIC_RELAYS=wss://battle.example.net/room
cargo build --release --locked -p bms-battle
```

PowerShellでは `$env:BMS_BATTLE_PUBLIC_RELAYS = "wss://battle.example.net/room"` と打ちます。

## 9. 記録を手元へ取り込む

6で控えた合言葉を、手元のPCの、Gitの管理外のファイルに保存します（例 `D:\BMS\battle-reports\token.txt`）。

取り込み用の入口（`/admin`）は、インターネットからは使えません（サービスの設定の `--admin-local-only`）。
手元のPCから Raspberry Pi へ SSH でつなぎ、その中を通して取り込みます。

1. 手元のPCで、通り道を開きます。この窓は、取り込みが終わるまで開いたままにします。

   ```
   ssh -N -L 18080:127.0.0.1:8080 pi@raspberrypi.local
   ```

2. 別の窓で、取り込みます。

   ```
   bms-battle reports pull --server ws://127.0.0.1:18080/admin --token-file D:\BMS\battle-reports\token.txt --out D:\BMS\battle-reports
   bms-battle reports summary --dir D:\BMS\battle-reports
   ```

3. 1の窓で Ctrl+C を押して、通り道を閉じます。

## 更新

新しい版を取り、ビルドして置き直します。

```
cd ~/bmz
git pull
cargo build --release --locked -p bms-battle -j 2
sudo systemctl stop bmz-battle-relay
sudo install -m 755 target/release/bms-battle /usr/local/bin/bmz-battle
sudo systemctl start bmz-battle-relay
```

お知らせや、必要なビルド番号を変えるときは `/etc/bmz-battle/info.json` を書き換えます。60秒ほどで読み直されます。再起動は要りません。

## 止め方

```
sudo systemctl stop bmz-battle-relay
sudo systemctl disable bmz-battle-relay
```

サービスを止めても、ツールは内蔵の中継とトンネルに自動で切り替わるので、対戦はできます。

## 記録の場所

| 場所 | 内容 |
|---|---|
| `/var/lib/bmz-battle/relay/relay-YYYY-MM-DD.jsonl` | 運用の記録（30日で消える。5秒ごとにまとめて書く） |
| `/var/lib/bmz-battle/reports/` | ツールから届いた記録と報告（90日、または1 GiBまで） |
| `journalctl -u bmz-battle-relay` | サービスのログ（info以上だけ） |

## 記録をターミナルで見る（battle-log）

このフォルダの `battle-log` は、上の記録を Raspberry Pi のターミナルで読みやすく出す道具です（Python 3 だけで動きます）。
記録は読むだけで、書き換えません。記録のフォルダは専用の利用者のものなので、自動で `sudo` を使います。

入れ方（手元のPCから送り、Raspberry Pi で置きます）:

```
scp deploy/pi/battle-log pi@raspberrypi.local:/tmp/battle-log
ssh -t pi@raspberrypi.local "sudo install -m 755 /tmp/battle-log /usr/local/bin/battle-log"
```

| 打つもの | 出るもの |
|---|---|
| `battle-log` | 今日のまとめ（部屋の数、接続の数、届いた記録の数）と、最近の部屋・記録 |
| `battle-log live` | いま起きていることを流し続ける。部屋ができた・入った・出た、届いた対戦の結果。Ctrl+C で終わる |
| `battle-log rooms [日数]` | 部屋の一覧（既定は直近2日）。使った時間、中継した量、入れなかった接続 |
| `battle-log list [件数]` | 届いた対戦の記録と報告の一覧（既定は20件）。曲名と2人のスコアつき。アリーナの記録は「アリーナ（4人）」と出し、曲名と1位の席を出す |
| `battle-log show 番号` | 1件の詳細。`R-…` の番号、部屋コード、対戦番号のどれでも指定できる。`-v` でログも出す。アリーナの記録は、部屋にいた人を席の順に出し、ラウンドごとに順位の順で並べる |
| `battle-log problems` | おかしな点の印がついた記録と、利用者からの報告だけ |

- サーバーは運用の記録を5秒ごとにまとめて書くので、`live` は数秒遅れて出ます。
- 「今日」の区切りはUTCです（日本時間の9時に替わります）。
- 対戦の記録は、記録を送る設定にした人のツールからだけ届きます。1回の対戦につき、2人から1件ずつです。
- 名前とIPアドレスは、もともと記録に入っていないので、出ません。

### モニターに出しっぱなしにする

Raspberry Pi にモニターをつないでいる場合、`battle-log live` を電源を入れたときから自動で出せます。
このフォルダの `battle-log-display.sh` を Raspberry Pi へ送り、次のように打ちます。

```
bash battle-log-display.sh install    # 入れる
bash battle-log-display.sh status     # 状態を見る
bash battle-log-display.sh remove     # 元に戻す
```

- デスクトップつきのOSでは、ログインしたときにターミナルの窓を開いて表示します。
- デスクトップなしのOSでは、日本語を出せる表示ソフト（`fbterm`）とフォントを入れ、1番の画面（tty1）に表示します。
  1番の画面のログインは止まります。キーボードでログインするときは Alt+F2 で2番の画面に替えます。
- 表示が止まっても、5秒後に自動でやり直します。
- `live` は、始めたときに直近12件の出来事を先に出してから、新しい出来事を流します。

## 守りを強める

公開サーバーは、だれでも接続できます。自宅の回線と、家の中のほかの機器を守るための設定です。
仕様は [docs/battle-public-relay.md](../../docs/battle-public-relay.md) の17節にあります。

1つずつ行い、そのたびに「確かめ方」を見てください。うまくいかなければ「戻し方」で元に戻せます。
どの手順も、先に「更新」の手順で、新しい版の中継を入れておきます（古い版は、新しい引数を知らないので起動しません）。

### 1. 中継の設定を入れ替える

このフォルダの `bmz-battle-relay.service` には、次の守りが入っています。

- 中継の通信の相手を、Raspberry Pi 自身だけにする（家のLANへも、インターネットへも出られない）
- 使えるメモリ、プロセスの数、システムの機能を絞る
- サーバー全体の上限を、Raspberry Pi に合わせる（接続300本、部屋100、配る量は毎秒 1024 KiB）
- 取り込み用の入口（`/admin`）を、インターネットから使えなくする

まず、この Raspberry Pi で「通信の相手を絞る」設定が効くかを確かめます。同じ通信を、絞らない状態と絞った状態で試します。

```
curl -m 5 -sS -o /dev/null -w "%{http_code}\n" http://1.1.1.1/
sudo systemd-run --wait --pipe -p IPAddressDeny=any -p IPAddressAllow=localhost curl -m 5 -sS -o /dev/null -w "%{http_code}\n" http://1.1.1.1/
```

- 1行目は数字（`301` など）が出ます。出ない場合は、この方法では確かめられません。
- 2行目が失敗すれば（`curl: (28)` や `(7)`）、効いています。
- 2行目も数字が出たら、効いていません。その場合も先へ進めますが、3の「方法B」を必ず入れてください（中継からの通信を止める規則が入っています）。

入れ替えます。前の設定は控えておきます。

```
sudo cp /etc/systemd/system/bmz-battle-relay.service /etc/systemd/system/bmz-battle-relay.service.bak
sudo cp deploy/pi/bmz-battle-relay.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl restart bmz-battle-relay
systemctl status bmz-battle-relay
```

確かめ方:

- `systemctl status` が `active (running)` であること。
- 手元のPCで `https://battle.example.net/health` が `ok` を返すこと。対戦ツールで部屋を作れること。
- `systemd-analyze security bmz-battle-relay` の最後の行の評価が、入れる前より良いこと（数字が小さいほど良い）。
- 手元のPCで次を実行して、`404` が出ること（取り込み用の入口が、インターネットから使えない）。

  ```
  curl -s --http1.1 -o /dev/null -w "%{http_code}\n" -H "Connection: Upgrade" -H "Upgrade: websocket" -H "Sec-WebSocket-Version: 13" -H "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==" https://battle.example.net/admin
  ```

  ブラウザーで開いたときは `400` になります。WebSocket の要求でないものを、設定に関係なく先に断るためです。

戻し方:

```
sudo cp /etc/systemd/system/bmz-battle-relay.service.bak /etc/systemd/system/bmz-battle-relay.service
sudo systemctl daemon-reload
sudo systemctl restart bmz-battle-relay
```

起動しないときは、`journalctl -u bmz-battle-relay -n 30` を見ます。
`status=31/SYS` や `status=159/SECCOMP`、`Operation not permitted` が出ていれば、絞った機能を中継が使っています。その行を控えて、開発者へ知らせてください。

回線の上りが細い場合は、設定ファイルの `--max-out-kib-per-sec 1024`（毎秒約8メガビット）を小さくします。上りの速さの半分ほどが目安です。

### 2. cloudflared を、専用の利用者で動かす

標準の入れ方では、cloudflared は管理者（root）で動いています。外と直接話す部品なので、専用の利用者に替えます。

```
sudo useradd --system --home-dir /nonexistent --shell /usr/sbin/nologin cloudflared
sudo chown -R cloudflared:cloudflared /etc/cloudflared
sudo chmod 700 /etc/cloudflared
sudo chmod 600 /etc/cloudflared/*
sudo mkdir -p /etc/systemd/system/cloudflared.service.d
sudo cp deploy/pi/cloudflared-hardening.conf /etc/systemd/system/cloudflared.service.d/hardening.conf
sudo systemctl daemon-reload
sudo systemctl restart cloudflared
```

確かめ方:

- `ps -o user= -C cloudflared` が `cloudflared` を出すこと。
- `systemctl status cloudflared` が `active (running)` で、手元のPCで `https://battle.example.net/health` が `ok` を返すこと。

戻し方:

```
sudo rm /etc/systemd/system/cloudflared.service.d/hardening.conf
sudo chown -R root:root /etc/cloudflared
sudo systemctl daemon-reload
sudo systemctl restart cloudflared
```

### 3. Raspberry Pi を、家のLANから切り離す

中継や cloudflared が乗っ取られても、家のPCなどへ届かないようにします。次のどちらかを行います。

**方法A（確実）: ★ ルーターの機能を使う**

ルーターに「ゲスト用のネットワーク」「ネットワーク分離」「プライバシーセパレーター」などの機能があれば、Raspberry Pi をそちらへつなぎます。
インターネットへは出られて、家のほかの機器とは通信できない状態になります。

- この方法では、手元のPCから Raspberry Pi へ SSH でつなげなくなることがあります。その場合、操作のたびに、つなぐ先を替えるか、モニターとキーボードを使います。

**方法B: Raspberry Pi の防火壁（nftables）を使う**

このフォルダの `nftables-battle.example.conf` を使います。入ってくる通信は家のLANからの SSH だけ、出ていく通信は、家の中あてをルーターへの名前の解決と時刻合わせだけにします。
この例は、Raspberry Pi 3（Raspberry Pi OS trixie、無線LAN、IPv6 あり）で動かして確かめました（2026-12-01）。
家ごとに値が違うので、必ず2の「ためしに入れる」で確かめてください。

1. 家のLANの範囲、ルーターのアドレス、名前の解決の相手、IPv6 の範囲を調べ、ファイルの先頭の4行（`LAN`、`ROUTER`、`DNS`、`LAN6`）を書き換えます。
   調べ方は、ファイルの先頭に書いてあります。`<口の名前>` は、`ip route` の `default` の行の `dev` の次の語です（`wlan0` や `eth0`）。

   ```
   ip route
   ip -4 route show dev <口の名前> scope link
   ip -6 route show dev <口の名前>
   cat /etc/resolv.conf
   cp deploy/pi/nftables-battle.example.conf ~/nftables-battle.conf
   nano ~/nftables-battle.conf
   sudo apt install -y nftables
   sudo nft -c -f ~/nftables-battle.conf
   ```

   最後の行は、書き方の確認です。何も出なければ正しく書けています。

2. ためしに入れます。先に「5分後に外す」予約を入れてから、規則を入れます。SSH がつながらなくなっても、5分待てば元に戻ります。

   ```
   sudo systemd-run --unit=battle-guard-revert --on-active=300 /usr/sbin/nft delete table inet battle_guard
   sudo nft -f ~/nftables-battle.conf
   ```

   5分の間に、次を確かめます。

   - 手元のPCから、**新しい窓で** SSH がつながること。
   - 手元のPCで `https://battle.example.net/health` が `ok` を返すこと。
   - Raspberry Pi から、家のほかの機器へ通信できないこと（例: `ping -c 2 -W 2 <ルーターのアドレス>` が失敗する）。
     届く場合は、`LAN` の範囲が合っていません（家のLANが `100.64.0.0/22` のように、よくある範囲でないことがあります）。
   - `curl -4 -s -o /dev/null -w '%{http_code} ' https://one.one.one.one/` が `200` などを返すこと（インターネットと、名前の解決）。

3. 問題がなければ、常設にします。1行目は、外す予約の取り消しです。**新しい窓でつないだ SSH** から打ちます。

   ```
   sudo systemctl stop battle-guard-revert.timer
   sudo cp /etc/nftables.conf /etc/nftables.conf.before-hardening
   sudo cp ~/nftables-battle.conf /etc/nftables.conf
   sudo systemctl enable nftables
   sudo nft list table inet battle_guard
   ```

   `systemctl restart nftables` は使いません。もとの `/etc/nftables.conf` の `flush ruleset` で、ほかの規則まで消えるためです。
   再起動のあとに規則が入っていることは、確かめてあります。

防火壁を入れると、Raspberry Pi で動いているほかのサービス（Webサーバー、画面共有など）にも、家のLANから届かなくなります。

戻し方:

```
sudo nft delete table inet battle_guard
sudo systemctl disable nftables
```

SSH がつながらなくなったときは、Raspberry Pi にモニターとキーボードをつないで、上の2行を打ちます。

### 4. ★ Cloudflare の画面でルールを足す

Cloudflare の画面で `example.net` を開き、「セキュリティ」の中の「セキュリティ ルール」（英語の画面では Security → Security rules。古い画面では「WAF」）で行います。
`battle.example.net` には、2026-12-01 に次の2つを入れてあります（名前は `bms-battle: block unknown paths` と `bms-battle: rate limit per IP`）。

**決めたパス以外を断る（カスタムルール）**

「ルールを作成」（Create rule）→「カスタムルール」（Custom rules）を選び、「式を編集」（Edit expression）で次を入れます。アクション（Choose action）は「ブロック」（Block）です。

```
(http.host eq "battle.example.net" and not http.request.uri.path in {"/room" "/report" "/info" "/health"})
```

**回数を絞る（レート制限ルール）**

「ルールを作成」（Create rule）→「レート制限ルール」（Rate limiting rules）を選びます。

| 項目 | 値 |
|---|---|
| 式 | `(http.host eq "battle.example.net")` |
| 数える単位 | IP |
| 回数と期間 | 10秒に40回 |
| アクション | ブロック |
| 続ける時間 | 10秒 |

確かめ方:

- 手元のPCで `https://battle.example.net/health` が `ok` を返すこと。
- `https://battle.example.net/admin` と `https://battle.example.net/abc` が、Cloudflare のブロックの画面（403）になること。
- `/health` を続けて60回ほど開くと、途中から 429 になり、10秒ほどで元に戻ること。
- 対戦ツールで、部屋を作って入れること。

入れてはいけない設定:

- 「ボット ファイト モード」と「攻撃を受けています（Under Attack）モード」。対戦ツールはブラウザではないので、接続できなくなります。

戻し方: 足したルールを、無効にするか消します。

無料の契約では、カスタムルールは5つまで、レート制限ルールは1つまでで、期間・続ける時間とも10秒だけです（2026-12-01 に画面で確認）。
回数に数えるのは HTTP の要求です。つながったあとの対戦の通信（WebSocket の中身）は数えません。

### 5. Raspberry Pi の基本を確かめる

**SSH を、鍵でのログインだけにする**

1. 手元のPC（PowerShell）で、鍵を作って Raspberry Pi へ送ります。すでに鍵でログインできていれば、飛ばします。

   ```
   ssh-keygen -t ed25519
   type $env:USERPROFILE\.ssh\id_ed25519.pub | ssh pi@raspberrypi.local "mkdir -p ~/.ssh && cat >> ~/.ssh/authorized_keys && chmod 700 ~/.ssh && chmod 600 ~/.ssh/authorized_keys"
   ```

2. **新しい窓で** `ssh pi@raspberrypi.local` を打ち、パスワードを聞かれずに入れることを確かめます。入れないうちは、先へ進まないでください。

3. Raspberry Pi で、パスワードでのログインを止めます。いまの窓は閉じずに、別の窓でもう一度入れることを確かめます。

   ```
   printf 'PasswordAuthentication no\nKbdInteractiveAuthentication no\nPermitRootLogin no\n' | sudo tee /etc/ssh/sshd_config.d/10-key-only.conf
   sudo sshd -t && sudo systemctl reload ssh
   ```

戻し方: `sudo rm /etc/ssh/sshd_config.d/10-key-only.conf` のあと `sudo systemctl reload ssh`。

**OSの更新を自動にする**

```
sudo apt install -y unattended-upgrades
printf 'APT::Periodic::Update-Package-Lists "1";\nAPT::Periodic::Unattended-Upgrade "1";\n' | sudo tee /etc/apt/apt.conf.d/20auto-upgrades
sudo unattended-upgrade --dry-run -d 2>&1 | tail -n 20
```

最後の行は、ためしの実行です。`Allowed origins` に、この Raspberry Pi のOSの配布元が入っていることを確かめます。
更新待ちのパッケージが多いと、ためしの実行は終わりません（Raspberry Pi 3、478個で10分以上）。その場合は Ctrl+C で止めてかまいません。

Raspberry Pi OS では、標準の設定の対象が Debian の配布元だけなので、そのままでは何も更新されません。次で、配布元を足します。
配布元の名前は `apt-cache policy | grep release` の `o=` で確かめます。

```
printf 'Unattended-Upgrade::Origins-Pattern {
  "origin=Raspbian,codename=${distro_codename}";
  "origin=Raspberry Pi Foundation,codename=${distro_codename}";
};
' | sudo tee /etc/apt/apt.conf.d/51unattended-upgrades-raspberrypi
```

更新待ちがたまっている場合は、先に1回、手で更新して再起動します（だれも対戦していない時間に）。

```
sudo apt update && sudo apt full-upgrade
sudo reboot
```

**要らない待ち受けを止める**

```
sudo ss -tlnp
```

`127.0.0.1` と `[::1]` 以外で待ち受けているものが、SSH（22）だけであることを確かめます。ほかにあれば、使っていないものを止めます。

**ログの大きさに上限をつける**

```
sudo mkdir -p /etc/systemd/journald.conf.d
printf '[Journal]\nSystemMaxUse=100M\n' | sudo tee /etc/systemd/journald.conf.d/size.conf
sudo systemctl restart systemd-journald
```

### 6. 最後に確かめること

| 確かめること | 方法 |
|---|---|
| 中継とトンネルが、再起動のあと操作なしで戻る | `sudo reboot` のあと、`https://battle.example.net/health` が `ok` |
| 対戦ができる | 対戦ツール2つで、部屋コードだけで1曲 |
| 記録を取り込める | 「9. 記録を手元へ取り込む」の手順 |
| 決めていないパスと `/admin` が断られる | 4の確かめ方 |
| 中継から、家の機器へ通信できない | 1か3の確かめ方 |

### いざというとき

おかしな通信が続くときは、中継を止めます。対戦ツールは、内蔵の中継とトンネルに自動で切り替わるので、対戦はできます。

```
sudo systemctl stop bmz-battle-relay
```

トンネルごと止めるときは、`sudo systemctl stop cloudflared` です。

## うまくいかないとき

- `/health` が開けない: `systemctl status cloudflared` と `systemctl status bmz-battle-relay` を見ます。
- ビルドが途中で止まる: スワップを増やしたか確かめ、`-j 1` にします。
- 運用の記録の `ip` がすべて同じ値になる: `--client-ip-header CF-Connecting-IP` が効いていません。サービスの設定を確かめます。
