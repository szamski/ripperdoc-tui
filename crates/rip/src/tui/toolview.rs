//! The work of an agent as a layer reads it (`viewer`): the tools of a turn (`/output`, a click on a
//! tool line) and everything a subagent did (the view of an agent of the card). Each tool call is a
//! block: a header band (the tool and what it is about: the description or the first line of the
//! command, the path), its input laid out for reading (a command as a code block with its real
//! newlines, a JSON input as `key: value` with the strings unescaped, a long value folded to
//! `⋯ N more lines`), and under it the result in muted rows, folded the same way. A click on a
//! fold row opens or closes it, `e` opens or closes all of them. The rest of the events (the
//! prompt, the text of the agent, its thinking) are drawn as the conversation draws them.
//!
//! Ported from grok-build (Apache-2.0) `xai-grok-pager`: `views/block_viewer/mod.rs` (the viewer is
//! the block's own content in full screen) and `scrollback/blocks/tool/{execute,other}.rs` (a header
//! line per tool call, the output under it, `… +N lines` where it is cut). The edits are
//! `edits::render`, the code `md`'s code block (its `[Copy]` button is a button of the
//! conversation, it is left out here), the user's message `blocks::user_block`.

use super::{
    blocks::{self, Delivery},
    edits,
    icons::{Icon, icon},
    layout::{self, half_pad, raised_block},
    md, theme as th,
    ui::{brief, clip, flat, wrap},
};
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use rip_proto::{Event, EventKind};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use unicode_width::UnicodeWidthStr;

/// Rows of a command, a JSON value, a text, a result shown before `⋯ N more lines`.
const CODE: usize = 12;
const TEXT: usize = 10;
const OUT: usize = 3;
/// What a result keeps (bytes): the rest is cut with a note.
const MAX_OUT: usize = 60_000;
/// Tools that read: their call is one row, `Read  path  ↳ Read 312 lines`, until it is opened.
const QUIET: [&str; 4] = ["Read", "Grep", "Glob", "LS"];

/// What the rows are of: the calls of a turn, or the whole work of one agent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    /// A turn's tools: the calls that only read start folded.
    Tools,
    /// An agent's transcript: every call open, its prompt a block of its own.
    Agent,
}

pub(super) struct Rows {
    pub lines: Vec<Line<'static>>,
    /// The rows a click opens or closes, with the key of what they fold.
    pub folds: Vec<(usize, String)>,
    /// The header row of each code block and its code (a click on its `[Copy]` copies it).
    pub copies: Vec<(usize, String)>,
}

/// What a block of the rows is: blocks of the kinds below are set apart by a blank row, as the
/// conversation sets them (`chat::sep`); the calls of a tool group stay together.
#[derive(Clone, Copy, PartialEq)]
enum Blk {
    Prompt,
    Text,
    Tool,
    Note,
}

struct B<'a> {
    out: Vec<Line<'static>>,
    last: Option<Blk>,
    folds: Vec<(usize, String)>,
    copies: Vec<(usize, String)>,
    w: usize,
    open: &'a HashSet<String>,
    all: bool,
    kind: Kind,
}

