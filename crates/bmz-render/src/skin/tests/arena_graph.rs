//! docs/battle-arena.md 4: the `arenaGraph` object and the BMZ refs 20400..=20405. Expected
//! values are written from the spec (bar order, colours, label and band geometry), not read back
//! from the implementation.

use super::*;
use crate::snapshot::{ArenaPlayerRenderSnapshot, ArenaRenderSnapshot};
use serde_json::json;

const W: f32 = 1920.0;
const H: f32 = 1080.0;

fn document(definition: serde_json::Value) -> SkinDocument {
    let mut definition = definition;
    definition["id"] = json!("arena");
    serde_json::from_value(json!({
        "type": 0, "w": 1920, "h": 1080,
        "arenaGraph": [definition],
        // 400 x 300 px frame at (100, 200) from the bottom: top edge at y = 580 from the top.
        "destination": [{"id": "arena", "op": [20400],
            "dst": [{"x": 100, "y": 200, "w": 400, "h": 300}]}]
    }))
    .unwrap()
}

fn player(seat: u8, name: &str, is_self: bool, rank: u8, bar_ex: u32) -> ArenaPlayerRenderSnapshot {
    ArenaPlayerRenderSnapshot {
        seat,
        name: name.to_string(),
        is_self,
        rank,
        bar_ex,
        current_ex: bar_ex,
        left: false,
    }
}

/// Four players; oneself is seat 3 and is drawn first.
fn arena() -> ArenaRenderSnapshot {
    ArenaRenderSnapshot {
        self_seat: 3,
        self_rank: 2,
        result_final: false,
        players: vec![
            player(3, "me", true, 2, 50),
            player(1, "a", false, 1, 100),
            player(2, "b", false, 3, 0),
            player(4, "d", false, 4, 0),
        ],
    }
}

fn state(arena: Option<ArenaRenderSnapshot>) -> SkinDrawState {
    // 50 notes: the maximum EX score is 100.
    SkinDrawState { total_notes: 50, play_screen: true, arena, ..Default::default() }
}

fn items(document: &SkinDocument, state: &SkinDrawState) -> Vec<SkinRenderItem> {
    document.static_image_render_items(&HashMap::new(), state)
}

fn rects(items: &[SkinRenderItem]) -> Vec<(Rect, Color)> {
    items
        .iter()
        .filter_map(|item| match item {
            SkinRenderItem::Rect { rect, color, .. } => Some((*rect, *color)),
            _ => None,
        })
        .collect()
}

fn texts(items: &[SkinRenderItem]) -> Vec<(Point, String, TextStyle)> {
    items
        .iter()
        .filter_map(|item| match item {
            SkinRenderItem::Text { origin, text, style, .. } => {
                Some((*origin, text.clone(), style.clone()))
            }
            _ => None,
        })
        .collect()
}

fn same_color(color: Color, rgb: (u8, u8, u8)) -> bool {
    approx_eq(color.r, f32::from(rgb.0) / 255.0)
        && approx_eq(color.g, f32::from(rgb.1) / 255.0)
        && approx_eq(color.b, f32::from(rgb.2) / 255.0)
}

fn is_rank_label(text: &str) -> bool {
    ["1st", "2nd", "3rd", "4th", "5th", "6th", "7th", "8th"].contains(&text)
}

#[test]
fn nothing_is_drawn_outside_an_arena_and_the_refs_are_off() {
    let document = document(json!({}));
    let state = state(None);
    assert!(items(&document, &state).is_empty());
    assert!(!test_skin_op(20_400, &[], &state));
    assert!(!test_skin_op(20_404, &[], &state));
    assert!(!test_skin_op(20_405, &[], &state));
    for id in 20_401..=20_403 {
        assert_eq!(skin_state_number(id, &state), None, "ref {id}");
    }
}

#[test]
fn refs_report_the_arena_on_play_and_result() {
    let play = state(Some(arena()));
    assert!(test_skin_op(20_400, &[], &play));
    assert_eq!(skin_state_number(20_401, &play), Some(4));
    assert_eq!(skin_state_number(20_402, &play), Some(2));
    assert_eq!(skin_state_number(20_403, &play), Some(3));
    assert!(!test_skin_op(20_404, &[], &play), "rank 2 is not first");
    assert!(!test_skin_op(20_405, &[], &play), "never final on Play");

    let first = ArenaRenderSnapshot { self_rank: 1, result_final: true, ..arena() };
    let play = state(Some(first.clone()));
    assert!(test_skin_op(20_404, &[], &play));
    assert!(!test_skin_op(20_405, &[], &play), "Play ignores the settled flag");
    let crate::scene::AppSceneSnapshot::Result(mut result) = crate::sample::sample_result_scene()
    else {
        unreachable!("sample_result_scene is a Result");
    };
    result.arena = Some(first);
    let result = crate::plan::result_skin_draw_state(&result, 0);
    assert!(test_skin_op(20_400, &[], &result));
    assert!(test_skin_op(20_405, &[], &result));
    assert_eq!(skin_state_number(20_401, &result), Some(4));
}

