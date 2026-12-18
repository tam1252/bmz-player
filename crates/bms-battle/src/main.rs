//! bms-battle: remote battle tool for BMZ Player (see `docs/battle.md`).

#![forbid(unsafe_code)]

use bms_battle::config::Config;
use bms_battle::logging::{LOG_FILE_NAME, LogHub};
use bms_battle::relay::{self, PublicConfig, RelayConfig};
use bms_battle::reports_cli::{self, PullOptions};
use bms_battle::server::{self, AppOptions};
use bms_battle::sim::{self, SimOptions};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const USAGE: &str = "\
bms-battle - remote battle tool for BMZ Player

USAGE:
    bms-battle [--no-open] [--port PORT] [--config PATH]
               [--tunnel-command PATH [--tunnel-arg ARG]...] [--embedded-relay-port PORT] [--no-tunnel-probe] [--auto-ready]
               [--public-relay URL]...
    bms-battle relay --bind ADDR [--public] [--data-dir DIR] [--client-ip-header NAME] [--info-file PATH]
                     [--max-conns N] [--max-rooms N] [--max-out-kib-per-sec N] [--admin-local-only]
    bms-battle reports pull --server wss://HOST/admin --token-file PATH --out DIR [--relay-log-days N]
    bms-battle reports summary --dir DIR [--since YYYY-MM-DD]
    bms-battle sim --port PORT [--name NAME] [--skill 0.0..1.0] [--song-secs SECS] [--chart 0..2]
                       [--start-delay-secs SECS] [--no-start-hold]
                       [--engine NAME] [--caps LIST] [--start-after-ms MS]
                       [--side 1p|2p] [--arrange NAME] [--follow]

COMMANDS:
    (none)    Start the local server and open the UI in the default browser
    relay     Start the relay server (default bind 0.0.0.0:39080)
    reports   Developer: fetch the reports collected by a public relay, or summarise them
    sim       Development only: simulated BMZ player connecting to the link

