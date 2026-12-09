//! Spacing and the primitives screens are built from (stage B builds on these, not on `Style`s).
//!
//! # Scale
//! `PAD_X` (2 columns left and right of content), `PAD_Y` (1 row above and below a popup's content). Below 60
//! columns (`NARROW`) the horizontal padding is 1 (`pad_x`), so a 40-45
//! column phone terminal keeps its margins without losing the text. Grok Build uses the same numbers (`xai-grok-pager-render/src/appearance/config.rs`: `outer_hpad` 2, `block_pad` 2,
//! `outer_vpad` 1).
//!
//! # The grid
//! The header sits on the page margin (`pad_x(w)` columns in, its chips on the same margin at the
//! right). The conversation of a thread sits 3 columns in from the sidebar's rule (`margin`,
//! narrower on a phone) and has one left edge: the `▍` of a message, the chevron of a band, the
//! answer, the prompt box and its right edge, which is the right rail. Text inside a block on a
//! surface keeps the block's padding (`PAD_RIGHT` in a band, 2 columns in a raised block or a code
//! block, one blank column in a tinted frame) before the surface's edge. The tests `the_screens_share_one_grid`
//! (tests_grid.rs) hold the screens to it.
//!
//! # Colours
//! Only through `theme` roles. Surfaces (`RAISED`, `BAND`, `HILITE`, `HOVER`) are fills in the RGB
//! themes and nothing in `terminal` (the terminal's own ground); the primitives below make up for
//! that where it matters (a `┃` bar in front of a raised block, BOLD and a marker on the selected
//! row), so a screen needs no per-theme code.
//!
//! # Primitives (and where Grok Build does the same)
//! - `selectable`: a row of a list or menu, full width, selected / hover / rest
//!   (`views/modal_list.rs` `fill_highlight`, `views/welcome/menu.rs` `render_menu`).
//! - `raised_block`: a full-width block on the raised surface with padding left and right
//!   (`scrollback/blocks/user.rs` `prompt_band_color_for`: the `bg_light` band behind a prompt);
//!   `half_pad` gives it half a row above and below.
//! - `left_bar_block`: a dim `┃` bar and indented content (`scrollback/blocks/thinking.rs`
//!   `body_rail_span`; `glyphs::accent_bar`).
//! - `band_line`: a summary line (no fill) with a chevron (`glyphs::chevron`, `chevron_down`).
//! - `card`: a popup: cleared, raised, framed, padded.
//! - `spinner_span`: the one spinner (`icons::spinner`: `glyphs::braille_spinner_frames`).

use super::{
    icons::{self, Icon, icon},
    theme as th,
    ui::clip,
};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear},
};

/// Columns of padding left and right of content.
pub const PAD_X: u16 = 2;
/// Rows of padding above and below a block.
pub const PAD_Y: u16 = 1;
/// Below this width paddings are 1.
pub const NARROW: u16 = 60;
/// Blank columns between the text of a block on a surface and the surface's right edge.
pub const PAD_RIGHT: u16 = 1;
/// Columns of padding left and right at width `w`.
pub fn pad_x(w: u16) -> u16 {
    if w >= NARROW { PAD_X } else { 1 }
}

fn blanks(n: usize) -> Span<'static> {
    Span::raw(" ".repeat(n))
}

fn width(spans: &[Span]) -> usize {
    spans.iter().map(Span::width).sum()
}

/// `spans` cut to `max` columns, `…` where it was cut.
pub fn cut(spans: Vec<Span<'static>>, max: usize) -> Vec<Span<'static>> {
    if width(&spans) <= max {
        return spans;
    }
    let mut out = vec![];
    let mut left = max.saturating_sub(1);
    for s in spans {
        let w = s.width();
        if w <= left {
            left -= w;
            out.push(s);
        } else {
            out.push(Span::styled(clip(&s.content, left + 1), s.style));
            return out;
        }
    }
    out
}

/// What a row of a list is doing.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RowState {
    #[default]
    Rest,
    /// Under the pointer: subtler than the selection.
    Hover,
    Selected,
}

