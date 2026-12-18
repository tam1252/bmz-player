//! `arenaGraph` (docs/battle-arena.md 4.1): one score bar per player of an arena, with the rank
//! label at the tip, the EX score and the name under the bar.
//!
//! The skin only places a frame. The frame is split from the top into the bar area, the EX score
//! band (`scoreH`) and the name band (`nameH`); the bar area is divided evenly by the number of
//! players. Nothing is drawn outside an arena.
use crate::skin::*;

/// Bar colours in graph order (docs/battle-arena.md 2.2). Oneself is always the first (blue).
const ARENA_COLORS: [(u8, u8, u8); 8] = [
    (0x3A, 0x8D, 0xFF),
    (0xFF, 0x4D, 0x4D),
    (0xFF, 0xD2, 0x3F),
    (0x9B, 0xE0, 0x3D),
    (0xB3, 0x6B, 0xFF),
    (0xFF, 0x9A, 0x3D),
    (0x3D, 0xE0, 0xE0),
    (0xFF, 0x7A, 0xC8),
];

/// Text height of the names and the EX scores relative to their band.
const ARENA_TEXT_HEIGHT_RATIO: f32 = 0.8;
/// A name is shrunk down to this ratio of its width before it is cut with an ellipsis.
const ARENA_NAME_MIN_SHRINK: f32 = 0.6;
/// Text height in px of a rank label drawn with the bundled font when `labelH` is not set.
const ARENA_LABEL_TEXT_PX: f32 = 24.0;
/// Outline width in px of the text drawn by the graph.
const ARENA_OUTLINE_PX: f32 = 1.5;
/// Opacity of the name of a player who left.
const ARENA_LEFT_ALPHA: f32 = 0.5;

/// The bar colour of the player at graph position `order` (0 is oneself).
pub(crate) fn arena_bar_color(order: usize) -> Color {
    let (r, g, b) = ARENA_COLORS[order.min(ARENA_COLORS.len() - 1)];
    Color::rgb(f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0)
}

/// `1st` `2nd` `3rd` `4th`.. for a rank (1-based).
pub(crate) fn arena_rank_label(rank: u8) -> String {
    let suffix = match rank {
        1 => "st",
        2 => "nd",
        3 => "rd",
        _ => "th",
    };
    format!("{rank}{suffix}")
}

/// Estimated width of `c` in em. The renderer's font metrics are not available while the plan is
/// built, so full-width characters count 1 em and the others 0.6 em.
fn estimated_em(c: char) -> f32 {
    let code = c as u32;
    if code < 0x2E80 || (0xFF61..=0xFF9F).contains(&code) { 0.6 } else { 1.0 }
}

fn estimated_width_px(text: &str, size_px: f32) -> f32 {
    text.chars().map(estimated_em).sum::<f32>() * size_px
}

/// Fits `name` to a column (docs/battle-arena.md 4.1): used as is when it fits after shrinking to
/// at most [`ARENA_NAME_MIN_SHRINK`] of its width (the renderer compresses the width), otherwise
/// cut to the characters that fit that way, with `…` at the end.
pub(crate) fn fit_arena_name(name: &str, column_px: f32, size_px: f32) -> String {
    let budget = column_px / ARENA_NAME_MIN_SHRINK;
    if estimated_width_px(name, size_px) <= budget {
        return name.to_string();
    }
    let ellipsis = "…";
    let mut used = estimated_width_px(ellipsis, size_px);
    let mut cut = String::new();
    for c in name.chars() {
        let next = used + estimated_em(c) * size_px;
        if next > budget {
            break;
        }
        used = next;
        cut.push(c);
    }
    cut.push_str(ellipsis);
    cut
}

/// Size and vertical position of a rank label, in px (docs/battle-arena.md 4.1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ArenaLabelLayout {
    pub width: f32,
    pub height: f32,
    /// Top edge measured from the top of the bar area.
    pub top: f32,
}