#[test]
fn bars_are_divided_evenly_with_oneself_on_the_left_in_the_spec_colours() {
    let document = document(json!({"gap": 4, "nameH": 30, "scoreH": 20}));
    let items = items(&document, &state(Some(arena())));
    let rects = rects(&items);
    // Only the two players with points get a bar (the others have height 0).
    assert_eq!(rects.len(), 2);
    // Bar area: 300 - 30 - 20 = 250 px, from y = 580 (top) to 830. 4 columns of 100 px, gap 4.
    let (me, me_color) = rects[0];
    assert!(approx_eq(me.x, 102.0 / W) && approx_eq(me.width, 96.0 / W));
    assert!(approx_eq(me.height, 125.0 / H), "EX 50 of 100 is half of 250 px");
    assert!(approx_eq(me.y, (830.0 - 125.0) / H));
    assert!(same_color(me_color, (0x3A, 0x8D, 0xFF)), "oneself is blue");
    let (first, first_color) = rects[1];
    assert!(approx_eq(first.x, 202.0 / W));
    assert!(approx_eq(first.height, 250.0 / H) && approx_eq(first.y, 580.0 / H));
    assert!(same_color(first_color, (0xFF, 0x4D, 0x4D)), "the first other is red");
}

#[test]
fn rank_labels_sit_above_the_bar_tips_inside_the_bar_area() {
    let document = document(json!({"gap": 4, "nameH": 30, "scoreH": 20}));
    let items = items(&document, &state(Some(arena())));
    let texts = texts(&items);
    let label = |text: &str| texts.iter().find(|(_, t, _)| t == text).cloned().unwrap();
    // 24 px labels: oneself (tip at 705) -> top 681; the leader (tip at the area top 580) is
    // kept at the top edge; zero-height bars sit just above the bottom edge (830 - 24).
    assert!(approx_eq(label("2nd").0.y, 681.0 / H));
    assert!(approx_eq(label("1st").0.y, 580.0 / H));
    assert!(approx_eq(label("3rd").0.y, 806.0 / H));
    assert!(approx_eq(label("4th").0.y, 806.0 / H));
    let (origin, _, style) = label("2nd");
    assert!(approx_eq(origin.x, 100.0 / W), "the box of the column, centred");
    assert!(approx_eq(style.max_width, 100.0 / W));
    assert_eq!(style.align, TextAlign::Center);
    assert!(style.font_id.is_none(), "the bundled font");
    assert!(style.color.r > 0.99 && style.color.g > 0.99 && style.color.b > 0.99, "white");
    assert!(style.outline.is_some_and(|outline| outline.color.r < 0.01), "black outline");
}

#[test]
fn ex_scores_and_names_fill_their_bands_without_overlapping() {
    let document = document(json!({"gap": 4, "nameH": 30, "scoreH": 20, "nameFont": 3}));
    let mut arena = arena();
    arena.players[2].left = true;
    arena.players[1].name = "a-very-very-long-name-that-cannot-fit".to_string();
    let items = items(&document, &state(Some(arena)));
    let texts = texts(&items);
    let scores: Vec<_> =
        texts.iter().filter(|(_, t, _)| t.chars().all(|c| c.is_ascii_digit())).collect();
    let shown: Vec<&str> = scores.iter().map(|(_, t, _)| t.as_str()).collect();
    assert_eq!(shown, ["0050", "0100", "0000", "0000"]);
    let score_band = (830.0 / H, 850.0 / H);
    let name_band = (850.0 / H, 880.0 / H);
    for (origin, _, style) in &scores {
        assert!(origin.y >= score_band.0 - 1e-6 && origin.y + style.size <= score_band.1 + 1e-6);
    }
    let names: Vec<_> =
        texts.iter().filter(|(_, _, s)| s.font_id.as_deref() == Some("3")).collect();
    assert_eq!(names.len(), 4);
    for (origin, _, style) in &names {
        assert!(origin.y >= name_band.0 - 1e-6 && origin.y + style.size <= name_band.1 + 1e-6);
        assert!(approx_eq(style.size, 24.0 / H), "80 % of nameH");
    }
    assert_eq!(names[0].1, "me");
    assert!(same_color(names[0].2.color, (0x3A, 0x8D, 0xFF)), "the name takes the bar colour");
    assert!(names[1].1.ends_with('…') && names[1].1.chars().count() < 37, "long names are cut");
    assert!(approx_eq(names[0].2.color.a, 1.0));
    assert!(approx_eq(names[2].2.color.a, 0.5), "a player who left is dimmed");
}

#[test]
fn zero_height_bands_draw_no_names_or_scores() {
    let state = state(Some(arena()));
    let no_names = texts(&items(&document(json!({"nameH": 0, "nameFont": 3})), &state));
    assert!(!no_names.iter().any(|(_, _, style)| style.font_id.as_deref() == Some("3")));
    assert!(no_names.iter().any(|(_, t, _)| t == "0050"), "the scores stay");
    let no_scores = texts(&items(&document(json!({"scoreH": 0})), &state));
    assert!(!no_scores.iter().any(|(_, t, _)| t == "0050"));
    assert!(no_scores.iter().any(|(_, t, _)| t == "me"), "the names stay");
    let bare = texts(&items(&document(json!({"scoreH": 0, "nameH": 0})), &state));
    assert!(bare.iter().all(|(_, t, _)| is_rank_label(t)), "only the rank labels are left");
}

