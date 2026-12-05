//! The question card: what the agent asks through `AskUserQuestion`, shown where the approval bar
//! is. One question at a time (header, text, numbered options with their descriptions, then an
//! "Other" row that is a text field), the answers of all of them sent together at the end. This
//! file holds the card's state, its keys and its lines; `App` places it, feeds it clicks and sends
//! what it returns.

use super::{
    Hit,
    icons::{Icon, icon},
    theme as th,
    ui::{fit, wrap},
};
use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    style::Style,
    text::{Line, Span},
};
use rip_proto::ask::Question;
use unicode_width::UnicodeWidthStr;

pub struct Card {
    pub thread: String,
    /// `seq` of the approval request this card answers.
    pub seq: u64,
    qs: Vec<Question>,
    /// The question in front.
    cur: usize,
    /// The highlighted row of it: an option, or `options.len()` for "Other".
    sel: usize,
    /// Per question, whether each option is chosen.
    picks: Vec<Vec<bool>>,
    /// Per question, the text of "Other".
    other: Vec<String>,
    /// Esc was pressed once; the next one skips the question.
    armed: bool,
    /// Why Enter did nothing.
    hint: Option<&'static str>,
}

/// What a key or a click asks of the app.
#[derive(Debug, PartialEq)]
pub enum Out {
    Stay,
    /// Every question answered: one entry per question, the labels chosen or the text typed.
    Submit(Vec<Vec<String>>),
    /// Do not answer.
    Skip,
}

/// The card as lines, and what a click on each part does: (x, row, width, hit) with the row
/// counted from the card's top.
pub struct View {
    pub lines: Vec<Line<'static>>,
    pub hits: Vec<(u16, u16, u16, Hit)>,
}

impl Card {
    pub fn new(thread: String, seq: u64, qs: Vec<Question>) -> Self {
        Self {
            picks: qs.iter().map(|q| vec![false; q.options.len()]).collect(),
            other: vec![String::new(); qs.len()],
            thread,
            seq,
            qs,
            cur: 0,
            sel: 0,
            armed: false,
            hint: None,
        }
    }

    fn q(&self) -> &Question {
        &self.qs[self.cur]
    }

    /// Row of "Other" in the current question.
    fn other_row(&self) -> usize {
        self.q().options.len()
    }

    /// What the answer to question `i` is now: the options chosen (in their order) and, for a
    /// multi-select, the text of "Other" after them; for a single choice the text replaces them.
    fn answer(&self, i: usize) -> Vec<String> {
        let q = &self.qs[i];
        let text = self.other[i].trim();
        let mut a: Vec<String> = q
            .options
            .iter()
            .zip(&self.picks[i])
            .filter(|(_, on)| **on)
            .map(|(o, _)| o.label.clone())
            .collect();
        if !text.is_empty() {
            if !q.multi_select {
                a.clear();
            }
            a.push(text.into());
        }
        a
    }

    /// Choose option `i`: a single choice replaces the other one (and the typed text), a multi-select
    /// toggles it.
    fn pick(&mut self, i: usize) {
        let multi = self.q().multi_select;
        let on = !self.picks[self.cur][i];
        if !multi {
            self.picks[self.cur].fill(false);
            self.other[self.cur].clear();
        }
        self.picks[self.cur][i] = on || !multi;
    }

    fn type_char(&mut self, c: char) {
        self.sel = self.other_row();
        if !self.q().multi_select {
            self.picks[self.cur].fill(false);
        }
        self.other[self.cur].push(c);
    }

    pub fn paste(&mut self, s: &str) {
        for c in s.chars().map(|c| if c.is_control() { ' ' } else { c }) {
            self.type_char(c);
        }
    }

    /// Row to highlight when question `i` comes into view: what it already has, else the first.
    fn first_row(&self) -> usize {
        self.picks[self.cur]
            .iter()
            .position(|p| *p)
            .unwrap_or_default()
    }

    /// Enter on a question: the next one, or, after the last, all the answers.
    fn next(&mut self) -> Out {
        if self.answer(self.cur).is_empty() {
            self.hint = Some(if self.q().multi_select {
                "pick at least one (space)"
            } else {
                "pick one, or type your own"
            });
            return Out::Stay;
        }
        if self.cur + 1 < self.qs.len() {
            self.cur += 1;
            self.sel = self.first_row();
            return Out::Stay;
        }
        Out::Submit((0..self.qs.len()).map(|i| self.answer(i)).collect())
    }

    fn back(&mut self) {
        if self.cur > 0 {
            self.cur -= 1;
            self.sel = self.first_row();
        }
    }

