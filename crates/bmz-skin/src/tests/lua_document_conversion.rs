//! Lua-generated skin definitions that the API extension must not reinterpret:
//! `font.fallback` forms and Unicode strings.

use super::*;
use bmz_skin_document::SkinFontFallbackDef;

#[test]
fn lua_destination_options_ignore_nested_tables_like_beatoraja() {
    let root = TestDir::created("bmz-lua-nested-destination-options");
    let path = root.join("skin.luaskin");
    fs::write(
        &path,
        r#"return {type=5, destination={
            {id='rank', op={{2, 3}, 200}, dst={{x=0, y=0, w=10, h=10}}},
            {id='cover', op={80, {270}, {271}, false}, dst={{x=0, y=0, w=10, h=10}}},
            {id='mask', op={{190, 191}, 2, 975}, dst={{x=0, y=0, w=10, h=10}}}
        }}"#,
    )
    .unwrap();
    let loaded =
        load_lua_skin(&path, SkinKind::Select, &BTreeMap::new(), &BTreeMap::new()).unwrap();
    let options = loaded.document.all_destinations(&[200, 80, 2, 975]);
    assert_eq!(options[0].op, [200]);
    assert_eq!(options[1].op, [80]);
    assert_eq!(options[2].op, [2, 975]);
    // The Lua compatibility rule must not make ordinary JSON accept bad ops.
    assert!(
        serde_json::from_value::<SkinDocument>(serde_json::json!({
            "destination": [{"id":"bad", "op":[[2, 3], 200]}]
        }))
        .is_err()
    );
}

#[test]
fn installed_social_play_document_decodes_when_available() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/skins");
    for name in ["play_7"] {
        let entry = root.join(format!("SocialSkin/lua/{name}.luaskin"));
        if !entry.is_file() {
            continue;
        }
        let context = SkinPathContext::new(&entry, [root.clone()]).unwrap();
        let loaded = load_lua_skin_with_path_context(
            &context,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &LuaLoadRuntimeState::default(),
            &BTreeMap::new(),
        )
        .unwrap();
        assert!(!loaded.document.destination.is_empty());
    }
}

#[test]
fn installed_social_documents_decode_when_available() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/skins");
    let state = LuaLoadRuntimeState {
        number_values: BTreeMap::from([(74, 1000), (71, 1500), (150, 1400), (121, 1450)]),
        ..Default::default()
    };
    for name in [
        "select",
        "play_7",
        "decide",
        "decide2",
        "result",
        "result_course",
        "result_simple",
        "result_course_simple",
        "result2",
        "result2_course",
        "result3",
    ] {
        let entry = root.join(format!("SocialSkin/lua/{name}.luaskin"));
        if !entry.is_file() {
            continue;
        }
        let context = SkinPathContext::new(&entry, [root.clone()]).unwrap();
        let loaded = load_lua_skin_with_path_context(
            &context,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &state,
            &BTreeMap::new(),
        )
        .unwrap_or_else(|error| panic!("{name}: {error:#}"));
        assert!(!loaded.document.destination.is_empty());
    }
}

