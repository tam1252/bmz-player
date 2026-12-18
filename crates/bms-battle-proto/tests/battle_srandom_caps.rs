//! T1 (proto, docs/battle.md 23.8): the capability `arm_lr2_srandom` in `hello.caps`, and the
//! capabilities `arm_mirror` / `arm_lr2_srandom` in the `hello` the tools send each other, round
//! trip through JSON. Old messages without them still read.

use bms_battle_proto::{LinkEvent, PROTOCOL, PeerMessage, cap};
use serde_json::{Value, json};

fn to_json<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("serialize")
}

fn from_json<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("deserialize")
}

#[test]
fn t1_the_capability_names_are_the_wire_values() {
    assert_eq!(cap::ARM_LR2_SRANDOM, "arm_lr2_srandom");
    assert_eq!(cap::ARM_MIRROR, "arm_mirror");
    assert_eq!(cap::ARM_LR2, "arm_lr2");
}

#[test]
fn t1_link_hello_carries_arm_lr2_srandom() {
    let hello = LinkEvent::Hello {
        protocol: PROTOCOL,
        app: "bmz-player".to_string(),
        version: "x".to_string(),
        caps: vec![
            cap::ARM_LR2.to_string(),
            cap::ARM_MIRROR.to_string(),
            cap::ARM_LR2_SRANDOM.to_string(),
        ],
        player_name: None,
        engine: Some("lr2".to_string()),
    };
    let value = to_json(&hello);
    assert_eq!(value["caps"], json!(["arm_lr2", "arm_mirror", "arm_lr2_srandom"]));
    assert_eq!(from_json::<LinkEvent>(value), hello);
}

#[test]
fn t1_peer_hello_carries_arm_mirror_and_arm_lr2_srandom() {
    let hello = PeerMessage::Hello {
        protocol: PROTOCOL,
        version: "x".to_string(),
        name: "n".to_string(),
        caps: vec![
            "sync_start".to_string(),
            cap::ARM_LR2.to_string(),
            cap::ARM_MIRROR.to_string(),
            cap::ARM_LR2_SRANDOM.to_string(),
        ],
        engine: Some("bmz".to_string()),
        app: None,
        build: Some(1),
        session: None,
    };
    let value = to_json(&hello);
    assert_eq!(value["caps"], json!(["sync_start", "arm_lr2", "arm_mirror", "arm_lr2_srandom"]));
    assert_eq!(from_json::<PeerMessage>(value), hello);
}

#[test]
fn t1_old_hello_messages_without_the_new_capabilities_still_read() {
    let old_link = json!({ "type": "hello", "protocol": 1, "app": "bmz-player", "version": "x" });
    assert!(matches!(
        from_json::<LinkEvent>(old_link),
        LinkEvent::Hello { caps, .. } if caps.is_empty()
    ));
    let old_peer = json!({
        "type": "hello", "protocol": 1, "version": "x", "name": "n", "caps": ["arm_lr2"]
    });
    match from_json::<PeerMessage>(old_peer) {
        PeerMessage::Hello { caps, .. } => {
            assert_eq!(caps, vec!["arm_lr2".to_string()]);
            assert!(!caps.iter().any(|c| c == cap::ARM_MIRROR || c == cap::ARM_LR2_SRANDOM));
        }
        other => panic!("unexpected message: {other:?}"),
    }
    // A name this version does not know is kept as it is, not rejected.
    let future = json!({
        "type": "hello", "protocol": 1, "version": "x", "name": "n", "caps": ["arm_future"]
    });
    assert!(matches!(
        from_json::<PeerMessage>(future),
        PeerMessage::Hello { caps, .. } if caps == ["arm_future"]
    ));
}