#[test]
fn a_player_who_left_keeps_the_place_of_the_bars() {
    let document = document(json!({"gap": 0, "nameH": 0, "scoreH": 0}));
    let mut arena = arena();
    arena.players[1].left = true;
    let rects = rects(&items(&document, &state(Some(arena))));
    // Bars of oneself and of the player who left stay in their columns (100 px each).
    assert!(approx_eq(rects[0].0.x, 100.0 / W) && approx_eq(rects[1].0.x, 200.0 / W));
}

/// docs/battle-arena.md A2 (render side): 153 is my EX minus the value of the rival (2.3, 3), so
/// its sign follows the rank: positive when first, negative when behind, zero on a tie.
#[test]
fn a2_difference_153_is_my_ex_minus_the_rival_value() {
    let diff = |my_ex: u32, rival: u32| {
        let state = SkinDrawState {
            total_notes: 50,
            play_screen: true,
            ex_score: my_ex,
            target_ex_score: Some(rival),
            projected_target_ex_score: Some(rival),
            ..Default::default()
        };
        skin_state_number(153, &state)
    };
    assert_eq!(diff(4, 3), Some(1), "first: the rival is behind");
    assert_eq!(diff(2, 4), Some(-2), "second: the rival is ahead");
    assert_eq!(diff(4, 4), Some(0), "a tie");
}

/// docs/battle-arena.md A3 (render side): 153 and 121 read the rival of the frame they are drawn
/// in, so when the rival changes they show the new rival's values.
#[test]
fn a3_rival_numbers_follow_the_rival_of_each_frame() {
    let frame = |my_ex: u32, rival_current: u32, rival_value: u32| SkinDrawState {
        total_notes: 50,
        play_screen: true,
        ex_score: my_ex,
        target_ex_score: Some(rival_current),
        projected_target_ex_score: Some(rival_value),
        ..Default::default()
    };
    let first = frame(2, 4, 4);
    assert_eq!(skin_state_number(153, &first), Some(-2));
    assert_eq!(skin_state_number(121, &first), Some(4));
    // Another rival: its current EX is 3 and its value at my position is 1.
    let second = frame(4, 3, 1);
    assert_eq!(skin_state_number(153, &second), Some(3));
    assert_eq!(skin_state_number(121, &second), Some(3));
}

/// docs/battle-arena.md A4: the bars are split evenly by the number of players, oneself is on the
/// left in blue and the others follow in the colours of 2.2. The seat of oneself changes nothing.
#[test]
fn a4_eight_players_share_the_width_in_the_colours_of_2_2_whatever_my_seat() {
    let spec_colours: [(u8, u8, u8); 8] = [
        (0x3A, 0x8D, 0xFF),
        (0xFF, 0x4D, 0x4D),
        (0xFF, 0xD2, 0x3F),
        (0x9B, 0xE0, 0x3D),
        (0xB3, 0x6B, 0xFF),
        (0xFF, 0x9A, 0x3D),
        (0x3D, 0xE0, 0xE0),
        (0xFF, 0x7A, 0xC8),
    ];
    let document = document(json!({"gap": 0, "nameH": 0, "scoreH": 0}));
    let arena_with = |self_seat: u8, others: [u8; 7]| {
        let mut players = vec![player(self_seat, "me", true, 1, 50)];
        for (i, seat) in others.into_iter().enumerate() {
            players.push(player(seat, &format!("p{i}"), false, 1, 50));
        }
        ArenaRenderSnapshot { self_seat, self_rank: 1, result_final: false, players }
    };
    for (self_seat, others) in [(5_u8, [1_u8, 2, 3, 4, 6, 7, 8]), (1, [2, 3, 4, 5, 6, 7, 8])] {
        let items = rects(&items(&document, &state(Some(arena_with(self_seat, others)))));
        assert_eq!(items.len(), 8, "seat {self_seat}: every player has a bar");
        for (i, (rect, color)) in items.iter().enumerate() {
            assert!(
                approx_eq(rect.x, (100.0 + 50.0 * i as f32) / W),
                "seat {self_seat} column {i}"
            );
            assert!(approx_eq(rect.width, 50.0 / W), "one eighth of 400 px");
            assert!(approx_eq(rect.height, 150.0 / H), "EX 50 of 100 on 300 px");
            let (r, g, b) = spec_colours[i];
            assert!(same_color(*color, (r, g, b)), "seat {self_seat} bar {i}");
        }
    }
}

/// docs/battle-arena.md A7 (skin side): 20300 (the 1v1 opponent) is off in an arena, and 20400
/// (the arena) is off in a 1v1 round.
#[test]
fn a7_20300_is_off_in_an_arena_and_20400_is_off_in_one_versus_one() {
    let in_arena = state(Some(arena()));
    assert!(!test_skin_op(20_300, &[], &in_arena), "an arena has no 1v1 opponent");
    assert!(test_skin_op(20_400, &[], &in_arena));

    let versus = SkinDrawState {
        lr2_opponent: Some(crate::snapshot::OpponentRenderSnapshot::default()),
        ..state(None)
    };
    assert!(test_skin_op(20_300, &[], &versus));
    assert!(!test_skin_op(20_400, &[], &versus), "a 1v1 round has no arena");
}

