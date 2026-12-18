//! B18 and B25 to B29 of docs/battle-arena.md section 15.8: the match record of an arena room
//! (schema 2, kind `arena_session`), its `checks` and the manual report. Several tools with fake
//! BMZ play through one public relay that stores the records; the test reads them back from the
//! relay's folder. Every wait has a timeout.

mod common;

use bms_battle::ServerHandle;
use bms_battle::logging::LogHub;
use bms_battle::relay::{self, PublicConfig, RelayConfig};
use bms_battle::server::{self, AppOptions};
use bms_battle_proto::{LinkEvent, PlayResult};
use common::arena::*;
use common::{FakeBmz, Ui};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(15);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bmz-arena-rec-{name}-{}-{:x}",
        std::process::id(),
        bms_battle::random_u64()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// A public relay that stores records, and the folders of the tools that use it.
struct Rig {
    relay: ServerHandle,
    data: PathBuf,
    url: String,
    dirs: Vec<PathBuf>,
}

impl Rig {
    async fn start(name: &str) -> Rig {
        let data = temp_dir(&format!("{name}-relay"));
        let (relay, _) = relay::start_public(
            "127.0.0.1:0".parse().expect("addr"),
            RelayConfig::default(),
            PublicConfig::new(data.clone()),
        )
        .await
        .expect("start public relay");
        let url = format!("ws://{}/room", relay.addr());
        Rig { relay, data, url, dirs: Vec::new() }
    }

