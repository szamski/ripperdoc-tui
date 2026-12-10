//! The where-chips of Home (`new thread in [◇ This Mac ▾] [▸ ~/Work/acme ▾] [⎇ main ▾]`) and the
//! popovers that edit what they show: the machine, the folder and the branch of the next thread.
//! The chips edit the state the agent layer (Ctrl+p) edits (`new_at`, `cwd`), they own none of it.
//! The branch popover is also what `/branch` and the branch row of a thread's card open, for the
//! thread's own folder (this machine only: ripd has no call that lists the branches of a folder).

use super::{
    App, Hit, Screen,
    icons::{Icon, icon},
    layout, theme as th,
    ui::{clip, short_path},
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Block, BorderType, Paragraph},
};
use std::process::{Command, Stdio};
use unicode_width::UnicodeWidthStr;

/// The branches the popover lists: git hands over the newest commits first, this many.
const MAX_BRANCHES: usize = 40;
/// The rows of a popover that show at once; more scroll.
const MAX_ROWS: usize = 10;

/// The three chips, left to right.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Chip {
    Machine,
    Folder,
    Branch,
}

const CHIPS: [Chip; 3] = [Chip::Machine, Chip::Folder, Chip::Branch];

impl Chip {
    pub(super) fn at(i: usize) -> Option<Chip> {
        CHIPS.get(i).copied()
    }

    fn index(self) -> usize {
        CHIPS.iter().position(|c| *c == self).unwrap_or(0)
    }
}

/// A popover open over a chip (or over the prompt of a thread, for the branch).
pub(super) enum Pop {
    /// This machine, the saved hosts, `+ link a machine…`; `sel` is the row.
    Machine { sel: usize },
    /// The folders threads ran in on `host` (`None`: this session's machine), then `› type a path…`;
    /// `typing` is the path while it is being typed.
    Folder {
        host: Option<usize>,
        dirs: Vec<String>,
        sel: usize,
        typing: Option<String>,
    },
    /// The branches of `dir`, then `+ new branch…`; `thread` is the thread it was opened from.
    Branch {
        thread: Option<String>,
        dir: String,
        current: Option<String>,
        list: Vec<String>,
        sel: usize,
        typing: Option<String>,
    },
}

/// What the chips of Home are doing: the one that has the keys, the popover, and what it has to say.
#[derive(Default)]
pub(super) struct Chips {
    pub focus: Option<Chip>,
    pub pop: Option<Pop>,
    /// A refusal or a hint of the popover (its last line).
    pub note: String,
}

// ---- git -------------------------------------------------------------------------------------

/// `git -C dir args`, its output without the trailing newline; the error is git's own message.
fn git(dir: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// The local branches of the repo at `dir`, the newest commit first.
pub(super) fn branches(dir: &str) -> Vec<String> {
    let count = format!("--count={MAX_BRANCHES}");
    git(
        dir,
        &[
            "for-each-ref",
            &count,
            "--sort=-committerdate",
            "--format=%(refname:short)",
            "refs/heads",
        ],
    )
    .map(|s| s.lines().map(str::to_string).collect())
    .unwrap_or_default()
}

/// Why `git checkout` in `dir` has to wait, if it does: a thread of this machine is in a turn there
/// (`running`: the folders of those), or the tree has changes (`git status --porcelain` is not
/// empty, untracked files included).
pub(super) fn checkout_refusal(dir: &str, running: &[&str]) -> Option<String> {
    if running.contains(&dir) {
        return Some("a thread is running in this folder: let it finish first".into());
    }
    match git(dir, &["status", "--porcelain"]) {
        Ok(s) if s.is_empty() => None,
        Ok(s) => Some(format!(
            "{} changed path(s) in the tree: commit or stash them first",
            s.lines().count()
        )),
        Err(e) => Some(format!("cannot read the tree: {e}")),
    }
}

/// `git checkout branch` in `dir`.
fn checkout(dir: &str, branch: &str) -> Result<(), String> {
    git(dir, &["checkout", branch, "--"]).map(|_| ())
}

/// A name for the branch of a new worktree: ripd's rule for the worktree's name (it makes the
/// branch `rip/<name>`): up to 64 of letters, digits, `.`, `_`, `-`, starting with a letter or digit.
fn name_ok(n: &str) -> bool {
    let mut c = n.chars();
    n.len() <= 64
        && c.next().is_some_and(|f| f.is_ascii_alphanumeric())
        && c.all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// `~` and `~/x` as the home folder.
fn expand(p: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match p.strip_prefix('~') {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("{home}{rest}")
        }
        _ => p.to_string(),
    }
}

// ---- the chips -------------------------------------------------------------------------------

/// ` icon text ▾ ` on `bg`, the icon in `tone`; the caret only for a chip that opens something.
pub(super) fn chip(
    glyph: &str,
    tone: th::Role,
    text: &str,
    caret: bool,
    bg: Style,
    text_style: Style,
) -> Vec<Span<'static>> {
    let mut v = vec![
        Span::styled(" ", bg),
        Span::styled(glyph.to_string(), tone.fg().patch(bg)),
        Span::styled(format!(" {text}"), text_style.patch(bg)),
    ];
    if caret {
        v.push(Span::styled(
            format!(" {}", icon(Icon::Caret)),
            th::MUTED.fg().patch(bg),
        ));
    }
    v.push(Span::styled(" ", bg));
    v
}