/// docs/battle-arena.md A13: a name that fits the column when shrunk to 60 % keeps all of its
/// characters (shrunk by the renderer); a longer one is cut to the characters that fit, with `…`.
#[test]
fn a13_names_shrink_to_sixty_percent_before_they_are_cut_with_an_ellipsis() {
    let document = document(json!({"gap": 0, "nameH": 30, "scoreH": 20, "nameFont": 3}));
    // Columns are 100 px. A 24 px name of 11 ASCII letters is 158 px wide: it fits at 63 %.
    // A 12-letter one is 173 px: it would need 58 %, so it is cut.
    let mut arena = arena();
    arena.players[0].name = "abcdefghijk".to_string();
    arena.players[1].name = "abcdefghijkl".to_string();
    let texts = texts(&items(&document, &state(Some(arena))));
    let names: Vec<_> =
        texts.iter().filter(|(_, _, style)| style.font_id.as_deref() == Some("3")).collect();
    assert_eq!(names[0].1, "abcdefghijk", "shrunk, not cut");
    assert!(matches!(names[0].2.overflow, TextOverflow::Shrink));
    assert!(approx_eq(names[0].2.max_width, 100.0 / W), "the width of one column");
    assert_eq!(names[1].1, "abcdefghij…", "as many letters as fit at 60 %, then the ellipsis");
}

/// A frame of `w` px at (100, 200) from the bottom (top edge at y = 580), 300 px tall.
fn sized_document(definition: serde_json::Value, w: i32) -> SkinDocument {
    let mut definition = definition;
    definition["id"] = json!("arena");
    serde_json::from_value(json!({
        "type": 0, "w": 1920, "h": 1080,
        "arenaGraph": [definition],
        "destination": [{"id": "arena", "op": [20400],
            "dst": [{"x": 100, "y": 200, "w": w, "h": 300}]}]
    }))
    .unwrap()
}

/// docs/battle-arena.md A5b (render side): `labelPos` picks the place of a text rank label. The
/// bar area is 250 px (300 - nameH 30 - scoreH 20) from y = 580; oneself (2nd) has a 125 px bar,
/// the leader (1st) a full bar and the 3rd and 4th no bar.
#[test]
fn a5b_label_pos_inside_puts_the_rank_label_at_the_bar_tip() {
    let label_y = |definition: serde_json::Value, text: &str| {
        let drawn = items(&document(definition), &state(Some(arena())));
        texts(&drawn).into_iter().find(|(_, t, _)| t == text).unwrap().0.y
    };
    let base = json!({"gap": 4, "nameH": 30, "scoreH": 20});
    let with = |pos: &str| {
        let mut definition = base.clone();
        definition["labelPos"] = json!(pos);
        definition
    };
    // inside: the top at the tip (oneself 580 + 250 - 125 = 705); a full bar and a bar of 0 too.
    assert!(approx_eq(label_y(with("inside"), "2nd"), 705.0 / H));
    assert!(approx_eq(label_y(with("inside"), "1st"), 580.0 / H));
    assert!(approx_eq(label_y(with("inside"), "3rd"), 806.0 / H), "bar 0: bottom of the area");
    // above (explicit, omitted, and an unknown value): right above the tip (705 - 24).
    for definition in [with("above"), base.clone(), with("middle")] {
        assert!(approx_eq(label_y(definition.clone(), "2nd"), 681.0 / H), "{definition}");
        assert!(approx_eq(label_y(definition.clone(), "1st"), 580.0 / H), "{definition}");
        assert!(approx_eq(label_y(definition, "4th"), 806.0 / H));
    }
}

