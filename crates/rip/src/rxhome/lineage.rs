//! The Lineage pane of `rip rx-home --client BLOCK APP lineage none LOG`: the status pane of the
//! rip client's Rex window. Every thread whose agent's `rx` points at that client shares the
//! window and one log; `rx` adds `T <id> <epoch> THREAD TITLE` after each `S`, so the pane can group
//! the commands by thread. ripd (`thread.list`, polled every `POLL` seconds) supplies the title, the
//! state and the parent of each thread, which puts delegated children under their parent; without
//! ripd the pane groups by the log alone, every thread a root. It lasts as long as the client's
//! block (or `q`), not as long as one agent.

use super::*;
use crate::conn::Conn;
use rip_proto::State;
use std::collections::HashSet;
use std::process::{Command, Stdio};

/// Seconds between asking ripd for the threads, and between checks that the client's block exists.
const POLL: u64 = 2;
const ALIVE: u64 = 3;
/// A quiet thread (nothing running, nothing waiting) leaves the pane after this many seconds.
const STALE: i64 = 30 * 60;
/// Longest parent chain followed (ripd allows 3 deep; this only stops a cycle).
const CHAIN: usize = 8;

/// A thread as ripd names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Thr {
    pub id: String,
    pub title: String,
    pub state: State,
    pub parent: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum St {
    Running,
    Approval,
    Idle,
    Failed,
}

impl From<State> for St {
    fn from(s: State) -> Self {
        match s {
            State::Running => St::Running,
            State::AwaitingApproval => St::Approval,
            State::Idle => St::Idle,
            State::Failed => St::Failed,
        }
    }
}

/// One thread row of the pane.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: String,
    pub title: String,
    pub depth: usize,
    pub state: St,
    /// Index into the commands of its running command, else of its newest one.
    pub cmd: Option<usize>,
}

/// The threads of the log as a forest: in order of their first command, each child right after
/// its parent (ripd's `parent`; a thread ripd does not know, or does not know the parent of, is a
/// root), the ancestors of a thread that ripd knows included even when they ran nothing. Quiet
/// threads (see `STALE`) are left out unless something below them is not. A command without a
/// `T` line (a log from before) belongs to the thread `""`, titled `agent`.
pub fn tree(cmds: &[Cmd], info: &[Thr], now: i64) -> Vec<Node> {
    let known: HashMap<&str, &Thr> = info.iter().map(|t| (t.id.as_str(), t)).collect();
    fn up<'a>(known: &HashMap<&str, &'a Thr>, id: &str) -> Option<&'a str> {
        known.get(id).and_then(|t| t.parent.as_deref())
    }
    let tid = |c: &Cmd| c.thread.as_ref().map_or("", |t| t.0.as_str()).to_string();
    let mut ids: Vec<String> = vec![];
    for c in cmds {
        let mut chain = vec![tid(c)];
        while let Some(p) = up(&known, &chain[chain.len() - 1]).filter(|_| chain.len() < CHAIN) {
            chain.push(p.to_string());
        }
        for id in chain.into_iter().rev() {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    let parent: Vec<Option<usize>> = ids
        .iter()
        .map(|id| up(&known, id).and_then(|p| ids.iter().position(|i| i == p)))
        .collect();
    let mine = |i: usize| -> Vec<usize> {
        (0..cmds.len())
            .filter(|&k| tid(&cmds[k]) == ids[i])
            .collect()
    };
    let state = |i: usize| -> St {
        let m = mine(i);
        if let Some(t) = known.get(ids[i].as_str()) {
            t.state.into()
        } else if m.iter().any(|&k| cmds[k].end.is_none()) {
            St::Running
        } else if m
            .last()
            .is_some_and(|&k| cmds[k].end.is_some_and(|e| e.1 != 0))
        {
            St::Failed
        } else {
            St::Idle
        }
    };
    // Kept: not quiet; and the parents of what is kept.
    let mut keep: HashSet<usize> = HashSet::new();
    for i in 0..ids.len() {
        let seen = mine(i)
            .iter()
            .map(|&k| cmds[k].end.map_or(now, |e| e.0))
            .max();
        let live = matches!(state(i), St::Running | St::Approval);
        if live || seen.is_some_and(|s| now - s <= STALE) {
            let mut at = Some(i);
            while let Some(j) = at.filter(|j| keep.insert(*j)) {
                at = parent[j];
            }
        }
    }
    let mut out = vec![];
    let roots = (0..ids.len()).filter(|&i| parent[i].is_none());
    let mut stack: Vec<(usize, usize)> = roots.rev().map(|i| (i, 0)).collect();
    while let Some((i, depth)) = stack.pop() {
        if !keep.contains(&i) {
            continue;
        }
        let m = mine(i);
        let title = known
            .get(ids[i].as_str())
            .map(|t| t.title.clone())
            .filter(|t| !t.is_empty())
            .or_else(|| {
                m.last()
                    .and_then(|&k| cmds[k].thread.as_ref())
                    .map(|t| t.1.clone())
                    .filter(|t| !t.is_empty())
            })
            .unwrap_or_else(|| {
                if ids[i].is_empty() {
                    "agent".into()
                } else {
                    ids[i].chars().take(8).collect()
                }
            });
        out.push(Node {
            id: ids[i].clone(),
            title,
            depth,
            state: state(i),
            cmd: m
                .iter()
                .rev()
                .find(|&&k| cmds[k].end.is_none())
                .or(m.last())
                .copied(),
        });
        for c in (0..ids.len()).rev().filter(|&c| parent[c] == Some(i)) {
            stack.push((c, depth + 1));
        }
    }
    out
}

pub struct LView<'a> {
    pub cmds: &'a [Cmd],
    pub nodes: &'a [Node],
    /// Unix seconds.
    pub now: i64,
    pub tick: u64,
    pub pal: &'a Palette,
    pub home: &'a str,
    /// ripd answered the last poll; else the log alone says what is where.
    pub linked: bool,
}