/// Lays out a rank label. `label_w` x `label_h` is the drawn size; with `fit_column` (image
/// labels) a label wider than `column_px - 2` shrinks keeping its aspect ratio (never enlarged).
/// `inside` puts the top edge at the bar tip (bottom on the area bottom when the bar is shorter
/// than the label); otherwise the label sits right above the tip, kept inside the area top.
/// The position uses the scaled height.
pub(crate) fn arena_label_layout(
    label_w: f32,
    label_h: f32,
    column_px: f32,
    fit_column: bool,
    inside: bool,
    bars_h_px: f32,
    bar_h_px: f32,
) -> ArenaLabelLayout {
    let max_w = column_px - 2.0;
    let (width, height) = if fit_column && label_w > max_w && label_w > 0.0 {
        let scale = max_w.max(0.0) / label_w;
        (max_w.max(0.0), label_h * scale)
    } else {
        (label_w, label_h)
    };
    let tip = bars_h_px - bar_h_px;
    let top = if inside {
        if bar_h_px < height { bars_h_px - height } else { tip }
    } else {
        (tip - height).max(0.0)
    };
    ArenaLabelLayout { width, height, top }
}

pub(in crate::skin::document_render) fn arena_graph_items(
    document: &SkinDocument,
    graph: &SkinArenaGraphDef,
    destination: &SkinDestinationDef,
    frame: ResolvedSkinFrame,
    state: &SkinDrawState,
    sources: &HashMap<String, SkinDocumentTexture>,
) -> Vec<SkinRenderItem> {
    let Some(arena) = state.arena.as_ref().filter(|arena| !arena.players.is_empty()) else {
        return Vec::new();
    };
    let rect = normalize_skin_frame_rect(frame, document.w, document.h);
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return Vec::new();
    }
    let doc_w = document.w.max(1) as f32;
    let doc_h = document.h.max(1) as f32;
    let frame_alpha = frame.a.clamp(0, 255) as f32 / 255.0;
    let rect_blend = frame.blend(skin_blend_mode(destination.blend));
    let text_blend = frame.blend(BlendMode::Normal);

    let frame_h_px = rect.height * doc_h;
    let score_px = (graph.score_h.max(0) as f32).min(frame_h_px);
    let name_px = (graph.name_h.max(0) as f32).min(frame_h_px - score_px);
    let bars_px = frame_h_px - score_px - name_px;
    let bars_top = rect.y;
    let bars_h = bars_px / doc_h;
    let score_top = bars_top + bars_h;
    let name_top = score_top + score_px / doc_h;

    let count = arena.players.len();
    let column_w = rect.width / count as f32;
    let column_px = column_w * doc_w;
    let gap = (graph.gap.max(0) as f32 / doc_w).min(column_w);
    let max_ex = state.total_notes.saturating_mul(2) as f32;
    let outline = Some(TextOutline {
        color: Color::rgba(0.0, 0.0, 0.0, frame_alpha),
        width: ARENA_OUTLINE_PX / doc_h,
    });
    let text_style = |font_id: Option<String>,
                      size_px: f32,
                      color: Color,
                      column_x: f32|
     -> (Point, TextStyle) {
        (
            Point { x: column_x, y: 0.0 },
            TextStyle {
                font_id,
                size: size_px / doc_h,
                bitmap_size: None,
                color,
                layer: TextLayer::Ui,
                align: TextAlign::Center,
                max_width: column_w,
                overflow: TextOverflow::Shrink,
                wrapping: false,
                outline,
                shadow: None,
                gradient: None,
            },
        )
    };

    let label_source = (!graph.label_src.is_empty() && graph.label_w > 0 && graph.label_h > 0)
        .then(|| resolve_document_source(sources, &graph.label_src))
        .flatten();
    // The image uses `labelH` as is; the text label uses it when set, else a default.
    let label_px = if graph.label_h > 0 { graph.label_h as f32 } else { ARENA_LABEL_TEXT_PX };

    let mut bars = Vec::new();
    let mut labels = Vec::new();
    let mut scores = Vec::new();
    let mut names = Vec::new();
    for (order, player) in arena.players.iter().enumerate() {
        let column_x = rect.x + column_w * order as f32;
        let color = arena_bar_color(order);
        let ratio =
            if max_ex > 0.0 { (player.bar_ex as f32 / max_ex).clamp(0.0, 1.0) } else { 0.0 };
        let bar_h = bars_h * ratio;
        let bar_w = (column_w - gap).max(0.0);
        if bar_w > 0.0 && bar_h > 0.0 {
            bars.push(SkinRenderItem::Rect {
                rect: Rect {
                    x: column_x + gap / 2.0,
                    y: bars_top + bars_h - bar_h,
                    width: bar_w,
                    height: bar_h,
                },
                color: color.with_alpha(frame_alpha),
                blend: rect_blend,
            });
        }

        if bars_h > 0.0 {
            // The label sits above the bar tip or inside it (`labelPos`).
            let inside = graph.label_pos == "inside";
            let center = column_x + column_w / 2.0;
            let label_rank = player.rank.clamp(1, 8);
            let layout = arena_label_layout(
                if label_source.is_some() { graph.label_w as f32 } else { 0.0 },
                label_px,
                column_px,
                label_source.is_some(),
                inside,
                bars_h * doc_h,
                bar_h * doc_h,
            );
            let label_h = layout.height / doc_h;
            let label_top = bars_top + layout.top / doc_h;
            if let Some(source) = label_source {
                let source_w = source.source_size.width.max(1.0);
                let source_h = source.source_size.height.max(1.0);
                let label_w = layout.width / doc_w;
                labels.push(SkinRenderItem::Image {
                    texture: source.texture,
                    rect: Rect {
                        x: center - label_w / 2.0,
                        y: label_top,
                        width: label_w,
                        height: label_h,
                    },
                    uv: TextureRegion {
                        x: graph.label_x as f32 / source_w,
                        y: (graph.label_y + (i32::from(label_rank) - 1) * graph.label_h) as f32
                            / source_h,
                        width: graph.label_w as f32 / source_w,
                        height: graph.label_h as f32 / source_h,
                    },
                    tint: Color::rgba(1.0, 1.0, 1.0, frame_alpha),
                    blend: rect_blend,
                    scale: SkinImageScale::Stretch,
                    border: None,
                    source_size: Some(source.source_size),
                    linear_filter: frame.linear_filter(destination.filter != 0),
                });
            } else {
                let (mut origin, style) =
                    text_style(None, label_px, Color::rgba(1.0, 1.0, 1.0, frame_alpha), column_x);
                origin.y = label_top;
                labels.push(SkinRenderItem::Text {
                    origin,
                    text: arena_rank_label(label_rank),
                    style,
                    caret: None,
                    blend: text_blend,
                    post_scale: Point { x: 1.0, y: 1.0 },
                });
            }
        }

        if score_px > 0.0 {
            let size_px = score_px * ARENA_TEXT_HEIGHT_RATIO;
            let (mut origin, style) =
                text_style(None, size_px, Color::rgba(1.0, 1.0, 1.0, frame_alpha), column_x);
            origin.y = score_top + (score_px - size_px) / 2.0 / doc_h;
            scores.push(SkinRenderItem::Text {
                origin,
                text: format!("{:04}", player.current_ex),
                style,
                caret: None,
                blend: text_blend,
                post_scale: Point { x: 1.0, y: 1.0 },
            });
        }

        if name_px > 0.0 && !player.name.is_empty() {
            let size_px = name_px * ARENA_TEXT_HEIGHT_RATIO;
            let alpha = if player.left { ARENA_LEFT_ALPHA } else { 1.0 } * frame_alpha;
            let font_id = (!graph.name_font.is_empty()).then(|| graph.name_font.clone());
            let (mut origin, mut style) =
                text_style(font_id, size_px, color.with_alpha(alpha), column_x);
            style.outline = Some(TextOutline {
                color: Color::rgba(0.0, 0.0, 0.0, alpha),
                width: ARENA_OUTLINE_PX / doc_h,
            });
            origin.y = name_top + (name_px - size_px) / 2.0 / doc_h;
            names.push(SkinRenderItem::Text {
                origin,
                text: fit_arena_name(&player.name, column_px, size_px),
                style,
                caret: None,
                blend: text_blend,
                post_scale: Point { x: 1.0, y: 1.0 },
            });
        }
    }
    bars.extend(labels);
    bars.extend(scores);
    bars.extend(names);
    bars
}

