//! Drawing: one column from 40 columns / 20 rows up. Hints shrink in steps (`fit`) instead of
//! being cut mid-word.

use super::{
    App, Hit, Import, Item, OrchForm, Overlay, Picker, Screen, complete, logo, tools::short_model,
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph},
};
use rip_proto::{Provider, Role, State, Thread};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The widest the home card gets.
const CARD: u16 = 84;

/// Real things to try, one on the home screen per start.
pub(super) const TIPS: [&str; 6] = [
    "ctrl+t opens every tool call and subagent.",
    "shift+tab walks the permission modes.",
    "/attach <path> adds a file or an image to your message.",
    "paste or drag an image path into the prompt to attach it.",
    "ctrl+s steers a running agent; enter queues your message.",
    "alt+enter adds a new line to the prompt.",
];

/// Where the pieces of Home are (see `App::home_geo`).
pub(super) struct HomeGeo {
    pub header: Rect,
    pub card: Rect,
    pub logo: Rect,
    pub title: Rect,
    /// One row per menu item, in the order of `App::items`.
    pub menu: Vec<Rect>,
    pub tip: Rect,
    pub chips: Rect,
    pub input: Rect,
    pub foot: Rect,
    rows: Vec<String>,
}

/// Where `draw_input` puts `caption`: right-aligned in the bottom border of the box `a`.
fn caption_rect(a: Rect, caption: &str) -> Rect {
    let w = (clip(caption, (a.width as usize).saturating_sub(5)).width() + 2) as u16;
    let w = w.min(a.width.saturating_sub(2));
    Rect::new(
        a.right().saturating_sub(2 + w),
        a.bottom().saturating_sub(1),
        w,
        1,
    )
}

/// Columns kept free left and right of the content.
fn margin(w: u16) -> u16 {
    if w >= 60 { 2 } else { 1 }
}

impl App {
    /// The caption of the prompt cycles the permission mode, which only Claude has.
    fn mode_clickable(&self) -> bool {
        match self.screen {
            Screen::Home => self.claude,
            Screen::Thread => matches!(
                self.cur().map(|t| &t.provider),
                Some(Provider::Claude { .. })
            ),
        }
    }

    /// Make `r` clickable for this frame.
    fn hit(&self, r: Rect, h: Hit) {
        self.hits.borrow_mut().push((r, h));
    }

    pub(super) fn draw(&mut self, f: &mut Frame) {
        self.hits.borrow_mut().clear();
        // Settings is a layer: the screen it was opened from stays visible around it.
        if let Some(Overlay::Settings(s)) =
            self.overlay.take_if(|o| matches!(o, Overlay::Settings(_)))
        {
            match self.screen {
                Screen::Home => self.draw_home(f),
                Screen::Thread => self.draw_thread(f),
            }
            self.hits.borrow_mut().clear();
            self.pop = None;
            super::settings::draw(f, &s, &self.status, &self.hits);
            self.overlay = Some(Overlay::Settings(s));
            return;
        }
        if self.overlay.is_some() {
            self.view_h = f.area().height.saturating_sub(4) as usize;
            return self.draw_overlay(f);
        }
        self.pop = self.popup();
        match self.screen {
            Screen::Home => self.draw_home(f),
            Screen::Thread => self.draw_thread(f),
        }
    }

    // ---- home --------------------------------------------------------------------------

