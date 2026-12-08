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
    layout::band_line,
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
const OUT: usize = 8;
/// What a result keeps (bytes): the rest is cut with a note.
const MAX_OUT: usize = 60_000;

pub(super) struct Rows {
    pub lines: Vec<Line<'static>>,
    /// The rows a click opens or closes, with the key of what they fold.
    pub folds: Vec<(usize, String)>,
}

struct B<'a> {
    out: Vec<Line<'static>>,
    folds: Vec<(usize, String)>,
    w: usize,
    open: &'a HashSet<String>,
    all: bool,
}

/// `evs` as rows `w` columns wide; `open` is what the person opened, `all` opens everything.
pub(super) fn rows(evs: &[Event], w: usize, open: &HashSet<String>, all: bool) -> Rows {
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
        folds: vec![],
        w: w.max(20),
        open,
        all,
    };
    for e in evs {
        let id = e.payload["id"].as_str().unwrap_or_default();
        let from = b.out.len();
        match e.kind {
            EventKind::ToolCall => b.call(e, results.get(id).copied(), edits.get(id)),
            // The result of a call is under it; one whose call is not here stands alone.
            EventKind::ToolResult if calls.contains_key(id) => {}
            EventKind::ToolResult => b.result(e, 0),
            EventKind::UserMsg => b.out.extend(blocks::user_block(
                e.payload["text"].as_str().unwrap_or_default(),
                &[],
                b.w,
                false,
                Delivery::Sent,
                None,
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
        // A blank row between blocks, not after the last.
        if b.out.len() > from {
            b.out.push(Line::default());
        }
    }
    if b.out.last().is_some_and(|l| l.spans.is_empty()) {
        b.out.pop();
    }
    Rows {
        lines: b.out,
        folds: b.folds,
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

impl B<'_> {
    fn is_open(&self, key: &str) -> bool {
        self.all || self.open.contains(key)
    }

    /// `rows` (indented by `ind`), cut to `shown` rows with a fold row under them that opens the
    /// rest; open, all of them and a fold row that closes. A cut of one row is not made.
    fn folded(&mut self, key: String, mut rows: Vec<Line<'static>>, shown: usize, ind: usize) {
        let total = rows.len();
        if total <= shown + 1 {
            set_in(&mut rows, ind);
            self.out.extend(rows);
            return;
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
            Span::raw(" ".repeat(ind)),
            Span::styled(text, th::FAINT.fg().italic()),
        ]));
    }

    /// Markdown as the conversation draws it.
    fn markdown(&mut self, text: &str) {
        let rows = md::render(text, self.w);
        self.out.extend(rows.into_iter().map(no_copy));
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
        self.folded(format!("{}/think", e.seq), body, TEXT, 2);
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
        let rows: Vec<_> = md::render(&src, self.w.saturating_sub(ind))
            .into_iter()
            .map(no_copy)
            .collect();
        // The language row stays with the header of the block, not in the fold.
        let mut body = rows;
        let head = (!body.is_empty()).then(|| body.remove(0));
        if let Some(mut h) = head {
            set_in(std::slice::from_mut(&mut h), ind);
            self.out.push(h);
        }
        self.folded(key, body, CODE, ind);
    }

    /// A text value under its `key:`, wrapped, folded.
    fn text(&mut self, id: &str, key: &str, text: &str, ind: usize) {
        self.out.push(Line::from(vec![
            Span::raw(" ".repeat(ind)),
            Span::styled(format!("{key}:"), th::FAINT.fg()),
        ]));
        let mut rows = vec![];
        wrap(
            &mut rows,
            text.trim_end(),
            self.w.saturating_sub(ind + 2),
            th::TEXT.fg(),
            "",
        );
        self.folded(format!("{id}/{key}"), rows, TEXT, ind + 2);
    }

    /// One call: its header, its input, its result.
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
        // no such argument says it in the rows under the header).
        let said = input["description"]
            .as_str()
            .filter(|d| !d.trim().is_empty());
        let by = brief_key(input).filter(|k| *k != "command");
        let said_by = brief(input);
        let title = said
            .or_else(|| brief_key(input).map(|_| first(&said_by)))
            .unwrap_or_default()
            .to_string();
        let room = self
            .w
            .saturating_sub(ind + 4 + name.width() + 2 + usize::from(bad) * 2);
        let mut head = vec![Span::styled(name.clone(), th::SECONDARY.fg().bold())];
        if bad {
            head.push(Span::styled(
                format!(" {}", icon(Icon::Cross)),
                th::ERROR.recede(0.3).fg(),
            ));
        }
        let path = by.is_some_and(|k| k.ends_with("path"));
        head.push(Span::styled(
            format!("  {}", clip(&title, room)),
            if path { th::PATH.fg() } else { th::MUTED.fg() },
        ));
        let mut band = vec![band_line(head, self.w - ind, 0, true)];
        set_in(&mut band, ind);
        self.out.extend(band);
        self.input(&id, input, by, said.is_some(), ind + 2);
        if let Some(r) = result {
            self.result(r, ind + 2);
        }
    }

    /// The input of a call, but what the header says of it already.
    fn input(&mut self, id: &str, input: &Value, by: Option<&str>, titled: bool, ind: usize) {
        let Some(obj) = input.as_object() else {
            match input {
                Value::String(s) if !s.is_empty() => self.text(id, "input", s, ind),
                Value::Null => {}
                v => self.code(format!("{id}/in"), "json", &pretty(v), ind),
            }
            return;
        };
        for (k, v) in obj {
            if k == "description" || Some(k.as_str()) == by {
                continue;
            }
            match v {
                // The command: its real lines, unless the header shows it whole.
                Value::String(s) if k == "command" => {
                    if titled || s.contains('\n') || s.width() > self.w.saturating_sub(ind + 12) {
                        self.code(format!("{id}/{k}"), "bash", s, ind);
                    }
                }
                Value::String(s)
                    if s.contains('\n')
                        || s.width() + k.width() + 2 > self.w.saturating_sub(ind) =>
                {
                    self.text(id, k, s, ind)
                }
                Value::String(s) => self.pair(k, s, ind),
                Value::Array(_) | Value::Object(_) => {
                    self.out.push(Line::from(vec![
                        Span::raw(" ".repeat(ind)),
                        Span::styled(format!("{k}:"), th::FAINT.fg()),
                    ]));
                    self.code(format!("{id}/{k}"), "json", &pretty(v), ind + 2);
                }
                v => self.pair(k, &v.to_string(), ind),
            }
        }
    }

    /// `key: value`, the key faint.
    fn pair(&mut self, k: &str, v: &str, ind: usize) {
        self.out.push(Line::from(vec![
            Span::raw(" ".repeat(ind)),
            Span::styled(format!("{k}: "), th::FAINT.fg()),
            Span::styled(v.to_string(), th::TEXT.fg()),
        ]));
    }

    /// What came back, in muted rows (`↳` before the first), folded.
    fn result(&mut self, r: &Event, ind: usize) {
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
        if text.trim().is_empty() {
            rows.push(Line::from(vec![
                Span::styled(mark, st),
                Span::styled("(no output)", th::FAINT.fg()),
            ]));
        } else {
            wrap(&mut rows, text, self.w.saturating_sub(ind), st, &mark);
        }
        // The mark is part of the first row: the fold cuts after it, not before.
        let id = r.payload["id"]
            .as_str()
            .map_or_else(|| r.seq.to_string(), String::from);
        self.folded(format!("{id}/out"), rows, OUT, ind);
    }
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
}

