//! Edits in the conversation: an `Edit`, `MultiEdit` or `Write` call of the agent (or an edit of an
//! ACP agent, Grok's `search_replace` has the same input) as a block with its diff under it, the way
//! `/diff` draws it (`diff::inline`): a band `Edit path +3 -1` and the changed lines with a number
//! gutter and tint. A diff longer than `SHOWN` rows is cut with `⋯ N more lines`; a click on the band,
//! or Enter on it, opens the rest, and shorter ones fold to the band alone. Only an edit whose
//! result came back without an error is a block: the diff is what happened.
//!
//! Ported from grok-build (Apache-2.0) `xai-grok-pager/src/scrollback/blocks/tool/edit.rs`
//! (`EditToolCallBlock`: the header with the diffstat, the fold between the header alone and the
//! hunks) and `acp/tracker.rs` (an edit's path and hunks from the call's input, or the ACP `diff`
//! content of its result). Not ported: syntax colours.
//!
//! The line numbers are what the result says (a `cat -n` snippet of the edited file, which an ACP
//! agent's `_meta.new_line` or an older Claude CLI gives); an edit whose place is not known has a
//! gutter without numbers rather than numbers that may be wrong. The current Claude CLI answers an
//! edit with one line (`The file X has been updated successfully.`, checked on the events ripd
//! stores: 638 results, none with a snippet), so its edits have no numbers. The file itself is not
//! read: the thread may belong to another machine, and the file may have changed since.

use super::{
    diff::{self, clip_left},
    layout::{PAD_RIGHT, band_line},
    theme as th,
    tools::is_agent_call,
    ui::flat,
};
use ratatui::text::{Line, Span};
use rip_proto::{Event, EventKind};
use serde_json::Value;
use std::collections::HashMap;
use unicode_width::UnicodeWidthStr;

/// The fold key of an edit block (`EDIT_KEY | seq of its call`).
pub(super) const EDIT_KEY: u64 = 1 << 60;
/// Rows of a diff shown before `⋯ N more lines`.
const SHOWN: usize = 10;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Edit {
    /// `Edit` or `Write`.
    pub verb: &'static str,
    pub path: String,
    /// `(old, new)` text of each hunk.
    pub hunks: Vec<(String, String)>,
    /// The line the first hunk begins at, when the result said.
    pub start: Option<usize>,
}

fn pair(v: &Value) -> Option<(String, String)> {
    Some((
        v["old_string"].as_str()?.to_string(),
        v["new_string"].as_str()?.to_string(),
    ))
}

fn path_of(v: &Value) -> Option<String> {
    ["file_path", "filePath", "path", "target_file"]
        .iter()
        .find_map(|k| v[k].as_str())
        .map(String::from)
}

/// The edit a call's input says: one `old_string`/`new_string`, a list of them (`MultiEdit`), or the
/// `content` of a `Write` (all of it is new: there is no old text to compare with).
fn from_input(input: &Value) -> Option<Edit> {
    let path = path_of(input)?;
    let (verb, hunks, start) = if let Some(h) = pair(input) {
        // An empty old text creates the file.
        if h.0.is_empty() {
            ("Write", vec![h], Some(1))
        } else {
            ("Edit", vec![h], None)
        }
    } else if let Some(list) = input["edits"].as_array() {
        let hunks: Vec<_> = list.iter().filter_map(pair).collect();
        ("Edit", hunks, None)
    } else {
        (
            "Write",
            vec![(String::new(), input["content"].as_str()?.into())],
            Some(1),
        )
    };
    (!hunks.is_empty()).then_some(Edit {
        verb,
        path,
        hunks,
        start,
    })
}

/// The one `diff` entry of an ACP result (`{"type": "diff", "path", "oldText", "newText"}`); more
/// than one is a call that touched several files, which this block does not tell apart.
fn from_acp(content: &Value) -> Option<Edit> {
    let mut diffs = content.as_array()?.iter().filter(|c| c["type"] == "diff");
    let d = diffs.next().filter(|_| diffs.next().is_none())?;
    let old = d["oldText"].as_str();
    Some(Edit {
        verb: if old.is_none() { "Write" } else { "Edit" },
        path: d["path"].as_str()?.to_string(),
        hunks: vec![(
            old.unwrap_or_default().into(),
            d["newText"].as_str()?.into(),
        )],
        start: d["_meta"]["new_line"].as_u64().map(|n| n as usize),
    })
}

