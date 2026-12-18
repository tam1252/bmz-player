//! `bms-battle reports pull` and `reports summary` (docs/battle-public-relay.md 9.2).

use crate::timeutil;
use anyhow::{Context, bail};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_tungstenite::tungstenite;

const ASK_TIMEOUT: Duration = Duration::from_secs(30);
const LIST_LIMIT: u64 = 500;

/// Arguments of `reports pull`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullOptions {
    /// `wss://HOST/admin`.
    pub server: String,
    /// File that holds the admin password (surrounding white space is ignored).
    pub token_file: PathBuf,
    /// Where the reports go (outside Git).
    pub out: PathBuf,
    /// How many recent days of the relay's operations log to fetch.
    pub relay_log_days: u32,
}

/// What a pull brought in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PullStats {
    pub reports: usize,
    pub relay_log_files: usize,
}

type Socket = crate::server::RelaySocket;

async fn ask(ws: &mut Socket, request: Value) -> anyhow::Result<Value> {
    ws.send(tungstenite::Message::Text(request.to_string())).await.context("send failed")?;
    let reply = tokio::time::timeout(ASK_TIMEOUT, async {
        loop {
            match ws.next().await {
                Some(Ok(tungstenite::Message::Text(text))) => return Ok(text),
                Some(Ok(tungstenite::Message::Ping(_) | tungstenite::Message::Pong(_))) => {}
                Some(Ok(_)) | None => bail!("the server closed the connection"),
                Some(Err(err)) => bail!("connection error: {err}"),
            }
        }
    })
    .await
    .context("the server did not answer in time")??;
    let value: Value = serde_json::from_str(&reply).context("the server sent a bad answer")?;
    if value.get("type").and_then(Value::as_str) == Some("error") {
        let code = value.get("code").and_then(Value::as_str).unwrap_or("error");
        bail!("{code}");
    }
    Ok(value)
}

fn date_of_item(item: &Value) -> String {
    item.get("date")
        .and_then(Value::as_str)
        .filter(|d| timeutil::parse_date(d).is_some())
        .map(str::to_string)
        .unwrap_or_else(|| {
            timeutil::date_string(item.get("received_at").and_then(Value::as_u64).unwrap_or(0))
        })
}

fn known_ids(index: &Path) -> HashSet<String> {
    std::fs::read_to_string(index)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|v| v.get("id").and_then(Value::as_str).map(str::to_string))
        .collect()
}

/// Fetches the reports after the saved cursor and the recent operations logs.
pub async fn pull(opts: &PullOptions) -> anyhow::Result<PullStats> {
    let token = std::fs::read_to_string(&opts.token_file)
        .with_context(|| format!("cannot read {}", opts.token_file.display()))?;
    let token = token.strip_prefix(crate::config::BOM).unwrap_or(&token).trim().to_string();
    if token.is_empty() {
        bail!("the token file is empty");
    }
    let mut ws = crate::server::connect_relay_within(&opts.server, Duration::from_secs(15))
        .await
        .context("cannot connect to the server")?;
    ws.send(tungstenite::Message::Text(json!({ "type": "auth", "token": token }).to_string()))
        .await
        .context("send failed")?;

    let reports_dir = opts.out.join("reports");
    std::fs::create_dir_all(&reports_dir)?;
    std::fs::create_dir_all(opts.out.join("relay"))?;
    let index_path = opts.out.join("index.jsonl");
    let cursor_path = opts.out.join(".cursor");
    let mut seen = known_ids(&index_path);
    let mut cursor = std::fs::read_to_string(&cursor_path)
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    let mut stats = PullStats::default();

    loop {
        let list = ask(&mut ws, json!({ "type": "list", "after": cursor, "limit": LIST_LIMIT }))
            .await
            .context("list")?;
        let items = list.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
        for item in &items {
            let Some(id) = item.get("id").and_then(Value::as_str) else { continue };
            if !seen.contains(id) {
                let got = ask(&mut ws, json!({ "type": "get", "id": id })).await;
                match got {
                    Ok(report) => {
                        let stored = report.get("item").cloned().unwrap_or(Value::Null);
                        let day = reports_dir.join(date_of_item(item));
                        std::fs::create_dir_all(&day)?;
                        std::fs::write(day.join(format!("{id}.json")), stored.to_string())?;
                        let mut index = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&index_path)?;
                        writeln!(index, "{item}")?;
                        seen.insert(id.to_string());
                        stats.reports += 1;
                    }
                    // Removed on the server in the meantime.
                    Err(err) if err.to_string() == "not_found" => {}
                    Err(err) => return Err(err.context("get")),
                }
            }
            cursor = Some(id.to_string());
            std::fs::write(&cursor_path, id)?;
        }
        if !list.get("more").and_then(Value::as_bool).unwrap_or(false) || items.is_empty() {
            break;
        }
    }

    let today = timeutil::days_of(timeutil::now_ms());
    for back in 0..i64::from(opts.relay_log_days) {
        let date = timeutil::date_of_days(today - back);
        if pull_relay_log(&mut ws, &opts.out.join("relay"), &date).await? {
            stats.relay_log_files += 1;
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), ws.close(None)).await;
    Ok(stats)
}

