//! Completion in the prompt. The prompt has no cursor, so what is completed is always its last
//! word: `/` at the very start of the input (commands: ours and the agent's), `$` (skills) and
//! `@` after whitespace (files of the thread's directory, MCP servers). The popup is drawn above
//! the prompt; `State` keeps the selection and what was dismissed, `popup` ranks.

use super::{
    keys,
    layout::{self, RowState, pad_x, selectable},
    theme as th,
    ui::clip,
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    text::{Line, Span},
    widgets::Paragraph,
};
use rip_proto::{AgentCommand, AgentCommands};
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Rows the popup shows at once; more scroll.
pub const MAX_ROWS: usize = 8;
/// Entries kept after ranking (the popup scrolls through them).
const KEEP: usize = 50;
/// Files listed per directory; a bigger tree is cut here (ponytail: raise it or ask `git` for
/// the query when a repo of that size matters).
const FILES: usize = 5000;
/// How long a listing is trusted: a new file shows up within this time.
const TTL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Command,
    Skill,
    File,
}

#[derive(PartialEq, Eq, Debug)]
pub struct Trigger {
    pub kind: Kind,
    /// Byte offset of the trigger character; what accepting replaces starts here.
    pub start: usize,
    pub query: String,
}

/// What the last word of `input` asks for. `/` starts a command at the start of the input and,
/// mid-sentence, after whitespace (then only the agent's commands and skills, which are text the
/// agent reads; the TUI's own commands work at the start only). A word with a `/` after it is a
/// path (a dragged file), not a command.
pub fn trigger(input: &str) -> Option<Trigger> {
    let start = input
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8());
    let mut word = input[start..].chars();
    let kind = match word.next()? {
        '/' => Kind::Command,
        '$' => Kind::Skill,
        '@' => Kind::File,
        _ => return None,
    };
    let query = word.as_str();
    if kind == Kind::Command && query.contains('/') {
        return None;
    }
    // `@"my file` : the opening quote is not part of the name.
    let query = query.strip_prefix('"').unwrap_or(query);
    Some(Trigger {
        kind,
        start,
        query: query.into(),
    })
}

/// `cand` contains the characters of `q` in order (case-blind), or not. A better score is a
/// better match: consecutive characters, word starts and a whole substring count, gaps and long
/// candidates cost. Greedy (first occurrence of each character); ponytail: the best alignment is
/// not searched for, the substring bonus covers what greedy misses.
pub fn score(q: &str, cand: &str) -> Option<i32> {
    if q.is_empty() {
        return Some(0);
    }
    let low = |c: char| c.to_lowercase().next().unwrap_or(c);
    let cand: Vec<char> = cand.chars().map(low).collect();
    let boundary = |c: char| matches!(c, '-' | '_' | ':' | '/' | '.' | ' ');
    let (mut at, mut prev, mut s) = (0, None::<usize>, 0i32);
    let q: Vec<char> = q.chars().map(low).collect();
    for &qc in &q {
        let pos = at + cand[at..].iter().position(|&c| c == qc)?;
        s += 1;
        match prev {
            Some(p) if p + 1 == pos => s += 5,
            Some(p) => s -= (pos - p - 1).min(3) as i32,
            None => {}
        }
        if pos == 0 {
            s += 10;
        } else if boundary(cand[pos - 1]) {
            s += 8;
        }
        (at, prev) = (pos + 1, Some(pos));
    }
    if !q.is_empty() {
        let found = cand.windows(q.len()).position(|w| w == q.as_slice());
        s += match found {
            Some(0) => 30,
            Some(i) if boundary(cand[i - 1]) => 15,
            Some(_) => 10,
            None => 0,
        };
    }
    Some(s - cand.len() as i32 / 10)
}

/// One row of the popup.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Entry {
    /// What is shown (and, for a command, what Enter on an exact match leaves alone).
    pub label: String,
    pub detail: String,
    /// What replaces the word that was being completed.
    pub insert: String,
    /// What the query is matched against.
    key: String,
    /// A file: its name counts more than the directories in front of it.
    file: bool,
}

#[derive(Debug)]
pub struct Popup {
    pub kind: Kind,
    pub start: usize,
    pub rows: Vec<Entry>,
    pub sel: usize,
}

impl Popup {
    /// The input with the completed word replaced by the selected row.
    pub fn accepted(&self, input: &str) -> String {
        format!("{}{}", &input[..self.start], self.rows[self.sel].insert)
    }
}

/// Where the entries come from.
pub struct Sources<'a> {
    /// What the open thread's agent offers (none on Home, or before its first turn).
    pub agent: Option<&'a AgentCommands>,
    pub claude: bool,
    /// `/queue` only means something in a thread.
    pub thread: bool,
    pub cwd: &'a str,
    /// Connected with `--remote`: `cwd` and the skill folders are on the other machine, so this
    /// one's disk says nothing about them (ponytail: no RPC lists them yet).
    pub remote: bool,
}

