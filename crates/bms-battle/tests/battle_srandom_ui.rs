//! T15 (screen) of docs/battle.md 23.8: the note of 23.4 appears as the conditions say.
//!
//! The decision is the pure function `sRandomRoomNote(room, arrange)` of `ui/assets/app.js`.
//! The first test pins the exact sentences in the file. The second runs the function with
//! `node` (when `node` is on the PATH; otherwise it only says so and passes) over the cases of
//! 23.4: the room of the battle S-RANDOM, an LR2 seed room where somebody lacks it, other
//! rooms and other arrangements.

use std::process::Command;

const APP_JS: &str = include_str!("../ui/assets/app.js");

/// The note of a room where every player has `arm_lr2_srandom` (docs/battle.md 23.4).
const BATTLE_SRANDOM_NOTE: &str =
    "この部屋の S-RANDOM は、対戦用の置き方です。縦連を避ける補正は入りません。";
/// The note of 20.6.1 that is kept where somebody lacks it.
const NOT_ALIGNED_NOTE: &str = "S-RANDOM は、プレイヤーの種類が違う部屋ではまだ揃いません。";

fn source() -> String {
    APP_JS.replace("\r\n", "\n")
}

#[test]
fn t15_the_exact_sentences_are_in_the_screen_and_both_places_use_the_function() {
    let js = source();
    assert!(js.contains(&format!("battleSRandom: '{BATTLE_SRANDOM_NOTE}'")));
    assert!(js.contains(&format!("sRandomNotAligned: '{NOT_ALIGNED_NOTE}'")));
    // The 1v1 room and the arena room both take the text from the function.
    assert!(js.contains("sRandomRoomNote(room, st.arrange)"));
    assert_eq!(js.matches("sRandomRoomNote(room, st.arrange)").count(), 2, "1v1 and arena");
    // The tool says whether the room is the battle S-RANDOM room in both states.
    assert!(js.contains("room.lr2_srandom_room"));
}

/// The text between `start` and the next line that is exactly `end` (both included).
fn block(js: &str, start: &str, end: &str) -> String {
    let from = js.find(start).unwrap_or_else(|| panic!("{start} is in app.js"));
    let rest = &js[from..];
    let to = rest.find(end).unwrap_or_else(|| panic!("{end} follows {start}"));
    rest[..to + end.len()].to_string()
}

#[test]
fn t15_the_note_follows_the_conditions() {
    let js = source();
    let msg = block(&js, "const MSG = {", "\n};");
    let function = block(&js, "function sRandomRoomNote(", "\n}");
    let program = format!(
        "{msg}\n{function}\nconst cases = [\n\
         [{{lr2_seed_room: true, lr2_srandom_room: true}}, 's-random'],\n\
         [{{lr2_seed_room: true, lr2_srandom_room: false}}, 's-random'],\n\
         [{{lr2_seed_room: false, lr2_srandom_room: false}}, 's-random'],\n\
         [{{lr2_seed_room: true, lr2_srandom_room: true}}, 'random'],\n\
         [{{lr2_seed_room: true, lr2_srandom_room: true}}, ''],\n\
         [{{lr2_seed_room: true, lr2_srandom_room: true}}, null],\n\
         [{{}}, 's-random'],\n\
         [null, 's-random'],\n\
         ];\n\
         console.log(JSON.stringify(cases.map(([room, arrange]) => sRandomRoomNote(room, arrange))));"
    );
    let output = match Command::new("node").arg("-e").arg(&program).output() {
        Ok(output) => output,
        Err(error) => {
            eprintln!("node is not available ({error}); the function is not run");
            return;
        }
    };
    assert!(output.status.success(), "node failed: {}", String::from_utf8_lossy(&output.stderr));
    let notes: Vec<String> =
        serde_json::from_slice(&output.stdout).expect("node prints a JSON array of strings");
    assert_eq!(
        notes,
        [
            BATTLE_SRANDOM_NOTE,
            NOT_ALIGNED_NOTE,
            "", // not an LR2 seed room: no note (a room of one engine)
            "", // the room arrangement is not S-RANDOM
            "",
            "",
            "",
            "",
        ]
    );
}
