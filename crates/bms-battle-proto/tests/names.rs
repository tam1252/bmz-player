//! H1 (docs/battle.md 15.2, 15.6): the optional name fields on the link messages. `self_name` on
//! `opponent_begin` and `player_name` on `hello` round-trip through JSON, old JSON without them
//! still parses, and `None` is not written out.

use bms_battle_proto::{LinkCommand, LinkEvent};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::fmt::Debug;

fn round_trip<T>(value: &T) -> Value
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let text = serde_json::to_string(value).expect("serialize");
    let back: T = serde_json::from_str(&text).expect("deserialize");
    assert_eq!(&back, value, "round trip changed the value; json = {text}");
    serde_json::from_str(&text).expect("parse as Value")
}

fn opponent_begin(self_name: Option<&str>) -> LinkCommand {
    LinkCommand::OpponentBegin {
        name: "peer".to_string(),
        total_notes: 600,
        self_name: self_name.map(str::to_string),
    }
}

fn hello(player_name: Option<&str>) -> LinkEvent {
    LinkEvent::Hello {
        protocol: bms_battle_proto::PROTOCOL,
        app: "bmz-player".to_string(),
        version: "0.5.3".to_string(),
        caps: vec!["start_hold".to_string()],
        player_name: player_name.map(str::to_string),
        engine: None,
    }
}

#[test]
fn h1_opponent_begin_self_name_round_trips_with_and_without_a_value() {
    let json = round_trip(&opponent_begin(Some("rian")));
    assert_eq!(json["type"], "opponent_begin");
    assert_eq!(json["self_name"], "rian");
    assert_eq!(json["name"], "peer");
    assert_eq!(json["total_notes"], 600);

    let json = round_trip(&opponent_begin(None));
    assert_eq!(json["type"], "opponent_begin");
    assert!(json.get("self_name").is_none(), "None is not written: {json}");
}

#[test]
fn h1_hello_player_name_round_trips_with_and_without_a_value() {
    let json = round_trip(&hello(Some("rian")));
    assert_eq!(json["type"], "hello");
    assert_eq!(json["player_name"], "rian");
    assert_eq!(json["caps"], json!(["start_hold"]));

    let json = round_trip(&hello(None));
    assert_eq!(json["type"], "hello");
    assert!(json.get("player_name").is_none(), "None is not written: {json}");
}

#[test]
fn h1_old_json_without_the_name_fields_still_parses() {
    let begin: LinkCommand =
        serde_json::from_str(r#"{"type":"opponent_begin","name":"peer","total_notes":600}"#)
            .expect("old opponent_begin");
    assert_eq!(begin, opponent_begin(None));

    let old_hello: LinkEvent = serde_json::from_str(
        r#"{"type":"hello","protocol":1,"app":"bmz-player","version":"0.5.2"}"#,
    )
    .expect("old hello");
    assert_eq!(
        old_hello,
        LinkEvent::Hello {
            protocol: 1,
            app: "bmz-player".to_string(),
            version: "0.5.2".to_string(),
            caps: Vec::new(),
            player_name: None,
            engine: None,
        }
    );
}

#[test]
fn h1_name_fields_are_read_when_present() {
    let begin: LinkCommand = serde_json::from_str(
        r#"{"type":"opponent_begin","name":"peer","total_notes":600,"self_name":"me"}"#,
    )
    .expect("opponent_begin with self_name");
    assert_eq!(begin, opponent_begin(Some("me")));

    let event: LinkEvent = serde_json::from_str(
        r#"{"type":"hello","protocol":1,"app":"bmz-player","version":"x","player_name":"rian"}"#,
    )
    .expect("hello with player_name");
    assert!(matches!(event, LinkEvent::Hello { player_name: Some(ref n), .. } if n == "rian"));
}