#[derive(Default)]
pub struct State {
    sel: usize,
    /// The input as of the last `popup`: another one starts at the top of the list again.
    last: String,
    /// Esc: no popup until the input changes.
    dismissed: Option<String>,
    files: HashMap<String, (Instant, Vec<String>)>,
    skills: HashMap<String, (Instant, Vec<AgentCommand>)>,
}

/// What a key does to the popup.
#[derive(PartialEq, Eq, Debug)]
pub enum Act {
    /// Not ours: the prompt handles it as usual.
    Pass,
    /// Used up (selection moved, popup closed).
    Eat,
    /// Replace the word with the selected row.
    Accept,
}

impl State {
    pub fn popup(&mut self, input: &str, src: &Sources) -> Option<Popup> {
        match self.dismissed.as_deref() {
            Some(d) if d == input => return None,
            _ => self.dismissed = None,
        }
        let t = trigger(input)?;
        if self.last != input {
            (self.last, self.sel) = (input.into(), 0);
        }
        let mut rows = match t.kind {
            Kind::Command => commands(self, src, t.start == 0),
            Kind::Skill => skills(self, src),
            Kind::File => files(self, src),
        };
        rank(&t.query, &mut rows, t.kind == Kind::File);
        if t.kind == Kind::File && src.remote {
            // Accepting it puts back what was typed.
            rows.push(entry(
                "@ files are not listed over --remote".into(),
                "type the path".into(),
                format!("@{}", t.query),
                "",
            ));
        }
        if rows.is_empty() {
            return None;
        }
        Some(Popup {
            kind: t.kind,
            start: t.start,
            sel: self.sel.min(rows.len() - 1),
            rows,
        })
    }

    pub fn key(&mut self, p: &Popup, input: &str, k: KeyEvent) -> Act {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k
            .modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT);
        let n = p.rows.len();
        match k.code {
            KeyCode::Up if !alt => self.sel = (p.sel + n - 1) % n,
            KeyCode::Char('p') if ctrl => self.sel = (p.sel + n - 1) % n,
            KeyCode::Down if !alt => self.sel = (p.sel + 1) % n,
            KeyCode::Char('n') if ctrl => self.sel = (p.sel + 1) % n,
            KeyCode::Tab => return Act::Accept,
            // A command typed out in full is sent, not completed again.
            KeyCode::Enter if !alt && p.kind == Kind::Command => {
                return if input.trim_end() == p.rows[p.sel].label {
                    Act::Pass
                } else {
                    Act::Accept
                };
            }
            KeyCode::Enter if !alt => return Act::Accept,
            KeyCode::Esc => self.dismissed = Some(input.into()),
            _ => return Act::Pass,
        }
        Act::Eat
    }
}

fn entry(label: String, detail: String, insert: String, key: &str) -> Entry {
    Entry {
        label,
        detail,
        insert,
        key: key.into(),
        file: false,
    }
}

fn command_row(c: &AgentCommand) -> Entry {
    let desc = c.description.as_deref().unwrap_or_default();
    let detail = match &c.hint {
        Some(h) => format!("[{h}] {desc}"),
        None => desc.into(),
    };
    entry(
        format!("/{}", c.name),
        detail,
        format!("/{} ", c.name),
        &c.name,
    )
}

/// The agent's list. Claude does not always send descriptions (`system/commands_changed` is
/// missing when the first message is a local command such as `/context`), so the ones that are
/// missing are read from the skill and command folders of this machine. ponytail: a remote `rip`
/// reads its own disk, not the host's.
fn agent_list(st: &mut State, src: &Sources) -> Vec<AgentCommand> {
    let mut list: Vec<AgentCommand> = src
        .agent
        .into_iter()
        .flat_map(|a| a.commands.iter().cloned())
        .collect();
    if src.claude && !src.remote && list.iter().any(|c| c.description.is_none()) {
        let local = cached(&mut st.skills, src.cwd, || local_skills(src.cwd));
        for c in list.iter_mut().filter(|c| c.description.is_none()) {
            c.description = local
                .iter()
                .find(|l| l.name == c.name)
                .and_then(|l| l.description.clone());
        }
    }
    list
}

fn commands(st: &mut State, src: &Sources, at_start: bool) -> Vec<Entry> {
    // Commands of the TUI itself (`keys::CMDS`, typed as `/name`, handled before anything is sent):
    // only at the start of the input, where they are run.
    let own = keys::CMDS
        .iter()
        .filter(|c| at_start && (!c.3 || src.thread))
        .map(|c| {
            let detail = if c.1.is_empty() {
                c.2.into()
            } else {
                format!("{} · {}", c.1, c.2)
            };
            entry(format!("/{}", c.0), detail, format!("/{} ", c.0), c.0)
        });
    let agent = agent_list(st, src);
    let agent = agent
        .iter()
        .filter(|c| keys::command(&c.name).is_none())
        .map(command_row);
    own.chain(agent).collect()
}

/// The agent's skills; before it has said (Home, a thread that has not started its agent) the
/// skill folders of this machine, for Claude.
fn skills(st: &mut State, src: &Sources) -> Vec<Entry> {
    let mut list = agent_list(st, src);
    list.retain(|c| c.skill);
    if list.is_empty() && src.claude && !src.remote {
        list = cached(&mut st.skills, src.cwd, || local_skills(src.cwd))
            .iter()
            .filter(|c| c.skill)
            .cloned()
            .collect();
    }
    list.iter().map(command_row).collect()
}

