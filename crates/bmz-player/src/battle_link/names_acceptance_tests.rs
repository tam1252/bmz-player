//! H5-H7 (docs/battle.md 15.3, 15.6), bmz-player side, at the layers that do not need a window:
//! `LinkState` / `OpponentState.self_name`, `normalize_player_name`, `hello_event_with`, and the
//! `hello` that `BattleLinkClient` really sends over a WebSocket. The `WinitApp` part (which name
//! the skin gets) is covered in `app/battle_link/tests.rs` as far as it can be reached.

use super::*;
use bms_battle_proto::{LinkCommand, LinkEvent};
use futures_util::StreamExt;
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;

fn begin(self_name: Option<&str>) -> LinkCommand {
    LinkCommand::OpponentBegin {
        name: "peer".into(),
        total_notes: 3,
        self_name: self_name.map(str::to_string),
    }
}

#[test]
fn battle_link_self_name_is_kept_with_the_opponent_and_the_opponent_name_is_unchanged() {
    // H5 (state level): `self_name` is what the skin gets as the own name during the opponent's
    // play; `name` stays the opponent's name.
    let mut state = LinkState::default();
    state.apply_command(begin(Some("rian")));
    let opponent = state.opponent.as_ref().expect("opponent");
    assert_eq!(opponent.self_name.as_deref(), Some("rian"));
    assert_eq!(opponent.name, "peer");
}

#[test]
fn battle_link_self_name_is_trimmed_and_blank_is_none() {
    // H6 (state level): a blank `self_name` means the profile name is used.
    let mut state = LinkState::default();
    state.apply_command(begin(Some("  rian  ")));
    assert_eq!(state.opponent.as_ref().unwrap().self_name.as_deref(), Some("rian"));

    for blank in [None, Some(""), Some("   ")] {
        state.apply_command(begin(blank));
        assert_eq!(state.opponent.as_ref().unwrap().self_name, None, "blank: {blank:?}");
    }
}

#[test]
fn battle_link_self_name_is_dropped_when_the_opponent_ends_or_the_link_resets() {
    // H6: after `opponent_end`, and after a disconnect (`reset`), there is no self_name.
    let mut state = LinkState::default();
    state.apply_command(begin(Some("rian")));
    state.apply_command(LinkCommand::OpponentEnd);
    assert!(state.opponent.is_none());

    state.apply_command(begin(Some("rian")));
    state.reset();
    assert!(state.opponent.is_none());
}

#[test]
fn battle_link_normalize_player_name_trims_and_drops_blank() {
    // H7 helper: the profile display name as `hello` sends it.
    assert_eq!(normalize_player_name(" rian "), Some("rian".to_string()));
    assert_eq!(normalize_player_name("プレイヤー"), Some("プレイヤー".to_string()));
    assert_eq!(normalize_player_name(""), None);
    assert_eq!(normalize_player_name(" \t "), None);
}

#[test]
fn battle_link_hello_event_carries_the_player_name_only_when_given() {
    // H7 (event level).
    let with = serde_json::to_value(hello_event_with(normalize_player_name(" rian "))).unwrap();
    assert_eq!(with["type"], "hello");
    assert_eq!(with["player_name"], "rian");

    let without = serde_json::to_value(hello_event_with(None)).unwrap();
    assert!(without.get("player_name").is_none(), "no name is not written: {without}");
    assert_eq!(hello_event(), hello_event_with(None));
}

async fn next_hello(
    server: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
) -> serde_json::Value {
    let message = tokio::time::timeout(Duration::from_secs(5), server.next())
        .await
        .expect("hello in time")
        .expect("a message")
        .expect("no ws error");
    let text = message.to_text().expect("text");
    let value: serde_json::Value = serde_json::from_str(text).expect("json");
    // Also parses as the proto type.
    let _: LinkEvent = serde_json::from_str(text).expect("LinkEvent");
    value
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn battle_link_hello_sent_over_the_socket_has_the_profile_name_and_follows_a_switch() {
    // H7 (socket level): the first `hello` carries the name; after a profile switch, the next
    // connection's `hello` carries the new name.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = BattleLinkClient::spawn_url_named(
        link_url(port),
        Duration::from_millis(50),
        normalize_player_name(" rian "),
    )
    .unwrap();

    let (tcp, _) = listener.accept().await.unwrap();
    let mut server = accept_async(tcp).await.unwrap();
    let hello = next_hello(&mut server).await;
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["player_name"], "rian");

    client.set_player_name(normalize_player_name("kana"));
    drop(server);
    let (tcp, _) = listener.accept().await.unwrap();
    let mut server = accept_async(tcp).await.unwrap();
    let hello = next_hello(&mut server).await;
    assert_eq!(hello["player_name"], "kana", "the next connection uses the new name");
    drop(client);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn battle_link_hello_sent_over_the_socket_has_no_player_name_when_none() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = BattleLinkClient::spawn_url(link_url(port), Duration::from_millis(50)).unwrap();
    let (tcp, _) = listener.accept().await.unwrap();
    let mut server = accept_async(tcp).await.unwrap();
    let hello = next_hello(&mut server).await;
    assert_eq!(hello["type"], "hello");
    assert!(hello.get("player_name").is_none(), "no name is not written: {hello}");
    drop(client);
}
