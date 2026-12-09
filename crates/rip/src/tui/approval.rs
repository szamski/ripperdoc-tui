//! The approval card of the Figma design: what the agent wants to do, and under it the ways to
//! answer on one row, `1 Yes   2 Always in this project   3 No   4 Tell it what to do` (the row
//! wraps when the card is narrow). Every option is tapped on its own (`Hit::Allow`, `Always`,
//! `Deny`, `Why`, and `Confirm` / `Cancel` while a rule or a reason is in the making). The picked
//! option is `opt` (←→ ↑↓ move it, Enter answers); it is lifted off the card.

use super::{
    Choice, Hit,
    card::{self, View},
    icons::{Icon, icon},
    theme as th,
    ui::{clip, fit, fold},
};
use ratatui::text::Span;
use unicode_width::UnicodeWidthStr;

/// What the card is made of.
pub struct Req<'a> {
    /// What every pending request wants, oldest first, and the one in front.
    pub pend: &'a [String],
    pub sel: usize,
    pub choice: Option<Choice>,
    /// Always allow and a reason exist (the Claude adapter).
    pub rich: bool,
    /// What "always allow" would save for the request in front.
    pub rule: Option<String>,
    /// The picked option row.
    pub opt: usize,
}

/// `(label, what a tap does)` of the options of a card in its state.
fn options(r: &Req) -> Vec<(String, Hit)> {
    match r.choice {
        None if r.rich => vec![
            ("Yes".into(), Hit::Allow),
            ("Always in this project".into(), Hit::Always),
            ("No".into(), Hit::Deny),
            ("Tell it what to do".into(), Hit::Why),
        ],
        None => vec![("Yes".into(), Hit::Allow), ("No".into(), Hit::Deny)],
        Some(Choice::Always) => vec![
            ("Save rule".into(), Hit::Confirm),
            ("Cancel".into(), Hit::Cancel),
        ],
        Some(Choice::Reason) => vec![
            ("Send".into(), Hit::Confirm),
            ("Cancel".into(), Hit::Cancel),
        ],
    }
}

/// The key of option `i`: a digit, or what the key of the state is.
fn key(r: &Req, i: usize) -> String {
    match (r.choice, i) {
        (None, i) => (i + 1).to_string(),
        (Some(Choice::Always), 0) => "y".into(),
        (Some(Choice::Reason), 0) => "Enter".into(),
        _ => "Esc".into(),
    }
}

