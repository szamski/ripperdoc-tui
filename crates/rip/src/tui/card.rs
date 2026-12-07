//! What the approval card and the question card share: a rail in the colour of the card, two
//! blank columns, then the content (so it starts at column 3), and rows that are tapped whole.
//! The surface is a band in the cyberpunk theme; the terminal theme has none, and its picked row is
//! the colours swapped.

use super::{
    Hit,
    icons::{Icon, icon},
    theme as th,
};
use ratatui::text::{Line, Span};

/// Columns before the content: the rail and two blanks.
pub const LEAD: usize = 3;

/// The card as lines, and what a click on each part does: (x, row, width, hit) with the row
/// counted from the card's top.
pub struct View {
    pub lines: Vec<Line<'static>>,
    pub hits: Vec<(u16, u16, u16, Hit)>,
}

/// Columns of content in a card `w` wide (the last column stays free).
pub fn room(w: usize) -> usize {
    w.saturating_sub(LEAD + 1)
}

fn rail(color: th::Role) -> Span<'static> {
    Span::styled(icon(Icon::Rail), color.on(th::BAND))
}

/// The empty row on top of a card.
pub fn pad(color: th::Role) -> Line<'static> {
    Line::from(rail(color)).style(th::TEXT.on(th::BAND))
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
    .style(th::TEXT.on(th::BAND))
}

/// A row of a card to pick from: `key` in the accent, then `parts` (text and its role). The picked
/// row is lifted off the card across its whole width, rail excepted; that row is what a tap lands on.
pub fn option(
    color: th::Role,
    picked: bool,
    key: &str,
    parts: &[(String, th::Role)],
    w: usize,
) -> Line<'static> {
    let surface = if picked { th::HILITE } else { th::BAND };
    let mut spans = vec![
        rail(color),
        Span::styled(" ".repeat(LEAD - 1), th::TEXT.on(surface)),
        Span::styled(key.to_string(), th::ACCENT.on(surface).bold()),
        Span::styled(" ", th::TEXT.on(surface)),
    ];
    for (text, role) in parts {
        let st = role.on(surface);
        spans.push(Span::styled(
            text.clone(),
            if picked && *role == th::TEXT {
                st.bold()
            } else {
                st
            },
        ));
    }
    let used: usize = spans.iter().map(Span::width).sum();
    spans.push(Span::styled(
        " ".repeat(w.saturating_sub(used)),
        th::TEXT.on(surface),
    ));
    Line::from(spans)
}