/// The line the new text of an edit begins at, from the numbered lines of the result (`    12\tfoo`
/// or `12→foo`, Claude's snippet of the edited file): where its first non-blank line is, when that
/// line is in the snippet once.
fn start_in(result: &str, new: &str) -> Option<usize> {
    let (k, first) = new
        .lines()
        .enumerate()
        .find(|(_, l)| !l.trim().is_empty())?;
    let mut hits = result.lines().filter_map(|l| {
        let (n, text) = l.trim_start().split_once(['\t', '→'])?;
        (text.trim_end() == first.trim_end())
            .then(|| n.parse::<usize>().ok())
            .flatten()
    });
    let at = hits.next().filter(|_| hits.next().is_none())?;
    at.checked_sub(k).filter(|s| *s > 0)
}

/// A block for each call of `evs` that edited a file (by call id): the ones that have a result and
/// no error in it.
pub(super) fn build(evs: &[Event]) -> HashMap<String, Edit> {
    let results: HashMap<&str, &Event> = evs
        .iter()
        .filter(|e| e.kind == EventKind::ToolResult && e.payload["parent"].is_null())
        .filter_map(|e| Some((e.payload["id"].as_str()?, e)))
        .collect();
    evs.iter()
        .filter(|e| {
            e.kind == EventKind::ToolCall
                && e.payload["parent"].is_null()
                && !is_agent_call(&e.payload)
        })
        .filter_map(|e| {
            let id = e.payload["id"].as_str()?;
            let r = results.get(id).filter(|r| r.payload["is_error"] != true)?;
            let mut edit =
                from_acp(&r.payload["content"]).or_else(|| from_input(&e.payload["input"]))?;
            if edit.start.is_none() && edit.hunks.len() == 1 {
                edit.start = start_in(&flat(&r.payload["content"]), &edit.hunks[0].1);
            }
            Some((id.to_string(), edit))
        })
        .collect()
}

/// An edit, `w` columns: the band, and under it (`flip` is the person's fold, `all` is ctrl+t) the
/// rows of the diff, with `⋯ N more lines` where a long one is cut. The band is row 0.
pub(super) fn render(e: &Edit, flip: bool, all: bool, w: usize) -> Vec<Line<'static>> {
    let inner = w.saturating_sub(2 + PAD_RIGHT as usize);
    let shown = diff::inline(&e.hunks, e.start, inner);
    let total = shown.rows.len();
    // A long diff folds between its first rows and all of them; a short one, between all and none.
    let (take, open) = if total > SHOWN {
        let full = all != flip;
        (if full { total } else { SHOWN }, full)
    } else {
        (if flip { 0 } else { total }, !flip)
    };

    let n = e.hunks.len();
    let more = if n > 1 {
        format!(" · {n} edits")
    } else {
        String::new()
    };
    let stat = format!(" +{} -{}", shown.add, shown.del);
    let verb = format!("{} ", e.verb);
    let room = w
        .saturating_sub(2 + PAD_RIGHT as usize + verb.width() + stat.width() + more.width())
        .max(1);
    let spans = vec![
        Span::styled(verb, th::SECONDARY.fg().bold()),
        Span::styled(clip_left(&e.path, room), th::PATH.fg()),
        Span::styled(more, th::MUTED.fg()),
        Span::styled(format!(" +{}", shown.add), th::OK.fg()),
        Span::styled(format!(" -{}", shown.del), th::ERROR.fg()),
    ];
    let mut out = vec![band_line(spans, w, 0, open)];
    for mut row in shown.rows.into_iter().take(take) {
        row.spans.insert(0, Span::raw("  "));
        out.push(row);
    }
    if take < total {
        out.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(
                format!(
                    "⋯ {} more line{}",
                    total - take,
                    if total - take == 1 { "" } else { "s" }
                ),
                th::FAINT.fg().italic(),
            ),
        ]));
    }
    out
}