/// A row of a code block without its `[Copy]`: the button belongs to the conversation.
fn no_copy(mut l: Line<'static>) -> Line<'static> {
    for s in &mut l.spans {
        if s.content == md::COPY {
            s.content = " ".repeat(md::COPY.len()).into();
        }
    }
    l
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
        let r = rows(&evs, 80, &none, false);
        let t = plain(&r);
        // The header says what it is for; the command has its real lines, not `\n`.
        assert!(t.contains("⌄ Bash  Patch the tests"), "{t}");
        assert!(
            t.contains("print('a')") && t.contains("print('b')") && !t.contains("\\n"),
            "{t}"
        );
        // The result is muted rows under it, cut with the count of what is left.
        assert!(t.contains("↳ line 1") && t.contains("line 8"), "{t}");
        assert!(
            !t.contains("line 9") && t.contains("⋯ 12 more lines"),
            "{t}"
        );
        let (row, key) = r.folds.last().cloned().unwrap();
        assert_eq!(key, "b1/out");
        assert!(
            r.lines[row]
                .spans
                .iter()
                .any(|s| s.content.contains("12 more"))
        );
        // Opened: all of it, and a row that folds it again.
        let open = HashSet::from([key]);
        let t = plain(&rows(&evs, 80, &open, false));
        assert!(t.contains("line 20") && t.contains("⋯ show less"), "{t}");
        assert!(plain(&rows(&evs, 80, &none, true)).contains("line 20"));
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
        let t = plain(&rows(&evs, 80, &HashSet::new(), false));
        assert!(t.contains("⌄ Agent  Audit the TUI"), "{t}");
        assert!(t.contains("subagent_type: impl-hard"), "{t}");
        // The prompt under its key with its lines, the object as pretty JSON; no escapes.
        assert!(
            t.contains("prompt:\n    Read the code.\n    Then report."),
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
        let t = plain(&rows(&evs, 80, &HashSet::new(), false));
        assert!(
            t.contains("⌄ Read  src/db.rs") && t.contains("limit: 20"),
            "{t}"
        );
        assert!(t.contains("Edit src/a.rs +1 -1"), "{t}");
    }

    fn click_fold(a: &mut App) {
        let at = a
            .hits
            .borrow()
            .iter()
            .find(|(_, h)| matches!(h, Hit::ViewFold(_)))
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
            screen.contains("Tools · turn 1") && screen.contains("e:unfold all"),
            "{screen}"
        );
        assert!(
            screen.contains("⌄ Bash  seq 1 30") && screen.contains("↳ line 1"),
            "{screen}"
        );
        assert!(
            !screen.contains("line 30") && screen.contains("⋯ 22 more lines"),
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
