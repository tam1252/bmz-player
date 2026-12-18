//! The tool's side of the public relay (docs/battle-public-relay.md 5): the built-in address
//! list and the `info` check.

use crate::config::is_ws_url;
use bms_battle_proto::{RelayRequest, RelayResponse, error_code};
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio_tungstenite::tungstenite;

/// Time allowed for one relay of the list (connect and answer together).
pub const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);
/// The most characters of a server notice that are kept.
pub const NOTICE_MAX_CHARS: usize = 200;

/// The addresses built in at build time (`BMS_BATTLE_PUBLIC_RELAYS`, comma separated, the first
/// one is preferred). Empty when the build has none.
pub fn builtin_relays() -> Vec<String> {
    parse_list(BUILTIN_RELAYS_TEXT)
}

/// `BMS_BATTLE_PUBLIC_RELAYS` at build time; the old `BMZ_BATTLE_PUBLIC_RELAYS` is used when the
/// new name is not set (docs/battle-rename.md 2.3).
const BUILTIN_RELAYS_TEXT: &str = match option_env!("BMS_BATTLE_PUBLIC_RELAYS") {
    Some(text) => text,
    None => match option_env!("BMZ_BATTLE_PUBLIC_RELAYS") {
        Some(text) => text,
        None => "",
    },
};

/// Splits a comma separated list and keeps the usable `ws://` / `wss://` addresses.
pub fn parse_list(text: &str) -> Vec<String> {
    text.split(',').map(str::trim).filter(|url| is_ws_url(url)).map(str::to_string).collect()
}

/// Where reports go: the same host with the path `/report` (docs/battle-public-relay.md 7.6).
pub fn report_url(relay_url: &str) -> Option<String> {
    let (scheme, rest) = relay_url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().filter(|a| !a.is_empty())?;
    Some(format!("{scheme}://{authority}/report"))
}

/// What the server said about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicInfo {
    pub min_build: u32,
    pub latest_build: u32,
    pub download_url: String,
    pub notice: String,
    /// `features` has `"arena"`: the relay makes rooms of 3 to 8 members (docs/battle-arena.md 11.1).
    pub arena: bool,
}

/// The result of asking the list for `info`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeResult {
    /// A server answered.
    Info(PublicInfo),
    /// A server is there but does not know `info` (an old or private relay).
    NoInfo,
    /// None of the servers could be reached.
    Unreachable,
}

/// Asks the relays of `urls`, in order, for `info`; the first one that answers decides.
pub async fn probe(urls: &[String], attempt_timeout: Duration) -> ProbeResult {
    for url in urls {
        if let Ok(result) = tokio::time::timeout(attempt_timeout, probe_one(url)).await
            && let Some(result) = result
        {
            return result;
        }
    }
    ProbeResult::Unreachable
}

async fn probe_one(url: &str) -> Option<ProbeResult> {
    let mut ws = crate::server::connect_relay(url).await.ok()?;
    let request = serde_json::to_string(&RelayRequest::Info).ok()?;
    ws.send(tungstenite::Message::Text(request)).await.ok()?;
    let result = loop {
        match ws.next().await? {
            Ok(tungstenite::Message::Text(text)) => {
                break match serde_json::from_str::<RelayResponse>(&text).ok()? {
                    RelayResponse::Info {
                        min_build,
                        latest_build,
                        download_url,
                        notice,
                        features,
                        ..
                    } => ProbeResult::Info(PublicInfo {
                        min_build,
                        latest_build,
                        download_url,
                        notice: notice.chars().take(NOTICE_MAX_CHARS).collect(),
                        arena: features.iter().any(|name| name == bms_battle_proto::feature::ARENA),
                    }),
                    RelayResponse::Error { code } if code == error_code::BAD_REQUEST => {
                        ProbeResult::NoInfo
                    }
                    _ => return None,
                };
            }
            Ok(tungstenite::Message::Close(_)) | Err(_) => return None,
            Ok(_) => continue,
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(1), ws.close(None)).await;
    Some(result)
}

/// The `download_url` of an `info` is used only when it starts with `https://`.
pub fn clean_download_url(url: &str) -> String {
    let url = url.trim();
    if url.starts_with("https://") && !url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        url.chars().take(512).collect()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_url_replaces_the_path() {
        assert_eq!(report_url("wss://h.example/room").as_deref(), Some("wss://h.example/report"));
        assert_eq!(
            report_url("ws://127.0.0.1:9/x?y#z").as_deref(),
            Some("ws://127.0.0.1:9/report")
        );
        assert_eq!(report_url("nonsense"), None);
    }

    #[test]
    fn list_keeps_only_websocket_addresses() {
        assert_eq!(
            parse_list(" wss://a/room , http://b ,ws://c/room,,"),
            vec!["wss://a/room".to_string(), "ws://c/room".to_string()]
        );
    }

    #[test]
    fn download_urls_must_be_https() {
        assert_eq!(clean_download_url("https://x.example/get"), "https://x.example/get");
        assert_eq!(clean_download_url("javascript:alert(1)"), "");
        assert_eq!(clean_download_url("http://x"), "");
    }
}