/// docs/battle-arena.md A5c (render side): an image rank label in an 8-player graph (267 px, so a
/// column of 33.375 px) shrinks to 31.375 px wide at the same aspect ratio; a 3-player graph keeps
/// 80 x 40. The position uses the scaled height. The source is 80 px wide, 8 labels of 40 px.
#[test]
fn a5c_image_labels_shrink_to_their_column_and_the_position_uses_the_scaled_height() {
    let sources = HashMap::from([(
        "12".to_string(),
        crate::skin::SkinDocumentTexture {
            source_id: "12".to_string(),
            texture: crate::skin::SkinTextureId(12),
            source_size: crate::skin::SkinImageSize { width: 80.0, height: 320.0 },
        },
    )]);
    let label_rects = |definition: serde_json::Value, w: i32, arena: ArenaRenderSnapshot| {
        let document = sized_document(definition, w);
        let drawn = document.static_image_render_items(&sources, &state(Some(arena)));
        drawn
            .into_iter()
            .filter_map(|item| match item {
                SkinRenderItem::Image { rect, .. } => Some(rect),
                _ => None,
            })
            .collect::<Vec<Rect>>()
    };
    let base = json!({"labelSrc": 12, "labelX": 0, "labelY": 0, "labelW": 80, "labelH": 40,
        "gap": 4, "nameH": 0, "scoreH": 0});

    // 8 players: oneself 50 (bar 150), the 2nd 100 (full 300), the 8th 2 (bar 6 px, shorter than
    // the scaled label of 15.6875 px); the others 50.
    let eight_players = |self_rank: u8| {
        let mut players: Vec<ArenaPlayerRenderSnapshot> =
            (1..=8).map(|rank| player(rank, &format!("p{rank}"), rank == 1, rank, 50)).collect();
        players[1].bar_ex = 100;
        players[7].bar_ex = 2;
        ArenaRenderSnapshot { self_seat: 1, self_rank, result_final: false, players }
    };
    let rects = label_rects(base.clone(), 267, eight_players(1));
    assert_eq!(rects.len(), 8);
    for rect in &rects {
        assert!(approx_eq(rect.width, 31.375 / W), "width {}", rect.width);
        assert!(approx_eq(rect.height, 15.6875 / H), "height {}", rect.height);
    }
    // The 8th label (index 7) is inside the 6 px bar: 580 + 300 - 15.6875 from the top.
    let mut inside = base.clone();
    inside["labelPos"] = json!("inside");
    let rects = label_rects(inside, 267, eight_players(1));
    assert!(approx_eq(rects[7].y, (580.0 + 300.0 - 15.6875) / H), "inside: {}", rects[7].y);
    // Above: the tip is at 294, so the label top is 294 - 15.6875.
    let rects = label_rects(base.clone(), 267, eight_players(1));
    assert!(approx_eq(rects[7].y, (580.0 + 294.0 - 15.6875) / H), "above: {}", rects[7].y);

    // 3 players in the same frame: a column of 89 px, so 80 x 40 is kept.
    let three = ArenaRenderSnapshot {
        self_seat: 1,
        self_rank: 1,
        result_final: false,
        players: vec![
            player(1, "me", true, 1, 100),
            player(2, "a", false, 2, 50),
            player(3, "b", false, 3, 50),
        ],
    };
    for rect in label_rects(base, 267, three) {
        assert!(approx_eq(rect.width, 80.0 / W) && approx_eq(rect.height, 40.0 / H));
    }
}

// ---------------------------------------------------------------------------------------------
// docs/battle-arena.md 4.4 (`arenaList`), A16. The frame is 200 x 120 px at (100, 200) from the
// bottom, so its top edge is at y = 760 from the top. Sizes and gaps the spec leaves open (the
// width of the rank, of the score, the column gap) are not fixed here.
// ---------------------------------------------------------------------------------------------

const LIST_TOP: f32 = 760.0;

fn list_document(definition: serde_json::Value, frame_h: i32) -> SkinDocument {
    let mut definition = definition;
    definition["id"] = json!("list");
    serde_json::from_value(json!({
        "type": 0, "w": 1920, "h": 1080,
        "arenaList": [definition],
        "destination": [{"id": "list", "op": [20400],
            "dst": [{"x": 100, "y": 200, "w": 200, "h": frame_h}]}]
    }))
    .unwrap()
}

fn list_state(arena: Option<ArenaRenderSnapshot>) -> SkinDrawState {
    state(arena)
}

/// The names of the list: texts drawn with the name font `"3"`.
fn list_names(items: &[SkinRenderItem]) -> Vec<(Point, String, TextStyle)> {
    texts(items).into_iter().filter(|(_, _, style)| style.font_id.as_deref() == Some("3")).collect()
}

/// Four players of `arena()` with the ranks given in `ranks` (graph order: me, a, b, d).
fn arena_ranked(ranks: [u8; 4]) -> ArenaRenderSnapshot {
    let mut arena = arena();
    for (player, rank) in arena.players.iter_mut().zip(ranks) {
        player.rank = rank;
    }
    arena
}

#[test]
fn a16_rows_keep_the_graph_order_and_colours_and_do_not_reorder_on_rank_changes() {
    let document = list_document(json!({"nameFont": 3}), 120);
    let first = items(&document, &list_state(Some(arena_ranked([2, 1, 3, 4]))));
    let names = list_names(&first);
    let order: Vec<&str> = names.iter().map(|(_, name, _)| name.as_str()).collect();
    assert_eq!(order, ["me", "a", "b", "d"], "the graph order, oneself first");
    let spec_colours =
        [(0x3A, 0x8D, 0xFF), (0xFF, 0x4D, 0x4D), (0xFF, 0xD2, 0x3F), (0x9B, 0xE0, 0x3D)];
    for ((_, _, style), rgb) in names.iter().zip(spec_colours) {
        assert!(same_color(style.color, rgb), "the colour of the bar");
    }

    // The ranks swap: the names keep their rows and their colours, only the rank changes.
    let swapped = items(&document, &list_state(Some(arena_ranked([4, 3, 2, 1]))));
    let again: Vec<(String, Color)> =
        list_names(&swapped).into_iter().map(|(_, name, style)| (name, style.color)).collect();
    let before: Vec<(String, Color)> =
        names.iter().map(|(_, name, style)| (name.clone(), style.color)).collect();
    assert_eq!(again, before);
}