    async fn finish(self, tools: Vec<Tool>) {
        finish_all(tools).await;
        self.relay.shutdown().await;
        for dir in self.dirs.iter().chain([&self.data]) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// A tool with a fake BMZ that announces `caps`, with the consent `reports`. `hub` keeps
    /// its log lines (for the report).
    async fn tool(
        &mut self,
        name: &str,
        caps: &[&str],
        reports: &str,
        hub: Option<Arc<LogHub>>,
    ) -> Tool {
        let dir = temp_dir(&format!("tool-{name}"));
        self.dirs.push(dir.clone());
        let mut options = AppOptions::new(0);
        options.public_relays = vec![self.url.clone()];
        options.app_dir = Some(dir);
        options.session.go_delay_ms = 300;
        // A player that said `aborted` is out after this (docs/battle.md 21.2).
        options.session.abort_settle = Duration::from_millis(300);
        options.embedded_relay_port = 0;
        options.tunnel_probe = false;
        options.config.tunnel = "off".to_string();
        options.config.reports = reports.to_string();
        options.config.name = name.to_string();
        options.config.auto_flow = false;
        options.log_hub = hub;
        let server = server::start_app(options).await.expect("start tool");
        let port = server.addr().port();
        let ui = Ui::connect(port).await;
        let mut bmz = FakeBmz::connect(port).await;
        bmz.engine = Some("bmz".to_string());
        bmz.set_caps(caps);
        bmz.open_select(Some(arena_chart())).await;
        Tool { name: name.to_string(), ui, bmz: Some(bmz), server, stats: None, sim_task: None }
    }
}

const PLAYER_CAPS: &[&str] = &["query_chart", "start_chart"];

/// The lines of `reports/index.jsonl`.
fn index_lines(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("reports").join("index.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Waits until the relay holds `n` records; returns `(index line, report)` of each.
async fn records(dir: &Path, n: usize) -> Vec<(Value, Value)> {
    let deadline = Instant::now() + WAIT;
    loop {
        let lines = index_lines(dir);
        if lines.len() >= n {
            return lines
                .into_iter()
                .map(|line| {
                    let id = line["id"].as_str().expect("id").to_string();
                    let date = line["date"].as_str().expect("date").to_string();
                    let path = dir.join("reports").join(date).join(format!("{id}.json"));
                    let text = std::fs::read_to_string(path).expect("stored report");
                    let stored: Value = serde_json::from_str(&text).expect("json");
                    (line, stored["report"].clone())
                })
                .collect();
        }
        assert!(
            Instant::now() < deadline,
            "only {} of {n} records arrived: {lines:?}",
            lines.len()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Every file below `dir` joined as text.
fn all_text(dir: &Path) -> String {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    out.push(path);
                }
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, &mut files);
    files
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The record of the tool at `seat`.
fn of_seat(records: &[(Value, Value)], seat: u64) -> &Value {
    &records
        .iter()
        .find(|(_, report)| report["connection"]["seat"] == seat)
        .unwrap_or_else(|| panic!("no record of seat {seat}"))
        .1
}

fn check_names(round: &Value) -> Vec<&str> {
    round["checks"].as_array().expect("checks").iter().filter_map(Value::as_str).collect()
}

fn player_of(round: &Value, seat: u64) -> &Value {
    by_seat(&round["players"], seat)
}

/// Creates the room of `tools` (the first is the host) and waits until all are in.
async fn open_room(tools: &mut [Tool], capacity: u8) -> String {
    let code = create_room(&mut tools[0], capacity).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(tools, tools.len()).await;
    code
}

/// The picker (`tools[0]`) proposes; the tools in `have` have the chart; the ones in `ready`
/// get ready. The fake BMZ of every tool in `tools` answers the query.
async fn propose_round(tools: &mut [Tool], picker: usize, have: &[bool], ready: usize) {
    wait_candidate(&mut tools[picker]).await;
    propose(&mut tools[picker]).await;
    for (tool, has) in tools.iter_mut().zip(have) {
        tool.fake().answer_query(*has).await;
    }
    wait_phase(tools, "confirm").await;
    ready_all(&mut tools[..ready]).await;
}

/// Starts and plays the chart on the fake BMZ of `tool`: `start_chart`, the judges, the result.
async fn play_full(tool: &mut Tool, codes: &[u8], clear: u8) {
    let bmz = tool.fake();
    bmz.accept_start().await;
    play_begin(bmz, 1, codes).await;
    play_end(bmz, 1, codes, clear).await;
}

async fn leave(tool: &mut Tool) {
    tool.ui.send(json!({"type": "leave_room"})).await;
}

// ----- B18, B25 -----------------------------------------------------------------------------------

/// The scores of the four players of B18 and B25: seat 2 first, seats 1 and 4 tie for second,
/// seat 3 last.
const CODES: [[u8; 4]; 4] = [[0, 0, 1, 0], [0, 0, 0, 0], [1, 1, 1, 1], [0, 0, 1, 0]];
const CLEARS: [u8; 4] = [5, 6, 5, 5];

/// Four tools play one round to its end. Returns the tools (still in the room).
async fn four_play_one_round(
    rig: &mut Rig,
    names: [&str; 4],
    hub: Option<Arc<LogHub>>,
) -> Vec<Tool> {
    let mut tools = vec![
        rig.tool(names[0], PLAYER_CAPS, "on", hub).await,
        rig.tool(names[1], PLAYER_CAPS, "on", None).await,
        rig.tool(names[2], PLAYER_CAPS, "on", None).await,
        rig.tool(names[3], PLAYER_CAPS, "on", None).await,
    ];
    open_room(&mut tools, 4).await;
    propose_round(&mut tools, 0, &[true; 4], 4).await;
    for (i, tool) in tools.iter_mut().enumerate() {
        play_full(tool, &CODES[i], CLEARS[i]).await;
    }
    wait_phase(&mut tools, "finished").await;
    tools
}

/// B18: leaving an arena room makes a record of `schema` 2 and kind `arena_session`, and no name
/// of the room is in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b18_the_arena_record_is_made_and_holds_no_name() {
    let mut rig = Rig::start("b18").await;
    let names = ["zxqalpha", "zxqbravo", "zxqcharlie", "zxqdelta"];
    let mut tools = four_play_one_round(&mut rig, names, None).await;
    for tool in tools.iter_mut() {
        leave(tool).await;
    }
    let got = records(&rig.data, 4).await;
    for (line, report) in &got {
        assert_eq!(report["schema"], 2, "{report}");
        assert_eq!(report["kind"], "arena_session", "{report}");
        assert_eq!(line["kind"], "arena_session", "{line}");
    }
    let stored = all_text(&rig.data.join("reports"));
    for name in names {
        assert!(!stored.contains(name), "the name {name} is in a stored record");
    }
    rig.finish(tools).await;
}

/// B25: four players, one round, then everyone leaves: the record has the shape of 15.1 with all
/// players by seat, the ranks and the winners of 13.6, and `me` on the own player only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b25_the_record_of_four_players_has_every_player_ranks_and_winners() {
    let mut rig = Rig::start("b25").await;
    let mut tools = four_play_one_round(&mut rig, ["p1", "p2", "p3", "p4"], None).await;
    // The ranks the tools showed at the end of the round (13.6).
    let shown: Vec<(u64, u64)> = round_players(&tools[0].ui.state)
        .iter()
        .map(|p| (p["seat"].as_u64().expect("seat"), p["rank"].as_u64().expect("rank")))
        .collect();
    assert_eq!(shown, vec![(1, 2), (2, 1), (3, 4), (4, 2)], "{}", tools[0].ui.state);

    // Seat 1 (the host) leaves first, then seat 4, seat 3 and seat 2: the role is the one at the
    // moment of leaving.
    for index in [0, 3, 2, 1] {
        leave(&mut tools[index]).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let got = records(&rig.data, 4).await;
    let session = got[0].1["session"].clone();
    for (seat, role) in [(1, "host"), (4, "guest"), (3, "guest"), (2, "host")] {
        let report = of_seat(&got, seat);
        assert_eq!(report["session"], session, "one battle number");
        assert_eq!(report["connection"]["role"], role, "role of seat {seat}: {report}");
        assert_eq!(report["connection"]["capacity"], 4);
        assert_eq!(report["player"]["engine"], "bmz");
        // The other three, by seat, with what their `hello` said.
        let peers: Vec<u64> = report["peers"]
            .as_array()
            .expect("peers")
            .iter()
            .map(|p| p["seat"].as_u64().expect("seat"))
            .collect();
        let others: Vec<u64> = (1..=4).filter(|s| *s != seat).collect();
        assert_eq!(peers, others, "{report}");
        for peer in report["peers"].as_array().expect("peers") {
            assert_eq!(peer["engine"], "bmz", "{report}");
            assert!(peer["build"].is_u64() && peer["version"].is_string(), "{report}");
        }

        let rounds = report["rounds"].as_array().expect("rounds");
        assert_eq!(rounds.len(), 1, "{report}");
        let round = &rounds[0];
        assert_eq!(round["number"], 1);
        assert_eq!(round["spectating"], false);
        let phases: Vec<&str> = round["phases"]
            .as_array()
            .expect("phases")
            .iter()
            .map(|p| p[0].as_str().expect("name"))
            .collect();
        assert_eq!(phases, ["proposed", "confirm", "countdown", "playing", "finished"]);
        let seats: Vec<u64> = round["players"]
            .as_array()
            .expect("players")
            .iter()
            .map(|p| p["seat"].as_u64().expect("seat"))
            .collect();
        assert_eq!(seats, [1, 2, 3, 4], "players by seat");
        for (seat_no, rank) in &shown {
            let player = player_of(round, *seat_no);
            assert_eq!(player["rank"], *rank, "rank of seat {seat_no}: {round}");
            assert_eq!(player["left"], false);
            assert_eq!(player["final"], true);
            assert_eq!(player["total_notes"], 4);
            assert_eq!(player["ex"], player["result_ex"], "{player}");
            assert_eq!(player["judge_events"], 4, "{player}");
        }
        assert_eq!(round["winners"], json!([2]), "{round}");
        // `me` is on the own player and on nobody else.
        for player in round["players"].as_array().expect("players") {
            assert_eq!(player.get("me").is_some(), player["seat"] == seat, "{player}");
            if player["seat"] == seat {
                assert_eq!(player["me"], true);
            }
        }
        assert_eq!(player_of(round, 2)["clear"], "hard");
        assert_eq!(player_of(round, 3)["clear"], "normal");
        assert_eq!(player_of(round, 1)["counts"], json!([3, 1, 0, 0, 0, 0]));
        assert_eq!(round["same_layout"], true, "{round}");
        assert_eq!(check_names(round), Vec::<&str>::new(), "{round}");
    }
    rig.finish(tools).await;
}

// ----- B26, B27 -------------------------------------------------------------------------------------

struct Scenario {
    tools: Vec<Tool>,
    /// The tool that left in the middle of the play (seat 3).
    leaver: Tool,
}

/// Seats 1 to 3 play, seat 4 has no chart and watches. Seat 3 leaves in the middle of the play
/// and a new tool takes its seat after the round. Returns the tools still in the room (seats 1,
/// 2, 4 and the new seat 3) and the one that left.
async fn spectator_and_leaver(
    rig: &mut Rig,
    names: [&str; 5],
    hub: Option<Arc<LogHub>>,
) -> Scenario {
    let mut tools = vec![
        rig.tool(names[0], PLAYER_CAPS, "on", hub).await,
        rig.tool(names[1], PLAYER_CAPS, "on", None).await,
        rig.tool(names[2], PLAYER_CAPS, "on", None).await,
        rig.tool(names[3], &["query_chart"], "on", None).await,
    ];
    let code = open_room(&mut tools, 4).await;
    propose_round(&mut tools, 0, &[true, true, true, false], 3).await;
    // Seats 1 to 3 start; seat 3 leaves with part of its play done.
    for tool in tools.iter_mut().take(3) {
        let bmz = tool.fake();
        bmz.accept_start().await;
        play_begin(bmz, 1, &[0, 0, 1, 0]).await;
    }
    let mut leaver = tools.remove(2);
    leave(&mut leaver).await;
    wait_party(&mut tools, 3).await;
    for tool in tools.iter_mut().take(2) {
        play_end(tool.fake(), 1, &[0, 0, 1, 0], 5).await;
    }
    wait_phase(&mut tools, "finished").await;

    // A new tool takes the seat that is free (seat 3) after the round.
    let mut newcomer = rig.tool(names[4], PLAYER_CAPS, "on", None).await;
    join_room(&mut newcomer, &code).await;
    assert_eq!(my_seat(&newcomer.ui.state), 3, "the free seat is taken: {}", newcomer.ui.state);
    tools.push(newcomer);
    wait_party(&mut tools, 4).await;
    Scenario { tools, leaver }
}

/// B26: a round watched by the own tool is `spectating` and has no own player; a player that
/// left in the middle has `left`; a second person on the same seat is another entry of `peers`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b26_spectated_round_leaver_and_seat_reuse() {
    let mut rig = Rig::start("b26").await;
    let Scenario { mut tools, leaver } =
        spectator_and_leaver(&mut rig, ["p1", "p2", "p3", "p4", "p5"], None).await;
    for tool in tools.iter_mut() {
        leave(tool).await;
    }
    // The records of seats 1, 2, 4 and the leaver. The newcomer saw no round: nothing to send.
    let got = records(&rig.data, 4).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(index_lines(&rig.data).len(), 4, "the newcomer sends no record");

    // The spectator (seat 4).
    let watcher = of_seat(&got, 4);
    let round = &watcher["rounds"][0];
    assert_eq!(round["spectating"], true, "{round}");
    let seats: Vec<u64> = round["players"]
        .as_array()
        .expect("players")
        .iter()
        .map(|p| p["seat"].as_u64().expect("seat"))
        .collect();
    assert_eq!(seats, [1, 2, 3], "{round}");
    assert!(round["players"].as_array().expect("players").iter().all(|p| p.get("me").is_none()));
    let checks = check_names(round);
    assert!(
        !checks.contains(&"final_missing_me") && !checks.contains(&"result_mismatch"),
        "{checks:?}"
    );
    assert!(checks.contains(&"member_left"), "{checks:?}");
    // Two people used seat 3, in the order they came.
    let peers: Vec<u64> = watcher["peers"]
        .as_array()
        .expect("peers")
        .iter()
        .map(|p| p["seat"].as_u64().expect("seat"))
        .collect();
    assert_eq!(peers, [1, 2, 3, 3], "{watcher}");
    assert!(
        watcher["peers"][2]["version"].is_string() && watcher["peers"][3]["version"].is_string()
    );

    // A player: seat 3 left in the middle of the play.
    let host = of_seat(&got, 1);
    let round = &host["rounds"][0];
    assert_eq!(round["spectating"], false);
    assert_eq!(player_of(round, 3)["left"], true, "{round}");
    assert_eq!(player_of(round, 1)["left"], false);
    assert_eq!(player_of(round, 2)["left"], false);
    assert_eq!(round["players"].as_array().expect("players").len(), 3);
    // The seat that left has fewer judgements: it ranks below the two that played to the end.
    assert_eq!(player_of(round, 3)["final"], true);
    let checks = check_names(round);
    assert!(checks.contains(&"member_left"), "{checks:?}");
    assert!(
        !checks.contains(&"final_missing_peer"),
        "a player that left is not missing: {checks:?}"
    );
    finish_all(tools).await;
    rig.finish(vec![leaver]).await;
}

/// B27: no name of the room is in a record or in its `log`, also not the name of a player that
/// left or of one that came after the round; a log line with the names keeps its place.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b27_no_name_of_anyone_in_the_room_is_in_the_record_or_its_log() {
    let mut rig = Rig::start("b27").await;
    let names = ["zxqone", "zxqtwo", "zxqthree", "zxqfour", "zxqfive"];
    let hub = LogHub::new(None);
    let mut s = spectator_and_leaver(&mut rig, names, Some(hub.clone())).await;
    // A log line that holds every name, written while the room is still open (the leaver's seat
    // is already free, and the newcomer is in).
    tracing::subscriber::with_default(hub.subscriber(), || {
        tracing::warn!(
            target: "bms_battle::session",
            "met {} {} {} {} {}",
            names[0], names[1], names[2], names[3], names[4]
        );
    });
    for tool in s.tools.iter_mut() {
        leave(tool).await;
    }
    let got = records(&rig.data, 4).await;
    let stored = all_text(&rig.data.join("reports"));
    for name in names {
        assert!(!stored.contains(name), "the name {name} is in a stored record");
    }
    assert!(stored.contains("<name>"), "the log line keeps its place with the names hidden");
    let host = of_seat(&got, 1);
    let line = host["log"]
        .as_array()
        .expect("log")
        .iter()
        .find(|l| l["msg"].as_str().is_some_and(|m| m.starts_with("met ")))
        .unwrap_or_else(|| panic!("the log line is in the record: {host}"));
    assert_eq!(line["msg"], "met <name> <name> <name> <name> <name>");
    finish_all(s.tools).await;
    rig.finish(vec![s.leaver]).await;
}

// ----- B28 -----------------------------------------------------------------------------------------------

/// B28: `total_notes_mismatch` (two players have charts of different size), `member_left` (the
/// third leaves in the middle) and no `start_gap` without a held start.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b28_total_notes_mismatch_and_member_left() {
    let mut rig = Rig::start("b28a").await;
    let mut tools = vec![
        rig.tool("p1", PLAYER_CAPS, "on", None).await,
        rig.tool("p2", PLAYER_CAPS, "on", None).await,
        rig.tool("p3", PLAYER_CAPS, "on", None).await,
    ];
    open_room(&mut tools, 3).await;
    propose_round(&mut tools, 0, &[true; 3], 3).await;
    let short = [0, 0, 1, 0];
    let long = [0, 0, 1, 0, 1];
    for (tool, codes) in tools.iter_mut().zip([&short[..], &long[..], &short[..]]) {
        let bmz = tool.fake();
        bmz.accept_start().await;
        play_begin(bmz, 1, codes).await;
    }
    leave(&mut tools[2]).await;
    tools[0]
        .ui
        .wait_for_within(LONG, "seat 3 gone", |s| {
            s["room"]["members"].as_array().is_some_and(|m| m.len() == 2)
        })
        .await;
    play_end(tools[0].fake(), 1, &short, 5).await;
    play_end(tools[1].fake(), 1, &long, 5).await;
    let mut rest: Vec<Tool> = tools.drain(..2).collect();
    wait_phase(&mut rest, "finished").await;
    for tool in rest.iter_mut() {
        leave(tool).await;
    }
    let got = records(&rig.data, 3).await;
    let round = &of_seat(&got, 1)["rounds"][0];
    let checks = check_names(round);
    assert!(checks.contains(&"total_notes_mismatch"), "{checks:?}");
    assert!(checks.contains(&"member_left"), "{checks:?}");
    assert!(!checks.contains(&"start_gap") && !checks.contains(&"aborted"), "{checks:?}");
    assert_eq!(round["rule_notes"], json!(["total_notes"]), "{round}");
    assert_eq!(round["same_layout"], false, "{round}");
    finish_all(tools).await;
    rig.finish(rest).await;
}

/// B28: `aborted` and `final_missing_peer` (a player quits before its result and stays in the
/// room), `final_missing_me` for that player, and none of the own marks for a spectator.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b28_aborted_and_final_missing_and_the_spectator_has_no_own_marks() {
    let mut rig = Rig::start("b28b").await;
    let mut tools = vec![
        rig.tool("p1", PLAYER_CAPS, "on", None).await,
        rig.tool("p2", PLAYER_CAPS, "on", None).await,
        rig.tool("p3", PLAYER_CAPS, "on", None).await,
        rig.tool("p4", &["query_chart"], "on", None).await,
    ];
    open_room(&mut tools, 4).await;
    propose_round(&mut tools, 0, &[true, true, true, false], 3).await;
    let codes = [0, 0, 1, 0];
    for tool in tools.iter_mut().take(3) {
        let bmz = tool.fake();
        bmz.accept_start().await;
        play_begin(bmz, 1, &codes).await;
    }
    // Seat 3 quits: its player says `aborted` and sends no result.
    tools[2].fake().send(&LinkEvent::PlayEnd { play_id: 1, reason: "aborted".to_string() }).await;
    for tool in tools.iter_mut().take(2) {
        play_end(tool.fake(), 1, &codes, 5).await;
    }
    wait_phase(&mut tools, "finished").await;
    for tool in tools.iter_mut() {
        leave(tool).await;
    }
    let got = records(&rig.data, 4).await;