    /// A choice made by number or click: a single one is the answer (on to the next question), a
    /// multi-select one is ticked or unticked.
    fn choose(&mut self, i: usize) -> Out {
        self.sel = i;
        self.pick(i);
        if self.q().multi_select {
            Out::Stay
        } else {
            self.next()
        }
    }

    pub fn click(&mut self, hit: Hit) -> Out {
        self.armed = false;
        self.hint = None;
        match hit {
            Hit::AskOpt(i) if i < self.other_row() => self.choose(i),
            Hit::AskOpt(_) => {
                self.sel = self.other_row();
                Out::Stay
            }
            Hit::AskNext => self.next(),
            Hit::AskSkip => Out::Skip,
            _ => Out::Stay,
        }
    }

    pub fn key(&mut self, k: KeyEvent) -> Out {
        let armed = std::mem::take(&mut self.armed);
        self.hint = None;
        let (n, multi) = (self.other_row(), self.q().multi_select);
        let on_other = self.sel == n;
        let typing = !k
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        match k.code {
            // Twice, so a stray Esc cannot cost the agent its answer.
            KeyCode::Esc if armed => return Out::Skip,
            KeyCode::Esc => self.armed = true,
            KeyCode::BackTab => self.back(),
            KeyCode::Up => self.sel = self.sel.saturating_sub(1),
            KeyCode::Down => self.sel = (self.sel + 1).min(n),
            KeyCode::Enter if !on_other && !multi => return self.choose(self.sel),
            KeyCode::Enter => return self.next(),
            KeyCode::Backspace if on_other => {
                self.other[self.cur].pop();
            }
            KeyCode::Char(' ') if !on_other => {
                self.pick(self.sel);
            }
            // Numbers pick the option (a digit in "Other" is text, one past the options is nothing).
            KeyCode::Char(c @ '1'..='9') if !on_other && typing => {
                let i = c as usize - '1' as usize;
                if i < n {
                    return self.choose(i);
                }
            }
            // Anything else typed is the start of an own answer.
            KeyCode::Char(c) if typing => self.type_char(c),
            _ => {}
        }
        Out::Stay
    }

    /// The card in `w` columns and at most `max` rows: descriptions go first when there is not
    /// room, then the question's length, then the options out of view of the highlighted one.
    pub fn view(&self, w: usize, max: usize) -> View {
        for (desc, qmax) in [(true, 4), (false, 2)] {
            let v = self.build(w, desc, qmax, None);
            if v.lines.len() <= max {
                return v;
            }
        }
        self.build(w, false, 1, Some(max))
    }

    fn build(&self, w: usize, desc: bool, qmax: usize, window: Option<usize>) -> View {
        let band = |c: th::Rgb| c.on(th::BAND);
        let surface = th::TEXT.on(th::BAND);
        let cw = w.saturating_sub(2);
        let q = self.q();
        let rail = || Span::styled(format!("{} ", icon(Icon::Rail)), band(th::ACCENT));
        let row = |spans: Vec<Span<'static>>| {
            Line::from(std::iter::once(rail()).chain(spans).collect::<Vec<_>>()).style(surface)
        };
        let mut lines: Vec<Line<'static>> = vec![];
        let mut hits = vec![];

        // The header, and `[skip]` at its right end.
        let name = if q.header.is_empty() {
            "Question"
        } else {
            &q.header
        };
        let count = if self.qs.len() > 1 {
            format!("  {}/{}", self.cur + 1, self.qs.len())
        } else {
            String::new()
        };
        let skip = fit(
            &[" ✕ skip ", " ✕ "],
            cw.saturating_sub(name.width() + count.width() + 1),
        );
        let gap = cw.saturating_sub(name.width() + count.width() + skip.width());
        hits.push((
            (2 + cw - skip.width().min(cw)) as u16,
            0,
            skip.width() as u16,
            Hit::AskSkip,
        ));
        lines.push(row(vec![
            Span::styled(name.to_string(), band(th::ACCENT).bold()),
            Span::styled(count, band(th::MUTED)),
            Span::raw(" ".repeat(gap)),
            Span::styled(skip, th::BG.on(th::MUTED)),
        ]));

        // The question, wrapped; more than `qmax` rows end in `…`.
        let mut text = vec![];
        wrap(&mut text, &q.question, cw, band(th::TEXT).bold(), "");
        let cut = text.len() > qmax;
        for (i, l) in text.into_iter().take(qmax).enumerate() {
            let s = l
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>();
            let s = if cut && i + 1 == qmax {
                super::ui::clip(&format!("{s}…"), cw)
            } else {
                s
            };
            lines.push(row(vec![Span::styled(s, band(th::TEXT).bold())]));
        }