#[test]
fn a16_rows_are_one_name_per_row_left_aligned_and_centred_in_the_row() {
    let document = list_document(json!({"nameFont": 3}), 120);
    let items = items(&document, &list_state(Some(arena())));
    let names = list_names(&items);
    assert_eq!(names.len(), 4);
    let row_h = 120.0 / 4.0;
    for (row, (origin, _, style)) in names.iter().enumerate() {
        assert!(approx_eq(origin.x, 100.0 / W), "row {row}: flush left in the frame");
        assert_eq!(style.align, TextAlign::Left);
        let row_top = LIST_TOP + row as f32 * row_h;
        let centred = row_top + (row_h - style.size * H) / 2.0;
        assert!(approx_eq(origin.y, centred / H), "row {row}: centred in its row");
        assert!(origin.y >= row_top / H && origin.y + style.size <= (row_top + row_h) / H + 1e-6);
    }
}

#[test]
fn a16_two_columns_fill_the_left_first_and_an_odd_count_gives_the_left_one_more_row() {
    let document = list_document(json!({"nameFont": 3, "columns": 2}), 120);
    // Four players: two rows in each column.
    let names = list_names(&items(&document, &list_state(Some(arena()))));
    let at = |name: &str| names.iter().find(|(_, n, _)| n == name).unwrap().0;
    let row_h = 60.0;
    for (name, column, row) in [("me", 0, 0), ("a", 0, 1), ("b", 1, 0), ("d", 1, 1)] {
        let origin = at(name);
        let left = column == 0;
        assert_eq!(origin.x * W < 200.0, left, "{name} is in the left column");
        let row_top = LIST_TOP + row as f32 * row_h;
        let (_, _, style) = names.iter().find(|(_, n, _)| n == name).unwrap();
        assert!(origin.y * H >= row_top && origin.y * H + style.size * H <= row_top + row_h + 1e-3);
    }

    // Three players: the left column has two rows, the right one.
    let mut three = arena();
    three.players.truncate(3);
    let names = list_names(&items(&document, &list_state(Some(three))));
    let b = names.iter().find(|(_, n, _)| n == "b").unwrap().0;
    assert!(b.x * W > 200.0, "the third player is in the right column");
    assert!(approx_eq(b.y * H, LIST_TOP + (row_h - names[2].2.size * H) / 2.0));
}

#[test]
fn a16_text_is_eighty_percent_of_the_row_and_never_above_max_text_h() {
    // Four rows of 30 px: 24 px text.
    let short = list_document(json!({"nameFont": 3}), 120);
    let size = list_names(&items(&short, &list_state(Some(arena()))))[0].2.size;
    assert!(approx_eq(size * H, 24.0));
    // Four rows of 100 px: the default maximum of 28 px applies.
    let tall = list_document(json!({"nameFont": 3}), 400);
    let size = list_names(&items(&tall, &list_state(Some(arena()))))[0].2.size;
    assert!(approx_eq(size * H, 28.0), "capped by maxTextH");
    // A lower maxTextH caps it again.
    let capped = list_document(json!({"nameFont": 3, "maxTextH": 16}), 400);
    let size = list_names(&items(&capped, &list_state(Some(arena()))))[0].2.size;
    assert!(approx_eq(size * H, 16.0));
}

#[test]
fn a16_rank_and_score_appear_only_when_asked() {
    let plain = list_document(json!({"nameFont": 3}), 120);
    let texts_plain = texts(&items(&plain, &list_state(Some(arena()))));
    assert!(!texts_plain.iter().any(|(_, t, _)| is_rank_label(t)), "no rank by default");
    assert!(!texts_plain.iter().any(|(_, t, _)| t == "0050"), "no score by default");

    let both = list_document(json!({"nameFont": 3, "rank": true, "score": true}), 120);
    let texts_both = texts(&items(&both, &list_state(Some(arena()))));
    let labels: Vec<&str> = texts_both
        .iter()
        .filter(|(_, t, _)| is_rank_label(t))
        .map(|(_, t, _)| t.as_str())
        .collect();
    assert_eq!(labels.len(), 4, "one rank per row");
    let scores: Vec<&(Point, String, TextStyle)> = texts_both
        .iter()
        .filter(|(_, t, _)| t.len() == 4 && t.chars().all(|c| c.is_ascii_digit()))
        .collect();
    assert_eq!(scores.len(), 4);
    for (origin, _, style) in &scores {
        assert_eq!(style.align, TextAlign::Right, "the score is right aligned");
        assert!(approx_eq(origin.x * W + style.max_width * W, 300.0), "ends at the right edge");
    }
    // The rank is left of the name, and the score right of it, on the same row.
    let names = list_names(&items(&both, &list_state(Some(arena()))));
    let rank_me = texts_both.iter().find(|(_, t, _)| t == "2nd").unwrap().0;
    assert!(rank_me.x < names[0].0.x && approx_eq(rank_me.y, names[0].0.y));
    assert!(scores[0].0.x > names[0].0.x);
}