    /// Where everything of Home sits in `area`; `menu` has a one-row `Rect` per item, in the order
    /// of `items()`, for whatever needs to know which row a cell belongs to (mouse clicks).
    pub(super) fn home_geo(&self, area: Rect) -> HomeGeo {
        let m = margin(area.width);
        let inset = Rect::new(
            area.x + m,
            area.y,
            area.width.saturating_sub(2 * m),
            area.height,
        );
        let n = self.items().len() as u16;
        let chips = self.chips_line(inset.width as usize).is_some();
        let input_h = self.input_h(inset.width);
        // Header, tip, chips, prompt and the footer take their rows; the card gets the rest.
        let fixed = 1 + 1 + u16::from(chips) + input_h + 1;
        let avail = area.height.saturating_sub(fixed);
        let cw = area.width.min(CARD);
        let pad = if cw >= CARD { 3 } else { 1 };
        let inner_w = cw.saturating_sub(2 + 2 * pad);
        // The biggest logo that leaves room for the title and the menu (blank rows between them
        // only when there is room for those too).
        let mut h = area.height;
        let (rows, gaps) = loop {
            let rows = logo::rows(inner_w, h);
            let need = |g: u16| 2 + rows.len() as u16 + 1 + n + g;
            if need(2) <= avail || h <= 1 {
                break (rows, 2);
            }
            if need(0) <= avail {
                break (rows, 0);
            }
            h -= 1;
        };
        let card_h = (2 + rows.len() as u16 + 1 + n + gaps).min(avail);
        let [header, _, card, _, tip, chips_a, input, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(card_h),
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Length(u16::from(chips)),
            Constraint::Length(input_h),
            Constraint::Length(1),
        ])
        .areas(area);
        let card = column(card, CARD);
        let content = Rect::new(
            card.x + 1 + pad,
            card.y + 1,
            card.width.saturating_sub(2 + 2 * pad),
            card.height.saturating_sub(2),
        );
        let mut y = content.y;
        let logo = Rect::new(content.x, y, content.width, rows.len() as u16);
        y += logo.height + gaps / 2;
        let title = Rect::new(content.x, y, content.width, 1);
        y += 1 + gaps / 2;
        let menu = (0..n)
            .map(|i| Rect::new(content.x, y + i, content.width, 1))
            .collect();
        HomeGeo {
            header: Rect::new(inset.x, header.y, inset.width, 1),
            card,
            logo,
            title,
            menu,
            tip: Rect::new(inset.x, tip.y, inset.width, 1),
            chips: Rect::new(inset.x, chips_a.y, inset.width, chips_a.height),
            input: Rect::new(inset.x, input.y, inset.width, input.height),
            foot: Rect::new(inset.x, foot.y, inset.width, 1),
            rows,
        }
    }

    fn draw_home(&self, f: &mut Frame) {
        let g = self.home_geo(f.area());
        let items = self.items();
        let running = self
            .threads
            .iter()
            .filter(|t| t.state == State::Running)
            .count();
        let busy = if running > 0 {
            format!("{} {running} running", self.spinner())
        } else {
            String::new()
        };
        f.render_widget(
            self.where_line(
                g.header.width as usize,
                &self.cwd,
                self.branch.as_deref(),
                Span::styled(busy, Style::new().fg(Color::Yellow)),
            ),
            g.header,
        );

        f.render_widget(
            Block::bordered().border_style(Style::new().fg(Color::Magenta).dim()),
            g.card,
        );
        f.render_widget(
            Paragraph::new(logo::lines(
                &g.rows,
                g.logo.width,
                self.t,
                self.anim,
                self.truecolor,
            )),
            g.logo,
        );
        let name = "ripperdoc";
        let version = env!("CARGO_PKG_VERSION");
        let used = name.width() + 1 + version.width();
        f.render_widget(
            Line::from(vec![
                Span::raw(" ".repeat((g.title.width as usize).saturating_sub(used) / 2)),
                Span::styled(name, Style::new().bold()),
                Span::styled(format!(" {version}"), Style::new().dark_gray()),
            ]),
            g.title,
        );
        for (i, r) in g.menu.iter().enumerate() {
            self.hit(*r, Hit::Menu(i));
        }
        let on = self.menu.min(items.len() - 1);
        for (i, (it, r)) in items.iter().zip(&g.menu).enumerate() {
            let (label, key) = item_text(*it);
            let used = 2 + label.chars().count() + key.chars().count();
            let st = if i == on {
                Style::new().fg(Color::Cyan).bold()
            } else {
                Style::new()
            };
            f.render_widget(
                Line::from(vec![
                    Span::styled(format!("{}{label}", if i == on { "▸ " } else { "  " }), st),
                    Span::raw(" ".repeat((r.width as usize).saturating_sub(used).max(1))),
                    Span::styled(key, Style::new().dark_gray()),
                ]),
                *r,
            );
        }

        let tip = TIPS[std::process::id() as usize % TIPS.len()];
        f.render_widget(
            Line::from(vec![
                Span::styled("Tip: ", Style::new().bold().dark_gray()),
                Span::styled(
                    clip(tip, (g.tip.width as usize).saturating_sub(5)),
                    Style::new().dark_gray(),
                ),
            ]),
            g.tip,
        );
        if let Some(c) = self.chips_line(g.chips.width as usize) {
            f.render_widget(c, g.chips);
        }
        let caption = if self.claude {
            let model = self
                .default_model
                .as_deref()
                .map_or("default".into(), short_model);
            format!("claude · {model} · {}", self.mode)
        } else {
            "grok · acp".into()
        };
        self.draw_input(f, g.input, "Ask anything…", &caption);
        self.hit(g.input, Hit::Input);
        if self.mode_clickable() {
            self.hit(caption_rect(g.input, &caption), Hit::Mode);
        }
        complete::draw(f, g.input, self.pop.as_ref());

        let w = g.foot.width as usize;
        let right = if !self.connected {
            Some(Span::styled("● disconnected", Style::new().red().bold()))
        } else if w >= 60 {
            Some(Span::styled("● connected", Style::new().green().dim()))
        } else {
            None
        };
        let room = w.saturating_sub(right.as_ref().map_or(0, Span::width) + 1);
        let left = if !self.status.is_empty() {
            Line::styled(clip(&self.status, room), Style::new().red())
        } else if let Some(n) = self.drain {
            Line::styled(clip(&reloading(n), room), Style::new().yellow())
        } else if self.claude {
            hints(
                &[
                    ("Shift+Tab", "mode"),
                    ("Ctrl+p", "provider"),
                    ("Ctrl+q", "quit"),
                ],
                room,
            )
        } else {
            hints(&[("Ctrl+p", "provider"), ("Ctrl+q", "quit")], room)
        };
        f.render_widget(spread(left.spans, right.into_iter().collect(), w), g.foot);
    }

    /// `⎇ main ~/.t/projects/ripperdoc-tui` with `right` flush against the right edge.
    fn where_line(
        &self,
        w: usize,
        cwd: &str,
        branch: Option<&str>,
        right: Span<'static>,
    ) -> Line<'static> {
        // The branch is kept (cut when very long), then the folder gets what the right side leaves
        // it; a folder that would shrink to nothing gives way to the right side, and that to it.
        let branch = branch.map_or(String::new(), |b| format!("{} ", clip(b, w / 2)));
        let head = if branch.is_empty() {
            0
        } else {
            2 + branch.width()
        };
        let mut right = right;
        let mut room = w.saturating_sub(head + right.width() + 1);
        if room < 10 {
            right = Span::raw("");
            room = w.saturating_sub(head);
        }
        let path = if room < 10 {
            String::new()
        } else {
            short_path(cwd, room)
        };
        let mut left = vec![];
        if !branch.is_empty() {
            left.push(Span::styled("⎇ ", Style::new().fg(Color::Magenta)));
            left.push(Span::styled(branch, Style::new().fg(Color::Magenta).bold()));
        }
        left.push(Span::styled(path, Style::new().dark_gray()));
        spread(left, vec![right], w)
    }

    /// Rows of the prompt text at a box `box_w` wide (border and `❯ ` taken off), newlines kept.
    fn input_rows(&self, box_w: u16) -> Vec<String> {
        let mut lines = vec![];
        wrap(
            &mut lines,
            &self.input,
            (box_w as usize).saturating_sub(5).max(1),
            Style::new(),
            "",
        );
        lines.iter().map(ToString::to_string).collect()
    }

    /// The prompt grows with its text up to six rows, then shows its last six.
    fn input_h(&self, box_w: u16) -> u16 {
        self.input_rows(box_w).len().clamp(1, 6) as u16 + 2
    }

    /// `[img: name]` for every image that goes with the next message.
    fn chips_line(&self, w: usize) -> Option<Line<'static>> {
        let names: Vec<String> = self
            .split_input()
            .1
            .iter()
            .map(|p| {
                let n = p
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                format!("[img: {n}]")
            })
            .collect();
        if names.is_empty() {
            return None;
        }
        let hint = " ctrl+x remove";
        let text = names.join(" ");
        let room = w.saturating_sub(hint.chars().count());
        Some(Line::from(vec![
            Span::styled(
                clip(&text, w.max(1)),
                Style::new().fg(Color::Magenta).bold(),
            ),
            Span::styled(
                if text.chars().count() <= room {
                    hint
                } else {
                    ""
                },
                Style::new().dark_gray(),
            ),
        ]))
    }

    /// The prompt box, its caption in the bottom border; a long text wraps and its tail stays in
    /// view, where typing happens.
    fn draw_input(&self, f: &mut Frame, a: Rect, placeholder: &str, caption: &str) {
        let room = (a.width as usize).saturating_sub(5);
        let rows = self.input_rows(a.width);
        let inner = (a.height as usize).saturating_sub(2).max(1);
        let hidden = rows.len().saturating_sub(inner);
        let prompt = |i: usize| {
            if i == 0 {
                Span::styled(" ❱ ", Style::new().fg(Color::Cyan).bold())
            } else {
                Span::raw("   ")
            }
        };
        let lines: Vec<Line> = if rows.is_empty() {
            vec![Line::from(vec![
                prompt(0),
                Span::styled(clip(placeholder, room), Style::new().dark_gray()),
            ])]
        } else {
            rows[hidden..]
                .iter()
                .enumerate()
                .map(|(i, r)| Line::from(vec![prompt(hidden + i), Span::raw(r.clone())]))
                .collect()
        };
        let (last, row) = (
            rows.last().map_or(0, |r| r.chars().count()),
            lines.len().saturating_sub(1),
        );
        let edge = Style::new().fg(Color::Cyan);
        let caption = Line::from(vec![
            Span::styled(
                format!(" {} ", clip(caption, (a.width as usize).saturating_sub(5))),
                Style::new().dark_gray(),
            ),
            Span::styled("─", edge),
        ])
        .right_aligned();
        f.render_widget(
            Paragraph::new(lines).block(Block::bordered().border_style(edge).title_bottom(caption)),
            a,
        );
        f.set_cursor_position((
            a.x + 4 + last.min(room.saturating_sub(1)) as u16,
            a.y + 1 + row as u16,
        ));
    }

    /// `claude · acceptEdits` for a thread (Home has its own for the next one).
    fn thread_mode(&self) -> String {
        match self.cur().map(|t| &t.provider) {
            Some(Provider::Claude { permission_mode }) => {
                // Before its first turn a thread has no model of its own: it will get the default.
                let model = self
                    .cur()
                    .and_then(|t| t.model.as_ref())
                    .or(self.default_model.as_ref())
                    .map_or("default".into(), |m| short_model(m));
                format!(
                    "claude · {model} · {}",
                    permission_mode.as_deref().unwrap_or("default")
                )
            }
            Some(p @ Provider::Acp { .. }) => {
                let name = provider_name(p);
                // `grok · grok-4.7` says the name twice.
                let model = self
                    .cur()
                    .and_then(|t| t.model.as_deref())
                    .map(|m| m.strip_prefix(&format!("{name}-")).unwrap_or(m).to_string());
                match model {
                    Some(m) => format!("{name} · {m} · acp"),
                    None => format!("{name} · acp"),
                }
            }
            None => String::new(),
        }
    }

    // ---- thread view -------------------------------------------------------------------

    fn draw_thread(&mut self, f: &mut Frame) {
        let full = f.area();
        let m = margin(full.width);
        let area = Rect::new(
            full.x + m,
            full.y,
            full.width.saturating_sub(2 * m),
            full.height,
        );
        let pend: Vec<String> = self
            .pending()
            .iter()
            .map(|e| approval_what(&e.payload))
            .collect();
        let sel = self.req.min(pend.len().saturating_sub(1));
        let shown = pend.len().min(if area.height >= 24 { 4 } else { 2 });
        let chips = self.chips_line(area.width as usize);
        let working = self.activity_line(area.width as usize);
        let agents = self.agents_running();
        let queued = self.queue_line(area.width as usize);
        // The row is there while the view is off the bottom (decided before the lines are laid out,
        // so it is blank for the moment a short transcript clamps the offset back to 0).
        let off_bottom = self.scroll > 0;
        // Room to breathe under the header, when the screen has some.
        let [
            head,
            _,
            chat,
            pos,
            agents_a,
            work,
            waiting,
            queue_a,
            chips_a,
            input,
            foot,
        ] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(u16::from(area.height >= 24)),
            Constraint::Fill(1),
            Constraint::Length(u16::from(off_bottom)),
            Constraint::Length(u16::from(agents > 0)),
            Constraint::Length(u16::from(working.is_some())),
            Constraint::Length(if pend.is_empty() { 0 } else { 1 + shown as u16 }),
            Constraint::Length(u16::from(queued.is_some())),
            Constraint::Length(u16::from(chips.is_some())),
            Constraint::Length(self.input_h(area.width)),
            Constraint::Length(1),
        ])
        .areas(area);

        f.render_widget(self.header(area.width as usize), head);

        let lines = self.chat_lines(chat.width as usize, chat.height as usize);
        // A tool group or subagent line (not one of its children, which are indented) folds or
        // opens all of them, like ctrl+t.
        for (i, l) in lines.iter().enumerate() {
            if super::chat::is_fold_line(l) {
                self.hit(
                    Rect::new(chat.x, chat.y + i as u16, chat.width, 1),
                    Hit::Tools,
                );
            }
        }
        f.render_widget(Paragraph::new(lines), chat);
        if off_bottom && self.scroll > 0 {
            let new = self.anchor.1.saturating_sub(self.bottom);
            let text = if new > 0 {
                format!(" ↓ {new} new · ctrl+e")
            } else {
                " ↓ ctrl+e bottom".into()
            };
            f.render_widget(
                Line::styled(
                    clip(&text, pos.width as usize),
                    Style::new().fg(Color::Black).bg(Color::Cyan),
                ),
                pos,
            );
        }
        if agents > 0 {
            let text = format!(
                "⧉ {agents} agent{} running",
                if agents == 1 { "" } else { "s" }
            );
            f.render_widget(
                Line::styled(
                    clip(&text, agents_a.width as usize),
                    Style::new().fg(Color::Cyan),
                ),
                agents_a,
            );
        }
        if let Some(line) = working {
            f.render_widget(line, work);
        }
        if let Some(line) = queued {
            f.render_widget(line, queue_a);
        }

        if !pend.is_empty() {
            let w = waiting.width as usize;
            let title = format!(" approvals {}/{} ", sel + 1, pend.len());
            let room = w.saturating_sub(title.width() + 1);
            let (allow, deny) = if " ✓ allow a ".width() + 1 + " ✕ deny d ".width() <= room {
                (" ✓ allow a ", " ✕ deny d ")
            } else {
                (" ✓ a ", " ✕ d ")
            };
            let rest = room.saturating_sub(allow.width() + deny.width());
            let pick = if pend.len() > 1 {
                fit(&[" · [ ] pick", " [ ]", ""], rest)
            } else {
                String::new()
            };
            let bar = Style::new().fg(Color::Black).bg(Color::Yellow).bold();
            let button = |c| Style::new().fg(Color::Black).bg(c).bold();
            let x = waiting.x + title.width() as u16;
            self.hit(Rect::new(x, waiting.y, allow.width() as u16, 1), Hit::Allow);
            self.hit(
                Rect::new(
                    x + allow.width() as u16 + 1,
                    waiting.y,
                    deny.width() as u16,
                    1,
                ),
                Hit::Deny,
            );
            let mut lines = vec![
                Line::from(vec![
                    Span::raw(title),
                    Span::styled(allow, button(Color::Green)),
                    Span::raw(" "),
                    Span::styled(deny, button(Color::Red)),
                    Span::raw(pick.clone()),
                    // The bar runs the width of the transcript, like the rest of the layer.
                    Span::raw(" ".repeat(rest.saturating_sub(pick.width()))),
                ])
                .style(bar),
            ];
            // The window that keeps the picked request in view.
            let first = (sel + 1).saturating_sub(shown);
            for i in first..(first + shown).min(pend.len()) {
                self.hit(
                    Rect::new(
                        waiting.x,
                        waiting.y + 1 + (i - first) as u16,
                        waiting.width,
                        1,
                    ),
                    Hit::Approval(i),
                );
            }
            lines.extend(
                pend.iter()
                    .enumerate()
                    .skip(first)
                    .take(shown)
                    .map(|(i, what)| {
                        let st = if i == sel {
                            Style::new().fg(Color::Yellow).bold()
                        } else {
                            Style::new().fg(Color::Yellow).dim()
                        };
                        Line::styled(
                            clip(&format!("{} {what}", if i == sel { "▸" } else { " " }), w),
                            st,
                        )
                    }),
            );
            f.render_widget(Paragraph::new(lines), waiting);
        }

        if let Some(c) = chips {
            f.render_widget(c, chips_a);
        }
        let caption = self.thread_mode();
        self.draw_input(
            f,
            input,
            if pend.is_empty() {
                "message"
            } else {
                "a allow · d deny"
            },
            &caption,
        );
        self.hit(input, Hit::Input);
        if self.mode_clickable() {
            self.hit(caption_rect(input, &caption), Hit::Mode);
        }
        complete::draw(f, input, self.pop.as_ref());

        let w = area.width as usize;
        let line = if !self.connected {
            Line::styled(
                fit(&["disconnected: reconnecting to ripd…", "disconnected"], w),
                Style::new().red().bold(),
            )
        } else if !self.status.is_empty() {
            Line::styled(clip(&self.status, w), Style::new().red())
        } else if let Some(n) = self.drain {
            Line::styled(clip(&reloading(n), w), Style::new().yellow())
        } else if self.armed {
            Line::styled(
                fit(&["esc again to stop the agent", "esc again to stop"], w),
                Style::new().yellow().bold(),
            )
        } else {
            let mouse = if self.mouse { "mouse:on" } else { "mouse:off" };
            let busy = self.current.as_deref().is_some_and(|id| self.busy(id));
            let claude = matches!(
                self.cur().map(|t| &t.provider),
                Some(Provider::Claude { .. })
            );
            let mut items: Vec<(&str, &str)> = if !pend.is_empty() {
                vec![
                    ("a", "allow"),
                    ("d", "deny"),
                    ("[ ]", "pick"),
                    ("Esc", "home"),
                ]
            } else if busy {
                vec![
                    ("Ctrl+c", "stop"),
                    ("Ctrl+s", "steer"),
                    ("Enter", self.enter_mode()),
                ]
            } else {
                vec![("Esc", "home")]
            };
            if pend.is_empty() {
                items.push(("Ctrl+t", "tools"));
                // The mouse switch matters most on a phone, where touch scrolling needs it.
                if !busy {
                    items.push(("Ctrl+g", mouse));
                }
                if claude {
                    items.push(("Shift+Tab", "mode"));
                }
                if !busy {
                    items.extend([("Ctrl+r", "threads"), ("↑↓", "scroll")]);
                }
            }
            items.push(("Ctrl+q", "quit"));
            hints(&items, w)
        };
        f.render_widget(line, foot);
    }

    /// `⏳ queued (2): first words…` above the prompt; a held queue says how to go on.
    fn queue_line(&self, w: usize) -> Option<Line<'static>> {
        let q = self.queue.get(self.current.as_ref()?)?;
        let first = q.items.first()?;
        let n = q.items.len();
        let one = first.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if q.paused {
            let head = format!("⏸ queue paused ({n}) — Enter to resume");
            return Some(Line::styled(
                clip(&head, w),
                Style::new().fg(Color::Yellow).bold(),
            ));
        }
        let head = format!("⏳ queued ({n}): ");
        let hint = " · ctrl+x";
        let room = w.saturating_sub(head.width());
        let (text, hint) = if one.width() + hint.width() <= room {
            (one, hint)
        } else {
            (clip(&one, room), "")
        };
        Some(Line::from(vec![
            Span::styled(head, Style::new().fg(Color::Yellow)),
            Span::styled(text, Style::new().fg(Color::Yellow).dim()),
            Span::styled(hint, Style::new().dark_gray()),
        ]))
    }

    /// `⎇ main ~/.t/projects/rip` left, the thread's title right (there is no context usage to
    /// show: ripd does not report any).
    fn header(&self, w: usize) -> Line<'static> {
        let Some(id) = &self.current else {
            return Line::default();
        };
        let Some(t) = self.cur() else {
            return Line::styled(
                format!("{} …", &id[..8.min(id.len())]),
                Style::new().dark_gray(),
            );
        };
        let role = match t.role {
            Role::Plain => "",
            Role::Coordinator { .. } => "C · ",
            Role::Worker { .. } => "W · ",
        };
        let branch = t
            .worktree
            .as_ref()
            .map(|x| x.branch.clone())
            .or_else(|| self.branch.clone().filter(|_| t.cwd == self.cwd));
        let label = self.label(t);
        let title = clip(&format!("{role}{label}"), (w / 3).max(8));
        self.where_line(
            w,
            &t.cwd,
            branch.as_deref(),
            Span::styled(title, Style::new().dark_gray()),
        )
    }

    // ---- overlays ----------------------------------------------------------------------

    fn draw_overlay(&self, f: &mut Frame) {
        let area = f.area();
        f.render_widget(Clear, area);
        let [head, body, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let w = area.width as usize;
        let hints: &[&str] = match &self.overlay {
            Some(Overlay::Picker(p)) => {
                self.draw_picker(f, p, head, body);
                &[
                    "type to filter · ↑↓ select · enter open · esc close",
                    "↑↓ select · enter open · esc close",
                    "enter open · esc close",
                ]
            }
            Some(Overlay::Import(m)) => {
                self.draw_import(f, m, head, body);
                &[
                    "space mark · a all · enter import · esc close",
                    "space mark · a all · enter · esc",
                    "space · a all · enter · esc",
                ]
            }
            Some(Overlay::Orch(o)) => {
                self.draw_orch(f, o, head, body);
                &[
                    "tab field · enter start · esc cancel",
                    "tab · enter start · esc",
                ]
            }
            Some(Overlay::Settings(_)) | None => &[],
        };
        let line = if self.status.is_empty() {
            Line::styled(format!(" {}", fit(hints, w - 1)), Style::new().dark_gray())
        } else {
            Line::styled(
                format!(" {}", clip(&self.status, w - 1)),
                Style::new().red(),
            )
        };
        f.render_widget(line, foot);
    }

    fn draw_picker(&self, f: &mut Frame, p: &Picker, head: Rect, body: Rect) {
        let w = body.width as usize;
        let rows = self.picked(&p.filter);
        f.render_widget(bar("Resume", &format!("{} threads", rows.len()), w), head);
        let [filter_a, list_a] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(body);
        let room = w.saturating_sub(3);
        let n = p.filter.chars().count();
        let shown: String = p.filter.chars().skip(n.saturating_sub(room)).collect();
        f.render_widget(
            Line::from(vec![
                Span::styled(" /", Style::new().fg(Color::Cyan).bold()),
                if p.filter.is_empty() {
                    Span::styled(" filter", Style::new().dark_gray())
                } else {
                    Span::raw(format!(" {shown}"))
                },
            ]),
            filter_a,
        );
        f.set_cursor_position((filter_a.x + 3 + shown.chars().count() as u16, filter_a.y));
        if rows.is_empty() {
            f.render_widget(
                Line::styled(" no matching threads", Style::new().dark_gray()),
                list_a,
            );
            return;
        }
        let h = list_a.height as usize;
        let sel = p.sel.min(rows.len() - 1);
        let first = (sel + 1).saturating_sub(h);
        let lines: Vec<Line> = rows
            .iter()
            .enumerate()
            .skip(first)
            .take(h)
            .map(|(i, t)| {
                let at = list_a.y + (i - first) as u16;
                self.hit(Rect::new(list_a.x, at, list_a.width, 1), Hit::Pick(i));
                self.picker_row(t, i == sel, w)
            })
            .collect();
        f.render_widget(Paragraph::new(lines), list_a);
    }

    /// `▸ ● claude  title            t3 5m`, workers indented under their coordinator.
    fn picker_row(&self, t: &Thread, on: bool, w: usize) -> Line<'static> {
        let (state, glyph, color) = state_style(t.state);
        let glyph = if t.state == State::Running {
            self.spinner()
        } else {
            glyph
        };
        let role = match t.role {
            Role::Plain => "",
            Role::Coordinator { .. } => "C ",
            Role::Worker { .. } => "  W ",
        };
        let last = Some(t.updated_at)
            .filter(|ts| *ts > 0)
            .or_else(|| self.events.get(&t.id).and_then(|e| e.last()).map(|e| e.ts));
        let tail = format!(
            "{}{}",
            if t.imported_from.is_some() { " t3" } else { "" },
            last.map_or(String::new(), |ts| format!(" {}", age(ts)))
        );
        let head = format!("{}{role}", if on { "▸ " } else { "  " });
        let prov = provider_name(&t.provider);
        // Wide terminals also spell the state out.
        let word = if w >= 70 {
            format!(" {state:<8}")
        } else {
            String::new()
        };
        let fixed = head.chars().count() + 2 + prov.chars().count() + 1 + word.chars().count();
        let room = w.saturating_sub(fixed + tail.chars().count() + 1);
        let label = clip(&self.label(t), room);
        let pad = " ".repeat(room.saturating_sub(label.chars().count()) + 1);
        let line = Line::from(vec![
            Span::raw(head),
            Span::styled(format!("{glyph} "), Style::new().fg(color)),
            Span::styled(prov, Style::new().dark_gray()),
            Span::styled(word, Style::new().fg(color)),
            Span::raw(format!(" {label}{pad}")),
            Span::styled(tail, Style::new().dark_gray()),
        ]);
        if on {
            line.style(Style::new().add_modifier(Modifier::REVERSED))
        } else {
            line
        }
    }

    fn draw_import(&self, f: &mut Frame, m: &Import, head: Rect, body: Rect) {
        let w = body.width as usize;
        f.render_widget(
            bar(
                "Import from T3 Code",
                &format!("{} selected", m.marked.len()),
                w,
            ),
            head,
        );
        // Two lines per thread.
        let per = (body.height as usize / 2).max(1);
        let sel = m.sel.min(self.t3.len().saturating_sub(1));
        let first = (sel + 1).saturating_sub(per);
        let mut lines: Vec<Line> = vec![];
        for (i, t) in self.t3.iter().enumerate().skip(first).take(per) {
            let at = body.y + 2 * (i - first) as u16;
            self.hit(Rect::new(body.x, at, body.width, 2), Hit::Import(i));
            let done = t.imported_thread.is_some();
            let mark = if done {
                "[✓]"
            } else if m.marked.contains(&t.t3_thread_id) {
                "[x]"
            } else {
                "[ ]"
            };
            let state = if done {
                "imported"
            } else if t.resumable {
                "resumable"
            } else {
                "history only"
            };
            let arch = if t.archived { " · archived" } else { "" };
            let prov = t.provider.trim_end_matches("Agent");
            let date = t.updated_at.get(5..10).unwrap_or("");
            let tiers = [
                format!("{prov} · {} msgs · {date} · {state}{arch}", t.message_count),
                format!("{prov} · {} msgs · {state}{arch}", t.message_count),
                format!("{} msgs · {state}{arch}", t.message_count),
            ];
            let two = [
                format!(
                    "{}{mark} {}",
                    if i == sel { "▸ " } else { "  " },
                    clip(&t.title, w.saturating_sub(7))
                ),
                format!("      {}", fit(&tiers, w.saturating_sub(6))),
            ];
            let st = match (done, i == sel) {
                (_, true) => Style::new().add_modifier(Modifier::REVERSED),
                (true, _) => Style::new().dark_gray(),
                _ => Style::new(),
            };
            lines.extend(two.into_iter().map(|s| Line::styled(s, st)));
        }
        f.render_widget(Paragraph::new(lines), body);
    }

    fn draw_orch(&self, f: &mut Frame, o: &OrchForm, head: Rect, body: Rect) {
        let w = body.width as usize;
        f.render_widget(bar("Orchestrate", "coordinator thread", w), head);
        let row = |i: usize, label: &str, val: &str| {
            let s = if i == o.field {
                Style::new().fg(Color::Cyan)
            } else {
                Style::new()
            };
            let room = w.saturating_sub(11);
            let n = val.chars().count();
            let val: String = val.chars().skip(n.saturating_sub(room)).collect();
            Line::from(vec![
                Span::styled(format!(" {label:<9}"), s.bold()),
                Span::styled(val, s),
            ])
        };
        let lines = vec![
            Line::styled(
                format!(" in {}", short_path(&self.cwd, w.saturating_sub(4))),
                Style::new().dark_gray(),
            ),
            Line::default(),
            row(0, "slug", &o.slug),
            row(
                1,
                "provider",
                if o.claude { "< claude >" } else { "< grok >" },
            ),
            row(2, "prompt", &o.prompt),
            Line::default(),
            Line::styled(
                format!(
                    " {}",
                    fit(
                        &[
                            "one coordinator per slug · ctrl+p provider",
                            "ctrl+p provider"
                        ],
                        w.saturating_sub(1)
                    )
                ),
                Style::new().dark_gray(),
            ),
        ];
        f.render_widget(Paragraph::new(lines), body);
        let text = [o.slug.as_str(), "", o.prompt.as_str()][o.field];
        if o.field != 1 {
            let room = w.saturating_sub(11);
            f.set_cursor_position((
                body.x + 10 + text.chars().count().min(room) as u16,
                body.y + 2 + o.field as u16,
            ));
        }
    }
}