#[test]
fn lua_font_fallback_forms_and_unicode_strings_reach_the_document() {
    for mode in [LuaSkinRuntimeMode::Auto, LuaSkinRuntimeMode::Compat] {
        let root = unique_test_dir("bmz-lua-font-fallback");
        fs::create_dir_all(&root).unwrap();
        let path = root.join("skin.luaskin");
        fs::write(
            &path,
            r#"
            local s = require('main_state')
            return {type=5, font={
                {id='list', path='font/main.ttf', fallback={'font/記号.ttf', {path='font/絵文字.ttc', type=1}}},
                {id='single', path='font/main.ttf', fallback='font/b.ttf'},
                {id='object', path='font/main.ttf', fallback={path='font/c.ttf', type=2}},
                {id='empty', path='font/main.ttf', fallback={}},
                {id='invalid', path='font/main.ttf', fallback={{type=1}, 42}},
            }, text={
                {id='constant', font='list', size=16, constantText='日本語 ♪ 🎵 é'},
                {id='live', font='list', size=16, value=function() return s.text(12) .. '／' .. '★' end},
            }}
            "#,
        )
        .unwrap();
        let mut loaded = load_lua_skin_with_runtime_state(
            &path,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &LuaLoadRuntimeState { runtime_mode: mode, ..Default::default() },
        )
        .unwrap();
        let fallback = |id: &str| {
            loaded.document.font.iter().find(|font| font.id == id).unwrap().fallback.clone()
        };
        let entry = |path: &str, font_type| SkinFontFallbackDef { path: path.into(), font_type };
        assert_eq!(fallback("list"), [entry("font/記号.ttf", 0), entry("font/絵文字.ttc", 1)]);
        assert_eq!(fallback("single"), [entry("font/b.ttf", 0)]);
        assert_eq!(fallback("object"), [entry("font/c.ttf", 2)]);
        assert!(fallback("empty").is_empty());
        assert!(fallback("invalid").is_empty());
        assert_eq!(loaded.document.text[0].constant_text, "日本語 ♪ 🎵 é");

        let state = TestLuaMainState {
            texts: BTreeMap::from([(12, "曲名".to_string())]),
            ..Default::default()
        };
        let live = &loaded.document.text[1];
        if let Some(id) = live.value_expr.strip_prefix(lua::LUA_VALUE_CALLBACK_PREFIX) {
            let runtime = loaded.lua_runtime.as_mut().unwrap();
            assert_eq!(
                runtime.evaluate_text(id.parse().unwrap(), &state).as_deref(),
                Some("曲名／★")
            );
        } else {
            assert_eq!(mode, LuaSkinRuntimeMode::Auto, "compat keeps text values in Lua");
        }
    }
}

/// docs/battle-arena.md 4.1: `arenaGraph` is declared the same way in Lua and in JSON, with the
/// documented defaults for the omitted items.
#[test]
fn lua_and_json_arena_graph_decode_with_the_documented_items_and_defaults() {
    let root = TestDir::created("bmz-lua-arena-graph");
    let path = root.join("skin.luaskin");
    fs::write(
        &path,
        r#"local skin = {type=0, w=1920, h=1080}
        skin.arenaGraph = {
          { id = "arena-graph", labelSrc = 12, labelX = 1, labelY = 2, labelW = 64, labelH = 24,
            gap = 6, nameH = 30, nameFont = 3, scoreH = 20 },
          { id = "bare" },
        }
        skin.arenaList = {
          { id = "arena-list", layout = "flow", nameFont = 3, columns = 2, score = true, rank = true,
            maxTextH = 20 },
          { id = "bare-list" },
        }
        skin.destination = {
          { id = "arena-graph", op = { 20400 }, dst = { { x = 1300, y = 250, w = 267, h = 561 } } },
        }
        return skin"#,
    )
    .unwrap();
    let loaded = load_lua_skin(&path, SkinKind::Play, &BTreeMap::new(), &BTreeMap::new()).unwrap();
    let json = serde_json::json!({
        "arenaGraph": [
            {"id": "arena-graph", "labelSrc": 12, "labelX": 1, "labelY": 2, "labelW": 64,
             "labelH": 24, "gap": 6, "nameH": 30, "nameFont": 3, "scoreH": 20},
            {"id": "bare"}
        ],
        "arenaList": [
            {"id": "arena-list", "layout": "flow", "nameFont": 3, "columns": 2, "score": true,
             "rank": true, "maxTextH": 20},
            {"id": "bare-list"}
        ]
    });
    let from_json: SkinDocument = serde_json::from_value(json).unwrap();
    for document in [&loaded.document, &from_json] {
        let [graph, bare] = &document.arena_graph[..] else {
            panic!("two arena graphs, got {}", document.arena_graph.len());
        };
        assert_eq!(graph.id, "arena-graph");
        assert_eq!(graph.label_src, "12");
        assert_eq!((graph.label_x, graph.label_y, graph.label_w, graph.label_h), (1, 2, 64, 24));
        assert_eq!((graph.gap, graph.name_h, graph.score_h), (6, 30, 20));
        assert_eq!(graph.name_font, "3");
        assert_eq!(bare.label_src, "");
        assert_eq!((bare.gap, bare.name_h, bare.score_h), (4, 28, 24), "documented defaults");
        assert_eq!(bare.name_font, "");
        let [list, bare] = &document.arena_list[..] else {
            panic!("two arena lists, got {}", document.arena_list.len());
        };
        assert_eq!(list.id, "arena-list");
        assert_eq!((list.name_font.as_str(), list.columns, list.max_text_h), ("3", 2, 20));
        assert!(list.score && list.rank);
        assert_eq!((list.layout.as_str(), bare.layout.as_str()), ("flow", "rows"));
        assert_eq!((bare.columns, bare.score, bare.rank, bare.max_text_h), (1, false, false, 28));
        assert_eq!(bare.name_font, "");
    }
    let destinations = loaded.document.all_destinations(&[20_400]);
    assert!(destinations.iter().any(|destination| destination.id == "arena-graph"));
}

