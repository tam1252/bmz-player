#!/bin/bash
# Raspberry Pi につないだモニターに、battle-log live を出しっぱなしにする。
#   battle-log-display.sh install   入れる（もう一度実行しても同じ結果になる）
#   battle-log-display.sh remove    元に戻す
#   battle-log-display.sh status    いまの状態を見る
set -euo pipefail

UNIT=/etc/systemd/system/battle-log-display.service
AUTOSTART=/etc/xdg/autostart/battle-log-display.desktop
RUNNER=/usr/local/bin/battle-log-screen

has_desktop() {
  [ "$(systemctl get-default 2>/dev/null)" = "graphical.target" ] && systemctl list-unit-files 2>/dev/null | grep -q '^lightdm\.service'
}

install_runner() {
  # 止まっても5秒後にやり直す。画面に出す本体。
  sudo tee "$RUNNER" >/dev/null <<'EOF'
#!/bin/sh
export LANG=C.UTF-8 PYTHONIOENCODING=utf-8
while true; do
  /usr/local/bin/battle-log live
  echo
  echo "表示が止まりました。5秒後にやり直します。"
  sleep 5
done
EOF
  sudo chmod 755 "$RUNNER"
}

install_desktop() {
  echo "デスクトップつきのOSです。ログインしたら、ターミナルの窓で自動的に表示します。"
  sudo apt-get install -y -qq lxterminal fonts-vlgothic
  sudo tee "$AUTOSTART" >/dev/null <<EOF
[Desktop Entry]
Type=Application
Name=battle-log
Comment=BMZ Battle relay log
Exec=lxterminal --title=battle-log --geometry=150x42 -e $RUNNER
X-GNOME-Autostart-enabled=true
EOF
  # 画面が自動で消えないようにする（できる場合だけ）。
  if command -v raspi-config >/dev/null 2>&1; then
    sudo raspi-config nonint do_blanking 1 || true
  fi
  echo "入りました。次にログインしたとき（または再起動のあと）から出ます。"
  echo "いますぐ出すには、デスクトップのターミナルで  $RUNNER  と打ちます。"
}

install_console() {
  echo "デスクトップなしのOSです。日本語を出せる表示ソフト（fbterm）を入れ、1番の画面に出します。"
  sudo apt-get update -qq
  sudo apt-get install -y -qq fbterm fonts-vlgothic
  sudo tee "$UNIT" >/dev/null <<EOF
[Unit]
Description=Show battle-log live on the attached monitor
After=bmz-battle-relay.service systemd-user-sessions.service
Conflicts=getty@tty1.service

[Service]
Type=simple
User=root
Environment=LANG=C.UTF-8
StandardInput=tty
StandardOutput=tty
TTYPath=/dev/tty1
TTYReset=yes
TTYVHangup=yes
ExecStartPre=/bin/sh -c 'setterm --blank 0 --powerdown 0 --cursor off >/dev/tty1 </dev/tty1 || true'
ExecStart=/usr/bin/fbterm -n "VL Gothic" -s 20 -- $RUNNER
Restart=always
RestartSec=5

[Install]
WantedBy=multi-user.target
EOF
  sudo systemctl daemon-reload
  sudo systemctl disable --now getty@tty1.service 2>/dev/null || true
  sudo systemctl enable --now battle-log-display.service
  sleep 3
  systemctl status battle-log-display.service --no-pager | head -6 || true
  echo "入りました。モニターに表示が出ているか見てください。"
  echo "キーボードでログインしたいときは、Alt+F2 で2番の画面に替えます。"
}

case "${1:-install}" in
  install)
    command -v battle-log >/dev/null 2>&1 || { echo "先に battle-log を入れてください。"; exit 1; }
    install_runner
    if has_desktop; then install_desktop; else install_console; fi
    ;;
  remove)
    sudo systemctl disable --now battle-log-display.service 2>/dev/null || true
    sudo rm -f "$UNIT" "$AUTOSTART" "$RUNNER"
    sudo systemctl daemon-reload
    sudo systemctl enable --now getty@tty1.service 2>/dev/null || true
    echo "元に戻しました。入れたソフト（fbterm、フォント）は残しています。"
    ;;
  status)
    if has_desktop; then echo "OS: デスクトップつき"; else echo "OS: デスクトップなし"; fi
    [ -f "$AUTOSTART" ] && echo "デスクトップの自動表示: 入っています" || true
    systemctl is-active battle-log-display.service 2>/dev/null | sed 's/^/1番の画面の表示: /' || true
    ;;
  *)
    echo "使い方: $0 install | remove | status"; exit 1 ;;
esac