// ---- helpers -----------------------------------------------------------------------------

/// The footer while ripd waits for turns to end before it restarts.
fn reloading(turns: u64) -> String {
    match turns {
        0 => "reloading ripd…".into(),
        1 => "reloading after 1 turn…".into(),
        n => format!("reloading after {n} turns…"),
    }
}

fn item_text(it: Item) -> (String, &'static str) {
    match it {
        Item::New => ("New thread".into(), "ctrl+n"),
        Item::Resume => ("Resume".into(), "ctrl+r"),
        Item::Orch => ("Orchestrate".into(), "ctrl+o"),
        Item::Import(n) => (format!("Import from T3 Code ({n})"), "ctrl+t"),
        Item::Quit => ("Quit".into(), "ctrl+q"),
    }
}

/// `a` centred in at most `max` columns.
fn column(a: Rect, max: u16) -> Rect {
    let w = a.width.min(max);
    Rect::new(a.x + (a.width - w) / 2, a.y, w, a.height)
}

/// The longest option that fits in `w` columns; when none does, the last one clipped.
pub(super) fn fit<S: AsRef<str>>(opts: &[S], w: usize) -> String {
    opts.iter()
        .map(AsRef::as_ref)
        .find(|o| o.chars().count() <= w)
        .map_or_else(
            || clip(opts.last().map_or("", AsRef::as_ref), w),
            String::from,
        )
}