/// The tag of another machine in a list: ` ◇ mikrus ` in the accent on a tinted ground (`on_raised`
/// when the row itself is on the raised surface).
pub(super) fn host_tag(name: &str, on_raised: bool) -> Vec<Span<'static>> {
    let bg = if on_raised { th::BAND } else { th::RAISED }.bg_style();
    chip(
        &icon(Icon::Host),
        th::ACCENT,
        name,
        false,
        bg,
        th::ACCENT.fg(),
    )
}

impl App {
    /// What the first machine is called: `This Mac`, or the host a `--host` session is on.
    pub(super) fn this_name(&self) -> String {
        if crate::conn::current().is_remote() {
            self.home_name.clone()
        } else if cfg!(target_os = "macos") {
            "This Mac".into()
        } else {
            "This machine".into()
        }
    }

    /// The branch chip: the branch of the folder on this machine, or what the next thread starts
    /// from. `None` is not interactive (another machine, or not a repo).
    fn branch_label(&self) -> (String, bool) {
        let (host, _) = self.new_place();
        if host.is_some() || crate::conn::current().is_remote() {
            return ("default".into(), false);
        }
        match (&self.new_base, &self.branch) {
            (Some((_, Some(name))), _) => (format!("rip/{name} · new"), true),
            (Some((base, None)), _) => (format!("{base} · worktree"), true),
            (None, Some(b)) => (b.clone(), true),
            (None, None) => ("no git".into(), false),
        }
    }

