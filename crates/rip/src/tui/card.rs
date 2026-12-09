//! What the approval card and the question card share: a frame in the colour of the card,
//! a blank column, then the content (so it starts at column 2, as the prompt's `❯` does), and rows that are tapped whole.
//! The frame is a thin line along the edge of the tinted rows (one-eighth blocks); the top and
//! bottom edge rows are tinted too, with the line on their outer edge, so they are the padding above
//! and below the content (a blank column and the rail's cell are the padding at the sides). The
//! surface is a band in the themes with surfaces (the approval's, `TINT`, is a tint of its
//! colour where a theme has one); the terminal theme has none, and its picked row is bold (its
//! marker and the key tell the rest). A card is built with `pad` on top, `row`s and `option`s, and
//! closed by `frame`.

use super::{Hit, layout, theme as th};
use ratatui::text::{Line, Span};

/// Columns before the content: the rail and a blank.
pub const LEAD: usize = 2;

/// The card as lines, and what a click on each part does: (x, row, width, hit) with the row
/// counted from the card's top.
pub struct View {
    pub lines: Vec<Line<'static>>,
    pub hits: Vec<(u16, u16, u16, Hit)>,
}

/// Columns of content in a card `w` wide: the right rail and a blank before it stay free.
pub fn room(w: usize) -> usize {
    w.saturating_sub(LEAD + 2)
}

/// The surface of a card of `color`: what needs the person is on its tint, the rest on the band.
/// While the card pulses (`theme::pulse`) the surface is a little brighter at the peak.
fn ground(color: th::Role) -> th::Role {
    let (base, up) = if color == th::ATTENTION {
        (th::TINT, th::TINT_HILITE)
    } else {
        (th::BAND, th::HILITE)
    };
    match th::pulse() {
        Some(p) => base.blend(up, 0.3 * p),
        None => base,
    }
}

/// The colour of the frame: the card's own, or while it pulses between that and half of it faded
/// into the ground.
fn line(color: th::Role) -> th::Role {
    match th::pulse() {
        Some(p) => color.blend(th::BG, 0.5 * (1.0 - p)),
        None => color,
    }
}

/// The picked row of a card of `color`.
fn lifted(color: th::Role) -> th::Role {
    if color == th::ATTENTION {
        th::TINT_HILITE
    } else {
        th::HILITE
    }
}

/// The left edge of a row: a one-eighth bar in the card's colour at the very edge of the cell, so the
/// frame hugs the surface (the design's 1 px border) instead of sitting in the middle of a cell
/// (`layout::rail`, the frame of every tinted box).
fn rail(color: th::Role) -> Span<'static> {
    layout::rail(line(color).on(ground(color)), false)
}

/// The empty row on top of a card (`frame` makes it the top edge).
pub fn pad(color: th::Role) -> Line<'static> {
    Line::from(rail(color)).style(th::TEXT.on(ground(color)))
}

/// A row of content behind the rail.
pub fn row(color: th::Role, spans: Vec<Span<'static>>) -> Line<'static> {
    let lead = Span::raw(" ".repeat(LEAD - 1));
    Line::from(
        [rail(color), lead]
            .into_iter()
            .chain(spans)
            .collect::<Vec<_>>(),
    )
    .style(th::TEXT.on(ground(color)))
}

/// A row of content that starts right behind the rail and brings its own blanks (the options of
/// the approval, each with a blank on both sides).
pub fn row_flush(color: th::Role, spans: Vec<Span<'static>>) -> Line<'static> {
    Line::from(
        std::iter::once(rail(color))
            .chain(spans)
            .collect::<Vec<_>>(),
    )
    .style(th::TEXT.on(ground(color)))
}

/// A row of a card to pick from: `key` in the marker colour, then `parts` (text and its role). The
/// picked row is lifted off the card across its whole width, edges excepted; that row is what a tap
/// lands on.
pub fn option(
    color: th::Role,
    picked: bool,
    key: &str,
    parts: &[(String, th::Role)],
    w: usize,
) -> Line<'static> {
    let surface = if picked { lifted(color) } else { ground(color) };
    let mut spans = vec![
        rail(color),
        Span::styled(" ".repeat(LEAD - 1), th::TEXT.on(surface)),
        Span::styled(key.to_string(), th::MARK.on(surface).bold()),
        Span::styled(" ", th::TEXT.on(surface)),
    ];
    for (text, role) in parts {
        let st = role.on(surface);
        spans.push(Span::styled(
            text.clone(),
            if picked { st.bold() } else { st },
        ));
    }
    let used: usize = spans.iter().map(Span::width).sum();
    spans.push(Span::styled(
        " ".repeat(w.saturating_sub(used + 1)),
        th::TEXT.on(surface),
    ));
    Line::from(spans)
}

/// Closes the card in `w` columns: the first line (`pad`) becomes the top edge, every row gets its
/// right edge, and a bottom edge ends it.
pub fn frame(lines: Vec<Line<'static>>, w: usize, color: th::Role) -> Vec<Line<'static>> {
    let (ground, w) = (ground(color), w.max(2));
    // The top and bottom edges are the card's tint with a thin line at the top / bottom of the cell.
    let edge = |top| {
        Line::from(layout::edge_row(line(color).on(ground), w, top)).style(th::TEXT.on(ground))
    };
    let mut out = vec![edge(true)];
    for mut l in lines.into_iter().skip(1) {
        let gap = (w - 1).saturating_sub(l.width());
        l.spans
            .push(Span::styled(" ".repeat(gap), th::TEXT.on(ground)));
        l.spans.push(layout::rail(line(color).on(ground), true));
        out.push(l);
    }
    out.push(edge(false));
    out
}