/// `evs` as rows `w` columns wide; `open` is what the person flipped (a fold's own state is the
/// other one), `all` opens everything.
pub(super) fn rows(evs: &[Event], w: usize, open: &HashSet<String>, all: bool, kind: Kind) -> Rows {
    let by = |kind: EventKind| -> HashMap<&str, &Event> {
        evs.iter()
            .filter(|e| e.kind == kind)
            .filter_map(|e| Some((e.payload["id"].as_str()?, e)))
            .collect()
    };
    let (results, calls) = (by(EventKind::ToolResult), by(EventKind::ToolCall));
    let edits = edits::build(evs);
    let mut b = B {
        out: vec![],
        last: None,
        folds: vec![],
        copies: vec![],
        w: w.max(20),
        open,
        all,
        kind,
    };
    for e in evs {
        let id = e.payload["id"].as_str().unwrap_or_default();
        let blk = match e.kind {
            // The result of a call is under it.
            EventKind::ToolResult if calls.contains_key(id) => None,
            EventKind::ToolCall | EventKind::ToolResult => Some(Blk::Tool),
            EventKind::UserMsg => Some(Blk::Prompt),
            EventKind::AgentText => Some(Blk::Text),
            EventKind::Info | EventKind::Error => Some(Blk::Note),
            _ => None,
        };
        if let Some(blk) = blk {
            if b.last
                .is_some_and(|l| l != blk || matches!(blk, Blk::Prompt | Blk::Text))
            {
                b.out.push(Line::default());
            }
            b.last = Some(blk);
        }
        match e.kind {
            EventKind::ToolCall => b.call(e, results.get(id).copied(), edits.get(id)),
            // The result of a call is under it; one whose call is not here stands alone.
            EventKind::ToolResult if calls.contains_key(id) => {}
            EventKind::ToolResult => b.result("", e, 0),
            EventKind::UserMsg if kind == Kind::Agent => {
                b.prompt(e.payload["text"].as_str().unwrap_or_default());
            }
            EventKind::UserMsg => b.out.extend(blocks::user_block(
                e.payload["text"].as_str().unwrap_or_default(),
                &[],
                b.w,
                false,
                Delivery::Sent,
            )),
            EventKind::AgentText => b.markdown(e.payload["text"].as_str().unwrap_or_default()),
            EventKind::Info if e.payload["thinking"] == true => b.thinking(e),
            EventKind::Info => wrap(
                &mut b.out,
                &flat(&e.payload["message"]),
                b.w,
                th::MUTED.fg().italic(),
                "",
            ),
            EventKind::Error => wrap(
                &mut b.out,
                &flat(&e.payload["message"]),
                b.w,
                th::ERROR.fg(),
                "",
            ),
            _ => {}
        }
    }
    Rows {
        lines: b.out,
        folds: b.folds,
        copies: b.copies,
    }
}