    /// The row above the prompt of Home: `new thread in` and the chips, `Tab  change where` at the
    /// right. Each chip is a click target; the one that has the keys is lifted.
    pub(super) fn draw_where(&self, f: &mut Frame, row: Rect) {
        if row.height == 0 || row.width < 20 {
            return;
        }
        let w = row.width as usize;
        let (host, dir) = self.new_place();
        let machine = host.map_or_else(|| self.this_name(), |i| self.peers[i].name.clone());
        let (branch, live) = self.branch_label();
        let label = "new thread in ";
        let hint = "Tab  change where";
        let strong = th::TEXT.fg();
        let dim = th::MUTED.fg();
        let style_of = |c: Chip| {
            if self.chips.focus == Some(c) {
                (th::HILITE.bg_style(), strong.bold())
            } else if self.hover == Some(Hit::Where(c.index())) {
                (th::HOVER.bg_style(), strong)
            } else {
                (th::RAISED.bg_style(), strong)
            }
        };
        // The room the folder gets: what the other two chips and the words leave.
        let fixed = |lab: bool, hnt: bool| {
            let m = machine.width() + 6;
            let b = branch.width() + 6;
            m + b + 2 + 6 + if lab { label.len() } else { 0 } + if hnt { hint.len() + 2 } else { 0 }
        };
        let (lab, hnt) = if w >= fixed(true, true) + 14 {
            (true, true)
        } else if w >= fixed(true, false) + 10 {
            (true, false)
        } else {
            (false, false)
        };
        let room = w.saturating_sub(fixed(lab, hnt)).max(4);
        let mut spans: Vec<Span<'static>> = vec![];
        let mut x = 0usize;
        let mut push = |spans: &mut Vec<Span<'static>>, s: Vec<Span<'static>>| -> (usize, usize) {
            let at = x;
            let n: usize = s.iter().map(Span::width).sum();
            spans.extend(s);
            x += n;
            (at, n)
        };
        if lab {
            push(&mut spans, vec![Span::styled(label, dim)]);
        }
        let mut place =
            |spans: &mut Vec<Span<'static>>, c: Chip, s: Vec<Span<'static>>, on: bool| {
                let (at, n) = push(spans, s);
                if on {
                    self.hit(
                        Rect::new(row.x + at as u16, row.y, n as u16, 1),
                        Hit::Where(c.index()),
                    );
                }
                push(spans, vec![Span::raw(" ")]);
            };
        let (bg, text) = style_of(Chip::Machine);
        place(
            &mut spans,
            Chip::Machine,
            chip(&icon(Icon::Host), th::ACCENT, &machine, true, bg, text),
            true,
        );
        let (bg, text) = style_of(Chip::Folder);
        place(
            &mut spans,
            Chip::Folder,
            chip(
                &icon(Icon::Folder),
                th::MARK,
                &short_path(&dir, room),
                true,
                bg,
                text,
            ),
            true,
        );
        let (bg, mut text) = style_of(Chip::Branch);
        if !live {
            text = dim;
        }
        place(
            &mut spans,
            Chip::Branch,
            chip(
                &icon(Icon::Branch),
                th::ATTENTION,
                &clip(&branch, 28),
                live,
                bg,
                text,
            ),
            live,
        );
        if hnt {
            let pad = w.saturating_sub(x + hint.len());
            spans.push(Span::raw(" ".repeat(pad)));
            spans.push(Span::styled(hint, dim));
        }
        f.render_widget(Line::from(spans), row);
    }

    // ---- opening -----------------------------------------------------------------------------

    /// The popover of `chip`.
    pub(super) fn open_chip(&mut self, chip: Chip) {
        self.status.clear();
        self.chips.note.clear();
        self.chips.focus = Some(chip);
        match chip {
            Chip::Machine => {
                let (host, _) = self.new_place();
                self.chips.pop = Some(Pop::Machine {
                    sel: host.map_or(0, |i| i + 1),
                });
            }
            Chip::Folder => self.open_folders(self.new_place().0),
            Chip::Branch => self.open_branch(),
        }
    }

    fn open_folders(&mut self, host: Option<usize>) {
        let dirs: Vec<String> = self.dirs_of(host).into_iter().take(MAX_ROWS + 4).collect();
        let (at, here) = self.new_place();
        let sel = dirs
            .iter()
            .position(|d| *d == here && at == host)
            .unwrap_or(0);
        self.chips.pop = Some(Pop::Folder {
            host,
            dirs,
            sel,
            typing: None,
        });
    }

    /// The branch popover for the folder of the next thread (Home) or of the open thread. It says
    /// why when there is nothing to list.
    pub(super) fn open_branch(&mut self) {
        self.status.clear();
        self.chips.note.clear();
        let (thread, dir) = match (&self.screen, self.cur()) {
            (Screen::Thread, Some(t)) => {
                if self.host_of(&t.id).is_some() || crate::conn::current().is_remote() {
                    self.status =
                        "the branch of a thread on another machine is not listed here".into();
                    return;
                }
                (Some(t.id.clone()), t.cwd.clone())
            }
            (Screen::Thread, None) => return,
            _ => {
                let (host, dir) = self.new_place();
                if host.is_some() || crate::conn::current().is_remote() {
                    self.status = "branches of another machine are not listed yet".into();
                    return;
                }
                (None, dir)
            }
        };
        let list = branches(&dir);
        if list.is_empty() {
            self.status = "no branches here: not a git repository".into();
            return;
        }
        let current = git(&dir, &["branch", "--show-current"])
            .ok()
            .filter(|b| !b.is_empty());
        let sel = current
            .as_ref()
            .and_then(|c| list.iter().position(|b| b == c))
            .unwrap_or(0);
        if self.screen == Screen::Home {
            self.chips.focus = Some(Chip::Branch);
        }
        self.chips.pop = Some(Pop::Branch {
            thread,
            dir,
            current,
            list,
            sel,
            typing: None,
        });
    }