OPTIONS:
    --no-open     Do not open the browser
    --port PORT   Local server port (default: bms-battle.json, then 39079)
    --config PATH Settings file (default: bms-battle.json next to the executable)
    --bind ADDR   Relay bind address
    --public      Relay: run as a public relay (limits, operations log, /info, /report; needs
                  --data-dir; /admin is on when BMZ_BATTLE_ADMIN_TOKEN has 32 characters or more)
    --data-dir DIR           Relay --public: where relay/ and reports/ are kept
    --client-ip-header NAME  Relay --public: read the client address from this HTTP header
                             (e.g. Fly-Client-IP; the last comma separated value is used)
    --info-file PATH         Relay --public: JSON with min_build, latest_build, download_url and
                             notice (read again every 60 seconds)
    --max-conns N            Relay --public: connections of the whole server (default 5000)
    --max-rooms N            Relay --public: rooms of the whole server (default 2000)
    --max-out-kib-per-sec N  Relay --public: KiB per second the whole server may deliver, counted
                             per recipient (default 4096)
    --admin-local-only       Relay --public: /admin answers 404 to requests that carry the
                             --client-ip-header header (they came through the tunnel); needs
                             --client-ip-header
    --public-relay URL       Development only: public relay of this run, replacing the built-in
                             list (repeatable; wss://HOST/room)
    --server URL  reports pull: wss://HOST/admin of the public relay
    --token-file PATH  reports pull: file holding the admin password
    --out DIR     reports pull: where the reports are stored (keep it out of Git)
    --relay-log-days N  reports pull: days of the operations log to fetch (default 3)
    --dir DIR     reports summary: the folder written by reports pull
    --since DATE  reports summary: only reports received on or after DATE (YYYY-MM-DD)
    --tunnel-command PATH      Development only: tunnel program to use instead of cloudflared
    --tunnel-arg ARG           Development only: argument for --tunnel-command (repeatable;
                               {port} is replaced by the embedded relay's port)
    --auto-ready               Development only: send ready at Confirm and next-round after a
                               finished round automatically (for a one-person test partner)
    --no-tunnel-probe          Development only: do not probe the tunnel address before
                               announcing it (for stand-in tunnel commands)
    --embedded-relay-port PORT Development only: port of the embedded relay (default 39080;
                               0 picks a free port)
    --name NAME   Simulated player name
    --skill F     Simulated player skill, 0.0 to 1.0
    --song-secs S Length of the simulated song in seconds (default 60)
    --chart N     Which of the three simulated charts to select (default 0)
    --start-delay-secs S  Simulated load time from start_chart to play_start (default 1.5)
    --no-start-hold       Do not advertise start_hold (legacy start)
    --engine NAME         Simulated player engine in the hello: bmz or lr2 (default bmz; lr2 also
                          numbers the notes differently and advertises no arm_seed. Every
                          engine advertises arm_lr2 and arm_lr2_srandom and then lays its notes
                          out by the lr2_seed of an arm; lr2 advertises no options)
    --caps LIST           Capabilities to advertise, comma separated (default: all; none sends
                          only the required messages and starts the play by itself)
    --start-after-ms MS   With no start_chart: time from start-up (and from the end of a play)
                          to the self-started play (default 8000)
    --side SIDE           Put the tool on this side, 1p or 2p (sent as set_config over /ui;
                          the tool saves it in its settings file)
    --arrange NAME        Arrangement option the simulated profile has selected (sent as
                          options; e.g. random, s-random)
    --follow              Judge in step with the first other player of the room (the one with the
                          smallest seat; in a 1v1 the opponent), read from the tool's /ui, so that
                          the score moves with a real player's notes
    -h, --help    Print this help
";

/// Parsed command line.
#[derive(Debug, PartialEq)]
enum Command {
    Help,
    Local {
        no_open: bool,
        port: Option<u16>,
        config: Option<PathBuf>,
        tunnel_command: Option<PathBuf>,
        tunnel_args: Vec<String>,
        embedded_relay_port: Option<u16>,
        no_tunnel_probe: bool,
        auto_ready: bool,
        public_relays: Vec<String>,
    },
    Relay {
        bind: String,
        public: bool,
        data_dir: Option<PathBuf>,
        client_ip_header: Option<String>,
        info_file: Option<PathBuf>,
        max_conns: Option<usize>,
        max_rooms: Option<usize>,
        max_out_kib_per_sec: Option<u64>,
        admin_local_only: bool,
    },
    ReportsPull(PullOptions),
    ReportsSummary {
        dir: PathBuf,
        since: Option<String>,
    },
    Sim {
        port: u16,
        name: Option<String>,
        skill: f32,
        song_secs: f64,
        chart: usize,
        start_delay_secs: f64,
        start_hold: bool,
        engine: String,
        caps: Option<Vec<String>>,
        start_after_ms: u64,
        side: Option<String>,
        arrange: Option<String>,
        follow: bool,
    },
}

/// A decimal integer of 1 or more (digits only).
fn positive<T: std::str::FromStr + PartialEq + From<u8>>(
    flag: &str,
    text: &str,
) -> Result<T, String> {
    text.parse::<T>()
        .ok()
        .filter(|n| *n != T::from(0) && text.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| format!("invalid {flag} (an integer of 1 or more)"))
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let (sub, rest) = match args.first().map(String::as_str) {
        Some("relay") => ("relay", &args[1..]),
        Some("sim") => ("sim", &args[1..]),
        Some("reports") => match args.get(1).map(String::as_str) {
            Some("pull") => ("pull", &args[2..]),
            Some("summary") => ("summary", &args[2..]),
            _ => return Err("reports needs pull or summary".to_string()),
        },
        _ => ("local", args),
    };
    let mut public_relays: Vec<String> = Vec::new();
    let mut public = false;
    let mut data_dir: Option<PathBuf> = None;
    let mut client_ip_header: Option<String> = None;
    let mut info_file: Option<PathBuf> = None;
    let mut max_conns: Option<usize> = None;
    let mut max_rooms: Option<usize> = None;
    let mut max_out_kib_per_sec: Option<u64> = None;
    let mut admin_local_only = false;
    let mut server_url: Option<String> = None;
    let mut token_file: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut relay_log_days = 3_u32;
    let mut summary_dir: Option<PathBuf> = None;
    let mut since: Option<String> = None;
    let mut no_open = false;
    let mut port: Option<u16> = None;
    let mut config = None;
    let mut tunnel_command = None;
    let mut tunnel_args = Vec::new();
    let mut no_tunnel_probe = false;
    let mut auto_ready = false;
    let mut embedded_relay_port: Option<u16> = None;
    let mut song_secs = 60.0_f64;
    let mut chart = 0_usize;
    let mut start_delay_secs = 1.5_f64;
    let mut start_hold = true;
    let mut engine = "bmz".to_string();
    let mut caps: Option<Vec<String>> = None;
    let mut start_after_ms = 8000_u64;
    let mut side: Option<String> = None;
    let mut arrange: Option<String> = None;
    let mut follow = false;
    let mut bind = format!("0.0.0.0:{}", bms_battle_proto::DEFAULT_RELAY_PORT);
    let mut name = None;
    let mut skill = 0.8_f32;
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        let mut value =
            |flag: &str| iter.next().cloned().ok_or_else(|| format!("{flag} requires a value"));
        match (sub, arg.as_str()) {
            (_, "-h" | "--help") => return Ok(Command::Help),
            ("local", "--no-open") => no_open = true,
            ("local" | "sim", "--port") => {
                port = Some(value("--port")?.parse().map_err(|_| "invalid --port".to_string())?);
            }
            ("local", "--config") => config = Some(PathBuf::from(value("--config")?)),
            ("local", "--tunnel-command") => {
                tunnel_command = Some(PathBuf::from(value("--tunnel-command")?));
            }
            ("local", "--no-tunnel-probe") => no_tunnel_probe = true,
            ("local", "--auto-ready") => auto_ready = true,
            ("local", "--tunnel-arg") => tunnel_args.push(value("--tunnel-arg")?),
            ("local", "--embedded-relay-port") => {
                embedded_relay_port = Some(
                    value("--embedded-relay-port")?
                        .parse()
                        .map_err(|_| "invalid --embedded-relay-port".to_string())?,
                );
            }
            ("sim", "--song-secs") => {
                song_secs = value("--song-secs")?
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite() && (0.5..=3600.0).contains(v))
                    .ok_or_else(|| "invalid --song-secs".to_string())?;
            }
            ("sim", "--chart") => {
                chart = value("--chart")?
                    .parse::<usize>()
                    .ok()
                    .filter(|v| *v < 3)
                    .ok_or_else(|| "invalid --chart".to_string())?;
            }
            ("sim", "--start-delay-secs") => {
                start_delay_secs = value("--start-delay-secs")?
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite() && (0.0..=600.0).contains(v))
                    .ok_or_else(|| "invalid --start-delay-secs".to_string())?;
            }
            ("sim", "--no-start-hold") => start_hold = false,
            ("sim", "--follow") => follow = true,
            ("sim", "--engine") => engine = value("--engine")?,
            ("sim", "--caps") => {
                let list = value("--caps")?;
                caps = Some(
                    list.split(',')
                        .map(str::trim)
                        .filter(|name| !name.is_empty() && *name != "none")
                        .map(str::to_string)
                        .collect(),
                );
            }
            ("sim", "--start-after-ms") => {
                start_after_ms = value("--start-after-ms")?
                    .parse::<u64>()
                    .map_err(|_| "invalid --start-after-ms".to_string())?;
            }
            ("sim", "--side") => {
                let given = value("--side")?.to_ascii_lowercase();
                if given != "1p" && given != "2p" {
                    return Err("invalid --side (1p or 2p)".to_string());
                }
                side = Some(given);
            }
            ("sim", "--arrange") => arrange = Some(value("--arrange")?.to_ascii_lowercase()),
            ("relay", "--bind") => bind = value("--bind")?,
            ("relay", "--public") => public = true,
            ("relay", "--data-dir") => data_dir = Some(PathBuf::from(value("--data-dir")?)),
            ("relay", "--client-ip-header") => {
                client_ip_header = Some(value("--client-ip-header")?);
            }
            ("relay", "--info-file") => info_file = Some(PathBuf::from(value("--info-file")?)),
            ("relay", "--max-conns") => {
                max_conns = Some(positive::<usize>("--max-conns", &value("--max-conns")?)?);
            }
            ("relay", "--max-rooms") => {
                max_rooms = Some(positive::<usize>("--max-rooms", &value("--max-rooms")?)?);
            }
            ("relay", "--max-out-kib-per-sec") => {
                let flag = "--max-out-kib-per-sec";
                let kib = positive::<u64>(flag, &value(flag)?)?;
                // The server-wide bucket holds 30 seconds of it, in bytes.
                if kib.checked_mul(1024 * 30).is_none() {
                    return Err(format!("invalid {flag}"));
                }
                max_out_kib_per_sec = Some(kib);
            }
            ("relay", "--admin-local-only") => admin_local_only = true,
            ("local", "--public-relay") => public_relays.push(value("--public-relay")?),
            ("pull", "--server") => server_url = Some(value("--server")?),
            ("pull", "--token-file") => token_file = Some(PathBuf::from(value("--token-file")?)),
            ("pull", "--out") => out_dir = Some(PathBuf::from(value("--out")?)),
            ("pull", "--relay-log-days") => {
                relay_log_days = value("--relay-log-days")?
                    .parse()
                    .map_err(|_| "invalid --relay-log-days".to_string())?;
            }
            ("summary", "--dir") => summary_dir = Some(PathBuf::from(value("--dir")?)),
            ("summary", "--since") => since = Some(value("--since")?),
            ("sim", "--name") => name = Some(value("--name")?),
            ("sim", "--skill") => {
                skill = value("--skill")?
                    .parse::<f32>()
                    .ok()
                    .filter(|v| (0.0..=1.0).contains(v))
                    .ok_or_else(|| "invalid --skill".to_string())?;
            }
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    if sub == "relay" {
        if public && data_dir.is_none() {
            return Err("--public needs --data-dir".to_string());
        }
        if !public
            && (data_dir.is_some()
                || client_ip_header.is_some()
                || info_file.is_some()
                || max_conns.is_some()
                || max_rooms.is_some()
                || max_out_kib_per_sec.is_some()
                || admin_local_only)
        {
            return Err("--data-dir, --client-ip-header, --info-file, --max-conns, --max-rooms, \
                 --max-out-kib-per-sec and --admin-local-only need --public"
                .to_string());
        }
        if admin_local_only && client_ip_header.is_none() {
            return Err("--admin-local-only needs --client-ip-header".to_string());
        }
    }
    if sub == "local" {
        for url in &public_relays {
            if !bms_battle::config::is_ws_url(url) {
                return Err(format!("invalid --public-relay: {url}"));
            }
        }
    }
    Ok(match sub {
        "pull" => Command::ReportsPull(PullOptions {
            server: server_url.ok_or("reports pull needs --server")?,
            token_file: token_file.ok_or("reports pull needs --token-file")?,
            out: out_dir.ok_or("reports pull needs --out")?,
            relay_log_days,
        }),
        "summary" => Command::ReportsSummary {
            dir: summary_dir.ok_or("reports summary needs --dir")?,
            since,
        },
        "relay" => Command::Relay {
            bind,
            public,
            data_dir,
            client_ip_header,
            info_file,
            max_conns,
            max_rooms,
            max_out_kib_per_sec,
            admin_local_only,
        },
        "sim" => Command::Sim {
            port: port.unwrap_or(bms_battle_proto::DEFAULT_LINK_PORT),
            name,
            skill,
            song_secs,
            chart,
            start_delay_secs,
            start_hold,
            engine,
            caps,
            start_after_ms,
            side,
            arrange,
            follow,
        },
        _ => Command::Local {
            no_open,
            port,
            config,
            tunnel_command,
            tunnel_args,
            embedded_relay_port,
            no_tunnel_probe,
            auto_ready,
            public_relays,
        },
    })
}

/// The folder of the executable (the log, `reports-pending/` and saved reports go there).
fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|exe| exe.parent().map(PathBuf::from))
}

