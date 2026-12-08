//! Spacing and the primitives screens are built from (stage B builds on these, not on `Style`s).
//!
//! # Scale
//! `PAD_X` (2 columns left and right of content), `PAD_Y` (1 row above and below a block). Below 60
//! columns (`NARROW`) the horizontal padding is 1 (`pad_x`), so a 40-45
//! column phone terminal keeps its margins without losing the text. Grok Build uses the same numbers (`xai-grok-pager-render/src/appearance/config.rs`: `outer_hpad` 2, `block_pad` 2,
//! `outer_vpad` 1).
//!
//! # The grid
//! One left rail (`pad_x(w)` columns in: header, prompt, footer, the `┃` of a message, cards,
//! layers), one content column (`INDENT` columns after it: message text, the chevron of a band,
//! the bar of a thought, prose) and one right rail (`pad_x(w)` columns from the edge: boxes, the
//! header's chips). Text inside a block on a surface keeps `PAD_RIGHT` before the surface's
//! edge. The test `the_screens_share_one_grid` (tests_grid.rs) holds the screens to it.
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
//! - `section_title`: `Title ────` (`modal_list.rs` `render_section_header`).
//! - `raised_block`: a full-width block on the raised surface with padding and a right-aligned meta
//!   (`scrollback/blocks/user.rs` `prompt_band_color_for`: the `bg_light` band behind a prompt).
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
    text::{Line, Span},
    widgets::{Block, BorderType, Clear},
};
use unicode_width::UnicodeWidthStr;

/// Columns of padding left and right of content.
pub const PAD_X: u16 = 2;
/// Rows of padding above and below a block.
pub const PAD_Y: u16 = 1;
/// Below this width paddings are 1.
pub const NARROW: u16 = 60;
/// Blank columns between the text of a block on a surface and the surface's right edge.
pub const PAD_RIGHT: u16 = 1;
/// Where content starts, counted from the chrome's left rail (`pad_x`): the prompt, the footer
/// and the header sit on the rail; messages, bands and prose are set in by this much, so the
/// chevron of a band, the bar of a thought and the text of a message share one column.
pub const INDENT: u16 = 3;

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
fn cut(spans: Vec<Span<'static>>, max: usize) -> Vec<Span<'static>> {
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

/// A row as Grok's dashboard draws it (`xai-grok-pager/src/views/dashboard/render.rs`, Apache-2.0):
/// `pad` blank, a bar (`┃`, the marker colour) when the row is selected, else a blank, `left`, the gap,
/// `right` flush against the end, `pad` blank. A row of two lines is barred on both, so the lift is
/// one block with a rule down its side.
pub fn barred(
    left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    w: usize,
    pad: usize,
    state: RowState,
) -> Line<'static> {
    let bar = if state == RowState::Selected {
        Span::styled(icon(Icon::Rail), th::MARK.fg().bold())
    } else {
        blanks(1)
    };
    let room = w.saturating_sub(pad * 2 + 1);
    let rw = width(&right);
    let left = cut(left, room.saturating_sub(rw + usize::from(rw > 0)));
    let gap = room.saturating_sub(width(&left) + rw);
    let mut spans = vec![blanks(pad), bar];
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

/// `Title ─────────` in `w` columns: the title bold and muted, a dim rule to the end.
pub fn section_title(title: &str, w: usize) -> Line<'static> {
    let rule = w.saturating_sub(title.width() + 1);
    Line::from(vec![
        Span::styled(title.to_string(), th::MUTED.fg().bold()),
        Span::styled(format!(" {}", "─".repeat(rule)), th::BORDER.fg()),
    ])
}

/// The lead of a raised block: padding, and in a theme without surfaces the bar that tells the block.
fn lead(pad: usize) -> Vec<Span<'static>> {
    if th::theme().has_surfaces() {
        vec![blanks(pad)]
    } else {
        vec![
            Span::styled(icon(Icon::Rail), th::BAR.fg()),
            blanks(pad.saturating_sub(1)),
        ]
    }
}

/// `body` as a block on the raised surface, `w` columns wide: a blank row above and below
/// (`PAD_Y`), `pad` columns left and right, `meta` (a time) flush right on the first row. Without
/// surfaces (`terminal`) a dim `┃` takes the place of the left padding's first column.
pub fn raised_block(
    body: Vec<Line<'static>>,
    w: usize,
    pad: usize,
    meta: Option<&str>,
) -> Vec<Line<'static>> {
    let blank = || {
        let mut spans = lead(pad);
        spans.push(blanks(w.saturating_sub(pad)));
        Line::from(spans)
    };
    let right = pad.min(PAD_RIGHT as usize);
    let room = w.saturating_sub(pad + right);
    let mut out = vec![blank()];
    for (i, line) in body.into_iter().enumerate() {
        let mut spans = lead(pad);
        let mut content = cut(line.spans, room);
        let meta = meta.filter(|_| i == 0).map(|m| {
            let m = m.to_string();
            Span::styled(m, th::MUTED.fg())
        });
        let mw = meta.as_ref().map_or(0, Span::width);
        let fits = mw > 0 && width(&content) + mw < room;
        let used = width(&content) + if fits { mw } else { 0 };
        spans.append(&mut content);
        spans.push(blanks(room.saturating_sub(used)));
        if let (true, Some(m)) = (fits, meta) {
            spans.push(m);
        }
        spans.push(blanks(right));
        out.push(Line::from(spans));
    }
    out.push(blank());
    out.into_iter()
        .map(|l| l.style(th::RAISED.bg_style()))
        .collect()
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
            spans.extend(cut(line.spans, w.saturating_sub(2)));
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
    /// Inside the padding: `PAD_X` columns each side, one blank row on top.
    pub inner: Rect,
}

/// A popup over what the frame shows: cleared, raised, in a rounded frame of the focus colour with
/// `title` bold in the border and, with `close`, a ` [x] ` at the right; the content area is padded.
pub fn card(f: &mut Frame, layer: Rect, title: &str, close: bool) -> Card {
    f.render_widget(Clear, layer);
    th::wash(f.buffer_mut(), layer);
    f.buffer_mut().set_style(layer, th::RAISED.bg_style());
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(th::BORDER_FOCUS.fg())
        .title(Line::styled(format!(" {title} "), th::TEXT.fg().bold()));
    if close {
        block = block.title(Line::styled(" [x] ", th::MUTED.fg()).right_aligned());
    }
    let frame = block.inner(layer);
    f.render_widget(block, layer);
    let p = pad_x(frame.width);
    let inner = Rect::new(
        frame.x + p,
        frame.y + PAD_Y,
        frame.width.saturating_sub(2 * p),
        frame.height.saturating_sub(PAD_Y),
    );
    Card { frame, inner }
}

/// The spinner frame for `tick`, in the running colour: the one spinner of the TUI.
pub fn spinner_span(tick: u64) -> Span<'static> {
    Span::styled(icons::spinner(tick), th::RUNNING.fg())
}