#[test]
fn a16_long_names_shrink_before_they_are_cut_with_an_ellipsis() {
    // A 200 px column: a 24 px name of 20 letters (288 px) fits at 69 %, so it stays whole.
    // 24 letters (346 px) would need 58 %, so it is cut.
    let document = list_document(json!({"nameFont": 3}), 120);
    let mut arena = arena();
    arena.players[0].name = "a".repeat(20);
    arena.players[1].name = "b".repeat(24);
    let names = list_names(&items(&document, &list_state(Some(arena))));
    assert_eq!(names[0].1, "a".repeat(20), "shrunk, not cut");
    assert!(matches!(names[0].2.overflow, TextOverflow::Shrink));
    assert!(approx_eq(names[0].2.max_width, 200.0 / W));
    assert!(names[1].1.ends_with('…') && names[1].1.chars().count() < 24);
}

#[test]
fn a16_a_player_who_left_is_drawn_faded() {
    let document = list_document(json!({"nameFont": 3, "rank": true, "score": true}), 120);
    let mut arena = arena();
    arena.players[2].left = true;
    let items = items(&document, &list_state(Some(arena)));
    let names = list_names(&items);
    let alpha: Vec<f32> = names.iter().map(|(_, _, style)| style.color.a).collect();
    assert_eq!(alpha, [1.0, 1.0, 0.5, 1.0], "only the player who left is faded");
}

#[test]
fn a16_nothing_is_drawn_outside_an_arena_in_either_layout() {
    for definition in
        [json!({"nameFont": 3}), json!({"layout": "flow", "rank": true, "score": true})]
    {
        let document = list_document(definition, 120);
        assert!(items(&document, &list_state(None)).is_empty());
    }
}

#[test]
fn a16_flow_wraps_at_the_right_edge_and_keeps_the_order() {
    // 200 px wide, 20 px text: an 8-letter name is 96 px, two do not fit on one line.
    let document = list_document(json!({"layout": "flow", "nameFont": 3, "maxTextH": 20}), 120);
    let mut arena = arena();
    for player in arena.players.iter_mut() {
        player.name = "abcdefgh".to_string();
    }
    let names = list_names(&items(&document, &list_state(Some(arena))));
    assert_eq!(names.len(), 4, "everything fits in the height");
    for (origin, _, style) in &names {
        assert!(
            origin.x * W + style.max_width * W <= 300.0 + 1e-3,
            "no text crosses the right edge"
        );
    }
    let ys: Vec<f32> = names.iter().map(|(origin, _, _)| origin.y).collect();
    assert!(ys.windows(2).all(|pair| pair[0] < pair[1]), "each name goes to a new line: {ys:?}");
    let order: Vec<&str> = names.iter().map(|(_, name, _)| name.as_str()).collect();
    assert_eq!(order, ["abcdefgh"; 4]);
}

#[test]
fn a16_flow_text_shrinks_to_fit_the_height_and_stops_at_12_px() {
    let mut arena = arena();
    for player in arena.players.iter_mut() {
        player.name = "abcdefgh".to_string();
    }
    // 28 px would need more height than the 120 px frame has: smaller text, all names drawn.
    let fits = list_document(json!({"layout": "flow", "nameFont": 3, "maxTextH": 28}), 120);
    let names = list_names(&items(&fits, &list_state(Some(arena.clone()))));
    assert_eq!(names.len(), 4);
    let size = names[0].2.size * H;
    assert!((12.0..28.0 - 1e-3).contains(&size), "shrunk, not below 12 px: {size}");
    for (origin, _, style) in &names {
        assert!(origin.y * H + style.size * H <= LIST_TOP + 120.0 + 1e-3, "inside the frame");
    }

    // A 30 px frame does not hold even 12 px lines for all names: the lines that fit are drawn.
    let tight = list_document(json!({"layout": "flow", "nameFont": 3, "maxTextH": 28}), 20);
    let names = list_names(&items(&tight, &list_state(Some(arena))));
    assert!(names.len() < 4, "the rest is not drawn");
    assert!(approx_eq(names[0].2.size * H, 12.0), "the smallest text is 12 px");
}

#[test]
fn a16_flow_cuts_only_a_name_longer_than_the_width() {
    let document = list_document(json!({"layout": "flow", "nameFont": 3, "maxTextH": 20}), 120);
    let mut arena = arena();
    arena.players[0].name = "abc".to_string();
    arena.players[1].name = "x".repeat(30);
    let names = list_names(&items(&document, &list_state(Some(arena))));
    assert_eq!(names[0].1, "abc", "a short name is not cut");
    assert!(names[1].1.ends_with('…'), "a name wider than the frame is cut");
    assert!(names[1].0.x * W + names[1].2.max_width * W <= 300.0 + 1e-3);
}

#[test]
fn a16_flow_keeps_rank_and_score_with_their_name() {
    let document = list_document(
        json!({"layout": "flow", "nameFont": 3, "maxTextH": 20, "rank": true, "score": true}),
        120,
    );
    let all = texts(&items(&document, &list_state(Some(arena()))));
    let at = |text: &str| all.iter().find(|(_, t, _)| t == text).unwrap().0;
    let name = list_names(&items(&document, &list_state(Some(arena()))))[0].0;
    let rank = at("2nd");
    let score = at("0050");
    assert!(approx_eq(rank.y, name.y) && approx_eq(score.y, name.y), "one chunk on one line");
    assert!(rank.x < name.x && name.x < score.x, "rank, name, score in that order");
}