/// A row of a list, `w` columns: `PAD` blank, the marker (`❯` in the accent when selected), a blank,
/// `left`, the gap, `right` flush against the end, `PAD` blank. The selected row is lifted (see
/// `theme::lift`) across the whole width; its spans keep their colours, so a status dot stays the
/// colour of its state on the highlight. `pad` is the padding left and right (`pad_x`).
pub fn selectable(
    left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    w: usize,
    pad: usize,
    state: RowState,
) -> Line<'static> {
    let mark = if state == RowState::Selected {
        Span::styled(icon(Icon::Select), th::ACCENT.fg().bold())
    } else {
        blanks(1)
    };
    // Padding, marker, a blank; at the other end the padding.
    let lead = pad + 2;
    let room = w.saturating_sub(lead + pad);
    let rw = width(&right);
    let left = cut(left, room.saturating_sub(rw + usize::from(rw > 0)));
    let gap = room.saturating_sub(width(&left) + rw);
    let mut spans = vec![blanks(pad), mark, blanks(1)];
    spans.extend(left);
    spans.push(blanks(gap));
    spans.extend(right);
    spans.push(blanks(pad));
    let line = Line::from(spans);
    match state {
        RowState::Selected => th::lift(line),
        RowState::Hover => th::hover(line),
        RowState::Rest => line,
    }
}

/// The lead of a raised block: padding, and in a theme without surfaces the bar that tells the block.
fn lead(pad: usize) -> Vec<Span<'static>> {
    if th::theme().has_surfaces() {
        vec![blanks(pad)]
    } else {
        vec![
            Span::styled(icon(Icon::Mark), th::BAR.fg()),
            blanks(pad.saturating_sub(1)),
        ]
    }
}

/// `body` as a block on the raised surface, `w` columns wide: `pad` columns left and right (the
/// text ends `pad` columns before the surface's edge, as it starts `pad` columns after it). The
/// rows above and below are the caller's (`half_pad`: half a row each, since a block on a surface
/// with its text on the very edge looks cramped). Without surfaces (`terminal`) a dim `▍` takes the
/// place of the left padding's first column.
pub fn raised_block(body: Vec<Line<'static>>, w: usize, pad: usize) -> Vec<Line<'static>> {
    let right = pad;
    let room = w.saturating_sub(pad + right);
    body.into_iter()
        .map(|line| {
            let mut spans = lead(pad);
            let mut content = cut(line.spans, room);
            let used = width(&content);
            spans.append(&mut content);
            spans.push(blanks(room.saturating_sub(used)));
            spans.push(blanks(right));
            Line::from(spans).style(th::RAISED.bg_style())
        })
        .collect()
}

/// Half a row of padding for a block on `surface`, `w` columns wide: `above` `▄` (its lower half is
/// the surface), else `▀` under the block (its upper half is). The other half is the ground, which
/// the block sits on. A block-element glyph fills its half of the cell exactly, where a box-drawing
/// one would be a line through the middle. `None` in `terminal`, which has colours of its own only
/// (the surface would be a colour of ours as a foreground).
pub fn half_row(w: usize, surface: th::Role, above: bool) -> Option<Line<'static>> {
    if th::theme() == th::Theme::Terminal {
        return None;
    }
    let st = Style::new().fg(surface.bg_color()).bg(th::BG.bg_color());
    let glyph = if above { "▄" } else { "▀" };
    Some(Line::from(Span::styled(glyph.repeat(w), st)))
}

/// Is `l` a `half_row`, perhaps behind the bar or indent of a quote or a list? (Its text is no
/// content: a selection skips it.)
pub fn is_half_row(l: &Line) -> bool {
    let text = || l.spans.iter().flat_map(|s| s.content.chars());
    text().any(|c| c == '▄' || c == '▀') && text().all(|c| "▄▀ │┃▏".contains(c))
}

/// `rows` of a block on `surface` with half a row of padding above and below (`half_row`).
pub fn half_pad(mut rows: Vec<Line<'static>>, w: usize, surface: th::Role) -> Vec<Line<'static>> {
    if let (Some(top), Some(bottom)) = (half_row(w, surface, true), half_row(w, surface, false)) {
        rows.insert(0, top);
        rows.push(bottom);
    }
    rows
}

/// `body` behind a bar of `bar` (default: the dim bar), a blank, then the content: live thinking,
/// quotes. `w` columns.
pub fn left_bar_block(
    body: Vec<Line<'static>>,
    bar: Option<th::Role>,
    w: usize,
) -> Vec<Line<'static>> {
    let bar = bar.unwrap_or(th::BAR);
    body.into_iter()
        .map(|line| {
            let mut spans = vec![Span::styled(icon(Icon::Rail), bar.fg()), blanks(1)];
            // The style of the line goes into its spans (a `Line::styled` row would lose it).
            let content = line
                .spans
                .into_iter()
                .map(|s| Span::styled(s.content, line.style.patch(s.style)))
                .collect();
            spans.extend(cut(content, w.saturating_sub(2)));
            Line::from(spans)
        })
        .collect()
}