async fn run(command: Command, log_hub: Option<Arc<LogHub>>) -> anyhow::Result<()> {
    match command {
        Command::Help => Ok(()),
        Command::Relay { bind, public: false, .. } => relay::run(&bind).await,
        Command::Relay {
            bind,
            public: true,
            data_dir,
            client_ip_header,
            info_file,
            max_conns,
            max_rooms,
            max_out_kib_per_sec,
            admin_local_only,
        } => {
            let dir = data_dir.ok_or_else(|| anyhow::anyhow!("--public needs --data-dir"))?;
            let mut public = PublicConfig::new(dir);
            public.client_ip_header = client_ip_header;
            public.info_file = info_file;
            public.admin_local_only = admin_local_only;
            if let Some(n) = max_conns {
                public.limits.max_conns = n;
            }
            if let Some(n) = max_rooms {
                public.limits.max_rooms = n;
            }
            if let Some(kib) = max_out_kib_per_sec {
                public.limits.set_max_out_kib_per_sec(kib);
            }
            public.admin_token = std::env::var("BMZ_BATTLE_ADMIN_TOKEN").ok();
            relay::run_public(&bind, RelayConfig::default(), public).await
        }
        Command::ReportsPull(options) => {
            let stats = reports_cli::pull(&options).await?;
            println!(
                "pulled {} new report(s) and {} operations log file(s) into {}",
                stats.reports,
                stats.relay_log_files,
                options.out.display()
            );
            Ok(())
        }
        Command::ReportsSummary { dir, since } => {
            reports_cli::summary(&dir, since.as_deref(), &mut std::io::stdout())
        }
        Command::Local {
            no_open,
            port,
            config,
            tunnel_command,
            tunnel_args,
            embedded_relay_port,
            no_tunnel_probe,
            auto_ready,
            public_relays,
        } => {
            // `--config` names the only file used; the default place also reads the legacy file
            // name (docs/battle-rename.md 3).
            let (config_path, load_path) = match config {
                Some(path) => (path.clone(), path),
                None => Config::default_paths(),
            };
            if load_path != config_path {
                tracing::info!(
                    "reading settings from {} (saved to {} from now on)",
                    load_path.display(),
                    config_path.display()
                );
            }
            let config = Config::load(&load_path);
            let mut opts = AppOptions::new(port.unwrap_or(config.port));
            opts.config = config;
            opts.config_path = Some(config_path);
            opts.open_browser = !no_open;
            opts.tunnel_args = tunnel_command.is_some().then_some(tunnel_args);
            opts.tunnel_command = tunnel_command;
            opts.tunnel_probe = !no_tunnel_probe;
            opts.auto_ready = auto_ready;
            if !public_relays.is_empty() {
                opts.public_relays = public_relays;
            }
            opts.app_dir = exe_dir();
            opts.log_hub = log_hub;
            // Only the real tool prepares the connection at startup (docs/battle.md 12.9).
            opts.prewarm = true;
            if let Some(port) = embedded_relay_port {
                opts.embedded_relay_port = port;
            }
            server::run_app(opts).await
        }
        Command::Sim {
            port,
            name,
            skill,
            song_secs,
            chart,
            start_delay_secs,
            start_hold,
            engine,
            caps,
            start_after_ms,
            side,
            arrange,
            follow,
        } => {
            let mut opts = SimOptions::new(port);
            opts.side = side;
            opts.arrange = arrange;
            opts.follow = follow;
            if let Some(name) = name {
                opts.name = name;
            }
            opts.skill = skill;
            opts.song_duration = Duration::from_secs_f64(song_secs);
            opts.chart_index = chart;
            opts.start_delay = Duration::from_secs_f64(start_delay_secs);
            opts.start_hold = start_hold;
            opts.engine = engine;
            opts.caps = caps;
            opts.start_after = Duration::from_millis(start_after_ms);
            tokio::select! {
                result = sim::run(opts) => result,
                _ = tokio::signal::ctrl_c() => Ok(()),
            }
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match parse_args(&args) {
        Ok(Command::Help) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(command) => command,
        Err(message) => {
            eprintln!(
                "error: {message}

{USAGE}"
            );
            return ExitCode::from(2);
        }
    };
    // The tool itself also keeps a log file next to the executable and the last lines in memory
    // (docs/battle-public-relay.md 7.1); the other commands only print.
    let log_hub = matches!(command, Command::Local { .. })
        .then(|| LogHub::new(exe_dir().map(|dir| dir.join(LOG_FILE_NAME))));
    let console = tracing_subscriber::fmt::layer().with_filter(
        tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
    );
    tracing_subscriber::registry()
        .with(console)
        .with(log_hub.as_ref().map(|hub| hub.layer()))
        .init();
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("error: cannot start the async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(command, log_hub)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}