/// The card in `w` columns: the request wrapped over at most `tall` rows, then the options.
/// `roomy`: a blank row between them, and one of padding inside the frame above and below.
pub fn view(r: &Req, w: usize, tall: usize, roomy: bool) -> View {
    let cw = card::room(w);
    let color = th::ATTENTION;
    let mut lines = vec![card::pad(color)];
    if roomy {
        lines.push(card::pad(color));
    }
    let mut hits = vec![];
    let n = r.pend.len();
    let sel = r.sel.min(n.saturating_sub(1));
    let wrapped = |text: &str| {
        let mut rows = fold(text, cw.max(1));
        if rows.len() > tall {
            rows.truncate(tall);
            rows[tall - 1].push('…');
        }
        rows
    };

    // The title, and `[ ] pick` at its right end when there is more than one request.
    let title = match (r.choice, n) {
        (Some(Choice::Always), _) => "Always allow?".to_string(),
        (Some(Choice::Reason), _) => "Deny, say why".to_string(),
        (None, 0 | 1) => "Approval needed".to_string(),
        (None, n) => format!("Approval needed {}/{n}", sel + 1),
    };
    let title = format!("{} {title}", icon(Icon::Approval));
    let pick = if n > 1 && r.choice.is_none() {
        fit(
            &["[ ] pick", "[ ]", ""],
            cw.saturating_sub(title.width() + 1),
        )
    } else {
        String::new()
    };
    let gap = cw.saturating_sub(title.width() + pick.width());
    // One request, as the design has it: `◆ Bash wants to run  cargo test`, the request on the
    // title's own row (wrapped under it when long). Else the title row, then the requests.
    let one = r
        .pend
        .first()
        .filter(|_| r.choice.is_none() && n == 1)
        .and_then(|what| what.split_once(' '));
    if let Some((tool, cmd)) = one {
        let lead = format!("{} ", icon(Icon::Approval));
        let said = format!("{tool} wants to run  ");
        let mut rows = fold(
            &format!("{said}{cmd}"),
            cw.saturating_sub(lead.width()).max(1),
        );
        if rows.len() > tall {
            rows.truncate(tall);
            rows[tall - 1].push('…');
        }
        for (k, t) in rows.into_iter().enumerate() {
            let mut spans = vec![Span::styled(
                if k == 0 {
                    lead.clone()
                } else {
                    " ".repeat(lead.width())
                },
                th::ATTENTION.fg().bold(),
            )];
            match t.strip_prefix(&said).filter(|_| k == 0) {
                Some(rest) => {
                    spans.push(Span::styled(said.clone(), th::SECONDARY.fg()));
                    spans.push(Span::styled(rest.to_string(), th::TEXT.fg().bold()));
                }
                None => spans.push(Span::styled(t, th::TEXT.fg().bold())),
            }
            lines.push(card::row(color, spans));
        }
    } else {
        lines.push(card::row(
            color,
            vec![
                Span::styled(title, th::ATTENTION.fg().bold()),
                Span::raw(" ".repeat(gap)),
                Span::styled(pick, th::MUTED.fg()),
            ],
        ));
    }

    // What is asked, or what is about to be saved.
    match r.choice {
        Some(Choice::Always) => {
            for t in wrapped(r.rule.as_deref().unwrap_or_default()) {
                lines.push(card::row(
                    color,
                    vec![Span::styled(t, th::TEXT.fg().bold())],
                ));
            }
        }
        Some(Choice::Reason) => {
            let what = r.pend.get(sel).map_or("", String::as_str);
            lines.push(card::row(
                color,
                vec![Span::styled(clip(what, cw), th::TEXT.fg().bold())],
            ));
            lines.push(card::row(
                color,
                vec![Span::styled(
                    fit(
                        &[
                            "type the reason below · Enter sends · Esc cancels",
                            "type the reason · Enter sends",
                            "Enter sends",
                        ],
                        cw,
                    ),
                    th::MUTED.fg(),
                )],
            ));
        }
        None if one.is_some() => {}
        None => {
            // The window of requests that keeps the one in front in view; it wraps, the others
            // are one row each.
            let shown = n.min(if tall >= 4 { 4 } else { 2 });
            let first = (sel + 1).saturating_sub(shown);
            for (i, what) in r.pend.iter().enumerate().take(first + shown).skip(first) {
                let rows = if i == sel {
                    wrapped(what)
                } else {
                    vec![clip(what, cw.saturating_sub(2))]
                };
                if n > 1 {
                    for k in 0..rows.len() {
                        hits.push((0, (lines.len() + k) as u16, w as u16, Hit::Approval(i)));
                    }
                }
                for (k, t) in rows.into_iter().enumerate() {
                    let mark = match (n > 1, i == sel, k) {
                        (true, true, 0) => "▸ ",
                        (true, ..) => "  ",
                        _ => "",
                    };
                    let st = if i == sel {
                        th::TEXT.fg()
                    } else {
                        th::MUTED.fg()
                    };
                    lines.push(card::row(
                        color,
                        vec![Span::styled(format!("{mark}{t}"), st)],
                    ));
                }
            }
        }
    }
    if roomy && one.is_none() {
        lines.push(card::row(color, vec![]));
    }

    // The options: on one row, the picked one lifted; what does not fit goes on the next row.
    let opts = options(r);
    let picked = r.opt.min(opts.len() - 1);
    let avail = w.saturating_sub(3);
    let mut row: Vec<Span<'static>> = vec![];
    // The column (from the card's left edge) where the row's next option begins.
    let mut x = 1;
    for (i, (label, hit)) in opts.iter().enumerate() {
        let k = key(r, i);
        let label = clip(label, avail.saturating_sub(k.width() + 3).max(1));
        // ` 1 Yes `: a blank each side, so the lifted option has room.
        let cell = k.width() + label.width() + 3;
        if !row.is_empty() && x - 1 + cell > avail {
            lines.push(card::row_flush(color, std::mem::take(&mut row)));
            x = 1;
        }
        let (on, ink) = if i == picked {
            (th::TINT_HILITE, th::TEXT)
        } else {
            (th::TINT, th::SECONDARY)
        };
        hits.push((x as u16, lines.len() as u16, cell as u16, *hit));
        let plain = |t: String, st: ratatui::style::Style| Span::styled(t, st);
        row.extend([
            plain(" ".into(), th::TEXT.on(on)),
            plain(k, th::MARK.on(on).bold()),
            plain(" ".into(), th::TEXT.on(on)),
            plain(
                label,
                if i == picked {
                    ink.on(on).bold()
                } else {
                    ink.on(on)
                },
            ),
            plain(" ".into(), th::TEXT.on(on)),
        ]);
        x += cell + 1;
        row.push(Span::raw(" "));
    }
    lines.push(card::row_flush(color, row));
    if roomy {
        lines.push(card::pad(color));
    }
    View {
        lines: card::frame(lines, w, color),
        hits,
    }
}