/// `@file` for every file of the directory (and `@server:` for every connected MCP server).
fn files(st: &mut State, src: &Sources) -> Vec<Entry> {
    let mcp = src
        .agent
        .into_iter()
        .flat_map(|a| &a.mcp)
        .map(|m| entry(format!("@{m}:"), "MCP server".into(), format!("@{m}:"), m));
    // Over `--remote` the files are on the other machine: none are listed (`State::popup` says so).
    let listed: &[String] = if src.remote {
        &[]
    } else {
        cached(&mut st.files, src.cwd, || list_files(src.cwd))
    };
    let files = listed.iter().map(|p| Entry {
        file: true,
        ..entry(
            p.clone(),
            String::new(),
            if p.contains(char::is_whitespace) {
                format!("@\"{p}\" ")
            } else {
                format!("@{p} ")
            },
            p,
        )
    });
    mcp.chain(files).collect()
}

/// Matching rows, best first (ties keep their order); with no query, files go shallow first.
fn rank(q: &str, rows: &mut Vec<Entry>, files: bool) {
    let base = |k: &str| k.rsplit('/').next().unwrap_or(k).to_string();
    let mut scored: Vec<(i32, Entry)> = std::mem::take(rows)
        .into_iter()
        .filter_map(|e| {
            let s = if q.is_empty() && files {
                Some(-(e.key.matches('/').count() as i32 * 1000 + e.key.len() as i32))
            } else if e.file {
                // The name of the file counts more than the directories in front of it.
                let name = score(q, &base(&e.key)).map(|s| s + 20);
                [score(q, &e.key), name].into_iter().flatten().max()
            } else {
                score(q, &e.key)
            };
            s.map(|s| (s, e))
        })
        .collect();
    // Equal scores: the shorter first (the file nearer the top); with no query, as listed.
    scored.sort_by_key(|(s, e)| {
        (
            std::cmp::Reverse(*s),
            if q.is_empty() { 0 } else { e.key.len() },
        )
    });
    rows.extend(scored.into_iter().take(KEEP).map(|(_, e)| e));
}

fn cached<'a, T>(
    m: &'a mut HashMap<String, (Instant, Vec<T>)>,
    key: &str,
    load: impl FnOnce() -> Vec<T>,
) -> &'a [T] {
    let stale = m.get(key).is_none_or(|(at, _)| at.elapsed() > TTL);
    if stale {
        m.insert(key.into(), (Instant::now(), load()));
    }
    &m[key].1
}

// ---- files and skills on disk ---------------------------------------------------------------

/// Files of `cwd` as paths relative to it: what git tracks plus what it does not ignore, else a
/// walk of the directory (depth 6, without dot-folders, `target` and `node_modules`).
pub fn list_files(cwd: &str) -> Vec<String> {
    let root = Path::new(cwd);
    let git = Command::new("git")
        .args(["-C", cwd, "ls-files", "-co", "--exclude-standard", "-z"])
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success());
    let mut out: Vec<String> = match git {
        Some(o) => o
            .stdout
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .take(FILES)
            // A tracked file deleted from the work tree is still listed.
            .filter(|p| root.join(p).is_file())
            .collect(),
        None => walk(root),
    };
    out.sort();
    out
}

fn walk(root: &Path) -> Vec<String> {
    let mut out = vec![];
    let mut dirs = vec![(root.to_path_buf(), 0)];
    while let Some((d, depth)) = dirs.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ty) = e.file_type() else { continue };
            if ty.is_dir() {
                if depth < 6
                    && !name.starts_with('.')
                    && !matches!(name.as_str(), "target" | "node_modules")
                {
                    dirs.push((e.path(), depth + 1));
                }
            } else if ty.is_file()
                && let Ok(rel) = e.path().strip_prefix(root)
            {
                out.push(rel.to_string_lossy().into_owned());
                if out.len() >= FILES {
                    return out;
                }
            }
        }
    }
    out
}

/// A YAML scalar without its quotes: `\"` and `\\` of a double-quoted one are what they stand for,
/// `\'\'` of a single-quoted one is a quote.
fn unquote(v: &str) -> String {
    if let Some(d) = v.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        d.replace("\\\"", "\"").replace("\\\\", "\\")
    } else if let Some(d) = v.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        d.replace("\'\'", "'")
    } else {
        v.to_string()
    }
}

/// `name` and `description` of a skill's frontmatter. A folded or block description (`>`, `|`)
/// takes the indented lines under it.
fn frontmatter(text: &str) -> (Option<String>, Option<String>) {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return (None, None);
    }
    let (mut name, mut desc) = (None, None);
    let mut open: Option<&mut Option<String>> = None;
    for l in lines {
        if l.trim() == "---" {
            break;
        }
        if l.starts_with(char::is_whitespace)
            && let Some(slot) = open.as_deref_mut()
        {
            let s = slot.get_or_insert_with(String::new);
            if !s.is_empty() {
                s.push(' ');
            }
            s.push_str(l.trim());
            continue;
        }
        open = None;
        let Some((k, v)) = l.split_once(':') else {
            continue;
        };
        let v = unquote(v.trim());
        let folded = matches!(v.as_str(), ">" | "|" | ">-" | "|-");
        let slot = match k.trim() {
            "name" => &mut name,
            "description" => &mut desc,
            _ => continue,
        };
        *slot = (!folded && !v.is_empty()).then(|| v.to_string());
        if folded {
            open = Some(slot);
        }
    }
    (name, desc)
}