/// Gap in px between the two columns of an `arenaList` in the `rows` layout.
const ARENA_LIST_COLUMN_GAP_PX: f32 = 8.0;
/// Width of the rank at the left end of a `rows` row, in text heights.
const ARENA_LIST_RANK_WIDTH_EM: f32 = 2.5;
/// Width of the EX score at the right end of a `rows` row, in text heights.
const ARENA_LIST_SCORE_WIDTH_EM: f32 = 3.0;
/// Space between the name and the EX score of a `rows` row, in text heights.
const ARENA_LIST_SCORE_GAP_EM: f32 = 0.5;
/// `flow`: space between two names, in text heights.
const ARENA_FLOW_NAME_GAP_EM: f32 = 0.6;
/// `flow`: space between two lines, in text heights.
const ARENA_FLOW_LINE_GAP_EM: f32 = 0.25;
/// `flow`: space between a name and its rank or EX score, in text heights.
const ARENA_FLOW_PART_GAP_EM: f32 = 0.25;
/// `flow`: the text is never made smaller than this (px).
const ARENA_FLOW_MIN_TEXT_PX: i32 = 12;

/// Rows per column and the `(column, row)` of row `index` for `count` players in `columns`
/// columns: the first half fills the left column (one more row when `count` is odd).
pub(crate) fn arena_list_cell(index: usize, count: usize, columns: i32) -> (usize, usize, usize) {
    let columns = if columns >= 2 { 2 } else { 1 };
    let rows = count.div_ceil(columns).max(1);
    (index / rows, index % rows, rows)
}