    /// Back to the prompt: no chip has the keys and no popover is open.
    pub(super) fn chips_reset(&mut self) {
        self.chips = Chips::default();
    }

    // ---- keys --------------------------------------------------------------------------------

    /// A key while a popover is open (it owns the keyboard) or a chip has the keys (Home, empty
    /// prompt): `←→` / `Tab` move between the chips, `Enter` / `↓` open the popover, `Esc` goes back
    /// to the prompt, anything else too (and is typed). `false` leaves the key to the prompt.
    pub(super) fn chips_key(&mut self, k: KeyEvent) -> bool {
        if let Some(pop) = self.chips.pop.take() {
            self.chips.pop = self.pop_key(pop, k);
            return true;
        }
        let Some(c) = self.chips.focus.filter(|_| self.screen == Screen::Home) else {
            return false;
        };
        if k.modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return false;
        }
        let at = c.index();
        match k.code {
            KeyCode::Left => self.chips.focus = Chip::at(at.saturating_sub(1)),
            KeyCode::Right | KeyCode::Tab => self.chips.focus = Chip::at((at + 1).min(2)),
            KeyCode::Enter | KeyCode::Down => self.open_chip(c),
            KeyCode::Esc => self.chips.focus = None,
            _ => {
                self.chips.focus = None;
                return false;
            }
        }
        true
    }

    /// Each handler gets the popover by value and returns it to stay open, `None` to close.
    fn pop_key(&mut self, pop: Pop, k: KeyEvent) -> Option<Pop> {
        let up = matches!(k.code, KeyCode::Up | KeyCode::BackTab) as isize;
        let step = matches!(k.code, KeyCode::Down | KeyCode::Tab) as isize - up;
        if k.code == KeyCode::Esc
            && !matches!(
                &pop,
                Pop::Folder {
                    typing: Some(_),
                    ..
                } | Pop::Branch {
                    typing: Some(_),
                    ..
                }
            )
        {
            return None;
        }
        self.chips.note.clear();
        match pop {
            Pop::Machine { sel } => {
                let n = 2 + self.peers.len();
                let sel = (sel as isize + step).clamp(0, n as isize - 1) as usize;
                if k.code == KeyCode::Enter {
                    return self.pick_machine(sel);
                }
                Some(Pop::Machine { sel })
            }
            Pop::Folder {
                host,
                dirs,
                mut sel,
                mut typing,
            } => {
                if let Some(text) = typing.as_mut() {
                    match k.code {
                        KeyCode::Esc => typing = None,
                        KeyCode::Backspace => {
                            text.pop();
                        }
                        KeyCode::Enter => return self.pick_typed_folder(host, dirs, text.clone()),
                        KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                            text.push(c)
                        }
                        _ => {}
                    }
                    return Some(Pop::Folder {
                        host,
                        dirs,
                        sel,
                        typing,
                    });
                }
                sel = (sel as isize + step).clamp(0, dirs.len() as isize) as usize;
                if k.code == KeyCode::Enter {
                    return match dirs.get(sel).cloned() {
                        Some(d) => {
                            self.set_place(host, d);
                            None
                        }
                        None => Some(Pop::Folder {
                            host,
                            dirs,
                            sel,
                            typing: Some(String::new()),
                        }),
                    };
                }
                Some(Pop::Folder {
                    host,
                    dirs,
                    sel,
                    typing,
                })
            }
            Pop::Branch {
                thread,
                dir,
                current,
                list,
                mut sel,
                mut typing,
            } => {
                if let Some(text) = typing.as_mut() {
                    match k.code {
                        KeyCode::Esc => typing = None,
                        KeyCode::Backspace => {
                            text.pop();
                        }
                        KeyCode::Enter => {
                            if !name_ok(text) {
                                self.chips.note = "a name: letters, digits, . _ -".into();
                            } else {
                                let base = current.clone().unwrap_or_else(|| "HEAD".into());
                                return self.start_in_branch(
                                    &thread,
                                    &dir,
                                    base,
                                    Some(text.clone()),
                                );
                            }
                        }
                        KeyCode::Char(c)
                            if !k.modifiers.contains(KeyModifiers::CONTROL)
                                && (c.is_ascii_alphanumeric() || "._-".contains(c)) =>
                        {
                            text.push(c)
                        }
                        _ => {}
                    }
                    return Some(Pop::Branch {
                        thread,
                        dir,
                        current,
                        list,
                        sel,
                        typing,
                    });
                }
                sel = (sel as isize + step).clamp(0, list.len() as isize) as usize;
                match k.code {
                    KeyCode::Enter => match list.get(sel).cloned() {
                        // The branch the folder is on: nothing to start from but itself.
                        Some(b) if current.as_deref() == Some(&b) => {
                            if thread.is_none() {
                                self.new_base = None;
                            }
                            return None;
                        }
                        Some(b) => return self.start_in_branch(&thread, &dir, b, None),
                        None => {
                            typing = Some(String::new());
                        }
                    },
                    KeyCode::Char('c') => {
                        if let Some(b) = list.get(sel).cloned()
                            && self.checkout_here(&thread, &dir, &current, &b)
                        {
                            return None;
                        }
                    }
                    _ => {}
                }
                Some(Pop::Branch {
                    thread,
                    dir,
                    current,
                    list,
                    sel,
                    typing,
                })
            }
        }
    }

    /// A click on row `i` of the popover: as the cursor on it and Enter.
    pub(super) fn pop_click(&mut self, i: usize) {
        let Some(mut pop) = self.chips.pop.take() else {
            return;
        };
        match &mut pop {
            Pop::Machine { sel }
            | Pop::Folder {
                sel, typing: None, ..
            }
            | Pop::Branch {
                sel, typing: None, ..
            } => *sel = i,
            _ => {}
        }
        self.chips.pop = self.pop_key(pop, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    }

    // ---- what a popover does -----------------------------------------------------------------

    fn pick_machine(&mut self, sel: usize) -> Option<Pop> {
        let peers = self.peers.len();
        if sel == 0 {
            self.new_at = None;
            self.new_base = None;
            self.open_folders(None);
        } else if sel <= peers {
            let i = sel - 1;
            if !self.peers[i].up {
                self.chips.note = format!("{} is offline", self.peers[i].name);
                return Some(Pop::Machine { sel });
            }
            let dir = self
                .dirs_of(Some(i))
                .into_iter()
                .next()
                .unwrap_or_else(|| self.cwd.clone());
            self.set_place(Some(i), dir);
            self.open_folders(Some(i));
        } else {
            self.chips.note = "link one in a terminal: rip host link".into();
            return Some(Pop::Machine { sel });
        }
        self.chips.pop.take()
    }

    fn pick_typed_folder(
        &mut self,
        host: Option<usize>,
        dirs: Vec<String>,
        text: String,
    ) -> Option<Pop> {
        let path = expand(text.trim());
        let ok = if host.is_some() || crate::conn::current().is_remote() {
            path.starts_with('/')
        } else {
            std::path::Path::new(&path).is_dir()
        };
        if ok {
            self.set_place(host, path);
            return None;
        }
        self.chips.note = if host.is_some() || crate::conn::current().is_remote() {
            "an absolute path on that machine".into()
        } else {
            "no such folder".into()
        };
        Some(Pop::Folder {
            host,
            sel: dirs.len(),
            dirs,
            typing: Some(text),
        })
    }

    /// The next thread goes to `dir` on `host`: the same state the agent layer sets. A folder on a
    /// saved host is only where `thread.create` goes there; on this machine it is the session's
    /// folder.
    pub(super) fn set_place(&mut self, host: Option<usize>, dir: String) {
        self.new_base = None;
        match host {
            Some(i) => self.new_at = Some((i, dir)),
            None => {
                self.new_at = None;
                if dir != self.cwd {
                    self.cwd = dir;
                }
                self.branch = super::git_branch(&self.cwd);
            }
        }
    }

    /// Enter on a branch other than the current one, or a name for a new one: the next thread
    /// (Home) or a new thread (from a thread) starts in a git worktree based on it.
    fn start_in_branch(
        &mut self,
        thread: &Option<String>,
        dir: &str,
        base: String,
        name: Option<String>,
    ) -> Option<Pop> {
        match thread {
            None => self.new_base = Some((base, name)),
            Some(_) => {
                self.create_in(None, dir.to_string(), None, &[], Some((base, name)));
            }
        }
        None
    }

    /// `c`: `git checkout` in `dir`, only with a clean tree and no thread of this machine in a turn
    /// there (the open thread's own turn counts). `true` when it happened; else the note says why.
    fn checkout_here(
        &mut self,
        thread: &Option<String>,
        dir: &str,
        current: &Option<String>,
        branch: &str,
    ) -> bool {
        if current.as_deref() == Some(branch) {
            self.chips.note = format!("already on {branch}");
            return false;
        }
        let running: Vec<&str> = self
            .threads
            .iter()
            .filter(|t| self.host_of(&t.id).is_none() && self.busy(&t.id))
            .map(|t| t.cwd.as_str())
            .collect();
        if let Some(why) = checkout_refusal(dir, &running) {
            self.chips.note = why;
            return false;
        }
        if let Err(e) = checkout(dir, branch) {
            self.chips.note = e.lines().next().unwrap_or("checkout failed").to_string();
            return false;
        }
        self.new_base = None;
        if thread.is_none() || self.cwd == dir {
            self.branch = super::git_branch(&self.cwd);
        }
        if let Some(id) = self
            .current
            .clone()
            .filter(|_| self.screen == Screen::Thread)
        {
            self.panel_git(&id);
        }
        true
    }

    // ---- drawing -----------------------------------------------------------------------------

    /// The head, the rows (spans), the selected row and the hint lines of a popover.
    #[allow(clippy::type_complexity)]
    fn pop_view(&self, pop: &Pop) -> (String, Vec<Vec<Span<'static>>>, usize, Vec<String>) {
        let muted = th::MUTED.fg();
        let text = th::TEXT.fg();
        let dot = |up: bool| {
            if up {
                Span::styled("●", th::OK.fg())
            } else {
                Span::styled("○", muted)
            }
        };
        match pop {
            Pop::Machine { sel } => {
                let mut rows = vec![vec![
                    dot(true),
                    Span::styled(format!(" {}", self.this_name()), text),
                    Span::styled("  this machine", muted),
                ]];
                for (i, p) in self.peers.iter().enumerate() {
                    let running = self
                        .threads
                        .iter()
                        .filter(|t| {
                            self.host_of(&t.id) == Some(i) && t.state == rip_proto::State::Running
                        })
                        .count();
                    let mut r = vec![dot(p.up)];
                    r.extend(host_tag(&p.name, false));
                    r.push(Span::styled(
                        if !p.up {
                            " offline".into()
                        } else {
                            format!(" online · {running} running")
                        },
                        muted,
                    ));
                    rows.push(r);
                }
                rows.push(vec![Span::styled("+ link a machine…", muted)]);
                let hint = if *sel + 1 == rows.len() {
                    "run  rip host link  in a terminal".to_string()
                } else {
                    "Enter  pick the folder on it".to_string()
                };
                ("MACHINE".into(), rows, *sel, vec![hint])
            }
            Pop::Folder {
                host,
                dirs,
                sel,
                typing,
            } => {
                let here = self.new_place();
                let mut rows: Vec<Vec<Span<'static>>> = dirs
                    .iter()
                    .map(|d| {
                        let now = here == (*host, d.clone());
                        vec![
                            Span::styled(if now { "● " } else { "  " }, th::OK.fg()),
                            Span::styled(short_path(d, 46), if now { text.bold() } else { text }),
                        ]
                    })
                    .collect();
                rows.push(match typing {
                    Some(t) => vec![
                        Span::styled("› ", muted),
                        Span::styled(format!("{t}▏"), text),
                    ],
                    None => vec![Span::styled("› type a path…", muted)],
                });
                let name = host.map_or_else(|| self.this_name(), |i| self.peers[i].name.clone());
                let hint = if host.is_some() {
                    "Enter  new threads go there · an absolute path"
                } else {
                    "Enter  new threads go there"
                };
                (
                    format!("FOLDER ON {}", name.to_uppercase()),
                    rows,
                    *sel,
                    vec![hint.to_string()],
                )
            }
            Pop::Branch {
                dir,
                current,
                list,
                sel,
                typing,
                ..
            } => {
                let mut rows: Vec<Vec<Span<'static>>> = list
                    .iter()
                    .map(|b| {
                        if current.as_deref() == Some(b) {
                            vec![
                                Span::styled("● ", th::OK.fg()),
                                Span::styled(clip(b, 40), text.bold()),
                                Span::styled("  current", muted),
                            ]
                        } else {
                            vec![Span::raw("  "), Span::styled(clip(b, 44), text)]
                        }
                    })
                    .collect();
                rows.push(match typing {
                    Some(t) => vec![
                        Span::styled("+ ", muted),
                        Span::styled(format!("{t}▏"), text),
                    ],
                    None => vec![Span::styled(
                        format!(
                            "+ new branch from {}…",
                            clip(current.as_deref().unwrap_or("HEAD"), 24)
                        ),
                        muted,
                    )],
                });
                let hints = if typing.is_some() {
                    vec!["Enter  new thread in a worktree on a new branch (rip/NAME)".to_string()]
                } else {
                    vec![
                        "Enter  new thread in a worktree of it".to_string(),
                        "c  checkout here (only with a clean tree)".to_string(),
                    ]
                };
                (
                    format!("BRANCH · {}", short_path(dir, 40)),
                    rows,
                    *sel,
                    hints,
                )
            }
        }
    }

    /// The popover, over the screen just drawn: its bottom edge on the row of its anchor (the chip,
    /// or the prompt of a thread), raised, in an accent frame.
    pub(super) fn draw_pop(&self, f: &mut Frame) {
        let Some(pop) = &self.chips.pop else { return };
        let anchor = match pop {
            Pop::Machine { .. } => Hit::Where(0),
            Pop::Folder { .. } => Hit::Where(1),
            Pop::Branch { thread: None, .. } => Hit::Where(2),
            Pop::Branch { .. } => Hit::Input,
        };
        let Some(at) = self
            .hits
            .borrow()
            .iter()
            .rev()
            .find(|(_, h)| *h == anchor)
            .map(|(r, _)| *r)
        else {
            return;
        };
        let screen = f.area();
        let (head, rows, sel, mut hints) = self.pop_view(pop);
        if !self.chips.note.is_empty() {
            hints = vec![self.chips.note.clone()];
        }
        let note = !self.chips.note.is_empty();
        let inner_w = rows
            .iter()
            .map(|r| r.iter().map(Span::width).sum::<usize>())
            .chain(hints.iter().map(|h| h.width()))
            .chain([head.width()])
            .max()
            .unwrap_or(10)
            .clamp(26, 60);
        let width = ((inner_w + 4) as u16).min(screen.width);
        let shown = rows.len().min(MAX_ROWS);
        let h = (shown + hints.len() + 3) as u16 + 1;
        let top = at.y.saturating_sub(h).max(screen.y);
        let h = (at.y.saturating_sub(top)).max(4);
        let x = at.x.min(screen.right().saturating_sub(width));
        let area = Rect::new(x, top, width, h);
        self.hit(area, Hit::PopBody);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(th::ACCENT.fg());
        let inside = layout::draw_frame(f, area, block, th::ACCENT.fg(), th::RAISED);
        let body = Rect::new(
            inside.x + 1,
            inside.y,
            inside.width.saturating_sub(2),
            inside.height,
        );
        let room = body.height as usize;
        let rows_room = room.saturating_sub(1 + hints.len()).max(1);
        let first = (sel + 1)
            .saturating_sub(rows_room)
            .min(rows.len().saturating_sub(rows_room));
        f.render_widget(
            Line::styled(clip(&head, body.width as usize), th::MUTED.fg()),
            body,
        );
        for (n, row) in rows.iter().enumerate().skip(first).take(rows_room) {
            let y = body.y + 1 + (n - first) as u16;
            let r = Rect::new(inside.x, y, inside.width, 1);
            self.hit(r, Hit::Pop(n));
            let mut spans = vec![Span::raw(" ")];
            spans.extend(row.iter().cloned());
            let used: usize = spans.iter().map(Span::width).sum();
            spans.push(Span::raw(
                " ".repeat((inside.width as usize).saturating_sub(used)),
            ));
            let line = Line::from(spans);
            let line = if n == sel {
                th::lift(line)
            } else if self.hover == Some(Hit::Pop(n)) {
                th::hover(line)
            } else {
                line
            };
            f.render_widget(line, r);
        }
        let hint_y = body.bottom().saturating_sub(hints.len() as u16);
        let lines: Vec<Line> = hints
            .iter()
            .map(|t| {
                let (k, rest) = if note {
                    ("", t.as_str())
                } else {
                    t.split_once("  ").unwrap_or(("", t))
                };
                Line::from(vec![
                    Span::styled(k.to_string(), th::SECONDARY.fg().bold()),
                    Span::styled(
                        format!(
                            "{}{}",
                            if k.is_empty() { "" } else { "  " },
                            clip(rest, body.width as usize)
                        ),
                        if note { th::ERROR.fg() } else { th::MUTED.fg() },
                    ),
                ])
            })
            .collect();
        f.render_widget(
            Paragraph::new(lines),
            Rect::new(body.x, hint_y, body.width, hints.len() as u16),
        );
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A repo in a temp folder with a commit on `main` and one more branch.
    pub(in super::super) fn repo(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("rip-chips-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_str().unwrap().to_string();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "t"],
            &["config", "commit.gpgsign", "false"],
            &["commit", "-q", "--allow-empty", "-m", "one"],
            &["branch", "feature"],
        ] {
            git(&d, args).unwrap();
        }
        d
    }

    #[test]
    fn checkout_waits_for_a_clean_tree_and_for_the_threads_running_there() {
        let d = repo("guard");
        assert_eq!(branches(&d).len(), 2);
        assert_eq!(checkout_refusal(&d, &[]), None);
        // A thread in a turn in this folder: refused, however clean the tree is.
        assert!(
            checkout_refusal(&d, &["/elsewhere", &d])
                .unwrap()
                .contains("running")
        );
        assert_eq!(checkout_refusal(&d, &["/elsewhere"]), None);
        // An untracked file is a change too.
        std::fs::write(format!("{d}/new.txt"), "x").unwrap();
        assert!(
            checkout_refusal(&d, &[])
                .unwrap()
                .contains("1 changed path")
        );
        std::fs::remove_file(format!("{d}/new.txt")).unwrap();
        checkout(&d, "feature").unwrap();
        assert_eq!(git(&d, &["branch", "--show-current"]).unwrap(), "feature");
        // Not a repo: refused too, never a checkout.
        assert!(checkout_refusal("/", &[]).is_some());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_new_branch_name_follows_the_rule_of_worktrees() {
        assert!(name_ok("fix-login") && name_ok("v1.2_a"));
        assert!(!name_ok("") && !name_ok("-x") && !name_ok("a/b") && !name_ok("a b"));
    }
}
