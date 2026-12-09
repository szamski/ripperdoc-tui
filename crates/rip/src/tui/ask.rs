//! The question card: what the agent asks through `AskUserQuestion`, shown where the approval bar
//! is. One question at a time (header, text, numbered options with their descriptions, then an
//! "Other" row that is a text field), the answers of all of them sent together at the end. This
//! file holds the card's state, its keys and its lines; `App` places it, feeds it clicks and sends
//! what it returns.

use super::{
    Hit,
    card::{self, View},
    theme as th,
    ui::wrap,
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

    /// The card in `w` columns and at most `max` rows: the blank row of padding inside the frame
    /// above and below the content goes first when there is not room, then the descriptions, then
    /// the question's length, then the options out of view of the highlighted one.
    pub fn view(&self, w: usize, max: usize) -> View {
        for (padded, desc, qmax) in [(true, true, 4), (false, true, 4), (false, false, 2)] {
            let v = self.build(w, padded, desc, qmax, None);
            if v.lines.len() <= max {
                return v;
            }
        }
        self.build(w, false, false, 1, Some(max))
    }

    fn build(
        &self,
        w: usize,
        padded: bool,
        desc: bool,
        qmax: usize,
        window: Option<usize>,
    ) -> View {
        let cw = card::room(w);
        let q = self.q();
        let color = th::ACCENT;
        let mut lines: Vec<Line<'static>> = vec![card::pad(color)];
        let mut hits = vec![];
        if padded {
            lines.push(card::pad(color));
        }

        // The header, and which question of how many.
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
        lines.push(card::row(
            color,
            vec![
                Span::styled(super::ui::clip(name, cw), th::TEXT.fg().bold()),
                Span::styled(count, th::MUTED.fg()),
            ],
        ));

        // The question, wrapped; more than `qmax` rows end in `…`.
        let mut text = vec![];
        wrap(&mut text, &q.question, cw, th::TEXT.fg(), "");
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
            lines.push(card::row(color, vec![Span::styled(s, th::TEXT.fg())]));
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
            let mark = (
                format!("{} ", boxes(on)),
                if on { th::OK } else { th::MUTED },
            );
            let room = cw.saturating_sub(6);
            let mut parts = vec![mark];
            if i < n {
                parts.push((super::ui::clip(&label, room), th::TEXT));
            } else {
                let text = &self.other[self.cur];
                let (lead, role) = if here || !text.is_empty() {
                    ("Other: ", th::TEXT)
                } else {
                    ("Other…", th::MUTED)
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
                parts.push((lead.to_string(), role));
                parts.push((shown, th::TEXT));
                if here {
                    parts.push(("▏".into(), th::ACCENT));
                }
            }
            lines.push(card::option(color, here, &digit, &parts, w));
            if desc && i < n && !q.options[i].description.trim().is_empty() {
                let mut d = vec![];
                wrap(
                    &mut d,
                    q.options[i].description.trim(),
                    cw.saturating_sub(6),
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
                        super::ui::clip(&format!("{s}…"), cw.saturating_sub(6))
                    } else {
                        s
                    };
                    lines.push(card::row(
                        color,
                        vec![Span::raw("      "), Span::styled(s, th::MUTED.fg())],
                    ));
                }
            }
            for r in start..lines.len() as u16 {
                hits.push((0, r, w as u16, Hit::AskOpt(i)));
            }
        }

        // What the keys are: `Enter:next  Esc Esc:skip` (or why Enter did nothing).
        let last = self.cur + 1 == self.qs.len();
        let go = if last { "Enter:submit" } else { "Enter:next" };
        let skip = "Esc Esc:skip";
        let say = if let Some(h) = self.hint {
            Some(h)
        } else if self.armed {
            Some("Esc again to skip")
        } else {
            None
        };
        let row = if let Some(say) = say {
            vec![Span::styled(
                super::ui::clip(say, cw),
                th::WARNING.fg().bold(),
            )]
        } else {
            let key = |k: &str, d: &str| {
                vec![
                    Span::styled(k.to_string(), th::SECONDARY.fg().bold()),
                    Span::styled(format!(":{d}"), th::MUTED.fg()),
                ]
            };
            let (a, b) = go.split_once(':').unwrap_or((go, ""));
            let (c, d) = skip.split_once(':').unwrap_or((skip, ""));
            hits.push((
                card::LEAD as u16,
                lines.len() as u16,
                go.width() as u16,
                Hit::AskNext,
            ));
            hits.push((
                (card::LEAD + go.width() + 2) as u16,
                lines.len() as u16,
                skip.width() as u16,
                Hit::AskSkip,
            ));
            let mut v = key(a, b);
            v.push(Span::raw("  "));
            v.extend(key(c, d));
            v
        };
        lines.push(card::row(color, row));
        if padded {
            lines.push(card::pad(color));
        }
        View {
            lines: card::frame(lines, w, color),
            hits,
        }
    }
}