/// Cuts `text` to the characters whose estimated width fits `width_px`, with an ellipsis at the
/// end. Returned as is when it fits.
pub(crate) fn cut_to_width(text: &str, width_px: f32, size_px: f32) -> String {
    if estimated_width_px(text, size_px) <= width_px {
        return text.to_string();
    }
    let mut used = estimated_width_px("…", size_px);
    let mut cut = String::new();
    for c in text.chars() {
        let next = used + estimated_em(c) * size_px;
        if next > width_px {
            break;
        }
        used = next;
        cut.push(c);
    }
    cut.push('…');
    cut
}

/// One player of a `flow` list: the pieces (rank, name, score) with their estimated widths.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FlowChunk {
    pub player: usize,
    pub rank: Option<(String, f32)>,
    pub name: (String, f32),
    pub score: Option<(String, f32)>,
    /// Total width including the gaps between the pieces.
    pub width: f32,
}

/// Result of [`arena_flow_layout`]: the text height and, per drawn chunk, its line and x (px).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FlowLayout {
    pub size_px: f32,
    pub placed: Vec<(FlowChunk, usize, f32)>,
}

/// `(rank, name, score)` texts of one player of a `flow` list.
pub(crate) type FlowParts = (Option<String>, String, Option<String>);

/// Lays names out as a flow (docs/battle-arena.md 4.4). The text height starts at `max_text_h`
/// and shrinks by 1 px until everything fits `height_px` (not below 12 px); chunks that still do
/// not fit are left out. A chunk longer than the width is cut with an ellipsis. Widths are
/// estimates; the caller gives every piece a box of its estimated width with the shrink
/// overflow, so an underestimate cannot cross the right edge.
pub(crate) fn arena_flow_layout(
    parts: &[FlowParts],
    width_px: f32,
    height_px: f32,
    max_text_h: i32,
) -> FlowLayout {
    let start = max_text_h.max(1);
    let floor = ARENA_FLOW_MIN_TEXT_PX.min(start);
    let mut size = start;
    loop {
        let (layout, fit) = flow_at(parts, width_px, height_px, size as f32);
        if fit || size <= floor {
            return layout;
        }
        size -= 1;
    }
}

