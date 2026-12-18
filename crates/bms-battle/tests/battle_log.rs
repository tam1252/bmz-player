//! B32 of docs/battle-arena.md section 15.8: the Python viewer `deploy/pi/battle-log` shows the
//! records of 1v1 rooms (`schema` 1) and of arena rooms (`schema` 2) in one data folder as 15.6
//! says. The test writes sample records into a temporary folder (`BMZ_BATTLE_DATA`), runs the
//! script and compares its output. It is skipped, with a message, when no Python 3 is on the
//! PATH.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bmz-battle-log-{name}-{}-{:x}",
        std::process::id(),
        bms_battle::random_u64()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/pi/battle-log")
}

/// The first of `python3`, `python`, `py` that is a Python 3.
fn python() -> Option<String> {
    ["python3", "python", "py"].iter().find_map(|name| {
        let out = Command::new(name)
            .args(["-c", "import sys; print(sys.version_info[0])"])
            .output()
            .ok()?;
        (out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "3")
            .then(|| (*name).to_string())
    })
}

/// Runs `battle-log args` on `data` and returns its output with the times replaced (they depend
/// on the time zone of the machine).
fn run(python: &str, data: &Path, args: &[&str]) -> String {
    let out = Command::new(python)
        .args(["-I", "-X", "utf8"])
        .arg(script())
        .args(args)
        .env("BMZ_BATTLE_DATA", data)
        .output()
        .expect("run battle-log");
    // Python writes the line ends of the platform.
    let text = String::from_utf8(out.stdout).expect("utf-8 output").replace("\r\n", "\n");
    assert!(
        out.status.success(),
        "battle-log {args:?} failed: {}\n{text}",
        String::from_utf8_lossy(&out.stderr)
    );
    mask_times(&text)
}