/// Appends what the local copy of one day's log lacks. False when the server has no log of it.
async fn pull_relay_log(ws: &mut Socket, dir: &Path, date: &str) -> anyhow::Result<bool> {
    let path = dir.join(format!("relay-{date}.jsonl"));
    let mut offset = std::fs::metadata(&path).map_or(0, |m| m.len());
    let mut fresh = offset == 0;
    loop {
        let reply = ask(ws, json!({ "type": "relay_log", "date": date, "offset": offset })).await;
        let reply = match reply {
            Ok(reply) => reply,
            Err(err) if err.to_string() == "not_found" => return Ok(false),
            // The local copy is longer than the server's: start again.
            Err(err) if err.to_string() == "bad_request" && offset > 0 => {
                offset = 0;
                fresh = true;
                continue;
            }
            Err(err) => return Err(err.context("relay_log")),
        };
        let data = reply.get("data").and_then(Value::as_str).unwrap_or("");
        let mut file = if fresh {
            std::fs::File::create(&path)?
        } else {
            std::fs::OpenOptions::new().append(true).open(&path)?
        };
        fresh = false;
        file.write_all(data.as_bytes())?;
        match reply.get("next").and_then(Value::as_u64) {
            Some(next) => offset = next,
            None => return Ok(true),
        }
    }
}

/// Prints the tables of `reports summary` to `out`.
pub fn summary(dir: &Path, since: Option<&str>, out: &mut dyn Write) -> anyhow::Result<()> {
    let since_days = match since {
        Some(text) => {
            Some(timeutil::parse_date(text).with_context(|| format!("invalid --since: {text}"))?)
        }
        None => None,
    };
    let text = std::fs::read_to_string(dir.join("index.jsonl"))
        .with_context(|| format!("cannot read {}", dir.join("index.jsonl").display()))?;
    let items: Vec<Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|item| {
            since_days.is_none_or(|since| {
                timeutil::days_of(item.get("received_at").and_then(Value::as_u64).unwrap_or(0))
                    >= since
            })
        })
        .collect();

    let mut by_build: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_engines: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_check: BTreeMap<String, usize> = BTreeMap::new();
    let mut manual: Vec<&Value> = Vec::new();
    for item in &items {
        let build =
            item.get("build").and_then(Value::as_u64).map_or("?".to_string(), |b| b.to_string());
        *by_build.entry(build).or_default() += 1;
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("?").to_string();
        *by_kind.entry(kind).or_default() += 1;
        let mut engines: Vec<String> = item
            .get("engines")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter().map(|e| e.as_str().unwrap_or("?").to_string()).collect::<Vec<_>>()
            })
            .unwrap_or_default();
        engines.sort();
        *by_engines.entry(engines.join(" + ")).or_default() += 1;
        for check in item.get("checks").and_then(Value::as_array).into_iter().flatten() {
            if let Some(check) = check.as_str() {
                *by_check.entry(check.to_string()).or_default() += 1;
            }
        }
        if item.get("kind").and_then(Value::as_str) == Some("manual") {
            manual.push(item);
        }
    }

    writeln!(out, "reports: {}", items.len())?;
    let table = |out: &mut dyn Write, title: &str, rows: &BTreeMap<String, usize>| {
        writeln!(out, "\n{title}")?;
        if rows.is_empty() {
            writeln!(out, "  (none)")?;
        }
        for (key, count) in rows {
            writeln!(out, "  {key:<28} {count:>6}")?;
        }
        std::io::Result::Ok(())
    };
    table(out, "by build", &by_build)?;
    table(out, "by kind", &by_kind)?;
    // The players of a record: two for a 1v1 room, everyone of the room for an arena room.
    table(out, "by engines", &by_engines)?;
    table(out, "by check", &by_check)?;
    writeln!(out, "\nmanual reports")?;
    if manual.is_empty() {
        writeln!(out, "  (none)")?;
    }
    for item in manual {
        let id = item.get("id").and_then(Value::as_str).unwrap_or("?");
        let at = item.get("received_at").and_then(Value::as_u64).unwrap_or(0);
        let date = date_of_item(item);
        let comment =
            std::fs::read_to_string(dir.join("reports").join(&date).join(format!("{id}.json")))
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| {
                    v.pointer("/report/comment").and_then(Value::as_str).map(str::to_string)
                })
                .unwrap_or_default();
        let comment: String =
            comment.chars().take(40).map(|c| if c.is_control() { ' ' } else { c }).collect();
        let when = timeutil::compact_datetime(at);
        writeln!(out, "  {id}  {when}  {comment}")?;
    }
    Ok(())
}