/// The flow at one text height and whether everything fit.
fn flow_at(parts: &[FlowParts], width_px: f32, height_px: f32, size: f32) -> (FlowLayout, bool) {
    let part_gap = ARENA_FLOW_PART_GAP_EM * size;
    let name_gap = ARENA_FLOW_NAME_GAP_EM * size;
    let line_pitch = size * (1.0 + ARENA_FLOW_LINE_GAP_EM);
    // Lines that fit: n * size + (n - 1) * gap <= height.
    let max_lines =
        ((height_px + ARENA_FLOW_LINE_GAP_EM * size) / line_pitch).floor().max(0.0) as usize;
    let mut placed = Vec::new();
    let (mut line, mut x) = (0_usize, 0.0_f32);
    let mut all_fit = true;
    for (player, (rank, name, score)) in parts.iter().enumerate() {
        let rank = rank.as_ref().map(|text| (text.clone(), estimated_width_px(text, size)));
        let score = score.as_ref().map(|text| (text.clone(), estimated_width_px(text, size)));
        let around = rank.as_ref().map_or(0.0, |(_, w)| w + part_gap)
            + score.as_ref().map_or(0.0, |(_, w)| w + part_gap);
        let name = cut_to_width(name, (width_px - around).max(0.0), size);
        let name_w = estimated_width_px(&name, size);
        let chunk_w = around + name_w;
        if x > 0.0 && x + chunk_w > width_px {
            line += 1;
            x = 0.0;
        }
        if line >= max_lines {
            all_fit = false;
            break;
        }
        placed.push((
            FlowChunk { player, rank, name: (name, name_w), score, width: chunk_w },
            line,
            x,
        ));
        x += chunk_w + name_gap;
    }
    (FlowLayout { size_px: size, placed }, all_fit)
}