/// `n` columns of margin in front of each row.
fn set_in(rows: &mut [Line<'static>], n: usize) {
    if n > 0 {
        for l in rows {
            l.spans.insert(0, Span::raw(" ".repeat(n)));
        }
    }
}

/// The first line of `s` that says something.
fn first(s: &str) -> &str {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

/// The key `brief` finds the argument of a tool under, if any.
fn brief_key(input: &Value) -> Option<&'static str> {
    ["command", "file_path", "path", "pattern", "url"]
        .into_iter()
        .find(|k| input[k].as_str().is_some())
}

/// How long a call took (its result's time less its own), `0.4s`, `1m05s`; nothing when the
/// events carry no times (the stream of an agent read from its file).
fn took(call: &Event, result: Option<&Event>) -> Option<String> {
    let ms = result?.ts.checked_sub(call.ts).filter(|_| call.ts > 0)?;
    (ms > 0).then(|| {
        let s = ms as f64 / 1000.0;
        if s < 60.0 {
            format!("{s:.1}s")
        } else {
            format!("{}m{:02}s", ms / 60_000, ms / 1000 % 60)
        }
    })
}

/// What a reading tool found, in one phrase: `Read 312 lines`, `18 matches`; `None` where the
/// output itself is as short.
fn gist(name: &str, text: &str) -> Option<String> {
    let n = text.lines().filter(|l| !l.trim().is_empty()).count();
    let s = |n: usize| if n == 1 { "" } else { "s" };
    match name {
        "Read" => Some(format!("Read {n} line{}", s(n))),
        "Grep" if n > 1 => Some(format!("{n} matches")),
        "Glob" if n > 1 => Some(format!("{n} files")),
        "LS" if n > 1 => Some(format!("{n} entries")),
        _ => None,
    }
}

/// The colour of a value of a call's input: the accent for a boolean or a number, else text.
fn value_style(v: &Value) -> Style {
    match v {
        Value::Bool(_) | Value::Number(_) => th::ACCENT.fg(),
        _ => th::TEXT.fg(),
    }
}

impl B<'_> {
    fn is_open(&self, key: &str) -> bool {
        self.all || self.open.contains(key)
    }

    /// `rows` (indented by `ind`), cut to `shown` rows with a fold row under them (`lead` columns
    /// further in) that opens the rest; open, all of them and a fold row that closes. A cut of one
    /// row is not made. `true`: there is no fold row, all of `rows` are there and nothing follows them.
    fn folded(
        &mut self,
        key: String,
        mut rows: Vec<Line<'static>>,
        shown: usize,
        ind: usize,
        lead: usize,
    ) -> bool {
        let total = rows.len();
        if total <= shown + 1 {
            set_in(&mut rows, ind);
            self.out.extend(rows);
            return true;
        }
        let open = self.is_open(&key);
        if !open {
            rows.truncate(shown);
        }
        set_in(&mut rows, ind);
        self.out.extend(rows);
        let text = if open {
            "⋯ show less".to_string()
        } else {
            format!(
                "⋯ {} more line{}",
                total - shown,
                if total - shown == 1 { "" } else { "s" }
            )
        };
        self.folds.push((self.out.len(), key));
        self.out.push(Line::from(vec![
            Span::raw(" ".repeat(ind + lead)),
            Span::styled(text, th::MARK.fg()),
        ]));
        false
    }

    /// Markdown as the conversation draws it.
    fn markdown(&mut self, text: &str) {
        let (rows, copies) = md::render_blocks(text, self.w);
        self.copies
            .extend(copies.into_iter().map(|(r, c)| (self.out.len() + r, c)));
        self.out.extend(rows);
    }

    /// The prompt an agent was given: a raised block behind a bar in the accent, under a label.
    fn prompt(&mut self, text: &str) {
        let pad = 2;
        let mut body = vec![Line::from(Span::styled(
            "PROMPT FROM THE THREAD",
            th::ACCENT.fg().bold(),
        ))];
        let mut words = vec![];
        wrap(
            &mut words,
            text.trim_end(),
            self.w.saturating_sub(2 * pad + 1).max(1),
            th::TEXT.fg(),
            "",
        );
        // The block keeps the spans, not the style of the line.
        body.extend(words.into_iter().map(|l| {
            let st = l.style;
            Line::from(
                l.spans
                    .into_iter()
                    .map(|s| Span::styled(s.content, st.patch(s.style)))
                    .collect::<Vec<_>>(),
            )
        }));
        let mut rows = raised_block(body, self.w, pad);
        // The bar in every row, where there are surfaces; a theme without them has its own.
        let rail = icon(Icon::Mark);
        for l in &mut rows {
            match l.spans.first() {
                Some(s) if s.content == rail => {
                    l.spans[0] = Span::styled(rail.clone(), th::ACCENT.fg())
                }
                Some(_) => {
                    l.spans[0] = Span::styled(rail.clone(), th::ACCENT.fg());
                    l.spans.insert(1, Span::raw(" ".repeat(pad - 1)));
                }
                None => {}
            }
        }
        self.out.extend(half_pad(rows, self.w, th::RAISED));
    }

    fn thinking(&mut self, e: &Event) {
        let mut rows = vec![Line::styled("Thinking", th::FAINT.fg().italic())];
        wrap(
            &mut rows,
            e.payload["message"].as_str().unwrap_or_default().trim(),
            self.w.saturating_sub(2),
            th::MUTED.fg().italic(),
            "",
        );
        let body = rows.split_off(1);
        self.out.extend(rows);
        self.folded(format!("{}/think", e.seq), body, TEXT, 2, 0);
    }

    /// `code` as a code block of language `lang`, folded.
    fn code(&mut self, key: String, lang: &str, code: &str, ind: usize) {
        let ticks = code
            .split(|c| c != '`')
            .map(str::len)
            .max()
            .unwrap_or(0)
            .max(2)
            + 1;
        let fence = "`".repeat(ticks);
        let src = format!("{fence}{lang}\n{}\n{fence}", code.trim_end_matches('\n'));
        let (rows, _) = md::render_blocks(&src, self.w.saturating_sub(ind));
        // The language row (with its `[Copy]`) stays with the header of the block, not in the fold.
        let mut body = rows;
        // The half row under the code is kept for a block that is shown whole: the fold counts
        // rows of code, and a fold row under the block is the end of it.
        let pad = if body.last().is_some_and(layout::is_half_row) {
            body.pop()
        } else {
            None
        };
        // The half row above the language row stays with the header too.
        if body.first().is_some_and(layout::is_half_row) {
            let mut top = body.remove(0);
            set_in(std::slice::from_mut(&mut top), ind);
            self.out.push(top);
        }
        let head = (!body.is_empty()).then(|| body.remove(0));
        if let Some(mut h) = head {
            self.copies
                .push((self.out.len(), code.trim_end_matches('\n').to_string()));
            set_in(std::slice::from_mut(&mut h), ind);
            self.out.push(h);
        }
        if self.folded(key, body, CODE, ind, 0)
            && let Some(mut pad) = pad
        {
            set_in(std::slice::from_mut(&mut pad), ind);
            self.out.push(pad);
        }
    }

    /// A text value under its `key:`, wrapped, folded.
    fn text(&mut self, id: &str, key: &str, text: &str, ind: usize) {
        self.out.push(Line::from(vec![
            Span::raw(" ".repeat(ind)),
            Span::styled(format!("{key}:"), th::MUTED.fg()),
        ]));
        let mut rows = vec![];
        wrap(
            &mut rows,
            text.trim_end(),
            self.w.saturating_sub(ind + 2),
            th::TEXT.fg(),
            "",
        );
        self.folded(format!("{id}/{key}"), rows, TEXT, ind + 2, 0);
    }

    /// One call: its header, then (open) its input and its result; folded, the header and the
    /// first thing the result says on one row.
    fn call(&mut self, e: &Event, result: Option<&Event>, edit: Option<&edits::Edit>) {
        let p = &e.payload;
        let id = p["id"]
            .as_str()
            .map_or_else(|| e.seq.to_string(), String::from);
        // What a subagent's tool did (the Tools layer keeps `parent`) is set in under its agent.
        let ind = if p["parent"].is_null() { 0 } else { 2 };
        let input = &p["input"];
        let bad = result.is_some_and(|r| r.payload["is_error"] == true);
        if let Some(ed) = edit {
            let key = format!("{id}/diff");
            let rows = edits::render(ed, self.open.contains(&key), self.all, self.w - ind);
            let last = rows.len() - 1;
            self.folds.push((self.out.len(), key.clone()));
            if last > 0
                && rows[last]
                    .spans
                    .iter()
                    .any(|s| s.content.contains("more line"))
            {
                self.folds.push((self.out.len() + last, key.clone()));
            }
            let mut rows = rows;
            set_in(&mut rows, ind);
            self.out.extend(rows);
            return;
        }
        let name = flat(&p["name"]);
        // The title: what the call says it is for, else what it is about (a tool whose input has
        // no such argument says it in the rows under the header). A search says its pattern and,
        // after it, where.
        let said = input["description"]
            .as_str()
            .filter(|d| !d.trim().is_empty());
        let (title, extra, skip): (String, String, Vec<&str>) =
            match (said, input["pattern"].as_str()) {
                (None, Some(pat)) => (
                    first(pat).to_string(),
                    input["path"]
                        .as_str()
                        .map_or(String::new(), |d| format!("  in {d}")),
                    vec!["pattern", "path"],
                ),
                _ => {
                    let by = brief_key(input).filter(|k| *k != "command");
                    let said_by = brief(input);
                    (
                        said.or_else(|| brief_key(input).map(|_| first(&said_by)))
                            .unwrap_or_default()
                            .to_string(),
                        String::new(),
                        ["description"].into_iter().chain(by).collect(),
                    )
                }
            };
        // A command that begins with `cd dir &&` is titled by what comes after it; the block under
        // the header has all of it.
        let mut title = title;
        let mut stripped = false;
        if said.is_none()
            && let Some((_, rest)) = input["command"]
                .as_str()
                .and_then(|c| first(c).strip_prefix("cd "))
                .and_then(|c| c.split_once(" && "))
        {
            title = rest.to_string();
            stripped = true;
        }
        let quiet = QUIET.contains(&name.as_str());
        let key = format!("{id}/call");
        // A call that only reads starts folded in the tools of a turn, and so does nothing else; a
        // click on its row (or `e`) flips it.
        let shut_by_default = self.kind == Kind::Tools && quiet && !bad;
        let open = self.all || (self.open.contains(&key) == shut_by_default);
        let tail = took(e, result).map_or(String::new(), |t| format!("   {t}"));
        let chev = if open {
            Icon::ChevronDown
        } else {
            Icon::Chevron
        };
        let room = self.w.saturating_sub(
            ind + 2 + name.width() + 2 + usize::from(bad) * 2 + extra.width() + tail.width(),
        );
        let mut head = vec![
            Span::styled(icon(chev), th::MUTED.fg()),
            Span::raw(" "),
            Span::styled(name.clone(), th::SECONDARY.fg().bold()),
        ];
        if bad {
            head.push(Span::styled(
                format!(" {}", icon(Icon::Cross)),
                th::ERROR.recede(0.3).fg(),
            ));
        }
        head.push(Span::styled(
            format!("  {}", clip(&title, room)),
            th::TEXT.fg(),
        ));
        if !extra.is_empty() {
            head.push(Span::styled(extra, th::MUTED.fg()));
        }
        if open {
            head.push(Span::styled(tail, th::MUTED.fg()));
        } else if let Some(r) = result {
            // The folded row: what the result says first, after the header.
            let text = flat(&r.payload["content"]);
            let said = gist(&name, &text).unwrap_or_else(|| first(&text).to_string());
            let used: usize = head.iter().map(Span::width).sum();
            let room = self.w.saturating_sub(ind + used + 5);
            if room > 4 && !said.is_empty() {
                head.push(Span::styled(
                    format!("   ↳ {}", clip(&said, room)),
                    th::MUTED.fg(),
                ));
            }
        }
        self.folds.push((self.out.len(), key));
        let mut band = vec![Line::from(head)];
        set_in(&mut band, ind);
        self.out.extend(band);
        if !open {
            return;
        }
        self.input(&id, input, &skip, said.is_some() || stripped, ind + 4);
        if let Some(r) = result {
            self.result(&name, r, ind + 2);
        }
    }

    /// The input of a call, but what the header says of it already.
    fn input(&mut self, id: &str, input: &Value, skip: &[&str], titled: bool, ind: usize) {
        let Some(obj) = input.as_object() else {
            match input {
                Value::String(s) if !s.is_empty() => self.text(id, "input", s, ind),
                Value::Null => {}
                v => self.code(format!("{id}/in"), "json", &pretty(v), ind),
            }
            return;
        };
        // The short values stand in two columns: the keys padded to the longest one.
        let w = self.w;
        let short = |k: &str, v: &Value| match v {
            Value::String(s) => {
                k != "command"
                    && !s.contains('\n')
                    && s.width() + k.width() + 2 <= w.saturating_sub(ind)
            }
            Value::Array(_) | Value::Object(_) => false,
            _ => true,
        };
        let kw = obj
            .iter()
            .filter(|(k, v)| !skip.contains(&k.as_str()) && short(k, v))
            .map(|(k, _)| k.width())
            .max()
            .unwrap_or(0);
        for (k, v) in obj {
            if skip.contains(&k.as_str()) {
                continue;
            }
            match v {
                // The command: its real lines, unless the header shows it whole.
                Value::String(s) if k == "command" => {
                    if titled || s.contains('\n') || s.width() > self.w.saturating_sub(ind + 12) {
                        self.code(format!("{id}/{k}"), "bash", s, ind);
                    }
                }
                Value::String(s) if !short(k, v) => self.text(id, k, s, ind),
                Value::Array(_) | Value::Object(_) => {
                    self.out.push(Line::from(vec![
                        Span::raw(" ".repeat(ind)),
                        Span::styled(format!("{k}:"), th::MUTED.fg()),
                    ]));
                    self.code(format!("{id}/{k}"), "json", &pretty(v), ind + 2);
                }
                Value::String(s) => self.pair(k, s, value_style(v), kw, ind),
                v => self.pair(k, &v.to_string(), value_style(v), kw, ind),
            }
        }
    }

    /// `key  value`: the key muted, padded to `kw` and two more columns.
    fn pair(&mut self, k: &str, v: &str, style: Style, kw: usize, ind: usize) {
        self.out.push(Line::from(vec![
            Span::raw(" ".repeat(ind)),
            Span::styled(
                format!("{k}{}", " ".repeat(kw.saturating_sub(k.width()) + 2)),
                th::MUTED.fg(),
            ),
            Span::styled(v.to_string(), style),
        ]));
    }

    /// What came back, in muted rows (`↳` before the first, which is a shade lighter), folded.
    fn result(&mut self, name: &str, r: &Event, ind: usize) {
        let bad = r.payload["is_error"] == true;
        let mut text = flat(&r.payload["content"]);
        if text.len() > MAX_OUT {
            let mut end = MAX_OUT;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text = format!("{}\n… {} more bytes", &text[..end], text.len() - end);
        }
        let (mark, st): (String, Style) = if bad {
            (
                format!("{} ", icon(Icon::Cross)),
                th::ERROR.recede(0.3).fg(),
            )
        } else {
            ("↳ ".into(), th::MUTED.fg())
        };
        let text = text.trim_end();
        let mut rows = vec![];
        let quiet = QUIET.contains(&name);
        let said = gist(name, text).filter(|_| !bad);
        if text.trim().is_empty() {
            rows.push(Line::from(vec![
                Span::styled(mark.clone(), st),
                Span::styled("(no output)", th::FAINT.fg()),
            ]));
        } else if let Some(g) = &said {
            // A reader's output is behind what it says of it: one row, the rest in the fold.
            rows.push(Line::from(vec![
                Span::styled(mark.clone(), st),
                Span::styled(g.clone(), st),
            ]));
            wrap(
                &mut rows,
                text,
                self.w.saturating_sub(ind),
                st,
                &" ".repeat(mark.width()),
            );
        } else {
            wrap(&mut rows, text, self.w.saturating_sub(ind), st, &mark);
            // The first row is a shade lighter than the rows under it.
            if !bad
                && !quiet
                && let Some(c) = rows.first_mut().and_then(|l| l.spans.first_mut())
                && let Some(rest) = c.content.strip_prefix(mark.as_str())
            {
                let rest = rest.to_string();
                rows[0] = Line::from(vec![
                    Span::styled(mark.clone(), st),
                    Span::styled(rest, th::SECONDARY.fg()),
                ]);
            }
        }
        // The mark is part of the first row: the fold cuts after it, not before.
        let id = r.payload["id"]
            .as_str()
            .map_or_else(|| r.seq.to_string(), String::from);
        let shown = if said.is_some() { 1 } else { OUT };
        self.folded(format!("{id}/out"), rows, shown, ind, mark.width());
    }
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::{
        App, Hit, Overlay,
        tests_look::{app, draw, ev, open, text},
    };
    use ratatui::layout::Position;
    use rip_proto::State;
    use serde_json::json;

    const T: &str = "e0000000-1";

    fn call(seq: u64, id: &str, name: &str, input: Value) -> Event {
        ev(
            T,
            seq,
            EventKind::ToolCall,
            json!({"id": id, "name": name, "input": input}),
        )
    }

    fn result(seq: u64, id: &str, content: &str) -> Event {
        ev(
            T,
            seq,
            EventKind::ToolResult,
            json!({"id": id, "content": content, "is_error": false}),
        )
    }

    fn plain(r: &Rows) -> String {
        r.lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn numbered(n: usize) -> String {
        (1..=n)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_command_is_a_code_block_with_its_lines_and_a_long_result_folds() {
        let cmd = "cd /repo && python3 - <<'EOF'\nprint('a')\nprint('b')\nEOF";
        let evs = [
            call(
                1,
                "b1",
                "Bash",
                json!({"command": cmd, "description": "Patch the tests"}),
            ),
            result(2, "b1", &numbered(20)),
        ];
        let none = HashSet::new();
        let r = rows(&evs, 80, &none, false, Kind::Tools);
        let t = plain(&r);
        // The header says what it is for; the command has its real lines, not `\n`.
        assert!(t.contains("⌄ Bash  Patch the tests"), "{t}");
        assert!(
            t.contains("print('a')") && t.contains("print('b')") && !t.contains("\\n"),
            "{t}"
        );
        // The result is muted rows under it, cut with the count of what is left.
        assert!(t.contains("↳ line 1") && t.contains("line 3"), "{t}");
        assert!(
            !t.contains("line 4") && t.contains("⋯ 17 more lines"),
            "{t}"
        );
        // The header row is a fold of its own, the result's is the last.
        assert!(r.folds.iter().any(|(_, k)| k == "b1/call"));
        let (row, key) = r.folds.last().cloned().unwrap();
        assert_eq!(key, "b1/out");
        assert!(
            r.lines[row]
                .spans
                .iter()
                .any(|s| s.content.contains("17 more"))
        );
        // Opened: all of it, and a row that folds it again.
        let open = HashSet::from([key]);
        let t = plain(&rows(&evs, 80, &open, false, Kind::Tools));
        assert!(t.contains("line 20") && t.contains("⋯ show less"), "{t}");
        assert!(plain(&rows(&evs, 80, &none, true, Kind::Tools)).contains("line 20"));
    }

    #[test]
    fn a_json_input_is_key_value_with_its_strings_unescaped() {
        let prompt = "Read the code.\nThen report.\nIn detail.";
        let evs = [
            call(
                1,
                "a1",
                "Agent",
                json!({"description": "Audit the TUI", "prompt": prompt, "subagent_type": "impl-hard",
                       "opts": {"deep": true}}),
            ),
            result(2, "a1", "launched"),
        ];
        let t = plain(&rows(&evs, 80, &HashSet::new(), false, Kind::Tools));
        assert!(t.contains("⌄ Agent  Audit the TUI"), "{t}");
        assert!(t.contains("subagent_type  impl-hard"), "{t}");
        // The prompt under its key with its lines, the object as pretty JSON; no escapes.
        assert!(
            t.contains("prompt:\n      Read the code.\n      Then report."),
            "{t}"
        );
        assert!(t.contains("\"deep\": true") && !t.contains("\\n"), "{t}");
        assert!(t.contains("↳ launched"), "{t}");
    }

    #[test]
    fn an_edit_is_its_diff_and_a_path_is_in_the_header() {
        let evs = [
            call(
                1,
                "r1",
                "Read",
                json!({"file_path": "src/db.rs", "limit": 20}),
            ),
            result(2, "r1", "fn main() {}"),
            call(
                3,
                "e1",
                "Edit",
                json!({"file_path": "src/a.rs", "old_string": "x", "new_string": "y"}),
            ),
            result(4, "e1", "The file src/a.rs has been updated successfully."),
        ];
        // The tools of a turn start with a call that only reads folded to one row; an agent's
        // transcript has it open.
        let t = plain(&rows(&evs, 80, &HashSet::new(), false, Kind::Tools));
        assert!(t.contains("› Read  src/db.rs   ↳ Read 1 line"), "{t}");
        let t = plain(&rows(&evs, 80, &HashSet::new(), false, Kind::Agent));
        assert!(
            t.contains("⌄ Read  src/db.rs") && t.contains("limit  20"),
            "{t}"
        );
        assert!(t.contains("Edit src/a.rs +1 -1"), "{t}");
    }

    fn click_fold(a: &mut App) {
        let at = a
            .hits
            .borrow()
            .iter()
            .rfind(|(_, h)| matches!(h, Hit::ViewFold(_)))
            .map(|(r, _)| Position::new(r.x + 2, r.y))
            .expect("a fold row");
        a.click(at);
    }

    #[test]
    fn the_tools_layer_draws_them_and_a_click_on_a_fold_opens_it() {
        let (mut a, _l) = app();
        open(&mut a, T, State::Idle);
        a.events.insert(
            T.into(),
            vec![
                ev(T, 1, EventKind::UserMsg, json!({"text": "go"})),
                call(2, "b1", "Bash", json!({"command": "seq 1 30"})),
                result(3, "b1", &numbered(30)),
            ],
        );
        a.open_output(None);
        let screen = text(&draw(&mut a, 100, 30));
        assert!(
            screen.contains("Tools  · turn 1")
                && screen.contains("1 call")
                && screen.contains("e:unfold all"),
            "{screen}"
        );
        assert!(
            screen.contains("⌄ Bash  seq 1 30") && screen.contains("↳ line 1"),
            "{screen}"
        );
        assert!(
            !screen.contains("line 30") && screen.contains("⋯ 27 more lines"),
            "{screen}"
        );
        click_fold(&mut a);
        let screen = text(&draw(&mut a, 100, 40));
        assert!(
            screen.contains("line 30") && screen.contains("⋯ show less"),
            "{screen}"
        );
        click_fold(&mut a);
        assert!(!text(&draw(&mut a, 100, 30)).contains("line 30"));
        // `e` opens every fold at once.
        a.key(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Char('e'),
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        assert!(text(&draw(&mut a, 100, 40)).contains("line 30"));
        assert!(matches!(a.overlay, Some(Overlay::Viewer(_))));
    }
}