pub fn draw(f: &mut Frame, v: &LView) {
    let (w, h) = (f.area().width as usize, f.area().height as usize);
    let (p, bold) = (v.pal, Modifier::BOLD);
    let count = |s: St| v.nodes.iter().filter(|n| n.state == s).count();
    let mut rows: Vec<Line> = vec![];

    let left = vec![
        seg(" ▞ ", p.mark1.add_modifier(bold)),
        seg("RIPPERDOC", p.mark2.add_modifier(bold)),
        seg("  Lineage", p.fg.add_modifier(bold)),
    ];
    let mut right = vec![seg(
        format!(
            "{} thread{} ",
            v.nodes.len(),
            if v.nodes.len() == 1 { "" } else { "s" }
        ),
        p.muted,
    )];
    if count(St::Running) > 0 {
        right.push(seg(
            format!("● {} ", count(St::Running)),
            p.run.add_modifier(bold),
        ));
    }
    if count(St::Approval) > 0 {
        right.push(seg(
            format!("! {} ", count(St::Approval)),
            p.attn.add_modifier(bold),
        ));
    }
    rows.push(row(w, left, right, " ", p.dim));
    let note = if v.linked {
        vec![]
    } else {
        vec![seg(" ripd offline: log only ", p.dim)]
    };
    rows.push(row(w, vec![seg(" ", p.dim)], note, "─", p.dim));
    if v.nodes.is_empty() {
        rows.push(Line::styled(" no commands yet", p.dim));
    }

    for n in v.nodes {
        let c = n.cmd.map(|i| &v.cmds[i]);
        let (glyph, gs, word, ws) = match n.state {
            St::Running => (
                SPIN[v.tick as usize % SPIN.len()],
                p.run.add_modifier(bold),
                "running",
                p.run,
            ),
            St::Approval => ("!", p.attn.add_modifier(bold), "approval", p.attn),
            St::Idle => ("○", p.muted, "idle", p.muted),
            St::Failed => ("✕", p.fail.add_modifier(bold), "failed", p.fail),
        };
        // Live time of the running command, else the time since the last one ended.
        let t = match c {
            Some(c) if c.end.is_none() => clock(v.now - c.start),
            Some(Cmd { end: Some(e), .. }) => dur(v.now - e.0),
            _ => String::new(),
        };
        let branch = match n.depth {
            0 => " ".to_string(),
            d => format!(" {}└ ", "  ".repeat(d - 1)),
        };
        let name = if n.state == St::Idle { p.muted } else { p.fg };
        rows.push(row(
            w,
            vec![
                seg(branch, p.dim),
                seg(format!("{glyph} "), gs),
                seg(
                    n.title.replace(|c: char| c.is_control(), " "),
                    name.add_modifier(bold),
                ),
            ],
            vec![seg(
                if t.is_empty() {
                    format!("{word} ")
                } else {
                    format!("{word} {t} ")
                },
                ws,
            )],
            " ",
            p.dim,
        ));
        let Some(c) = c else { continue };
        let l = label::label(&c.text, v.home);
        let (icon, is, time) = match c.end {
            None => ("▶".to_string(), p.run, clock(v.now - c.start)),
            Some((e, 0)) => ("✓".into(), p.ok, dur(e - c.start)),
            Some((e, rc)) => (
                format!("✕{rc}"),
                p.fail.add_modifier(bold),
                dur(e - c.start),
            ),
        };
        rows.push(row(
            w,
            vec![
                seg(" ".repeat(2 * n.depth + 3), p.dim),
                seg(format!("{icon} "), is),
                seg(l.label, p.muted),
            ],
            vec![seg(format!("{time} "), p.dim)],
            " ",
            p.dim,
        ));
    }
    rows.truncate(h);
    f.render_widget(Paragraph::new(rows), f.area());
}

