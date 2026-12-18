//! 12.8 (docs/battle.md): `AppOptions.auto_ready` (`--auto-ready`, development only). On the
//! guest, a proposed round reaches Playing without the guest's UI sending `ready`, and after
//! `finished` the guest returns to idle by itself (no `next_round` is sent).

mod common;

use bms_battle::server::{self, AppOptions};
use bms_battle::session::SessionParams;
use common::*;
use serde_json::json;
use std::time::Duration;

const LONG: Duration = Duration::from_secs(30);

const CODES_HOST: [u8; 4] = [0, 0, 1, 2];
const CODES_GUEST: [u8; 4] = [0, 1, 2, 3];

#[tokio::test]
async fn auto_ready_guest_plays_and_returns_to_idle_without_ui_commands() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = start_app(false).await;
    let mut guest = start_app(true).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;

    form_room(&mut host.ui, &mut guest.ui, &relay_url).await;

    host.ui
        .wait_for("host sees candidate", |s| {
            s["room"]["candidate"]["sha256"] == chart().sha256.as_str()
        })
        .await;
    host.ui.send(json!({"type": "propose"})).await;
    host.ui.wait_for("host proposed", |s| phase(s) == "proposed").await;
    host.bmz.answer_query(true).await;
    guest.bmz.answer_query(true).await;

    // The host is ready by hand; the guest is not, and must reach Confirm and Countdown alone.
    host.ui.wait_for("host confirm", |s| phase(s) == "confirm").await;
    host.ui.send(json!({"type": "ready", "ready": true})).await;
    guest.ui.wait_for_within(LONG, "guest playing without ready", |s| phase(s) == "playing").await;
    host.ui.wait_for_within(LONG, "host playing", |s| phase(s) == "playing").await;
    assert_eq!(
        guest.ui.state["room"]["round"]["ready"]["me"], true,
        "the guest's own ready was set by auto ready"
    );

    host.bmz.accept_start().await;
    guest.bmz.accept_start().await;
    host.bmz.play_body(1, &CODES_HOST).await;
    guest.bmz.play_body(1, &CODES_GUEST).await;

    // The round 1 result is recorded on the guest, and the guest is idle in round 2. The test
    // sent no `next_round`: the auto-ready guest goes on by itself once the round is finished.
    guest
        .ui
        .wait_for_within(LONG, "guest idle again in round 2", |s| {
            phase(s) == "idle" && s["room"]["round"]["number"] == 2
        })
        .await;
    assert_eq!(guest.ui.state["room"]["history"].as_array().map(Vec::len), Some(1));
    let _ = guest.ui.observe(Duration::from_millis(200)).await;
    assert_eq!(phase(&guest.ui.state), "idle", "the guest stays idle");

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

/// Same as `common::start_app`, but with `auto_ready` set on the app.
async fn start_app(auto_ready: bool) -> App {
    let mut options = AppOptions::new(0);
    options.session = SessionParams { go_delay_ms: 200, ..SessionParams::default() };
    options.auto_ready = auto_ready;
    let server = server::start_app(options).await.expect("start app");
    let port = server.addr().port();
    let ui = Ui::connect(port).await;
    let bmz = FakeBmz::connect(port).await;
    App { server, ui, bmz }
}