/// `Esc:home │ Ctrl+t:tools`: bold key, dim description, as many leading items as fit in `w`.
pub(super) fn hints(items: &[(&str, &str)], w: usize) -> Line<'static> {
    let mut spans = vec![];
    let mut used = 0;
    for (i, (k, d)) in items.iter().enumerate() {
        let sep = if i > 0 { " │ " } else { "" };
        let need = sep.width() + k.width() + 1 + d.width();
        if used + need > w {
            break;
        }
        if i > 0 {
            spans.push(Span::styled(sep, Style::new().dark_gray().dim()));
        }
        spans.push(Span::styled(k.to_string(), Style::new().bold()));
        spans.push(Span::styled(format!(":{d}"), Style::new().dark_gray()));
        used += need;
    }
    Line::from(spans)
}

/// `left`, then `right` flush against the right edge.
fn spread<'a>(mut left: Vec<Span<'a>>, right: Vec<Span<'a>>, w: usize) -> Line<'a> {
    let l: usize = left.iter().map(Span::width).sum();
    let r: usize = right.iter().map(Span::width).sum();
    left.push(Span::raw(" ".repeat(w.saturating_sub(l + r).max(1))));
    left.extend(right);
    Line::from(left)
}

fn bar(title: &str, right: &str, w: usize) -> Line<'static> {
    let room = w.saturating_sub(title.chars().count() + 3);
    Line::from(vec![
        Span::styled(
            format!(" {title} "),
            Style::new().fg(Color::Black).bg(Color::Cyan).bold(),
        ),
        Span::styled(format!(" {}", clip(right, room)), Style::new().dark_gray()),
    ])
}