/// A summary line on the band: `› Read 3 files  src/main.rs`; `expanded` turns the chevron down.
/// `pad` columns left and right; `w` columns.
pub fn band_line(spans: Vec<Span<'static>>, w: usize, pad: usize, expanded: bool) -> Line<'static> {
    let chev = if expanded {
        Icon::ChevronDown
    } else {
        Icon::Chevron
    };
    let room = w.saturating_sub(2 * pad + 2);
    let body = cut(spans, room);
    let used = width(&body);
    let mut all = vec![
        blanks(pad),
        Span::styled(icon(chev), th::MUTED.fg()),
        blanks(1),
    ];
    all.extend(body);
    all.push(blanks(w.saturating_sub(2 * pad + 2 + used) + pad));
    // No fill: in the conversation only the person's own message sits on a surface.
    Line::from(all)
}

/// The frame and the padded inside of a popup (`card`).
pub struct Card {
    /// Inside the border.
    pub frame: Rect,
    /// Inside the padding: `FRAME_PAD` columns each side, one blank row on top.
    pub inner: Rect,
}

/// The side of a tinted frame: a one-eighth bar at the very edge of its cell, `style` the edge colour
/// on the tint. A box-drawing line is drawn mid-cell, so with a tint in the cells around it the tint
/// would end half a cell short of the line (or stick out past it); a block element is pixel-exact.
pub fn rail(style: Style, right: bool) -> Span<'static> {
    Span::styled(if right { "▕" } else { "▏" }, style)
}

/// The top (`▔`, the line at the head of its cell) or bottom (`▁`) edge of a tinted frame, `w`
/// columns. `style` is the line's colour on the tint: the rest of the cell is the tint, so the edge
/// row is itself most of a row of padding inside the frame (and the card takes no row more).
pub fn edge_row(style: Style, w: usize, top: bool) -> Span<'static> {
    // The corners join the line to the rails (`🭽🭾` / `🭼🭿`: an eighth on two sides of the cell),
    // so the frame is closed where the rows meet the sides.
    let (l, mid, r) = if top {
        ('🭽', '▔', '🭾')
    } else {
        ('🭼', '▁', '🭿')
    };
    let text = match w {
        0 => String::new(),
        1 => mid.to_string(),
        _ => format!("{l}{}{r}", mid.to_string().repeat(w - 2)),
    };
    Span::styled(text, style)
}

/// Blank columns between the rail of a tinted frame and its content (and between the content and the
/// right rail): the rail's cell and this one are about the height of an edge row.
pub const FRAME_PAD: u16 = 1;

/// Has `surface` a fill? (The terminal theme may have none: a frame around no tint is a plain line.)
fn tinted(surface: th::Role) -> bool {
    surface.bg_style().bg.is_some()
}

/// Draws a frame around `layer`: cleared, the ground, then `surface` inside the frame, whose line is
/// `edge` and whose titles are those of `block` (a bordered block, rounded, as for a plain frame).
/// Returns the inside (the one cell in on every side). With a tint the frame is square and flush:
/// `▔` and `▁` rows above and below (the tint with the line on their outer edge: their own padding),
/// `▏` and `▕` in the first and last cell of the rows between, so the tint reaches the line on all
/// four sides (the approval card's frame, `card`).
/// Without one (the terminal theme with no fill) it is the box-drawing block as it is.
pub fn draw_frame(
    f: &mut Frame,
    layer: Rect,
    block: Block<'_>,
    edge_style: Style,
    surface: th::Role,
) -> Rect {
    f.render_widget(Clear, layer);
    let buf = f.buffer_mut();
    th::wash(buf, layer);
    let inside = Block::bordered().inner(layer);
    if !tinted(surface) || layer.width < 2 || layer.height < 3 {
        f.render_widget(block, layer);
        return inside;
    }
    let fill = surface.bg_style();
    let side = edge_style.patch(fill);
    buf.set_style(layer, fill);
    for y in layer.y + 1..layer.bottom() - 1 {
        buf.set_span(layer.x, y, &rail(side, false), 1);
        buf.set_span(layer.right() - 1, y, &rail(side, true), 1);
    }
    for (y, top) in [(layer.y, true), (layer.bottom() - 1, false)] {
        let row = edge_row(side, layer.width as usize, top);
        buf.set_span(layer.x, y, &row, layer.width);
    }
    // The titles sit on the top row, as they sat in the line.
    let titles = Rect::new(layer.x + 1, layer.y, layer.width - 2, 1);
    f.render_widget(block.borders(Borders::NONE), titles);
    inside
}