fn skill_dir(dir: &Path, prefix: &str, out: &mut Vec<AgentCommand>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let mut text = String::new();
        let read = std::fs::File::open(e.path().join("SKILL.md"))
            .and_then(|f| f.take(4096).read_to_string(&mut text));
        if read.is_err() {
            continue;
        }
        let (name, desc) = frontmatter(&text);
        let name = name.unwrap_or_else(|| e.file_name().to_string_lossy().into_owned());
        out.push(AgentCommand {
            name: format!("{prefix}{name}"),
            description: desc.map(|d| d.chars().take(160).collect()),
            hint: None,
            skill: true,
        });
    }
}

/// `*.md` files of a commands folder (`~/.claude/commands`): custom slash commands.
fn command_dir(dir: &Path, out: &mut Vec<AgentCommand>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let (Some("md"), Some(stem)) = (
            p.extension().and_then(|x| x.to_str()),
            p.file_stem().and_then(|x| x.to_str()),
        ) else {
            continue;
        };
        let mut text = String::new();
        if std::fs::File::open(&p)
            .and_then(|f| f.take(4096).read_to_string(&mut text))
            .is_ok()
        {
            out.push(AgentCommand {
                name: stem.into(),
                description: frontmatter(&text).1.map(|d| d.chars().take(160).collect()),
                hint: None,
                skill: false,
            });
        }
    }
}