pub(in crate::skin::document_render) fn arena_list_items(
    document: &SkinDocument,
    list: &SkinArenaListDef,
    frame: ResolvedSkinFrame,
    state: &SkinDrawState,
) -> Vec<SkinRenderItem> {
    let Some(arena) = state.arena.as_ref().filter(|arena| !arena.players.is_empty()) else {
        return Vec::new();
    };
    let rect = normalize_skin_frame_rect(frame, document.w, document.h);
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return Vec::new();
    }
    let doc_w = document.w.max(1) as f32;
    let doc_h = document.h.max(1) as f32;
    let frame_alpha = frame.a.clamp(0, 255) as f32 / 255.0;
    let text_blend = frame.blend(BlendMode::Normal);
    let font_id = (!list.name_font.is_empty()).then(|| list.name_font.clone());
    let score_font_id = (!list.score_font.is_empty()).then(|| list.score_font.clone());
    let alpha_of = |left: bool| if left { ARENA_LEFT_ALPHA } else { 1.0 } * frame_alpha;
    // One piece of text in a box of `width` (normalized) at (`x`, `y`).
    let text = |x: f32,
                y: f32,
                width: f32,
                size: f32,
                text: String,
                color: Color,
                align: TextAlign,
                font: Option<String>| {
        SkinRenderItem::Text {
            origin: Point { x, y },
            text,
            style: TextStyle {
                font_id: font,
                size,
                bitmap_size: None,
                color,
                layer: TextLayer::Ui,
                align,
                max_width: width,
                overflow: TextOverflow::Shrink,
                wrapping: false,
                outline: Some(TextOutline {
                    color: Color::rgba(0.0, 0.0, 0.0, color.a),
                    width: ARENA_OUTLINE_PX / doc_h,
                }),
                shadow: None,
                gradient: None,
            },
            caret: None,
            blend: text_blend,
            post_scale: Point { x: 1.0, y: 1.0 },
        }
    };
    let mut items = Vec::new();

    if list.layout != "flow" {
        let count = arena.players.len();
        let columns = if list.columns >= 2 { 2 } else { 1 };
        let (_, _, rows) = arena_list_cell(0, count, columns);
        let gap = ARENA_LIST_COLUMN_GAP_PX / doc_w;
        let column_w = (rect.width - gap * (columns - 1) as f32) / columns as f32;
        let row_h = rect.height / rows as f32;
        let mut size_px = row_h * doc_h * ARENA_TEXT_HEIGHT_RATIO;
        if list.max_text_h > 0 {
            size_px = size_px.min(list.max_text_h as f32);
        }
        if column_w <= 0.0 || size_px <= 0.0 {
            return Vec::new();
        }
        let size = size_px / doc_h;
        let em_w = size_px / doc_w;
        let rank_w = if list.rank { ARENA_LIST_RANK_WIDTH_EM * em_w } else { 0.0 };
        let score_w = if list.score { ARENA_LIST_SCORE_WIDTH_EM * em_w } else { 0.0 };
        let score_gap = if list.score { ARENA_LIST_SCORE_GAP_EM * em_w } else { 0.0 };
        let name_w = column_w - rank_w - score_w - score_gap;
        for (index, player) in arena.players.iter().enumerate() {
            let (column, row, _) = arena_list_cell(index, count, columns);
            let x = rect.x + column as f32 * (column_w + gap);
            let y = rect.y + row as f32 * row_h + (row_h - size) / 2.0;
            let dim = alpha_of(player.left);
            let white = Color::rgba(1.0, 1.0, 1.0, dim);
            if list.rank {
                let label = arena_rank_label(player.rank.clamp(1, 8));
                let font = score_font_id.clone();
                items.push(text(x, y, rank_w, size, label, white, TextAlign::Left, font));
            }
            if name_w > 0.0 && !player.name.is_empty() {
                let name = fit_arena_name(&player.name, name_w * doc_w, size_px);
                let color = arena_bar_color(index).with_alpha(dim);
                let (x, font) = (x + rank_w, font_id.clone());
                items.push(text(x, y, name_w, size, name, color, TextAlign::Left, font));
            }
            if list.score {
                let score = format!("{:04}", player.current_ex);
                let sx = x + column_w - score_w;
                let font = score_font_id.clone();
                items.push(text(sx, y, score_w, size, score, white, TextAlign::Right, font));
            }
        }
        return items;
    }

    let parts: Vec<FlowParts> = arena
        .players
        .iter()
        .map(|player| {
            (
                list.rank.then(|| arena_rank_label(player.rank.clamp(1, 8))),
                player.name.clone(),
                list.score.then(|| format!("{:04}", player.current_ex)),
            )
        })
        .collect();
    let layout =
        arena_flow_layout(&parts, rect.width * doc_w, rect.height * doc_h, list.max_text_h);
    let size_px = layout.size_px;
    let size = size_px / doc_h;
    let part_gap = ARENA_FLOW_PART_GAP_EM * size_px;
    for (chunk, line, x_px) in &layout.placed {
        let player = &arena.players[chunk.player];
        let dim = alpha_of(player.left);
        let white = Color::rgba(1.0, 1.0, 1.0, dim);
        let y = rect.y + (*line as f32 * size_px * (1.0 + ARENA_FLOW_LINE_GAP_EM)) / doc_h;
        let mut x = *x_px;
        if let Some((label, width)) = &chunk.rank {
            let (px, w) = (rect.x + x / doc_w, width / doc_w);
            let font = score_font_id.clone();
            items.push(text(px, y, w, size, label.clone(), white, TextAlign::Left, font));
            x += width + part_gap;
        }
        let (name, width) = &chunk.name;
        if !name.is_empty() {
            let color = arena_bar_color(chunk.player).with_alpha(dim);
            let (px, w) = (rect.x + x / doc_w, width / doc_w);
            let font = font_id.clone();
            items.push(text(px, y, w, size, name.clone(), color, TextAlign::Left, font));
        }
        x += width + part_gap;
        if let Some((score, width)) = &chunk.score {
            let (px, w) = (rect.x + x / doc_w, width / doc_w);
            let font = score_font_id.clone();
            items.push(text(px, y, w, size, score.clone(), white, TextAlign::Left, font));
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_labels_use_english_ordinals() {
        let labels: Vec<_> = (1..=8).map(arena_rank_label).collect();
        assert_eq!(labels, ["1st", "2nd", "3rd", "4th", "5th", "6th", "7th", "8th"]);
    }

    fn parts(names: &[&str]) -> Vec<FlowParts> {
        names.iter().map(|name| (None, name.to_string(), None)).collect()
    }

    #[test]
    fn flow_wraps_at_the_right_edge_and_keeps_the_order() {
        // 20 px text: "abcde" is 5 * 12 = 60 px; gaps are 12 px; 150 px wide.
        let layout = arena_flow_layout(&parts(&["abcde", "abcde", "abcde"]), 150.0, 200.0, 20);
        assert_eq!(layout.size_px, 20.0);
        let placed: Vec<(usize, f32)> =
            layout.placed.iter().map(|(chunk, line, x)| (chunk.player * 10 + line, *x)).collect();
        // 60 + 12 + 60 = 132 <= 150 on line 0; the third wraps to line 1.
        assert_eq!(placed, [(0, 0.0), (10, 72.0), (21, 0.0)]);
    }

    #[test]
    fn flow_shrinks_the_text_to_fit_and_stops_at_12_px() {
        let names = parts(&["abcdefgh"; 8]);
        // Too many names for the height at 28 px: smaller text, but everything is drawn.
        let layout = arena_flow_layout(&names, 200.0, 80.0, 28);
        assert!(layout.size_px < 28.0 && layout.size_px >= 12.0);
        assert_eq!(layout.placed.len(), 8);
        // Does not fit even at 12 px: only the lines that fit are drawn.
        let layout = arena_flow_layout(&names, 200.0, 30.0, 28);
        assert_eq!(layout.size_px, 12.0);
        assert!(layout.placed.len() < 8);
        assert!(layout.placed.iter().all(|(_, line, _)| *line < 2));
        // A maximum below 12 px is not enlarged.
        assert_eq!(arena_flow_layout(&names, 200.0, 500.0, 10).size_px, 10.0);
    }

    #[test]
    fn flow_cuts_only_a_chunk_longer_than_the_width_and_counts_rank_and_score() {
        let long = "x".repeat(40);
        let layout = arena_flow_layout(&[(None, long, None)], 100.0, 100.0, 20);
        let (chunk, _, _) = &layout.placed[0];
        assert!(chunk.name.0.ends_with('…') && chunk.width <= 100.0);
        // With rank and score around it the name gets less room.
        let with = (Some("1st".to_string()), "x".repeat(40), Some("0123".to_string()));
        let layout = arena_flow_layout(&[with], 200.0, 100.0, 20);
        let (chunk, _, _) = &layout.placed[0];
        assert!(chunk.width <= 200.0);
        assert!(chunk.rank.is_some() && chunk.score.is_some());
        assert_eq!(cut_to_width("abc", 100.0, 20.0), "abc");
    }

    #[test]
    fn list_rows_fill_the_left_column_first() {
        // 5 players in 2 columns: 3 rows, the left column has one more row.
        let cells: Vec<_> = (0..5).map(|i| arena_list_cell(i, 5, 2)).collect();
        assert_eq!(cells, [(0, 0, 3), (0, 1, 3), (0, 2, 3), (1, 0, 3), (1, 1, 3)]);
        // One column (also for 0 or less): every row in column 0.
        assert_eq!(arena_list_cell(4, 5, 1), (0, 4, 5));
        assert_eq!(arena_list_cell(4, 5, 0), (0, 4, 5));
        assert_eq!(arena_list_cell(4, 5, 7), (1, 1, 3), "2 or more is two columns");
        assert_eq!(arena_list_cell(3, 4, 2), (1, 1, 2));
    }

    #[test]
    fn short_names_are_kept_and_long_names_are_cut_with_an_ellipsis() {
        // 60 px column, 20 px text: ASCII is 12 px per char, so up to 8 chars fit at 60 %.
        assert_eq!(fit_arena_name("wak", 60.0, 20.0), "wak");
        assert_eq!(fit_arena_name("abcdefgh", 60.0, 20.0), "abcdefgh");
        let cut = fit_arena_name("abcdefghijklmnop", 60.0, 20.0);
        assert!(cut.ends_with('…'));
        assert!(cut.chars().count() < 16);
        assert!(estimated_width_px(&cut, 20.0) * ARENA_NAME_MIN_SHRINK <= 60.0 + 0.01);
        // Full-width characters take a whole em.
        let cut = fit_arena_name("あいうえおかきくけこ", 60.0, 20.0);
        assert!(cut.ends_with('…') && cut.chars().count() < 10);
    }

    fn close(actual: f32, expected: f32) -> bool {
        (actual - expected).abs() < 1e-3
    }

    /// docs/battle-arena.md A5b (layout side): `labelPos = "inside"` puts the top at the bar tip,
    /// or the bottom on the bottom of the bar area when the bar is shorter than the label. The
    /// bar area is 250 px here and the label 24 px.
    #[test]
    fn a5b_inside_puts_the_label_top_at_the_bar_tip() {
        let layout =
            |inside, bar_h| arena_label_layout(64.0, 24.0, 100.0, false, inside, 250.0, bar_h);
        // The bar is taller than the label: top = bars_h - bar_h (the tip).
        let half = layout(true, 125.0);
        assert!(close(half.top, 125.0) && close(half.height, 24.0) && close(half.width, 64.0));
        assert!(close(layout(true, 250.0).top, 0.0), "a full bar: the top of the area");
        assert!(close(layout(true, 100.0).top, 150.0));
        // The bar is shorter than the label: the bottom of the label is the bottom of the area.
        assert!(close(layout(true, 10.0).top, 226.0), "250 - 24");
        assert!(close(layout(true, 23.9).top, 226.0), "just shorter than the label");
        // Bar height 0: the label still sits on the bottom of the area.
        assert!(close(layout(true, 0.0).top, 226.0));
    }

    /// docs/battle-arena.md A5b (layout side): `"above"` keeps the label right above the tip,
    /// kept inside the top of the area, and on the bottom of the area when the bar is 0.
    #[test]
    fn a5b_above_is_unchanged_right_above_the_tip() {
        let layout = |bar_h| arena_label_layout(64.0, 24.0, 100.0, false, false, 250.0, bar_h);
        assert!(close(layout(125.0).top, 101.0), "tip 125 - 24");
        assert!(close(layout(250.0).top, 0.0), "clamped at the top of the area");
        assert!(close(layout(10.0).top, 216.0), "tip 240 - 24");
        assert!(close(layout(0.0).top, 226.0), "bar 0: just above the bottom of the area");
    }

    /// docs/battle-arena.md A5c: an image label wider than the column minus 2 px shrinks keeping
    /// its aspect ratio; a label that is not wider stays as it is; text labels are never scaled.
    #[test]
    fn a5c_an_image_label_wider_than_its_column_shrinks_with_its_aspect_ratio() {
        // 8 players in a 267 px graph: a column is 33.375 px, so the label is at most 31.375 px.
        let column = 267.0 / 8.0;
        let eight = arena_label_layout(80.0, 40.0, column, true, false, 250.0, 0.0);
        assert!(close(eight.width, 31.375), "width {}", eight.width);
        assert!(close(eight.height, 15.6875), "height {}", eight.height);
        assert!(close(eight.width / eight.height, 80.0 / 40.0), "aspect ratio kept");
        // 3 players in the same graph: a column is 89 px, so 80 px fits and is kept as it is.
        let three = arena_label_layout(80.0, 40.0, 267.0 / 3.0, true, false, 250.0, 0.0);
        assert_eq!((three.width, three.height), (80.0, 40.0));
        // Exactly the column minus 2 px is not wider, so it is kept.
        let exact = arena_label_layout(80.0, 40.0, 82.0, true, false, 250.0, 0.0);
        assert_eq!((exact.width, exact.height), (80.0, 40.0));
        // Never enlarged.
        let wide = arena_label_layout(20.0, 10.0, 500.0, true, false, 250.0, 0.0);
        assert_eq!((wide.width, wide.height), (20.0, 10.0));
        // Text labels (no image) are not scaled even when they are wider than the column.
        let text = arena_label_layout(80.0, 40.0, column, false, false, 250.0, 0.0);
        assert_eq!((text.width, text.height), (80.0, 40.0));
    }

    /// The position uses the scaled height (docs/battle-arena.md 4.1).
    #[test]
    fn a5c_the_position_uses_the_scaled_height() {
        let column = 267.0 / 8.0;
        // Bar of 10 px is shorter than the scaled label (15.6875 px), so inside sits on the bottom.
        let inside = arena_label_layout(80.0, 40.0, column, true, true, 250.0, 10.0);
        assert!(close(inside.top, 250.0 - 15.6875), "top {}", inside.top);
        // Above: the tip is at 240, so the top is 240 - 15.6875.
        let above = arena_label_layout(80.0, 40.0, column, true, false, 250.0, 10.0);
        assert!(close(above.top, 240.0 - 15.6875), "top {}", above.top);
    }
}