    let round = &of_seat(&got, 1)["rounds"][0];
    let checks = check_names(round);
    assert!(checks.contains(&"aborted") && checks.contains(&"final_missing_peer"), "{checks:?}");
    assert!(
        !checks.contains(&"final_missing_me") && !checks.contains(&"member_left"),
        "{checks:?}"
    );
    let quitter = player_of(round, 3);
    assert_eq!(quitter["left"], false, "quitting is not leaving the room: {quitter}");
    assert_eq!(quitter["final"], true);
    assert!(quitter["result_ex"].is_null() && quitter["clear"].is_null(), "{quitter}");

    let own = check_names(&of_seat(&got, 3)["rounds"][0]);
    assert!(own.contains(&"aborted") && own.contains(&"final_missing_me"), "{own:?}");
    assert!(!own.contains(&"final_missing_peer"), "{own:?}");

    let watcher = &of_seat(&got, 4)["rounds"][0];
    assert_eq!(watcher["spectating"], true);
    let checks = check_names(watcher);
    assert!(checks.contains(&"aborted") && checks.contains(&"final_missing_peer"), "{checks:?}");
    assert!(!checks.contains(&"final_missing_me"), "{checks:?}");
    assert!(!checks.contains(&"result_mismatch"), "{checks:?}");
    rig.finish(tools).await;
}