/// The rank labels and the four-digit EX scores of the list.
fn list_figures(items: &[SkinRenderItem]) -> Vec<(Point, String, TextStyle)> {
    texts(items)
        .into_iter()
        .filter(|(_, text, _)| {
            is_rank_label(text) || (text.len() == 4 && text.chars().all(|c| c.is_ascii_digit()))
        })
        .collect()
}

/// The player names of `arena()`, drawn with the bundled font unless `nameFont` says otherwise.
fn list_plain_names(items: &[SkinRenderItem]) -> Vec<(Point, String, TextStyle)> {
    texts(items)
        .into_iter()
        .filter(|(_, text, _)| ["me", "a", "b", "d"].contains(&text.as_str()))
        .collect()
}

fn is_white(color: Color) -> bool {
    same_color(color, (0xFF, 0xFF, 0xFF)) && approx_eq(color.a, 1.0)
}

#[test]
fn a16b_rows_score_and_rank_take_score_font_and_names_keep_name_font() {
    let document =
        list_document(json!({"nameFont": 3, "scoreFont": 4, "rank": true, "score": true}), 120);
    let items = items(&document, &list_state(Some(arena())));
    let figures = list_figures(&items);
    assert_eq!(figures.len(), 8, "one rank and one score per row");
    for (_, text, style) in &figures {
        assert_eq!(style.font_id.as_deref(), Some("4"), "{text} uses scoreFont");
        assert!(is_white(style.color), "{text} stays white");
    }
    let names = list_names(&items);
    assert_eq!(names.len(), 4, "names keep nameFont");
    assert_eq!(texts(&items).len(), 12, "nothing else is drawn");
}

#[test]
fn a16b_rows_without_score_font_draw_score_and_rank_with_the_bundled_font() {
    let document = list_document(json!({"nameFont": 3, "rank": true, "score": true}), 120);
    let items = items(&document, &list_state(Some(arena())));
    let figures = list_figures(&items);
    assert_eq!(figures.len(), 8, "one rank and one score per row");
    for (_, text, style) in &figures {
        assert_eq!(style.font_id, None, "{text} uses the bundled font");
        assert!(is_white(style.color), "{text} stays white");
    }
    assert_eq!(list_names(&items).len(), 4, "names keep nameFont");
}

#[test]
fn a16b_rows_name_uses_the_bundled_font_when_name_font_is_omitted() {
    let document = list_document(json!({"scoreFont": 4, "rank": true, "score": true}), 120);
    let items = items(&document, &list_state(Some(arena())));
    let names = list_plain_names(&items);
    assert_eq!(names.len(), 4);
    for (_, name, style) in &names {
        assert_eq!(style.font_id, None, "{name} uses the bundled font");
    }
    for (_, _, style) in &list_figures(&items) {
        assert_eq!(style.font_id.as_deref(), Some("4"));
    }
}

#[test]
fn a16b_flow_score_and_rank_take_score_font_and_names_keep_name_font() {
    let document = list_document(
        json!({"layout": "flow", "nameFont": 3, "scoreFont": 4, "maxTextH": 20,
               "rank": true, "score": true}),
        120,
    );
    let items = items(&document, &list_state(Some(arena())));
    let figures = list_figures(&items);
    assert_eq!(figures.len(), 8, "one rank and one score per player");
    for (_, text, style) in &figures {
        assert_eq!(style.font_id.as_deref(), Some("4"), "{text} uses scoreFont");
        assert!(is_white(style.color), "{text} stays white");
    }
    assert_eq!(list_names(&items).len(), 4, "names keep nameFont");
}

#[test]
fn a16b_flow_without_score_font_draws_score_and_rank_with_the_bundled_font() {
    let document = list_document(
        json!({"layout": "flow", "nameFont": 3, "maxTextH": 20, "rank": true, "score": true}),
        120,
    );
    let items = items(&document, &list_state(Some(arena())));
    let figures = list_figures(&items);
    assert_eq!(figures.len(), 8, "one rank and one score per player");
    for (_, text, style) in &figures {
        assert_eq!(style.font_id, None, "{text} uses the bundled font");
        assert!(is_white(style.color), "{text} stays white");
    }
    assert_eq!(list_names(&items).len(), 4, "names keep nameFont");
}

#[test]
fn a16b_flow_name_uses_the_bundled_font_when_name_font_is_omitted() {
    let document = list_document(
        json!({"layout": "flow", "scoreFont": 4, "maxTextH": 20, "rank": true, "score": true}),
        120,
    );
    let items = items(&document, &list_state(Some(arena())));
    let names = list_plain_names(&items);
    assert_eq!(names.len(), 4);
    for (_, name, style) in &names {
        assert_eq!(style.font_id, None, "{name} uses the bundled font");
    }
    for (_, _, style) in &list_figures(&items) {
        assert_eq!(style.font_id.as_deref(), Some("4"));
    }
}