/// docs/battle-arena.md 4.4 and A16b (skin side): `arenaList.scoreFont` is read from Lua and from
/// JSON as written next to `nameFont`, and an omitted one is empty (the bundled font).
#[test]
fn a16b_lua_and_json_arena_list_score_font_is_read_and_omitted_is_empty() {
    let root = TestDir::created("bmz-lua-arena-list-score-font");
    let path = root.join("skin.luaskin");
    fs::write(
        &path,
        r#"local skin = {type=0, w=1920, h=1080}
        skin.arenaList = {
          { id = "scored", nameFont = 3, scoreFont = 4, score = true, rank = true },
          { id = "bare", nameFont = 3, score = true },
        }
        skin.destination = {
          { id = "scored", op = { 20400 }, dst = { { x = 1300, y = 250, w = 267, h = 561 } } },
        }
        return skin"#,
    )
    .unwrap();
    let loaded = load_lua_skin(&path, SkinKind::Play, &BTreeMap::new(), &BTreeMap::new()).unwrap();
    let json = serde_json::json!({
        "arenaList": [
            {"id": "scored", "nameFont": 3, "scoreFont": 4, "score": true, "rank": true},
            {"id": "bare", "nameFont": 3, "score": true}
        ]
    });
    let from_json: SkinDocument = serde_json::from_value(json).unwrap();
    for document in [&loaded.document, &from_json] {
        let [scored, bare] = &document.arena_list[..] else {
            panic!("two arena lists, got {}", document.arena_list.len());
        };
        assert_eq!(scored.score_font, "4", "scoreFont is read as written");
        assert_eq!(scored.name_font, "3", "nameFont is not changed by scoreFont");
        assert!(scored.score && scored.rank);
        assert_eq!(bare.score_font, "", "omitted scoreFont is empty");
        assert_eq!(bare.name_font, "3");
    }
}

/// docs/battle-arena.md A5b (skin side): `labelPos` is read from Lua and from JSON as written, an
/// omitted one is empty (the renderer treats it as "above"), and an unknown value is kept as is.
#[test]
fn a5b_lua_and_json_arena_graph_label_pos_is_read_and_omitted_is_empty() {
    let root = TestDir::created("bmz-lua-arena-label-pos");
    let path = root.join("skin.luaskin");
    fs::write(
        &path,
        r#"local skin = {type=0, w=1920, h=1080}
        skin.arenaGraph = {
          { id = "inside", labelPos = "inside" },
          { id = "bare" },
          { id = "middle", labelPos = "middle" },
        }
        skin.destination = {
          { id = "inside", op = { 20400 }, dst = { { x = 1300, y = 250, w = 267, h = 561 } } },
        }
        return skin"#,
    )
    .unwrap();
    let loaded = load_lua_skin(&path, SkinKind::Play, &BTreeMap::new(), &BTreeMap::new()).unwrap();
    let json = serde_json::json!({
        "arenaGraph": [
            {"id": "inside", "labelPos": "inside"},
            {"id": "bare"},
            {"id": "middle", "labelPos": "middle"}
        ]
    });
    let from_json: SkinDocument = serde_json::from_value(json).unwrap();
    for document in [&loaded.document, &from_json] {
        let [inside, bare, middle] = &document.arena_graph[..] else {
            panic!("three arena graphs, got {}", document.arena_graph.len());
        };
        assert_eq!(inside.label_pos, "inside");
        assert_eq!(bare.label_pos, "", "omitted is empty");
        assert_eq!(middle.label_pos, "middle", "the renderer treats unknown values as above");
    }
}