/// B28: `start_gap` is set only for a round with a held start whose `play_start` are more than
/// 500 ms apart: round 1 starts together (no mark), round 2 is 700 ms apart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b28_start_gap_only_over_500_ms_in_a_held_start() {
    let mut rig = Rig::start("b28c").await;
    let caps = ["query_chart", "start_chart", "start_hold"];
    let mut tools = vec![
        rig.tool("p1", &caps, "on", None).await,
        rig.tool("p2", &caps, "on", None).await,
        rig.tool("p3", &caps, "on", None).await,
    ];
    open_room(&mut tools, 3).await;
    let codes = [0, 0, 1, 0];

    // Round 1: everyone starts at once.
    propose_round(&mut tools, 0, &[true; 3], 3).await;
    for tool in tools.iter_mut() {
        let start = tool.fake().accept_start().await;
        assert_eq!(start["hold"], true, "a held start is used: {start}");
    }
    for tool in tools.iter_mut() {
        play_begin(tool.fake(), 1, &codes).await;
    }
    for tool in tools.iter_mut() {
        play_end(tool.fake(), 1, &codes, 5).await;
    }
    wait_phase(&mut tools, "finished").await;
    next_round_all(&mut tools).await;
    wait_phase(&mut tools, "idle").await;

    // Round 2 (seat 2 picks): seat 1 starts first, the others 700 ms later.
    propose_round(&mut tools, 1, &[true; 3], 3).await;
    for tool in tools.iter_mut() {
        tool.fake().accept_start().await;
    }
    play_begin(tools[0].fake(), 2, &codes).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    for tool in tools.iter_mut().skip(1) {
        play_begin(tool.fake(), 2, &codes).await;
    }
    for tool in tools.iter_mut() {
        play_end(tool.fake(), 2, &codes, 5).await;
    }
    wait_phase(&mut tools, "finished").await;
    for tool in tools.iter_mut() {
        leave(tool).await;
    }
    let got = records(&rig.data, 3).await;
    let rounds = of_seat(&got, 1)["rounds"].as_array().expect("rounds").clone();
    assert_eq!(rounds.len(), 2);
    let gap1 = rounds[0]["start_gap_ms"].as_u64().expect("gap of round 1");
    let gap2 = rounds[1]["start_gap_ms"].as_u64().expect("gap of round 2");
    assert!(gap1 < 500 && gap2 >= 650, "gaps {gap1} and {gap2}");
    assert!(!check_names(&rounds[0]).contains(&"start_gap"), "{}", rounds[0]);
    assert!(check_names(&rounds[1]).contains(&"start_gap"), "{}", rounds[1]);
    rig.finish(tools).await;
}