        // The options, then "Other".
        let multi = q.multi_select;
        let n = q.options.len();
        let fixed = lines.len() + 1;
        let (from, to) = match window {
            Some(max) => {
                let room = max.saturating_sub(fixed).max(1);
                let start = (self.sel + 1).saturating_sub(room);
                (start, (start + room).min(n + 1))
            }
            None => (0, n + 1),
        };
        let boxes = |on: bool| match (multi, on) {
            (true, true) => "[x]",
            (true, false) => "[ ]",
            (false, true) => "(•)",
            (false, false) => "( )",
        };
        for i in from..to {
            let here = i == self.sel;
            let ptr = if here { icon(Icon::Select) } else { " ".into() };
            let start = lines.len() as u16;
            let (label, on) = if i < n {
                (q.options[i].label.clone(), self.picks[self.cur][i])
            } else {
                (String::new(), !self.other[self.cur].trim().is_empty())
            };
            let digit = if i < n && i < 9 {
                format!("{}", i + 1)
            } else {
                " ".into()
            };
            let mark = Span::styled(
                format!("{ptr} {digit} {} ", boxes(on)),
                if on { band(th::OK) } else { band(th::MUTED) },
            );
            let room = cw.saturating_sub(8);
            let body: Vec<Span<'static>> = if i < n {
                let st = if here {
                    band(th::ACCENT).bold()
                } else {
                    band(th::TEXT)
                };
                vec![Span::styled(super::ui::clip(&label, room), st)]
            } else {
                let text = &self.other[self.cur];
                let (lead, st) = if here || !text.is_empty() {
                    ("Other: ", band(th::ACCENT))
                } else {
                    ("Other…", band(th::MUTED))
                };
                let have = room.saturating_sub(lead.width() + usize::from(here));
                let shown: String = {
                    let skip = text.width().saturating_sub(have);
                    let mut acc = 0;
                    text.chars()
                        .filter(|c| {
                            acc += c.to_string().width();
                            acc > skip
                        })
                        .collect()
                };
                let mut v = vec![
                    Span::styled(lead.to_string(), st),
                    Span::styled(shown, band(th::TEXT)),
                ];
                if here {
                    v.push(Span::styled("▏", band(th::ACCENT)));
                }
                v
            };
            lines.push(row(std::iter::once(mark).chain(body).collect()));
            if desc && i < n && !q.options[i].description.trim().is_empty() {
                let mut d = vec![];
                wrap(
                    &mut d,
                    q.options[i].description.trim(),
                    cw.saturating_sub(8),
                    Style::new(),
                    "",
                );
                let cut = d.len() > 2;
                for (k, l) in d.into_iter().take(2).enumerate() {
                    let s = l
                        .spans
                        .iter()
                        .map(|s| s.content.as_ref())
                        .collect::<String>();
                    let s = if cut && k == 1 {
                        super::ui::clip(&format!("{s}…"), cw.saturating_sub(8))
                    } else {
                        s
                    };
                    lines.push(row(vec![
                        Span::raw("        "),
                        Span::styled(s, th::MUTED.recede(0.3).on(th::BAND)),
                    ]));
                }
            }
            for r in start..lines.len() as u16 {
                hits.push((0, r, w as u16, Hit::AskOpt(i)));
            }
        }

        // The button that goes on, and what the keys are (or why Enter did nothing).
        let last = self.cur + 1 == self.qs.len();
        let button = fit(
            &[
                if last { " ✓ submit " } else { " ↵ next " },
                if last { " ✓ " } else { " ↵ " },
            ],
            cw,
        );
        let room = cw.saturating_sub(button.width() + 1);
        let (say, st) = if let Some(h) = self.hint {
            (fit(&[h, ""], room), band(th::WARNING).bold())
        } else if self.armed {
            (
                fit(&["esc again to skip", "esc: skip", ""], room),
                band(th::WARNING).bold(),
            )
        } else if multi {
            (
                fit(
                    &[
                        "↑↓ · 1-9/space tick · type: other · esc esc skip",
                        "↑↓ · space tick · esc esc skip",
                        "space ticks",
                        "",
                    ],
                    room,
                ),
                band(th::MUTED),
            )
        } else {
            (
                fit(
                    &[
                        "↑↓ · 1-9 pick · type: other · esc esc skip",
                        "↑↓ · 1-9 · esc esc skip",
                        "1-9 picks",
                        "",
                    ],
                    room,
                ),
                band(th::MUTED),
            )
        };
        hits.push((2, lines.len() as u16, button.width() as u16, Hit::AskNext));
        lines.push(row(vec![
            Span::styled(button, th::BG.on(th::OK).bold()),
            Span::styled(format!(" {say}"), st),
        ]));
        View { lines, hits }
    }
}