/// The threads of this machine's ripd, over one connection kept between polls.
fn fetch(conn: &mut Option<Conn>) -> Option<Vec<Thr>> {
    if conn.is_none() {
        *conn = Conn::attach().ok();
    }
    match conn.as_mut()?.threads() {
        Ok(ts) => Some(
            ts.into_iter()
                .map(|t| Thr {
                    id: t.id,
                    title: t.title.unwrap_or_default(),
                    state: t.state,
                    parent: t.created_by,
                })
                .collect(),
        ),
        Err(_) => {
            *conn = None;
            None
        }
    }
}

/// Does the client's block still exist? `rex` fails for a block that is gone (and when Rex is,
/// which ends the pane as well). Not finding `rex` at all says nothing.
fn exists(block: &str) -> bool {
    match Command::new("rex")
        .args(["window", "ls", "-s", block])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(s) => s.success(),
        Err(_) => true,
    }
}

pub fn event_loop(term: &mut ratatui::DefaultTerminal, client: &str, log: &Path) -> Result<()> {
    let start = Instant::now();
    let home = std::env::var("HOME").unwrap_or_default();
    let cfg_home = rip_proto::home_dir();
    let (mut conn, mut info, mut linked) = (None, vec![], false);
    let (mut polled, mut checked, mut misses): (Option<Instant>, Option<Instant>, u32) =
        (None, None, 0);
    loop {
        if checked.is_none_or(|t| t.elapsed().as_secs() >= ALIVE) {
            checked = Some(Instant::now());
            misses = if exists(client) { 0 } else { misses + 1 };
            // Twice, so one failed call (a busy Rex) does not close the pane.
            if misses >= 2 {
                return Ok(());
            }
        }
        if polled.is_none_or(|t| t.elapsed().as_secs() >= POLL) {
            polled = Some(Instant::now());
            let got = fetch(&mut conn);
            linked = got.is_some();
            info = got.unwrap_or_default();
        }
        let now = epoch();
        let text = std::fs::read(log).unwrap_or_default();
        let cmds = parse(&String::from_utf8_lossy(&text));
        let nodes = tree(&cmds, &info, now);
        let pal = if rip_proto::config_value(&cfg_home, "theme").as_deref() == Some("cyberpunk") {
            Palette::brand()
        } else {
            Palette::ansi()
        };
        let view = LView {
            cmds: &cmds,
            nodes: &nodes,
            now,
            tick: start.elapsed().as_millis() as u64 / 200,
            pal: &pal,
            home: &home,
            linked,
        };
        term.draw(|f| draw(f, &view))?;
        let busy = nodes.iter().any(|n| n.state == St::Running);
        if quit_within(Duration::from_millis(if busy { 200 } else { 1000 }))? {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests;