/// B28 (the rest of the marks that a fake BMZ can make): `bad_link_message`, `result_mismatch`,
/// `link_dropped`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b28_bad_link_message_result_mismatch_and_link_dropped() {
    let mut rig = Rig::start("b28d").await;
    let mut tools = vec![
        rig.tool("p1", PLAYER_CAPS, "on", None).await,
        rig.tool("p2", PLAYER_CAPS, "on", None).await,
        rig.tool("p3", PLAYER_CAPS, "on", None).await,
    ];
    open_room(&mut tools, 3).await;
    propose_round(&mut tools, 0, &[true; 3], 3).await;
    let codes = [0, 0, 1, 0];
    for tool in tools.iter_mut() {
        let bmz = tool.fake();
        bmz.accept_start().await;
        play_begin(bmz, 1, &codes).await;
    }
    // Seat 3's player goes away in the middle of the play.
    drop(tools[2].bmz.take());
    // Seat 1's player sends a frame that is not JSON, then a result that is not what it played.
    let bmz = tools[0].fake();
    bmz.send_raw("this is not json").await;
    bmz.send(&LinkEvent::PlayEnd { play_id: 1, reason: "finished".to_string() }).await;
    bmz.send(&LinkEvent::Result(PlayResult {
        play_id: 1,
        ex: ex_of_codes(&codes) + 3,
        max_combo: 4,
        bp: 0,
        counts: [3, 1, 0, 0, 0, 0],
        clear: 5,
        gauge: 60.0,
        score_rate: 50.0,
    }))
    .await;
    play_end(tools[1].fake(), 1, &codes, 5).await;
    wait_phase(&mut tools, "finished").await;
    for tool in tools.iter_mut() {
        leave(tool).await;
    }
    let got = records(&rig.data, 3).await;
    let host = check_names(&of_seat(&got, 1)["rounds"][0]).into_iter().collect::<Vec<_>>();
    assert!(host.contains(&"bad_link_message") && host.contains(&"result_mismatch"), "{host:?}");
    assert!(!host.contains(&"link_dropped"), "{host:?}");
    let dropped = check_names(&of_seat(&got, 3)["rounds"][0]);
    assert!(dropped.contains(&"link_dropped") && dropped.contains(&"aborted"), "{dropped:?}");
    assert_eq!(of_seat(&got, 3)["connection"]["link_drops"], 1);
    rig.finish(tools).await;
}