/// `MM-DD hh:mm:ss` becomes `<時刻>`.
fn mask_times(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let shape = "dd-dd dd:dd:dd";
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let fits = i + shape.len() <= chars.len()
            && shape.chars().enumerate().all(|(k, s)| match s {
                'd' => chars[i + k].is_ascii_digit(),
                other => chars[i + k] == other,
            });
        if fits {
            out.push_str("<時刻>");
            i += shape.len();
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn chart(title: &str) -> Value {
    json!({"sha256": "a".repeat(64), "md5": "", "title": title, "mode": "7k", "total_notes": 1234})
}

fn player(
    seat: u64,
    me: bool,
    rank: Option<u64>,
    ex: u64,
    clear: Option<&str>,
    left: bool,
) -> Value {
    let mut value = json!({
        "seat": seat, "rank": rank, "left": left, "ex": ex, "max_ex": 2468, "total_notes": 1234,
        "counts": [0, 0, 0, 0, 0, 0], "bp": 12, "max_combo": 400, "gauge": 82.0, "clear": clear,
        "final": clear.is_some() || left, "judge_events": 1300, "result_ex": clear.map(|_| ex),
    });
    if me {
        value["me"] = json!(true);
    }
    value
}

/// A record of an arena room, written by the tool of seat 1 (the host).
fn arena_record() -> Value {
    json!({
        "schema": 2, "kind": "arena_session", "session": "9f2c41d07a3be865",
        "made_at": 1_795_000_000_000_u64,
        "tool": {"build": 1, "version": "0.5.3", "os": "windows", "arch": "x86_64"},
        "player": {"app": "bmz-player", "version": "0.5.3", "engine": "bmz", "caps": []},
        "peers": [
            {"seat": 2, "build": 1, "version": "261101", "app": "openlr2", "engine": "lr2", "caps": []},
            {"seat": 3, "build": 1, "version": "0.5.3", "app": "bmz-player", "engine": "bmz", "caps": []},
            {"seat": 3, "build": 1, "version": "0.5.3", "app": "bmz-player", "engine": "bmz", "caps": []},
            {"seat": 4, "build": null, "version": null, "app": null, "engine": null, "caps": null},
        ],
        "connection": {
            "role": "host", "capacity": 4, "seat": 1, "scope": "public_relay", "room": "K7M2QX",
            "prepare_ms": 420, "fallback": null, "rtt_ms": {"min": 18, "median": 24, "max": 310},
            "relay_errors": [], "link_drops": 0,
        },
        "room": {
            "secs": 1260, "settings": {"arrange": null, "pick": "rotate", "rounds": 3},
            "side": {"me": "1p"}, "arrange": {"me": "random"},
        },
        "rounds": [
            {
                "number": 1, "chart": chart("Sample Song"), "phases": [], "manual_start": false,
                "start_error": null, "spectating": false, "start_gap_ms": 12, "judge_lag_ms": null,
                "same_layout": true, "rule_notes": [],
                "players": [
                    player(1, true, Some(2), 2000, Some("normal"), false),
                    player(2, false, Some(1), 2100, Some("hard"), false),
                    player(3, false, Some(3), 900, None, true),
                ],
                "winners": [2], "checks": ["member_left", "final_missing_peer"],
            },
            {
                "number": 2, "chart": chart("Second Song"), "phases": [], "manual_start": true,
                "start_error": null, "spectating": true, "start_gap_ms": null, "judge_lag_ms": null,
                "same_layout": null, "rule_notes": [],
                "players": [
                    player(2, false, Some(1), 2200, Some("ex_hard"), false),
                    player(3, false, Some(2), 2200 - 100, Some("failed"), false),
                ],
                "winners": [2], "checks": [],
            },
        ],
        "log": [{"t": 163_200, "level": "warn", "target": "bms_battle::session", "msg": "something odd"}],
    })
}

/// A record of a room for two (`schema` 1).
fn duel_record() -> Value {
    let side = |ex: u64| {
        json!({"ex": ex, "max_ex": 2468, "total_notes": 1234, "counts": [0, 0, 0, 0, 0, 0], "bp": 12,
               "max_combo": 400, "gauge": 82.0, "final": true, "judge_events": 1300, "result_ex": ex})
    };
    json!({
        "schema": 1, "kind": "session", "session": "0123456789abcdef", "made_at": 1_794_000_000_000_u64,
        "tool": {"build": 1, "version": "0.5.3", "os": "windows", "arch": "x86_64"},
        "player": {"app": "bmz-player", "version": "0.5.3", "engine": "bmz", "caps": []},
        "peer": {"build": 1, "version": "261101", "app": "openlr2", "engine": "lr2", "caps": []},
        "connection": {
            "role": "host", "scope": "public_relay", "room": "AB2CDE", "prepare_ms": 300,
            "fallback": null, "rtt_ms": null, "relay_errors": [], "link_drops": 0,
        },
        "room": {
            "secs": 300, "settings": {"arrange": null, "pick": "alternate", "rounds": 3},
            "side": {"me": "1p", "peer": "2p"}, "arrange": {"me": "random", "peer": "s-random"},
        },
        "rounds": [{
            "number": 1, "chart": chart("Duel Song"), "phases": [], "manual_start": false,
            "start_error": null, "start_gap_ms": 5, "judge_lag_ms": null, "same_layout": true,
            "same_layout_mirrored": false, "rule_notes": [],
            "me": side(2100), "peer": side(1900), "winner": "me", "checks": ["aborted"],
        }],
        "log": [],
    })
}

fn store(data: &Path, id: &str, received_at: u64, report: Value, engines: Value, extra: Value) {
    let dir = data.join("reports").join("2026-12-01");
    std::fs::create_dir_all(&dir).expect("day folder");
    let stored = json!({"id": id, "received_at": received_at, "client": {}, "report": report});
    std::fs::write(dir.join(format!("{id}.json")), stored.to_string()).expect("report file");
    let mut line = json!({
        "id": id, "received_at": received_at, "date": "2026-12-01", "kind": report["kind"],
        "session": report["session"], "build": 1, "engines": engines, "checks": [], "has_comment": false,
    });
    for (key, value) in extra.as_object().expect("object") {
        line[key] = value.clone();
    }
    let mut index = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data.join("reports").join("index.jsonl"))
        .expect("index");
    std::io::Write::write_all(&mut index, format!("{line}\n").as_bytes()).expect("write");
}

/// The data folder: one record of a room for two, then one of an arena room.
fn sample_folder() -> PathBuf {
    let data = temp_dir("sample");
    store(
        &data,
        "R-2DUELAAA",
        1_794_000_000_000,
        duel_record(),
        json!(["bmz", "lr2"]),
        json!({"checks": ["aborted"]}),
    );
    store(
        &data,
        "R-4ARENAAA",
        1_795_000_000_000,
        arena_record(),
        json!(["bmz", "lr2", "bmz", "bmz", null]),
        json!({"capacity": 4, "checks": ["final_missing_peer", "member_left"]}),
    );
    data
}

#[test]
fn b32_battle_log_shows_records_of_both_schemas_as_15_6_says() {
    let Some(python) = python() else {
        eprintln!("SKIPPED b32: no Python 3 (python3, python or py) is on the PATH");
        return;
    };
    let data = sample_folder();

    let list = run(&python, &data, &["list"]);
    assert_eq!(list, EXPECTED_LIST, "battle-log list:\n{list}");

    let arena = run(&python, &data, &["show", "R-4ARENAAA"]);
    assert_eq!(arena, EXPECTED_SHOW_ARENA, "battle-log show (arena):\n{arena}");

    // A record of a room for two is shown as before.
    let duel = run(&python, &data, &["show", "R-2DUELAAA"]);
    assert_eq!(duel, EXPECTED_SHOW_DUEL, "battle-log show (1v1):\n{duel}");

    let problems = run(&python, &data, &["problems"]);
    assert!(problems.contains("アリーナ（4人）") && problems.contains("member_left"), "{problems}");
    let _ = std::fs::remove_dir_all(data);
}

const EXPECTED_LIST: &str = "\
届いた記録（新しいものから2件・全2件）

  <時刻>  R-4ARENAAA  アリーナ（4人）  BMZ 対 OpenLR2-Battle 対 BMZ 対 BMZ 対 ?  ビルド1  ※ final_missing_peer, member_left
      1. Sample Song  1位 席2（EX 2100）
      2. Second Song  1位 席2（EX 2200）
  <時刻>  R-2DUELAAA  対戦  BMZ 対 OpenLR2-Battle  ビルド1  ※ aborted
      1. Duel Song  作った側（BMZ） 2100 対 入った側（OpenLR2-Battle） 1900

1件を詳しく見る: battle-log show 番号
1回の対戦につき、2人のツールから1件ずつ届きます（記録を送る設定の人だけ）。
アリーナの部屋の記録は、部屋にいた人数ぶんのツールから1件ずつ届きます。
";
const EXPECTED_SHOW_ARENA: &str = "\
■ R-4ARENAAA  対戦の記録（アリーナ）  <時刻> に受信
  対戦番号   9f2c41d07a3be865
  部屋にいた人
    席1（BMZ・この記録の人）  ツール 0.5.3（ビルド1・windows x86_64）・プレイヤー BMZ 0.5.3（bmz）
    席2（OpenLR2-Battle）  プレイヤー OpenLR2-Battle 261101（lr2）・ツールのビルド1
    席3（BMZ）  プレイヤー BMZ 0.5.3（bmz）・ツールのビルド1
    席3（BMZ・同じ席に後から入った人）  プレイヤー BMZ 0.5.3（bmz）・ツールのビルド1
    席4（不明）  ツール同士の挨拶の前に出た
  接続       この記録は、部屋を出た時点でホストだったツールから届いた・public_relay・部屋 K7M2QX
             定員 4人・この記録の席 1
             部屋に入るまで 420 ms、往復 18〜310 ms（中央 24）
  部屋       21分00秒・配置 各自・選曲 rotate・ラウンド数 3
             この記録の人: 1P・配置 random
  ラウンド   2
    第1ラウンド  Sample Song  [7k・1234ノーツ]
      1位  席2  EX 2100/2468  BP 12  HARD
      2位  席1（この記録の人）  EX 2000/2468  BP 12  NORMAL
      3位  席3  EX 900/2468  BP 12  クリアなし  途中で出た
      開始のずれ 12 ms、同じ配置
      ※ プレイ中に、ほかの人が部屋を出た（member_left）
      ※ ほかの参加者の結果が届いていない（途中で出た人を除く）（final_missing_peer）
    第2ラウンド（見学）  Second Song  [7k・1234ノーツ]
      1位  席2  EX 2200/2468  BP 12  EX HARD
      2位  席3  EX 2100/2468  BP 12  FAILED
      手動で開始
  警告とエラー（1行）
    [warn] bms_battle::session: something odd

";
const EXPECTED_SHOW_DUEL: &str = "\
■ R-2DUELAAA  対戦の記録  <時刻> に受信
  対戦番号   0123456789abcdef
  作った側（BMZ）   ツール 0.5.3（ビルド1・windows x86_64）
             プレイヤー BMZ 0.5.3（bmz）
  入った側（OpenLR2-Battle）   プレイヤー OpenLR2-Battle 261101（lr2）・ツールのビルド1
  接続       この記録は部屋を作った側のツールから届いた・public_relay・部屋 AB2CDE
             部屋に入るまで 300 ms
  部屋       5分00秒・配置 各自・選曲 alternate・ラウンド数 3
             作った側（BMZ）: 1P・配置 random ／ 入った側（OpenLR2-Battle）: 2P・配置 s-random
  ラウンド   1
    第1ラウンド  Duel Song  [7k・1234ノーツ]
      作った側（BMZ） EX 2100/2468  BP 12 ／ 入った側（OpenLR2-Battle） EX 1900/2468  BP 12  → 作った側（BMZ）の勝ち
      開始のずれ 5 ms、同じ配置
      ※ 曲の途中でやめた（aborted）

";