/// Skills Claude would list: `~/.claude/skills`, `<cwd>/.claude/skills` and the `skills` of
/// every installed plugin (`~/.claude/plugins/cache/<source>/<plugin>/<version>/skills`, named
/// `plugin:skill`); also (not skills) the custom commands of `~/.claude/commands` and
/// `<cwd>/.claude/commands`.
pub fn local_skills(cwd: &str) -> Vec<AgentCommand> {
    let mut out = vec![];
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(h) = &home {
        skill_dir(&h.join(".claude/skills"), "", &mut out);
        command_dir(&h.join(".claude/commands"), &mut out);
    }
    skill_dir(&Path::new(cwd).join(".claude/skills"), "", &mut out);
    command_dir(&Path::new(cwd).join(".claude/commands"), &mut out);
    let subdirs = |d: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(d)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect()
    };
    if let Some(h) = &home {
        for source in subdirs(&h.join(".claude/plugins/cache")) {
            for plugin in subdirs(&source) {
                let name = plugin
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                for version in subdirs(&plugin) {
                    skill_dir(&version.join("skills"), &format!("{name}:"), &mut out);
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|c| seen.insert(c.name.clone()));
    out.truncate(500);
    out
}

// ---- drawing --------------------------------------------------------------------------------

/// `…` and the last `w` columns of `s`: for a path the name is what matters.
fn tail(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_string();
    }
    let (mut out, mut n) = (vec![], 1);
    for c in s.chars().rev() {
        let cw = c.width().unwrap_or(0);
        if n + cw > w {
            break;
        }
        out.push(c);
        n += cw;
    }
    out.push('…');
    out.into_iter().rev().collect()
}

/// The popup in the rows above `input` (the prompt's box), as wide as the box. Nothing when
/// there is no room for a frame and one row.
pub fn draw(f: &mut Frame, input: Rect, p: Option<&Popup>) {
    let Some(p) = p else { return };
    let h = (p.rows.len().min(MAX_ROWS) as u16 + 2).min(input.y);
    if h < 3 || input.width < 12 {
        return;
    }
    let area = Rect::new(input.x, input.y - h, input.width, h);
    let title = match p.kind {
        Kind::Command => " commands ",
        Kind::Skill => " skills ",
        Kind::File => " files ",
    };
    let layout::Card { frame, .. } = layout::card(f, area, title.trim(), false);
    let w = frame.width as usize;
    let pad = pad_x(area.width) as usize;
    let rows = frame.height as usize;
    let first = (p.sel + 1).saturating_sub(rows);
    let shown = || p.rows.iter().enumerate().skip(first).take(rows);
    let col = shown()
        .filter(|(_, e)| !e.detail.is_empty())
        .map(|(_, e)| e.label.width())
        .max()
        .unwrap_or(0)
        .min(w.saturating_sub(2 * pad + 2) * 2 / 3);
    let lines: Vec<Line> = shown()
        .map(|(i, e)| row(e, i == p.sel, w, pad, p.kind == Kind::File, col))
        .collect();
    f.render_widget(Paragraph::new(lines), frame);
}

fn row(e: &Entry, on: bool, w: usize, pad: usize, path: bool, col: usize) -> Line<'static> {
    // `❯ label  detail`: the details line up in a column as wide as the longest visible label
    // (at most two thirds of the row); a row without one may use the whole width, and when less
    // than 10 columns are left for the details, none are shown (the names matter more).
    let room = w.saturating_sub(2 * pad + 2);
    let detail_w = room.saturating_sub(col + 2);
    let show = !e.detail.is_empty() && detail_w >= 10;
    let label_w = if show { col } else { room };
    let label = if path {
        tail(&e.label, label_w)
    } else {
        clip(&e.label, label_w)
    };
    let left = label.width();
    let mut spans = vec![Span::styled(label, th::TEXT.fg())];
    if show {
        spans.push(Span::styled(
            format!(
                "{}  {}",
                " ".repeat(col.saturating_sub(left)),
                clip(&e.detail, detail_w)
            ),
            th::MUTED.fg(),
        ));
    }
    let state = if on {
        RowState::Selected
    } else {
        RowState::Rest
    };
    selectable(spans, vec![], w, pad, state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn t(input: &str) -> Option<(Kind, usize, String)> {
        trigger(input).map(|t| (t.kind, t.start, t.query))
    }

    #[test]
    fn slash_starts_a_word_and_not_for_paths() {
        assert_eq!(t("/"), Some((Kind::Command, 0, "".into())));
        assert_eq!(t("/con"), Some((Kind::Command, 0, "con".into())));
        assert_eq!(t("fix /con"), Some((Kind::Command, 4, "con".into())));
        assert_eq!(t(" /con"), Some((Kind::Command, 1, "con".into())));
        assert_eq!(t("fix src/con"), None);
        assert_eq!(t("see /usr/bin"), None);
        assert_eq!(t("/attach x"), None);
        assert_eq!(t("/Users/me/pic.png"), None);
        assert_eq!(
            t("/ponytail:ponytail"),
            Some((Kind::Command, 0, "ponytail:ponytail".into()))
        );
    }

    #[test]
    fn at_and_dollar_after_whitespace() {
        assert_eq!(t("@src"), Some((Kind::File, 0, "src".into())));
        assert_eq!(t("look at @src/ma"), Some((Kind::File, 8, "src/ma".into())));
        assert_eq!(t("a\n@x"), Some((Kind::File, 2, "x".into())));
        assert_eq!(t("mail me@home"), None);
        assert_eq!(t("use $sw"), Some((Kind::Skill, 4, "sw".into())));
        assert_eq!(t("cost$5"), None);
        assert_eq!(t("@\"my"), Some((Kind::File, 0, "my".into())));
        assert_eq!(t("done "), None);
        assert_eq!(t(""), None);
        // Multi-byte text in front of the word: the offset is a char boundary.
        assert_eq!(t("zażółć @x"), Some((Kind::File, 11, "x".into())));
    }

    #[test]
    fn scoring_prefers_prefix_consecutive_and_word_starts() {
        assert_eq!(score("zz", "abc"), None);
        assert_eq!(score("", "abc"), Some(0));
        let prefix = score("con", "context").unwrap();
        let scattered = score("con", "a-c-o-n-text").unwrap();
        assert!(prefix > scattered, "{prefix} vs {scattered}");
        // Word starts beat the middle of a word.
        assert!(score("fg", "figma-generate").unwrap() > score("fg", "afoggy").unwrap());
        // Case does not matter; order does.
        assert!(score("SWIFT", "swiftui").is_some());
        assert_eq!(score("tsw", "swiftui"), None);
        // Shorter wins when otherwise equal.
        assert!(score("a", "ab").unwrap() > score("a", "abcdefghijklmnop").unwrap());
    }

    fn row_of(label: &str) -> Entry {
        entry(
            label.into(),
            String::new(),
            format!("{label} "),
            label.trim_start_matches('/'),
        )
    }

    #[test]
    fn rank_orders_and_drops() {
        let mut rows = vec![
            row_of("/zebra"),
            row_of("/context"),
            row_of("/compact"),
            row_of("/xconx"),
        ];
        rank("con", &mut rows, false);
        let got: Vec<&str> = rows.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(got, ["/context", "/xconx"]);
        let mut all = vec![row_of("/b"), row_of("/a")];
        rank("", &mut all, false);
        assert_eq!(all[0].label, "/b", "no query keeps the order");
    }

    #[test]
    fn files_rank_by_name_and_shallow_first() {
        let file = |p: &str| Entry {
            file: true,
            ..entry(p.into(), String::new(), format!("@{p} "), p)
        };
        let mut rows = vec![
            file("docs/a/b/c/readme.md"),
            file("src/main.rs"),
            file("main.rs"),
            file("a/b/c.rs"),
        ];
        rank("main", &mut rows, true);
        assert_eq!(rows[0].label, "main.rs");
        assert_eq!(rows[1].label, "src/main.rs");
        assert_eq!(rows.len(), 2);
        let mut rows = vec![file("a/b/deep.rs"), file("top.rs"), file("a/mid.rs")];
        rank("", &mut rows, true);
        let got: Vec<&str> = rows.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(got, ["top.rs", "a/mid.rs", "a/b/deep.rs"]);
    }

    fn agent() -> AgentCommands {
        let c = |name: &str, desc: &str, skill: bool| AgentCommand {
            name: name.into(),
            description: Some(desc.into()),
            hint: None,
            skill,
        };
        AgentCommands {
            commands: vec![
                c("context", "Show context usage", false),
                c("attach", "the agent's own attach: ours wins", false),
                c("swiftui-expert-skill", "Write SwiftUI", true),
                AgentCommand {
                    hint: Some("on|off".into()),
                    ..c("always-approve", "Toggle", false)
                },
            ],
            mcp: vec!["xcode".into()],
        }
    }

    fn src<'a>(agent: &'a AgentCommands, cwd: &'a str, thread: bool) -> Sources<'a> {
        Sources {
            agent: Some(agent),
            claude: false,
            thread,
            cwd,
            remote: false,
        }
    }

    #[test]
    fn mid_sentence_slash_lists_only_the_agents_commands() {
        let (a, mut st) = (agent(), State::default());
        let p = st.popup("use /", &src(&a, "/nonexistent", true)).unwrap();
        assert_eq!(p.start, 4);
        let labels: Vec<&str> = p.rows.iter().map(|e| e.label.as_str()).collect();
        assert!(
            !labels.contains(&"/settings") && !labels.contains(&"/queue"),
            "{labels:?}"
        );
        assert!(labels.contains(&"/context"), "{labels:?}");
    }

    #[test]
    fn commands_are_ours_then_the_agents() {
        let (a, mut st) = (agent(), State::default());
        let p = st.popup("/", &src(&a, "/nonexistent", false)).unwrap();
        let labels: Vec<&str> = p.rows.iter().map(|e| e.label.as_str()).collect();
        // The commands of a thread are for threads; the agent's `attach` is shadowed by ours.
        assert_eq!(
            &labels[..3],
            ["/attach", "/settings", "/help"],
            "{labels:?}"
        );
        assert_eq!(
            &labels[labels.len() - 3..],
            ["/context", "/swiftui-expert-skill", "/always-approve"]
        );
        assert!(!labels.contains(&"/queue") && !labels.contains(&"/undo"));
        assert_eq!(p.rows.last().unwrap().detail, "[on|off] Toggle");
        let p = st.popup("/", &src(&a, "/nonexistent", true)).unwrap();
        assert!(p.rows.iter().any(|e| e.label == "/queue"));
        let p = st.popup("/ctx", &src(&a, "/nonexistent", true)).unwrap();
        assert_eq!(p.rows[0].label, "/context");
        assert_eq!(p.accepted("/ctx"), "/context ");
    }

    #[test]
    fn skills_insert_the_slash_invocation() {
        let (a, mut st) = (agent(), State::default());
        let p = st
            .popup("use $swift", &src(&a, "/nonexistent", true))
            .unwrap();
        assert_eq!(p.rows.len(), 1);
        assert_eq!(p.accepted("use $swift"), "use /swiftui-expert-skill ");
        // An agent with no skills (grok without any) gets no `$` popup.
        let none = AgentCommands::default();
        assert!(st.popup("$x", &src(&none, "/nonexistent", true)).is_none());
    }

    #[test]
    fn at_lists_files_and_mcp_servers_and_quotes_spaces() {
        let d = std::env::temp_dir().join(format!("rc-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::create_dir_all(d.join("target")).unwrap();
        std::fs::create_dir_all(d.join(".hidden")).unwrap();
        for f in ["src/main.rs", "my notes.md", "target/junk.o", ".hidden/x"] {
            std::fs::write(d.join(f), "x").unwrap();
        }
        let cwd = d.display().to_string();
        let (a, mut st) = (agent(), State::default());
        let p = st.popup("see @", &src(&a, &cwd, true)).unwrap();
        let labels: Vec<&str> = p.rows.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(labels, ["@xcode:", "my notes.md", "src/main.rs"]);
        let p = st.popup("see @mai", &src(&a, &cwd, true)).unwrap();
        assert_eq!(p.accepted("see @mai"), "see @src/main.rs ");
        let p = st.popup("@notes", &src(&a, &cwd, true)).unwrap();
        assert_eq!(p.accepted("@notes"), "@\"my notes.md\" ");
        let p = st.popup("@xc", &src(&a, &cwd, true)).unwrap();
        assert_eq!(p.accepted("@xc"), "@xcode:");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn git_lists_tracked_and_untracked_but_not_ignored() {
        let d = std::env::temp_dir().join(format!("rc-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(&d)
                    .args(args)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        git(&["init", "-q"]);
        std::fs::write(d.join(".gitignore"), "*.log\n").unwrap();
        for f in ["tracked.rs", "gone.rs", "new.rs", "debug.log"] {
            std::fs::write(d.join(f), "x").unwrap();
        }
        git(&["add", "tracked.rs", "gone.rs", ".gitignore"]);
        std::fs::remove_file(d.join("gone.rs")).unwrap();
        assert_eq!(
            list_files(&d.display().to_string()),
            [".gitignore", "new.rs", "tracked.rs"]
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn local_skills_read_frontmatter() {
        let d = std::env::temp_dir().join(format!("rc-skill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let skills = d.join(".claude/skills");
        std::fs::create_dir_all(skills.join("alpha")).unwrap();
        std::fs::create_dir_all(skills.join("beta")).unwrap();
        std::fs::create_dir_all(skills.join("nofile")).unwrap();
        std::fs::write(
            skills.join("alpha/SKILL.md"),
            "---\nname: alpha-skill\ndescription: \"Does alpha\"\n---\nbody",
        )
        .unwrap();
        std::fs::write(
            skills.join("beta/SKILL.md"),
            "---\ndescription: >\n  Folded line one\n  and two\nother: x\n---\n",
        )
        .unwrap();
        let got = local_skills(&d.display().to_string());
        let pick = |n: &str| got.iter().find(|c| c.name == n).cloned();
        assert_eq!(
            pick("alpha-skill").unwrap().description.as_deref(),
            Some("Does alpha")
        );
        assert_eq!(
            pick("beta").unwrap().description.as_deref(),
            Some("Folded line one and two")
        );
        assert!(pick("nofile").is_none());
        // Custom commands are listed (not as skills) and fill the descriptions Claude left out.
        std::fs::create_dir_all(d.join(".claude/commands")).unwrap();
        std::fs::write(
            d.join(".claude/commands/pingcmd.md"),
            "---\ndescription: Probe command\n---\nbody",
        )
        .unwrap();
        let bare = |n: &str, skill: bool| AgentCommand {
            name: n.into(),
            description: None,
            hint: None,
            skill,
        };
        let a = AgentCommands {
            commands: vec![
                bare("pingcmd", false),
                bare("beta", true),
                bare("zzz", false),
            ],
            mcp: vec![],
        };
        let cwd = d.display().to_string();
        let src = Sources {
            agent: Some(&a),
            claude: true,
            thread: true,
            cwd: &cwd,
            remote: false,
        };
        let mut st = State::default();
        let p = st.popup("/", &src).unwrap();
        let detail = |n: &str| p.rows.iter().find(|e| e.label == n).unwrap().detail.clone();
        assert_eq!(detail("/pingcmd"), "Probe command");
        assert_eq!(detail("/beta"), "Folded line one and two");
        assert_eq!(detail("/zzz"), "");
        let p = st.popup("$", &src).unwrap();
        assert_eq!(p.rows.len(), 1, "only the skill");
        std::fs::remove_dir_all(&d).unwrap();
    }

    fn key(c: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(c, m)
    }

    #[test]
    fn keys_move_accept_dismiss() {
        let (a, mut st) = (agent(), State::default());
        let s = src(&a, "/nonexistent", true);
        let p = st.popup("/", &s).unwrap();
        let n = p.rows.len();
        assert_eq!(
            st.key(&p, "/", key(KeyCode::Down, KeyModifiers::NONE)),
            Act::Eat
        );
        assert_eq!(st.popup("/", &s).unwrap().sel, 1);
        assert_eq!(
            st.key(&p, "/", key(KeyCode::Char('p'), KeyModifiers::CONTROL)),
            Act::Eat
        );
        assert_eq!(
            st.popup("/", &s).unwrap().sel,
            n - 1,
            "up from the top wraps"
        );
        let p = st.popup("/", &s).unwrap();
        assert_eq!(
            st.key(&p, "/", key(KeyCode::Char('n'), KeyModifiers::CONTROL)),
            Act::Eat
        );
        assert_eq!(st.popup("/", &s).unwrap().sel, 0);
        // Alt+arrows scroll the transcript, not the popup.
        assert_eq!(
            st.key(&p, "/", key(KeyCode::Up, KeyModifiers::ALT)),
            Act::Pass
        );
        assert_eq!(
            st.key(&p, "/", key(KeyCode::Tab, KeyModifiers::NONE)),
            Act::Accept
        );
        assert_eq!(
            st.key(&p, "/", key(KeyCode::Enter, KeyModifiers::NONE)),
            Act::Accept
        );
        assert_eq!(
            st.key(&p, "/", key(KeyCode::Enter, KeyModifiers::ALT)),
            Act::Pass
        );
        assert_eq!(
            st.key(&p, "/", key(KeyCode::Char('x'), KeyModifiers::NONE)),
            Act::Pass
        );
        // Esc closes until the input changes; a new input starts at the top again.
        assert_eq!(
            st.key(&p, "/", key(KeyCode::Esc, KeyModifiers::NONE)),
            Act::Eat
        );
        assert!(st.popup("/", &s).is_none());
        assert_eq!(st.popup("/c", &s).unwrap().sel, 0);
        assert!(
            st.popup("/", &s).is_some(),
            "typing and deleting brings it back"
        );
    }

    #[test]
    fn enter_on_a_command_typed_out_sends_it() {
        let (a, mut st) = (agent(), State::default());
        let s = src(&a, "/nonexistent", true);
        let p = st.popup("/context", &s).unwrap();
        assert_eq!(
            st.key(&p, "/context", key(KeyCode::Enter, KeyModifiers::NONE)),
            Act::Pass
        );
        let p = st.popup("/cont", &s).unwrap();
        assert_eq!(
            st.key(&p, "/cont", key(KeyCode::Enter, KeyModifiers::NONE)),
            Act::Accept
        );
        // Files and skills are always completed.
        let p = st.popup("$swiftui-expert-skill", &s).unwrap();
        assert_eq!(
            st.key(
                &p,
                "$swiftui-expert-skill",
                key(KeyCode::Enter, KeyModifiers::NONE)
            ),
            Act::Accept
        );
    }

    fn rows_of(p: &Popup, w: u16, h: u16, input_y: u16) -> Vec<String> {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| draw(f, Rect::new(0, input_y, w, 3), Some(p)))
            .unwrap();
        let buf = term.backend().buffer();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    fn many() -> (AgentCommands, State) {
        let commands = (0..12)
            .map(|i| AgentCommand {
                name: format!("command-number-{i}"),
                description: Some(
                    "A long description that must be cut to fit a phone sized terminal".into(),
                ),
                hint: None,
                skill: false,
            })
            .collect();
        (
            AgentCommands {
                commands,
                mcp: vec![],
            },
            State::default(),
        )
    }

    #[test]
    fn popup_draws_above_the_input_at_100_and_45_columns() {
        let (a, mut st) = many();
        let s = src(&a, "/nonexistent", true);
        for w in [100u16, 45] {
            let p = st.popup("/command", &s).unwrap();
            let rows = rows_of(&p, w, 24, 20);
            // Eight rows plus the frame, ending right above the input (row 20).
            assert!(
                rows[10].starts_with('╭') && rows[10].contains("commands"),
                "{rows:#?}"
            );
            assert!(rows[19].starts_with('╰'));
            // Padding, the marker on the picked row, the name.
            let pad = " ".repeat(if w >= 60 { 2 } else { 1 });
            assert!(
                rows[11].starts_with(&format!("│{pad}❯ /command-number-0")),
                "{}",
                rows[11]
            );
            assert!(rows[12].starts_with(&format!("│{pad}  /command-number-1")));
            assert!(rows[9].is_empty() && rows[20].is_empty());
            for r in &rows {
                assert!(r.width() <= w as usize, "{r:?}");
            }
            // The description is cut with an ellipsis where it does not fit.
            assert!(rows[11].contains("A long description"));
            if w == 45 {
                assert!(rows[11].contains('…'), "{}", rows[11]);
            } else {
                assert!(rows[11].contains("phone sized terminal"), "{}", rows[11]);
            }
        }
    }

    #[test]
    fn popup_scrolls_with_the_selection_and_shrinks_in_a_short_screen() {
        let (a, mut st) = many();
        let s = src(&a, "/nonexistent", true);
        st.sel = 10;
        st.last = "/command".into();
        let p = st.popup("/command", &s).unwrap();
        assert_eq!(p.sel, 10);
        let rows = rows_of(&p, 60, 24, 20);
        assert!(
            rows.iter().any(|r| r.contains("❯ /command-number-10")),
            "{rows:#?}"
        );
        assert!(!rows.iter().any(|r| r.contains("command-number-0 ")));
        // Only 4 rows above the input: a frame and two rows.
        let rows = rows_of(&p, 60, 8, 4);
        assert!(
            rows[0].starts_with('╭') && rows[3].starts_with('╰'),
            "{rows:#?}"
        );
        // No room at all: nothing drawn.
        assert!(rows_of(&p, 60, 8, 2).iter().all(String::is_empty));
    }

    #[test]
    fn long_paths_keep_their_end() {
        assert_eq!(
            tail("crates/rip/src/tui/complete.rs", 16),
            "…tui/complete.rs"
        );
        assert_eq!(tail("short.rs", 20), "short.rs");
    }

    #[test]
    fn quoted_descriptions_lose_their_escapes() {
        assert_eq!(unquote(r#""say \"hi\" \\ now""#), r#"say "hi" \ now"#);
        assert_eq!(unquote("'it''s'"), "it's");
        assert_eq!(unquote("plain"), "plain");
        let md = "---\nname: x\ndescription: \"Use for \\\"quoted\\\" things\"\n---\nbody";
        assert_eq!(
            frontmatter(md).1.as_deref(),
            Some(r#"Use for "quoted" things"#)
        );
    }

    #[test]
    fn remote_lists_no_files_and_says_so() {
        let (a, mut st) = (agent(), State::default());
        let dir = std::env::temp_dir();
        let cwd = dir.display().to_string();
        let mut s = src(&a, &cwd, true);
        s.remote = true;
        let p = st.popup("@", &s).unwrap();
        // No file of this machine; the hint is there (the agent's own `@xcode:` is ripd's).
        let labels: Vec<&String> = p.rows.iter().map(|r| &r.label).collect();
        assert!(labels.iter().any(|l| l.contains("--remote")), "{labels:?}");
        assert!(
            labels
                .iter()
                .all(|l| l.starts_with("@xcode") || l.contains("--remote")),
            "{labels:?}"
        );
    }
}