// ----- B29 -----------------------------------------------------------------------------------------------

/// B29: "report a problem" in an arena room (and right after leaving it) sends a `manual` report
/// of `schema` 2 with the fields of 7.5 and the room of 15.1.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b29_a_manual_report_from_an_arena_room_has_schema_2_and_the_manual_fields() {
    let mut rig = Rig::start("b29").await;
    // The consent is "off": nothing is sent by itself, only what the user sends.
    let mut tools = vec![
        rig.tool("p1", PLAYER_CAPS, "off", None).await,
        rig.tool("p2", PLAYER_CAPS, "off", None).await,
        rig.tool("p3", PLAYER_CAPS, "off", None).await,
    ];
    open_room(&mut tools, 3).await;
    propose_round(&mut tools, 0, &[true; 3], 3).await;
    for tool in tools.iter_mut() {
        play_full(tool, &[0, 0, 1, 0], 5).await;
    }
    wait_phase(&mut tools, "finished").await;

    // In the room.
    tools[1]
        .ui
        .send(json!({"type": "send_report", "comment": "in the room", "contact": "someone"}))
        .await;
    let state = tools[1]
        .ui
        .wait_for_within(LONG, "sent", |s| s["reports"]["manual"]["state"] == "sent")
        .await;
    let first_id = state["reports"]["manual"]["id"].as_str().expect("report number").to_string();
    // Right after leaving it (the last room was an arena).
    leave(&mut tools[1]).await;
    tools[1].ui.wait_for("left", |s| s["room"].is_null()).await;
    tools[1]
        .ui
        .send(json!({"type": "send_report", "comment": "after the room", "contact": ""}))
        .await;
    tools[1]
        .ui
        .wait_for_within(LONG, "sent again", |s| {
            s["reports"]["manual"]["state"] == "sent"
                && s["reports"]["manual"]["id"].as_str().is_some_and(|id| id != first_id)
        })
        .await;
    let got = records(&rig.data, 2).await;
    assert_eq!(got.len(), 2, "only the two reports of the user were sent");
    let manual: Vec<&(Value, Value)> = got.iter().collect();
    for (line, report) in manual.iter().map(|(l, r)| (l, r)) {
        assert_eq!(line["kind"], "manual", "{line}");
        assert_eq!(line["capacity"], 3, "{line}");
        assert_eq!(line["engines"], json!(["bmz", "bmz", "bmz"]), "{line}");
        assert_eq!(report["schema"], 2, "{report}");
        assert_eq!(report["kind"], "manual", "{report}");
        assert_eq!(report["connection"]["capacity"], 3);
        assert_eq!(report["connection"]["seat"], 2);
        assert_eq!(report["rounds"].as_array().expect("rounds").len(), 1, "{report}");
        assert!(report["debug_log"].is_array() && report["log"].is_array(), "{report}");
        assert!(report["trace"]["link"].is_array() && report["trace"]["peer"].is_array());
        assert!(report["comment"].is_string() && report["contact"].is_string());
        assert!(report["peers"].as_array().is_some_and(|p| p.len() == 2), "{report}");
        // The trace has the kind and the size of a message, never a seat of the other side.
        let peer_rows = report["trace"]["peer"].as_array().expect("trace");
        assert!(
            !peer_rows.is_empty()
                && peer_rows.iter().all(|row| row.as_array().is_some_and(|r| r.len() == 4))
        );
    }
    let comments: Vec<&str> = got.iter().filter_map(|(_, r)| r["comment"].as_str()).collect();
    assert!(
        comments.contains(&"in the room") && comments.contains(&"after the room"),
        "{comments:?}"
    );
    rig.finish(tools).await;
}