pub(super) fn state_style(s: State) -> (&'static str, &'static str, Color) {
    match s {
        State::Idle => ("idle", "●", Color::Green),
        State::Running => ("running", "◉", Color::Yellow),
        State::AwaitingApproval => ("approval", "◆", Color::Magenta),
        State::Failed => ("failed", "✕", Color::Red),
    }
}

pub(super) fn provider_name(p: &Provider) -> String {
    match p {
        Provider::Claude { .. } => "claude".into(),
        Provider::Acp { command } => command
            .first()
            .map_or("acp".into(), |c| c.rsplit('/').next().unwrap_or(c).into()),
    }
}

/// Time since `ts` (unix ms) as `now`, `5m`, `3h`, `2d`.
fn age(ts: i64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let s = ((now - ts) / 1000).max(0);
    match s {
        0..60 => "now".into(),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

/// `$HOME` as `~`; when still longer than `max`, leading directories shrink to their first
/// letter one by one (`~/.t/projects/ripperdoc-tui`), then the head is cut.
pub(super) fn short_path(p: &str, max: usize) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let p = match p.strip_prefix(&home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => p.to_string(),
    };
    let mut parts: Vec<String> = p.split('/').map(String::from).collect();
    for i in 0..parts.len().saturating_sub(1) {
        if parts.join("/").chars().count() <= max {
            break;
        }
        if !parts[i].is_empty() && parts[i] != "~" {
            let keep = if parts[i].starts_with('.') { 2 } else { 1 };
            parts[i] = parts[i].chars().take(keep).collect();
        }
    }
    let s = parts.join("/");
    let n = s.chars().count();
    if n <= max {
        s
    } else {
        format!(
            "…{}",
            s.chars()
                .skip(n - max.saturating_sub(1))
                .collect::<String>()
        )
    }
}

pub(super) fn approval_what(p: &Value) -> String {
    let tc = &p["tool_call"];
    format!("{} {}", flat(&tc["title"]), brief(&tc["rawInput"])).replace('\n', " ")
}

pub(super) fn options(o: &Value) -> String {
    o.as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x["name"].as_str())
        .collect::<Vec<_>>()
        .join(" / ")
}