/// A popup over what the frame shows: cleared, raised, in a flush frame of the focus colour with
/// `title` bold in the top edge and, with `close`, a ` [x] ` at the right; the content area is padded
/// (`FRAME_PAD` columns each side, a blank row under the title).
pub fn card(f: &mut Frame, layer: Rect, title: &str, close: bool) -> Card {
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(th::BORDER_FOCUS.fg())
        .title(Line::styled(format!(" {title} "), th::TEXT.fg().bold()));
    if close {
        block = block.title(Line::styled(" [x] ", th::MUTED.fg()).right_aligned());
    }
    let frame = draw_frame(f, layer, block, th::BORDER_FOCUS.fg(), th::RAISED);
    let inner = Rect::new(
        frame.x + FRAME_PAD,
        frame.y + PAD_Y,
        frame.width.saturating_sub(2 * FRAME_PAD),
        frame.height.saturating_sub(PAD_Y),
    );
    Card { frame, inner }
}

/// The spinner frame for `tick`, in the running colour: the one spinner of the TUI.
pub fn spinner_span(tick: u64) -> Span<'static> {
    Span::styled(icons::spinner(tick), th::RUNNING.fg())
}

/// The border and the ground of the selected row of a list (the sidebar's, Orchestrate's) in the
/// colour family `color` of its state (`None`: a quiet row, the strong line colour on the raised ground). The design's own card is the colour at
/// half strength for the border on a tenth of it for the ground; the cursor takes the full colour
/// and a fifth. The terminal theme has no fill, its cursor border is bold instead.
pub fn card_tones(color: Option<th::Role>, strong: bool) -> (Style, Style) {
    let flat = th::theme() == th::Theme::Terminal;
    let (edge, fill) = match color {
        Some(c) => (
            if strong {
                c.fg()
            } else {
                c.blend(th::BG, 0.5).fg()
            },
            if flat {
                Style::new()
            } else {
                c.blend(th::BG, if strong { 0.8 } else { 0.9 }).bg_style()
            },
        ),
        None => (
            if flat { th::BORDER } else { th::BORDER_FOCUS }.fg(),
            if strong { th::HILITE } else { th::RAISED }.bg_style(),
        ),
    };
    let edge = if strong {
        edge.add_modifier(Modifier::BOLD)
    } else {
        edge
    };
    (edge, fill)
}

/// The box of a thread row: `lead` blank columns (the indent), a border column, `inner` columns, a
/// border column and one blank. Without `edge` the row is no card and the border columns are blank;
/// `fill` is the ground of the box (the card's tint, the pointer's lift, or none), and `rule` is
/// then a plain row of that ground, so the pointer's lift has the card's height too. With an `edge` and
/// a tint the frame is the flush one of `rail` and `edge_row` (the border columns are tinted cells
/// with an eighth bar, the top and bottom rows are tinted too, the line on their outer edge); with
/// no tint (the terminal theme) it is the rounded line.
pub struct Cell {
    pub lead: usize,
    pub inner: usize,
    pub edge: Option<Style>,
    pub fill: Style,
}

impl Cell {
    pub fn new(depth: usize, w: usize, edge: Option<Style>, fill: Style) -> Cell {
        let lead = 1 + depth * 2;
        Cell {
            lead,
            inner: w.saturating_sub(lead + 3).max(6),
            edge,
            fill,
        }
    }

    /// The top (`top`) or bottom edge of a card: a row of the tint with the line on its outer edge.
    pub fn rule(&self, top: bool) -> Line<'static> {
        let w = self.inner + 2;
        let Some(edge) = self.edge else {
            return Line::from(vec![
                Span::raw(" ".repeat(self.lead)),
                Span::styled(" ".repeat(w), self.fill),
            ]);
        };
        let line = if self.fill.bg.is_some() {
            edge_row(edge.patch(self.fill), w, top)
        } else {
            let (l, r) = if top { ('╭', '╮') } else { ('╰', '╯') };
            Span::styled(format!("{l}{}{r}", "─".repeat(self.inner)), edge)
        };
        Line::from(vec![Span::raw(" ".repeat(self.lead)), line])
    }

    /// One line of the row: `body` on the ground, between the sides of the box.
    pub fn row(&self, body: Vec<Span<'static>>) -> Line<'static> {
        let used: usize = body.iter().map(Span::width).sum();
        let side = |right| match self.edge {
            Some(e) if self.fill.bg.is_some() => rail(e.patch(self.fill), right),
            Some(e) => Span::styled("│", e),
            None => Span::styled(" ", self.fill),
        };
        let mut spans = vec![Span::raw(" ".repeat(self.lead)), side(false)];
        spans.extend(body.into_iter().map(|mut s| {
            s.style = self.fill.patch(s.style);
            s
        }));
        spans.push(Span::styled(
            " ".repeat(self.inner.saturating_sub(used)),
            self.fill,
        ));
        spans.push(side(true));
        spans.push(Span::raw(" "));
        Line::from(spans)
    }
}