/// Word-wrap at `w` columns, keeping the message's own newlines and indentation; `first` leads
/// the first row and the rest are indented by its width. Words longer than a row are split.
pub(super) fn wrap(out: &mut Vec<Line<'static>>, text: &str, w: usize, style: Style, first: &str) {
    if text.is_empty() {
        return;
    }
    let pad = first.chars().count();
    let room = w.saturating_sub(pad).max(1);
    let mut lead = first.to_string();
    for para in text.replace('\t', "    ").split('\n') {
        for row in fold(para, room) {
            out.push(Line::styled(format!("{lead}{row}"), style));
            lead = " ".repeat(pad);
        }
    }
}

fn fold(para: &str, room: usize) -> Vec<String> {
    let body = para.trim_start_matches(' ');
    let ind = (para.len() - body.len()).min(room / 2);
    let blank = || " ".repeat(ind);
    let (mut rows, mut cur, mut n, mut fresh) = (vec![], blank(), ind, true);
    for word in body.split(' ') {
        let wl = word.chars().count();
        if !fresh && n + 1 + wl > room {
            rows.push(std::mem::replace(&mut cur, blank()));
            (n, fresh) = (ind, true);
        }
        if !fresh {
            cur.push(' ');
            n += 1;
        }
        for ch in word.chars() {
            if n >= room {
                rows.push(std::mem::replace(&mut cur, blank()));
                n = ind;
            }
            cur.push(ch);
            n += 1;
        }
        fresh = false;
    }
    rows.push(cur);
    rows
}

pub(crate) fn clip(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_string();
    }
    let (mut out, mut n) = (String::new(), 0);
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if n + cw + 1 > w {
            break;
        }
        out.push(c);
        n += cw;
    }
    out.push('…');
    out
}

/// Text of a payload value: plain strings, ACP/Claude content blocks, else compact JSON.
pub(super) fn flat(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(flat).collect::<Vec<_>>().join(" "),
        Value::Object(o) => o
            .get("text")
            .or_else(|| o.get("content"))
            .map_or_else(|| v.to_string(), flat),
        _ => v.to_string(),
    }
}

/// One-line summary of a tool input: its command or path when it has one.
pub(super) fn brief(input: &Value) -> String {
    ["command", "file_path", "path", "pattern", "url"]
        .iter()
        .find_map(|k| input[k].as_str())
        .map_or_else(|| flat(input), String::from)
}
