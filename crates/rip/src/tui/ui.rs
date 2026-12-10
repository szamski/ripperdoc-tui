//! Drawing: one column from 40 columns / 20 rows up. Hints shrink in steps (`fit`) instead of
//! being cut mid-word.

use super::{
    App, Choice, Hit, Import, Item, Overlay, Picker, Screen, approval, chips, complete,
    icons::{Icon, icon},
    keys,
    layout::{self, pad_x},
    logo, theme as th,
};
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};
use rip_proto::{EventKind, Limit, Provider, Role, State, Thread};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Home: the logo and the tagline centred at the top of the card, the menu (START) and the recent
/// threads side by side under them from this many columns of content (stacked below). The two
/// columns share one row grid: the header on one row, then one row per item in both (spacing after
/// grok-build `welcome/hero_box.rs`, Apache-2.0).
const COLS_MIN: u16 = 68;
/// The menu's own width at least, and the recent threads' at most, and what is between them.
const LEFT_MIN: u16 = 28;
const RIGHT_MAX: u16 = 64;
const COL_GAP: u16 = 5;
/// The recent threads need this much to be side by side at all.
const RIGHT_MIN: u16 = 30;
/// The widest the logo gets (`logo::pick` makes 116 columns of it from 120).
const LOGO_W: u16 = 120;

/// The logo of Home: the largest rendition that fits, or none when not even one row does.
pub(super) enum Mark {
    None,
    Art(std::sync::Arc<logo::Art>),
}

impl Mark {
    fn pick(w: u16, rows: u16) -> Self {
        if rows == 0 {
            Mark::None
        } else {
            Mark::Art(logo::pick(w.min(LOGO_W), rows))
        }
    }

    fn size(&self) -> (u16, u16) {
        match self {
            Mark::None => (0, 0),
            Mark::Art(a) => (a.w as u16, a.h as u16),
        }
    }
}

/// The one-time line of a first run, in the longest wording that fits `width` (the commands in the
/// accent colour). Esc or a click on it dismisses it.
fn first_run_hint(width: usize) -> Line<'static> {
    const WORDINGS: [&[(&str, bool)]; 3] = [
        &[
            ("New here? ", false),
            ("rip setup skill", true),
            (" installs a guided setup · ", false),
            ("rip doctor", true),
            (" checks your install  (esc hides)", false),
        ],
        &[
            ("New here? ", false),
            ("rip setup skill", true),
            (" · ", false),
            ("rip doctor", true),
        ],
        &[
            ("rip setup skill", true),
            (" · ", false),
            ("rip doctor", true),
        ],
    ];
    let len = |w: &[(&str, bool)]| w.iter().map(|(t, _)| t.width()).sum::<usize>();
    let w = WORDINGS
        .iter()
        .find(|w| len(w) <= width)
        .unwrap_or(&WORDINGS[2]);
    let mut room = width;
    let mut spans = vec![];
    for (t, cmd) in *w {
        let t = clip(t, room);
        room -= t.width();
        let style = if *cmd {
            th::ACCENT.fg()
        } else {
            th::MUTED.fg()
        };
        spans.push(Span::styled(t, style));
    }
    Line::from(spans)
}

/// Where the pieces of Home are (see `App::home_geo`).
pub(super) struct HomeGeo {
    pub logo: Rect,
    pub tagline: Rect,
    /// The `START` label above the menu (empty when the recent threads are under the menu).
    pub menu_title: Rect,
    /// One row per menu item, in the order of `App::items`.
    pub menu: Vec<Rect>,
    /// The title row of the right column and one one-row rect per thread of `App::recent` (none
    /// when there is no room or no thread; side by side the title is there for the empty state
    /// too, which draws under it).
    pub recent_title: Rect,
    pub recent: Vec<Rect>,
    pub tip: Rect,
    pub chips: Rect,
    /// The row of the where-chips, over the prompt.
    pub where_row: Rect,
    pub input: Rect,
    pub foot: Rect,
    pub mark: Mark,
}

/// Where `draw_input` puts `caption`: right-aligned in the bottom border of the box `a`.
/// A chip of a header line: its rank (0 goes last when the line is short), the text, and what a
/// click on it does.
/// Between two chips of a header line.
const CHIP_GAP: &str = "   ";

type Chip = (u8, Vec<Span<'static>>, Option<Hit>);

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

/// The least height that has the header row and its rule.
pub(super) const HEAD_MIN: u16 = 8;

/// Where `draw_input` puts the caption of a thread inside the box `a`: the end of its first row,
/// two columns before the border.
fn inline_rect(a: Rect, caption: &str) -> Rect {
    let w = caption.width() as u16;
    Rect::new(a.right().saturating_sub(3 + w), a.y + 1, w, 1)
}

/// The name at the head of the header, as the landing page writes it; a phone keeps the short one
/// so its chips fit.
fn brand(w: usize) -> &'static str {
    if w < 60 { "RIP" } else { "RIPPERDOC" }
}

/// Columns kept free left and right of the content.
pub(super) fn margin(w: u16) -> u16 {
    pad_x(w)
}

/// A rounded frame painted by hand in `a`, `st` its style.
fn paint_box(buf: &mut Buffer, a: Rect, st: Style) {
    if a.width < 2 || a.height < 2 {
        return;
    }
    let (l, r, t, b) = (
        a.x,
        a.right().saturating_sub(1),
        a.y,
        a.bottom().saturating_sub(1),
    );
    for x in l + 1..r {
        buf.set_string(x, t, "─", st);
        buf.set_string(x, b, "─", st);
    }
    for y in t + 1..b {
        buf.set_string(l, y, "│", st);
        buf.set_string(r, y, "│", st);
    }
    for (x, y, c) in [(l, t, "╭"), (r, t, "╮"), (l, b, "╰"), (r, b, "╯")] {
        buf.set_string(x, y, c, st);
    }
}

/// `46K`, `9.5K`, `256K`, `1.0M`: at most four characters.
pub(super) fn fmt_tokens(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..10_000 => format!("{:.1}K", n as f64 / 1000.0),
        10_000..1_000_000 => format!("{}K", n / 1000),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

pub(super) fn unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// How long until a window resets: `12m`, `1h12m`, `2d3h`.
pub(super) fn reset_in(secs: i64) -> String {
    let s = secs.max(0);
    match s {
        0..3600 => format!("{}m", (s / 60).max(1)),
        3600..86_400 => format!("{}h{:02}m", s / 3600, s % 3600 / 60),
        _ => format!("{}d{}h", s / 86_400, s % 86_400 / 3600),
    }
}

/// Watt-hours with the figures that mean something: `0.42`, `3.1`, `12`.
pub(super) fn fmt_wh(wh: f64) -> String {
    if wh < 1.0 {
        // `0.3`, not `0.30`; `0.42` stays.
        format!("{wh:.2}").trim_end_matches('0').to_string()
    } else if wh < 10.0 {
        format!("{wh:.1}")
    } else {
        format!("{wh:.0}")
    }
}

/// `842`, `3.2k`, `12.3k`, `123k`, `1.2m`: the tokens a turn has used so far.
pub(super) fn fmt_tokens_short(n: u64) -> String {
    let (v, unit) = match n {
        0..1000 => return n.to_string(),
        1000..1_000_000 => (n as f64 / 1e3, "k"),
        _ => (n as f64 / 1e6, "m"),
    };
    if v < 100.0 {
        format!("{v:.1}{unit}")
    } else {
        format!("{v:.0}{unit}")
    }
}

/// The colour of a permission mode in the caption of the prompt.
pub(super) fn mode_color(mode: &str) -> th::Role {
    match mode {
        // Nothing is asked: not a colour to get used to.
        "full-access" => th::ERROR,
        _ => th::MUTED,
    }
}

/// `claude · opus-4.7 · default` as spans: all muted, separators dim, only the mode that never asks
/// in its colour; everything faded into the ground a little, more without focus.
fn caption_spans(caption: &str, focus: bool, mark: bool) -> Vec<Span<'static>> {
    let fade = if focus { 0.3 } else { 0.55 };
    let parts: Vec<&str> = caption.split(" · ").collect();
    let mut spans = vec![];
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", th::DIM.recede(fade / 2.0).fg()));
        }
        let (c, fade) = if i + 1 == parts.len() && parts.len() > 1 {
            // The mode is the one thing here to act on: it stays at full strength with the keys.
            // In the box of a thread the mode is the yellow of the design (the colour of the mode).
            let c = match (mark, mode_color(p)) {
                (true, c) if c == th::MUTED => th::MARK,
                (_, c) => c,
            };
            (c, if focus { 0.0 } else { fade * 0.7 })
        } else {
            (th::MUTED, fade)
        };
        spans.push(Span::styled(p.to_string(), c.recede(fade).fg()));
    }
    spans
}

impl App {
    /// The caption of the prompt cycles the permission mode, which only Claude has.
    fn mode_clickable(&self) -> bool {
        match self.screen {
            Screen::Home => self.claude,
            // grok has two modes: asking about everything, and full access.
            Screen::Thread => self.cur().is_some(),
        }
    }

    /// The caption of a thread's prompt: the mode (last part) cycles it, the agent, model and
    /// effort before it open the agent layer.
    fn hit_thread_caption(&self, input: Rect, caption: &str) {
        let at = inline_rect(input, caption);
        let Some((_, mode)) = caption.rsplit_once(" · ") else {
            return self.hit(at, Hit::Mode);
        };
        // `head · mode`: the mode is the right end of the rect.
        let m = mode.width() as u16;
        let split = at.right().saturating_sub(m).max(at.x);
        self.hit(Rect::new(at.x, at.y, split - at.x, 1), Hit::Model);
        self.hit(Rect::new(split, at.y, at.right() - split, 1), Hit::Mode);
    }

    /// Make `r` clickable for this frame.
    pub(super) fn hit(&self, r: Rect, h: Hit) {
        self.hits.borrow_mut().push((r, h));
    }

    /// The screen, then what the terminal makes of it (`feel`): links and the pointer's highlight.
    pub(super) fn draw_plain(&mut self, f: &mut Frame) {
        self.draw_screen(f);
        self.fx_pass(f);
    }

    pub(super) fn draw_screen(&mut self, f: &mut Frame) {
        th::set_pulse(self.pulsing().then(|| th::pulse_at(self.t)));
        self.hits.borrow_mut().clear();
        let all = f.area();
        th::wash(f.buffer_mut(), all);
        // A layer is open: the completion popup of the prompt under it is closed with it (it would
        // be drawn again, with its footer, from the frame before).
        if self.overlay.is_some() {
            self.pop = None;
        }
        // A picture is a modal over the screen it was opened from.
        if let Some(p) = self.imgview.clone() {
            self.pop = None;
            self.draw_base(f);
            self.hits.borrow_mut().clear();
            super::modal::dim(f.buffer_mut(), all);
            return super::image::view(f.buffer_mut(), all, &p);
        }
        // Settings is a layer: the screen it was opened from stays visible around it.
        if let Some(Overlay::Settings(s)) =
            self.overlay.take_if(|o| matches!(o, Overlay::Settings(_)))
        {
            self.draw_base(f);
            self.hits.borrow_mut().clear();
            self.pop = None;
            super::settings::draw(f, &s, &self.status, &self.hits);
            self.overlay = Some(Overlay::Settings(s));
            return;
        }
        // So is the agent layer, over the thread it switches.
        if let Some(Overlay::Model(p)) = self.overlay.take_if(|o| matches!(o, Overlay::Model(_))) {
            self.draw_base(f);
            self.hits.borrow_mut().clear();
            self.pop = None;
            let t = self.threads.iter().find(|t| t.id == p.thread);
            super::model::draw(f, &p, t, self.busy(&p.thread), &self.status, &self.hits);
            self.overlay = Some(Overlay::Model(p));
            return;
        }
        // Help, the list of modes and `/usage` are modals over the screen they were opened from.
        if matches!(self.overlay, Some(Overlay::List(_) | Overlay::Usage(_))) {
            self.draw_base(f);
            self.hits.borrow_mut().clear();
            self.pop = None;
            match &mut self.overlay {
                Some(Overlay::List(l)) => {
                    super::modal::draw(f, l, self.hover, &self.status, &self.hits)
                }
                Some(Overlay::Usage(u)) => super::usage::draw(f, u, &self.hits),
                _ => {}
            }
            return;
        }
        // The queue, the finder and the search hits are a modal as well: right over the prompt.
        if matches!(self.overlay, Some(Overlay::Rows(_))) {
            self.draw_base(f);
            let prompt = self
                .hits
                .borrow()
                .iter()
                .find(|(_, h)| *h == Hit::Input)
                .map(|(r, _)| *r);
            self.hits.borrow_mut().clear();
            self.pop = None;
            if let Some(Overlay::Rows(r)) = self.overlay.take() {
                let r = super::lists::modal(self, f, r, prompt);
                self.overlay = Some(Overlay::Rows(r));
            }
            return;
        }
        // The diff view takes the whole screen.
        if let Some(Overlay::Diff(mut d)) = self.overlay.take_if(|o| matches!(o, Overlay::Diff(_)))
        {
            self.pop = None;
            // Under the header of the thread, as the design has it.
            let (head, area) = self.view_split(f.area());
            super::diff::draw(f, &mut d, area, &self.status, &self.hits);
            if let Some(head) = head {
                self.view_head(f, head);
            }
            self.overlay = Some(Overlay::Diff(d));
            return;
        }
        if self.pane_open() {
            return self.draw_pane(f);
        }
        if self.overlay.is_some() {
            self.view_h = f.area().height.saturating_sub(4) as usize;
            return self.draw_overlay(f);
        }
        self.pop = self.popup();
        self.draw_base(f);
    }

    /// Home or the thread, in what the thread sidebar leaves of the frame (`side`).
    fn draw_base(&mut self, f: &mut Frame) {
        let mut all = f.area();
        // The thread and Home have the header of the Figma design across the whole width, and a
        // line under it; the sidebar and the conversation (or the logo) are below.
        let thread = self.screen == Screen::Thread && self.current.is_some();
        if (thread || self.screen == Screen::Home) && all.height >= HEAD_MIN {
            let head = Rect::new(all.x, all.y, all.width, 1);
            if th::theme().has_surfaces() {
                f.buffer_mut().set_style(head, th::RAISED.bg_style());
            }
            let pad = 2.min(all.width / 8);
            let inner = Rect::new(head.x + pad, head.y, head.width.saturating_sub(2 * pad), 1);
            let line = if thread {
                self.header(inner)
            } else {
                self.home_header(inner)
            };
            f.render_widget(line, inner);
            f.render_widget(
                Line::styled("─".repeat(all.width as usize), th::BORDER.fg()),
                Rect::new(all.x, all.y + 1, all.width, 1),
            );
            all = Rect::new(all.x, all.y + 2, all.width, all.height - 2);
            self.rule_row = Some(all.y - 1);
        } else {
            self.rule_row = None;
        }
        let main = match self.side_area(all) {
            Some(side) => {
                self.draw_side(f, side);
                // The side's rule meets the one under the header.
                if let Some(y) = self.rule_row {
                    f.render_widget(
                        Line::styled("┬", th::BORDER.fg()),
                        Rect::new(side.right() - 1, y, 1, 1),
                    );
                }
                Rect::new(side.right(), all.y, all.width - side.width, all.height)
            }
            None => {
                self.side_hide();
                all
            }
        };
        match self.screen {
            Screen::Home => self.draw_home(f, main),
            Screen::Thread => {
                // On a wide terminal the card floats at the right of the conversation.
                let card = self.panel_split(main);
                self.draw_thread(f, main);
                if card {
                    self.draw_panel(f, main);
                }
            }
        }
        self.draw_pop(f);
    }

    // ---- home --------------------------------------------------------------------------

    /// Where everything of Home sits in `area`; `menu` has a one-row `Rect` per item, in the order
    /// of `items()`, for whatever needs to know which row a cell belongs to (mouse clicks). The
    /// card sits high on the screen: the logo centred at its top, the tagline under it, then the
    /// menu with the recent threads beside it (under it when the card is narrow), both on one grid
    /// of rows. Short screens shrink the logo first, then drop it.
    pub(super) fn home_geo(&self, area: Rect) -> HomeGeo {
        let m = margin(area.width);
        let inset = Rect::new(
            area.x + m,
            area.y,
            area.width.saturating_sub(2 * m),
            area.height,
        );
        let items = self.items();
        let n = items.len() as u16;
        let chips = self.chips_line(inset.width as usize).is_some();
        let input_h = self.input_h(inset.width);
        // The design has no tip row and no footer: the tip row is there for the first-run hint, the
        // footer for what has to be said (a message, the link down).
        let tip_h = u16::from(self.hint);
        let foot_h = u16::from(self.foot_has_text() || !self.connected);
        let where_h = u16::from(area.height >= 14);
        let fixed = tip_h + u16::from(chips) + where_h + input_h + foot_h;
        let avail = area.height.saturating_sub(fixed);
        // At 44-45 columns the hand-hinted 44-column logo has no room for margins.
        let flat = (44..=45).contains(&area.width);
        let content_w = if flat { area.width } else { inset.width };
        // The menu is as wide as its longest row (`❯ Ctrl+Shift+i  Import from T3 Code (1)`), at
        // least `LEFT_MIN`; the threads get what is left, up to `RIGHT_MAX`.
        let left = items
            .iter()
            .map(|it| {
                let (label, key) = item_text(*it);
                (3 + key.width() + 2 + label.width()) as u16
            })
            .max()
            .unwrap_or(0)
            .max(LEFT_MIN);
        let side = !flat && content_w >= COLS_MIN && content_w >= left + COL_GAP + RIGHT_MIN;
        // Side by side the right column has a row per thread, or, with none, a how-to and the machines.
        let nrec_side = self.recent().len();
        let right_rows = if nrec_side > 0 {
            nrec_side
        } else {
            // Three steps, a blank row, `MACHINES` and a row per machine.
            3 + 2 + 1 + self.peers.len()
        } as u16;
        let cols_h = if side { 1 + n.max(right_rows) } else { n };
        // The biggest logo that leaves room for the tagline and the columns, with a row of air
        // between the parts when there is room for that too.
        let mut h = avail;
        let (mark, gap) = loop {
            let mark = Mark::pick(content_w, h);
            let lh = mark.size().1;
            let need = |g: u16| lh + if lh > 0 { g } else { 0 } + 1 + g + cols_h;
            if let Some(g) = [1, 0].into_iter().find(|g| need(*g) <= avail) {
                break (mark, g);
            }
            if h == 0 {
                break (mark, 0);
            }
            h -= 1;
        };
        let (lw, lh) = mark.size();
        let base_h = (lh + if lh > 0 { gap } else { 0 } + 1 + gap + cols_h).min(avail);
        // Stacked, the recent threads go under the menu, a blank row and their title between,
        // when there is the room.
        let nrec = if side {
            nrec_side
        } else {
            self.recent_fit(avail.saturating_sub(base_h))
        };
        let extra = if !side && nrec > 0 {
            nrec as u16 + 2
        } else {
            0
        };
        let card_h = base_h + extra;
        let [_, card, _, tip, chips_a, where_a, input, foot] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(card_h),
            Constraint::Fill(4),
            Constraint::Length(tip_h),
            Constraint::Length(u16::from(chips)),
            Constraint::Length(where_h),
            Constraint::Length(input_h),
            Constraint::Length(foot_h),
        ])
        .areas(area);
        // The grid: what is centred spans what the prompt below it does.
        let card = if flat {
            card
        } else {
            Rect::new(inset.x, card.y, inset.width, card.height)
        };
        let centred = |w: u16, y: u16, h: u16| {
            let w = w.min(card.width);
            Rect::new(card.x + (card.width - w) / 2, y, w, h)
        };
        let mut y = card.y;
        let logo = centred(lw, y, lh);
        if lh > 0 {
            y += lh + gap;
        }
        let tagline = centred(logo::TAGLINE.width() as u16, y, 1);
        y += 1 + gap;
        let (menu_title, menu, (recent_title, recent)): (Rect, Vec<Rect>, (Rect, Vec<Rect>)) =
            if side {
                let right = (card.width - left - COL_GAP).min(RIGHT_MAX);
                let x = card.x + (card.width - (left + COL_GAP + right)) / 2;
                let rx = x + left + COL_GAP;
                (
                    Rect::new(x, y, left, 1),
                    (0..n).map(|i| Rect::new(x, y + 1 + i, left, 1)).collect(),
                    (
                        Rect::new(rx, y, right, 1),
                        (0..nrec as u16)
                            .map(|i| Rect::new(rx, y + 1 + i, right, 1))
                            .collect(),
                    ),
                )
            } else {
                (
                    Rect::default(),
                    (0..n)
                        .map(|i| Rect::new(card.x, y + i, card.width, 1))
                        .collect(),
                    recent_rects(card.x, y + n + 1, card.width, nrec),
                )
            };
        // A screen too short for all the rows drops the ones that would run into the prompt.
        let kept = |r: Rect| {
            if r.bottom() > card.bottom() {
                Rect::default()
            } else {
                r
            }
        };
        let (menu_title, recent_title) = (kept(menu_title), kept(recent_title));
        let menu: Vec<Rect> = menu.into_iter().map(kept).collect();
        let recent: Vec<Rect> = recent.into_iter().map(kept).collect();
        HomeGeo {
            logo,
            tagline,
            menu_title,
            menu,
            recent_title,
            recent,
            tip: Rect::new(inset.x, tip.y, inset.width, tip.height),
            chips: Rect::new(inset.x, chips_a.y, inset.width, chips_a.height),
            where_row: Rect::new(inset.x, where_a.y, inset.width, where_a.height),
            input: Rect::new(inset.x, input.y, inset.width, input.height),
            foot: Rect::new(inset.x, foot.y, inset.width, foot.height),
            mark,
        }
    }

    /// The threads Home lists under the menu, newest first: finished ones too, not the workers of
    /// a program (their coordinator is there) nor the archived.
    pub(super) fn recent(&self) -> Vec<&Thread> {
        self.threads
            .iter()
            .filter(|t| t.archived_at.is_none() && !matches!(t.role, Role::Worker { .. }))
            .take(self.items().len())
            .collect()
    }

    /// Unix milliseconds of the thread's last event, as far as ripd and the transcript here say.
    fn last_active(&self, t: &Thread) -> Option<i64> {
        Some(t.updated_at)
            .filter(|ts| *ts > 0)
            .or_else(|| self.events.get(&t.id).and_then(|e| e.last()).map(|e| e.ts))
    }

    /// How many of them fit in `spare` free rows of Home: they take a blank row and a title too,
    /// and the card keeps two rows of air.
    fn recent_fit(&self, spare: u16) -> usize {
        let mut n = self.recent().len();
        while n > 0 && usize::from(spare) < n + 2 + 2 {
            n -= 1;
        }
        n
    }

    fn draw_home(&self, f: &mut Frame, area: Rect) {
        th::wash(f.buffer_mut(), area);
        self.draw_home_in(f, area);
    }

    /// What a recent thread says of its state, and the colour that is not the muted one:
    /// `needs you`, `running 2m`, `failed`, what it waits for, or `done 3m` / `idle 2h`.
    fn recent_state(&self, t: &Thread) -> (String, Option<th::Role>) {
        let since = self.ripd_now() - t.updated_at;
        match t.state {
            State::AwaitingApproval => ("needs you".to_string(), Some(th::ATTENTION)),
            State::Running => {
                let time = self
                    .act
                    .get(&t.id)
                    .map(|a| super::chat::duration(a.start.elapsed()));
                (format!("running {}", time.unwrap_or_default()), None)
            }
            State::Failed => ("failed".to_string(), Some(th::ERROR)),
            State::Idle if super::side::waits(t) => (super::side::waiting_for(t), None),
            State::Idle if t.updated_at > 0 && since < 600_000 => {
                (format!("done {}", home_age(since)), None)
            }
            State::Idle if t.updated_at > 0 => (format!("idle {}", home_age(since)), None),
            State::Idle => ("idle".to_string(), None),
        }
    }

    /// A recent thread, one row of `w` columns: `glyph title…… [◇ host] project · state`. A thread
    /// that needs you is the whole row on the raised surface, its state in the attention colour; the
    /// host tag is only for a thread of another machine.
    fn recent_row(&self, t: &Thread, w: usize, hovered: bool) -> Line<'static> {
        let (word, tone) = self.recent_state(t);
        let needs = t.state == State::AwaitingApproval;
        let tag = self
            .host_of(&t.id)
            .map(|i| chips::host_tag(&self.peers[i].name, needs))
            .unwrap_or_default();
        let tag_w: usize = tag.iter().map(Span::width).sum();
        let meta = clip(
            &format!("{} · {word}", crate::activity::folder(&t.project)),
            (w * 45 / 100).max(12),
        );
        let right = tag_w + usize::from(tag_w > 0) + meta.width();
        // ` ` and the glyph and a blank, then the title; two blanks at least before the right end.
        let title = clip(&self.label(t), w.saturating_sub(3 + right + 2));
        let fill = w.saturating_sub(3 + title.width() + right);
        let mut spans = vec![
            Span::raw(" "),
            self.dot(if super::side::waits(t) {
                State::Running
            } else {
                t.state
            }),
            Span::raw(" "),
            Span::styled(title, th::TEXT.fg()),
            Span::raw(" ".repeat(fill)),
        ];
        if tag_w > 0 {
            spans.extend(tag);
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(meta, tone.unwrap_or(th::MUTED).fg()));
        let line = Line::from(spans);
        if needs {
            line.style(th::RAISED.bg_style())
        } else if hovered {
            th::hover(line)
        } else {
            line
        }
    }

    /// The right column of a Home with no thread at all: how it starts, then the machines.
    fn draw_home_empty(&self, f: &mut Frame, title: Rect) {
        let w = title.width as usize;
        let at = |i: u16| Rect::new(title.x, title.y + i, title.width, 1);
        let head = |t: &str| Line::styled(format!(" {t}"), th::MUTED.fg());
        f.render_widget(head("NO THREADS YET"), at(0));
        let steps = [
            "Tab picks where: machine · folder · branch",
            "type the task below, Enter starts it",
            "Ctrl+r finds it later, on every machine",
        ];
        for (i, text) in steps.iter().enumerate() {
            f.render_widget(
                Line::from(vec![
                    Span::raw(" "),
                    Span::styled(format!("{}", i + 1), th::MARK.fg()),
                    Span::raw("  "),
                    Span::styled(clip(text, w.saturating_sub(5)), th::SECONDARY.fg()),
                ]),
                at(1 + i as u16),
            );
        }
        f.render_widget(head("MACHINES"), at(5));
        let up = |up: bool| {
            if up {
                Span::styled("●", th::OK.fg())
            } else {
                Span::styled("○", th::MUTED.fg())
            }
        };
        f.render_widget(
            Line::from(vec![
                Span::raw(" "),
                up(self.connected),
                Span::styled(format!(" {:<10}", self.this_name()), th::TEXT.fg()),
                Span::styled("  this machine", th::MUTED.fg()),
            ]),
            at(6),
        );
        for (i, p) in self.peers.iter().enumerate() {
            let mut spans = vec![Span::raw(" "), up(p.up)];
            spans.extend(chips::host_tag(&p.name, false));
            spans.push(Span::styled(
                if p.up { " online" } else { " offline" },
                th::MUTED.fg(),
            ));
            f.render_widget(Line::from(spans), at(6 + 1 + i as u16));
        }
    }

    /// The header of Home, as the thread's: `▍RIPPERDOC · ⎇ main ~/Work/acme-api` and the version at the
    /// right end (the running threads, hosts that do not answer and the host new threads go to
    /// join it while there are some).
    fn home_header(&self, at: Rect) -> Line<'static> {
        let running = self
            .threads
            .iter()
            .filter(|t| t.state == State::Running || super::side::waits(t))
            .count();
        let mut busy: Vec<Chip> = vec![];
        // `1 needs you`, `2 need you`: click it for the list of those threads.
        let need = self.needing().len();
        if need > 0 {
            busy.push((
                0,
                vec![Span::styled(needs_you(need), th::ATTENTION.fg().bold())],
                Some(Hit::Need),
            ));
        }
        if running > 0 {
            busy.push((
                1,
                vec![Span::styled(
                    format!("{} {running} running", self.spinner()),
                    th::RUNNING.fg(),
                )],
                None,
            ));
        }
        // Hosts that do not answer, and the one new threads go to when it is not this machine.
        if let Some(c) = self.hosts_chip() {
            busy.push((1, vec![c], None));
        }
        if let Some((i, _)) = &self.new_at {
            busy.push((
                3,
                vec![Span::styled(
                    format!("@{}", self.peers[*i].name),
                    th::ACCENT.fg(),
                )],
                None,
            ));
        }
        if at.width >= 56 {
            busy.push((
                2,
                vec![Span::styled(
                    concat!("v", env!("CARGO_PKG_VERSION")),
                    th::MUTED.fg(),
                )],
                None,
            ));
        }
        let (at_peer, at_cwd) = self.new_place();
        let lead = vec![
            Span::styled("▍", th::MARK.fg()),
            Span::styled(brand(at.width as usize), th::TEXT.fg().bold()),
        ];
        // On a phone the chips (what needs you, a host that does not answer) are worth more than
        // the folder.
        let phone = at.width < 50;
        self.where_line(
            at.width as usize,
            lead,
            if phone { "" } else { &at_cwd },
            self.branch
                .as_deref()
                .filter(|_| at_peer.is_none() && !phone),
            "",
            busy,
            at,
        )
    }

    fn draw_home_in(&self, f: &mut Frame, area: Rect) {
        let g = self.home_geo(area);
        let items = self.items();
        // Still while typing: the glitch is for a Home at rest.
        let anim = self.anim && self.input.is_empty();
        match &g.mark {
            Mark::None => {}
            Mark::Art(art) => f.render_widget(
                Paragraph::new(logo::lines(art, art.w as u16, self.t, anim)),
                g.logo,
            ),
        }
        f.render_widget(
            Line::styled(
                clip(logo::tagline(self.t, anim), g.tagline.width as usize),
                th::MUTED.fg(),
            ),
            g.tagline,
        );
        if g.menu_title.height > 0 {
            f.render_widget(
                Line::styled(format!(" {}", "START"), th::MUTED.fg()),
                g.menu_title,
            );
        }
        for (i, r) in g.menu.iter().enumerate() {
            self.hit(*r, Hit::Menu(i));
        }
        let on = self.menu.min(items.len() - 1);
        // ` ❯ Ctrl+n  New thread`: the key in yellow, the picked row's label bold.
        let key_w = items
            .iter()
            .map(|it| item_text(*it).1.width())
            .max()
            .unwrap_or(0);
        for (i, (it, r)) in items.iter().zip(&g.menu).enumerate() {
            let (label, key) = item_text(*it);
            let mark = if i == on {
                Span::styled(icon(Icon::Select), th::ACCENT.fg().bold())
            } else {
                Span::raw(" ")
            };
            let room = (r.width as usize).saturating_sub(key_w + 5);
            let line = Line::from(vec![
                Span::raw(" "),
                mark,
                Span::raw(" "),
                Span::styled(format!("{key:<key_w$}"), th::MARK.fg()),
                Span::raw("  "),
                Span::styled(
                    clip(&label, room),
                    if i == on {
                        th::TEXT.fg().bold()
                    } else {
                        th::SECONDARY.fg()
                    },
                ),
            ]);
            f.render_widget(
                if i != on && self.hover == Some(Hit::Menu(i)) {
                    th::hover(line)
                } else {
                    line
                },
                *r,
            );
        }

        if g.recent_title.width > 0 && g.recent.is_empty() && g.menu_title.height > 0 {
            self.draw_home_empty(f, g.recent_title);
        } else if !g.recent.is_empty() {
            let t = g.recent_title;
            // Side by side the title is `RECENT THREADS` and, at the right, where all of them are.
            let side = g.menu_title.height > 0;
            let all = format!("{} all ›", keys::key("threads"));
            let room = (t.width as usize).saturating_sub(if side { 1 } else { 0 });
            let mut head = vec![Span::styled(
                format!("{}RECENT THREADS", if side { " " } else { "" }),
                th::MUTED.fg(),
            )];
            if side && room > 14 + 1 + all.width() {
                let pad = room - 14 - all.width();
                head.push(Span::raw(" ".repeat(pad)));
                head.push(Span::styled(all.clone(), th::MUTED.fg()));
                self.hit(
                    Rect::new(t.right() - all.width() as u16, t.y, all.width() as u16, 1),
                    Hit::Menu(1),
                );
            }
            f.render_widget(Line::from(head), t);
            for (i, (th_, r)) in self.recent().into_iter().zip(&g.recent).enumerate() {
                self.hit(*r, Hit::Recent(i));
                let hovered = self.hover == Some(Hit::Recent(i));
                f.render_widget(self.recent_row(th_, r.width as usize, hovered), *r);
            }
        }

        if self.hint {
            f.render_widget(first_run_hint(g.tip.width as usize), g.tip);
            self.hit(g.tip, Hit::Hint);
        }
        if let Some(c) = self.chips_line(g.chips.width as usize) {
            f.render_widget(c, g.chips);
        }
        self.draw_where(f, g.where_row);
        let caption = if self.claude {
            let model = self
                .new_model
                .as_deref()
                .or(self.default_model.as_deref())
                .unwrap_or("default");
            let effort = self
                .new_effort
                .as_ref()
                .map_or(String::new(), |e| format!(" · {e}"));
            // At most half of the box, as a thread's: the effort goes first, then the model.
            let mode = &self.mode;
            fit(
                &[
                    format!("{model}{effort} · {mode}"),
                    format!("{model} · {mode}"),
                    mode.to_string(),
                ],
                (g.input.width as usize).saturating_sub(5) / 2,
            )
        } else if self.mode == rip_proto::FULL_ACCESS {
            "grok · full-access".into()
        } else {
            // Review mode: the agent is the scenario's, whatever the label would say.
            String::from(if self.auto.is_some() {
                "demo · acp"
            } else {
                "grok · acp"
            })
        };
        self.draw_input(f, g.input, "Ask anything…", &caption, true);
        self.hit(g.input, Hit::Input);
        if self.mode_clickable() {
            self.hit(inline_rect(g.input, &caption), Hit::Mode);
        }
        complete::draw(f, g.input, self.pop.as_ref());

        let w = g.foot.width as usize;
        let dot = icon(Icon::Idle);
        let right = if !self.connected {
            Some(Span::styled(
                format!("{dot} disconnected"),
                th::ERROR.fg().bold(),
            ))
        } else {
            None
        };
        let room = w.saturating_sub(right.as_ref().map_or(0, Span::width) + 1);
        let left = if !self.status.is_empty() {
            Line::styled(clip(&self.status, room), th::ERROR.fg())
        } else if let Some(n) = self.drain {
            Line::styled(clip(&reloading(n), room), th::WARNING.fg())
        } else if self.quit_at.is_some() {
            Line::styled(
                fit(
                    &["press Ctrl+c again to quit", "Ctrl+c again to quit"],
                    room,
                ),
                th::WARNING.fg().bold(),
            )
        } else {
            let facts = keys::Facts {
                home: true,
                popup: self.pop.is_some(),
                ..Default::default()
            };
            let flags = keys::Flags {
                claude: self.claude,
                ..Default::default()
            };
            let items = keys::footer(facts.ctx(), flags);
            self.foot_hits(g.foot, keys::footer_ids(facts.ctx(), flags), &items, room);
            hints(&items, room)
        };
        f.render_widget(spread(left.spans, right.into_iter().collect(), w), g.foot);
    }

    /// `⎇ main ~/.t/projects/ripperdoc-tui  Fix the tests` left, `chips` flush against the right
    /// edge, set apart by ` │ `.
    #[allow(clippy::too_many_arguments)]
    fn where_line(
        &self,
        w: usize,
        lead: Vec<Span<'static>>,
        cwd: &str,
        branch: Option<&str>,
        title: &str,
        chips: Vec<Chip>,
        at: Rect,
    ) -> Line<'static> {
        // The branch is kept (cut when very long), then the folder and the title get what the
        // chips leave them; a folder that would shrink to nothing gives way to the chips, and
        // those to it.
        let branch = branch.map_or(String::new(), |b| format!("{} ", clip(b, w / 2)));
        // What leads the line (the brand, the counts) always stays, and a ` │ ` apart from the rest.
        let lead_w: usize = lead.iter().map(Span::width).sum();
        let head = lead_w
            + if lead_w > 0 { 3 } else { 0 }
            + if branch.is_empty() {
                0
            } else {
                2 + branch.width()
            };
        // `chips` come left to right, each with a rank (0 is the most important): while the rest
        // of the line would get less than 10 columns the least important chip goes, last first.
        let mut chips = chips;
        let used = |s: &[Span]| s.iter().map(Span::width).sum::<usize>();
        let build = |chips: &[Chip]| {
            let mut right: Vec<Span<'static>> = vec![];
            for (_, c, _) in chips {
                if !right.is_empty() {
                    right.push(Span::raw(CHIP_GAP));
                }
                right.extend(c.iter().cloned());
            }
            // A space after the last chip: the pill of the pointer (`theme::hover_pill`) has room.
            if !right.is_empty() {
                right.push(Span::raw(" "));
            }
            right
        };
        let mut right = build(&chips);
        // The title is worth more than `connected` (which only reassures): that chip goes before
        // the title does.
        // With no folder, branch or title to give the room to, the chips keep it all.
        let least = if cwd.is_empty() && branch.is_empty() && title.is_empty() {
            1
        } else {
            10
        };
        let room = loop {
            let room = w.saturating_sub(head + used(&right) + 1);
            let squeezes = !title.is_empty() && room < 30 && chips.iter().any(|c| c.0 >= 5);
            if room >= least && !squeezes {
                break room;
            }
            let Some(worst) = (0..chips.len()).max_by_key(|&i| (chips[i].0, i)) else {
                break w.saturating_sub(head);
            };
            chips.remove(worst);
            right = build(&chips);
        };
        // Where each chip that can be clicked ended up (the chips are flush right).
        let mut x = w.saturating_sub(used(&right));
        for (_, c, hit) in &chips {
            let cw = used(c);
            if let Some(h) = hit {
                self.hit(Rect::new(at.x + x as u16, at.y, cw as u16, 1), *h);
            }
            x += cw + CHIP_GAP.len();
        }
        // The title takes up to half of what is left, when there is plenty.
        let title = if title.is_empty() || room < 30 {
            String::new()
        } else {
            clip(title, room / 2)
        };
        let path_room = room.saturating_sub(if title.is_empty() {
            0
        } else {
            title.width() + 3
        });
        let path = if path_room < 10 {
            String::new()
        } else {
            short_path(cwd, path_room)
        };
        let mut left = lead;
        if lead_w > 0 && (!branch.is_empty() || !path.is_empty() || !title.is_empty()) {
            left.push(Span::styled(" · ", th::MUTED.fg()));
        }
        if !branch.is_empty() {
            left.push(Span::styled(
                format!("{} ", icon(Icon::Branch)),
                th::DIM.fg(),
            ));
            left.push(Span::styled(branch, th::MUTED.fg()));
        }
        let path_color = if title.is_empty() {
            th::SECONDARY
        } else {
            th::MUTED
        };
        left.push(Span::styled(path, path_color.fg()));
        if !title.is_empty() {
            left.push(Span::styled(" │ ", th::DIM.fg()));
            left.push(Span::styled(title, th::TEXT.fg()));
        }
        spread(left, right, w)
    }

    /// The tokens in the context window and its size, once ripd reports them (`None` until
    /// then, and the header shows no chip).
    fn context_usage(&self) -> Option<(u64, u64)> {
        let u = self.usage.get(self.current.as_ref()?)?;
        Some((u.context_used, u.context_window?)).filter(|(used, _)| *used > 0)
    }

    /// `ctx ▰▰▰▱▱▱▱▱▱▱ 41%`: how full the window is, in the accent, the warning from three
    /// quarters, the error from 95%. The bar is 10 cells from 100 columns, else 5; below 70
    /// columns just `ctx 41%`.
    fn context_chip(&self, w: usize) -> Option<Vec<Span<'static>>> {
        let (used, max) = self.context_usage().filter(|(_, m)| *m > 0)?;
        let pct = used as f32 * 100.0 / max as f32;
        let color = if pct >= 95.0 {
            th::ERROR
        } else if pct >= 75.0 {
            th::WARNING
        } else {
            th::ACCENT
        };
        let mut v = vec![Span::styled("ctx ", th::MUTED.fg())];
        let cells = match w {
            100.. => 10,
            70.. => 5,
            _ => 0,
        };
        if cells > 0 {
            let on = ((pct / 100.0 * cells as f32).round() as usize).min(cells);
            v.push(Span::styled("▰".repeat(on), color.fg()));
            v.push(Span::styled("▱".repeat(cells - on), th::BAR.fg()));
            v.push(Span::raw(" "));
        }
        v.push(Span::styled(format!("{:.0}%", pct), color.fg()));
        Some(v)
    }

    /// The rate-limit windows that still run, of the provider of this thread: the 5-hour one
    /// first, then the weekly one, then the rest.
    fn live_limits(&self) -> Vec<&Limit> {
        let (Some(t), now) = (self.cur(), unix_secs()) else {
            return vec![];
        };
        let provider = provider_name(&t.provider);
        let mut v: Vec<&Limit> = self
            .limits
            .iter()
            .filter(|l| l.provider == provider && l.resets_at > now)
            .collect();
        let rank = |l: &Limit| match l.window.as_str() {
            "five_hour" => 0,
            "seven_day" => 1,
            _ => 2,
        };
        v.sort_by_key(|l| (rank(l), l.window.clone()));
        v
    }

    /// `5h 42%`: the rate-limit window that is closest to its limit, with its short tag (the
    /// account's, not this thread's); warm from 80% used. All the windows, their resets and the
    /// cost of the thread are in `/usage`, which a click on the chip opens.
    fn usage_chip(&self, _w: usize) -> Option<Vec<Span<'static>>> {
        let l = self
            .live_limits()
            .into_iter()
            .max_by(|a, b| a.used_pct.total_cmp(&b.used_pct))?;
        let color = if l.used_pct >= 95.0 {
            th::ERROR
        } else if l.used_pct >= 80.0 {
            th::WARNING
        } else {
            th::SECONDARY
        };
        Some(vec![
            Span::styled(format!("{} ", super::chart::tag(&l.window)), th::MUTED.fg()),
            Span::styled(format!("{}%", l.used_pct.round() as u32), color.fg()),
        ])
    }

    /// `eco 0.3 Wh`: the estimate of this thread, when `eco` is on and from 100 columns.
    fn eco_chip(&self, w: usize) -> Option<Vec<Span<'static>>> {
        let e = self
            .usage
            .get(self.current.as_ref()?)?
            .eco
            .filter(|_| self.eco && w >= 100)?;
        Some(vec![
            Span::styled("eco ", th::MUTED.fg()),
            Span::styled(
                format!("{} Wh", fmt_wh((e.wh_min + e.wh_max) / 2.0)),
                th::OK.fg(),
            ),
        ])
    }

    /// `limit reached`: a window the provider no longer allows, or extra usage (overage).
    fn warning_chip(&self) -> Option<Vec<Span<'static>>> {
        let limits = self.live_limits();
        let (text, color) = if limits.iter().any(|l| l.status == "rejected") {
            ("limit reached", th::ERROR)
        } else if limits.iter().any(|l| l.overage) {
            ("usage credit", th::WARNING)
        } else if limits.iter().any(|l| l.status != "allowed") {
            ("near limit", th::WARNING)
        } else {
            return None;
        };
        Some(vec![Span::styled(
            format!("{} {text}", icon(Icon::Approval)),
            color.fg().bold(),
        )])
    }

    /// Rows of the prompt text at a box `box_w` wide (border and `❯ ` taken off), newlines kept,
    /// and where the cursor is in them: (row, column).
    fn input_layout(&self, box_w: u16) -> (Vec<String>, (usize, usize)) {
        let room = (box_w as usize).saturating_sub(5).max(1);
        let l = layout(&self.input, room, self.cursor());
        // In a thread the model and the mode sit inside the box at the right of the first row:
        // text that would run into them wraps sooner.
        let reserve = self.inline_caption(box_w).width();
        if reserve > 0 && l.0.first().is_some_and(|r| r.width() + reserve + 2 > room) {
            return layout(
                &self.input,
                room.saturating_sub(reserve + 2).max(1),
                self.cursor(),
            );
        }
        l
    }

    /// `claude-opus-5-5 · auto` for the first row of a thread's prompt (empty on Home, which draws
    /// the caption of the next thread itself): at most half of the box.
    fn inline_caption(&self, box_w: u16) -> String {
        match self.screen {
            Screen::Thread => self.thread_mode((box_w as usize).saturating_sub(5) / 2),
            Screen::Home => String::new(),
        }
    }

    /// The prompt grows with its text up to six rows, then scrolls to keep the cursor in view.
    pub(super) fn input_h(&self, box_w: u16) -> u16 {
        self.input_layout(box_w).0.len().clamp(1, 6) as u16 + 2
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
        let hint = " Ctrl+x:remove";
        let text = names.join(" ");
        let room = w.saturating_sub(hint.width());
        Some(Line::from(vec![
            Span::styled(clip(&text, w.max(1)), th::PATH.fg().bold()),
            Span::styled(if text.width() <= room { hint } else { "" }, th::MUTED.fg()),
        ]))
    }

    /// The prompt box: a rounded frame painted by hand, brighter while the prompt has focus, and
    /// the caption in the bottom border. A long text wraps and its tail stays in view, where
    /// typing happens. Without focus the content recedes into the ground.
    fn draw_input(&self, f: &mut Frame, a: Rect, placeholder: &str, caption: &str, inline: bool) {
        // Two states, side by side: the prompt has the keys (bright frame, a cursor), or the
        // conversation has (dim frame and text, no cursor: `browsing`).
        let browsing = self.browsing();
        let focus = self.focus && self.overlay.is_none() && !browsing;
        let fade = if focus { 0.0 } else { 0.5 };
        let room = (a.width as usize).saturating_sub(5);
        let (rows, (cur_row, cur_col)) = self.input_layout(a.width);
        let inner = (a.height as usize).saturating_sub(2).max(1);
        // The window ends at the cursor's row (the tail while typing at the end).
        let hidden = (cur_row + 1)
            .saturating_sub(inner)
            .min(rows.len().saturating_sub(inner));
        let prompt = |i: usize| {
            if i == 0 {
                Span::styled(
                    format!(" {} ", icon(Icon::Prompt)),
                    th::ACCENT.recede(fade).fg().bold(),
                )
            } else {
                Span::raw("   ")
            }
        };
        let lines: Vec<Line> = if rows.is_empty() {
            vec![Line::from(vec![
                prompt(0),
                Span::styled(
                    clip(placeholder, room),
                    th::MUTED.recede(0.35 + fade / 2.0).fg(),
                ),
            ])]
        } else {
            rows[hidden..]
                .iter()
                .take(inner)
                .enumerate()
                .map(|(i, r)| {
                    Line::from(vec![
                        prompt(hidden + i),
                        Span::styled(r.clone(), th::TEXT.recede(fade).fg()),
                    ])
                })
                .collect()
        };
        let row = cur_row
            .saturating_sub(hidden)
            .min(lines.len().saturating_sub(1));
        let edge = if focus { th::BORDER_FOCUS } else { th::BORDER };
        paint_box(f.buffer_mut(), a, edge.fg());
        let first = lines.first().map_or(0, |l| l.width());
        f.render_widget(
            Paragraph::new(lines),
            Rect::new(
                a.x + 1,
                a.y + 1,
                a.width.saturating_sub(2),
                a.height.saturating_sub(2),
            ),
        );
        if inline {
            // `claude-opus-5-5 · auto` inside the box, right of the first row, when the text leaves room.
            let at = inline_rect(a, caption);
            if first + 3 <= usize::from(at.x.saturating_sub(a.x)) {
                f.render_widget(Line::from(caption_spans(caption, focus, true)), at);
            }
        } else {
            // ` caption ─╯`: the caption sits one cell off the corner, in the border.
            let text = clip(caption, (a.width as usize).saturating_sub(5));
            let at = caption_rect(a, caption);
            let mut spans = vec![Span::raw(" ")];
            spans.extend(caption_spans(&text, focus, false));
            spans.push(Span::raw(" "));
            f.render_widget(Line::from(spans), at);
        }
        // The cursor of the design is a cyan block: the terminal's own, in the accent where it
        // takes a cursor colour (`cursor_colour`, OSC 12), and a block drawn under it while the prompt is empty.
        // (Home keeps its placeholder under the terminal's cursor, as the design has it.)
        if focus && rows.is_empty() && placeholder.is_empty() && th::theme().has_surfaces() {
            let cell = &mut f.buffer_mut()[(a.x + 4, a.y + 1)];
            cell.set_symbol(" ");
            cell.set_style(th::ACCENT.bg_style());
        }
        if !browsing {
            f.set_cursor_position((
                a.x + 4 + cur_col.min(room.saturating_sub(1)) as u16,
                a.y + 1 + row as u16,
            ));
        }
    }

    /// `claude-opus-5-5 · auto` for a thread (Home has its own for the next one): the model as
    /// the agent names it, Claude's effort when one was chosen, and the permission mode last. In
    /// `max` columns the effort goes first, then the model.
    fn thread_mode(&self, max: usize) -> String {
        let Some(t) = self.cur() else {
            return String::new();
        };
        let name = provider_name(&t.provider);
        let (model, effort, mode) = match &t.provider {
            Provider::Claude {
                permission_mode,
                model,
                effort,
            } => {
                // Before its first turn a thread has no model of its own: it will get the default
                // (or the one picked).
                let model = t
                    .model
                    .as_ref()
                    .or(model.as_ref())
                    .or(self.default_model.as_ref())
                    .cloned()
                    .unwrap_or_else(|| "default".into());
                let mode = match permission_mode.as_deref() {
                    Some("bypassPermissions") => rip_proto::FULL_ACCESS,
                    m => m.unwrap_or("default"),
                };
                (model, effort.clone(), mode)
            }
            p => (
                t.model.clone().unwrap_or_else(|| name.clone()),
                None,
                if p.full_access() {
                    rip_proto::FULL_ACCESS
                } else {
                    "acp"
                },
            ),
        };
        let join = |m: Option<&String>, e: Option<&String>| {
            [m.map(String::as_str), e.map(String::as_str), Some(mode)]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ")
        };
        [
            join(Some(&model), effort.as_ref()),
            join(Some(&model), None),
            join(None, None),
        ]
        .into_iter()
        .find(|c| c.width() <= max)
        .unwrap_or_default()
    }

    // ---- thread view -------------------------------------------------------------------

    fn draw_thread(&mut self, f: &mut Frame, full: Rect) {
        // The conversation sits 3 columns in from the rule of the sidebar (24 px in the design).
        let m = if full.width >= layout::NARROW {
            3
        } else {
            margin(full.width)
        };
        let area = Rect::new(
            full.x + m,
            full.y,
            full.width.saturating_sub(2 * m),
            full.height,
        );
        // A question or an approval takes the place of the status row, and as many rows as it needs
        // of what the rest of the screen can spare.
        let room = (area.height as usize).saturating_sub(10).max(5);
        let ask_view = self.card_now().map(|c| c.view(area.width as usize, room));
        let asking = ask_view.is_some();
        let choice = self.choice_now();
        let pend: Vec<String> = self
            .pending()
            .iter()
            .map(|e| approval_what(&e.payload))
            .collect();
        let sel = self.req.min(pend.len().saturating_sub(1));
        let card = ask_view.or_else(|| {
            (!pend.is_empty()).then(|| {
                approval::view(
                    &approval::Req {
                        pend: &pend,
                        sel,
                        choice,
                        rich: self.rich_approvals(),
                        rule: self.rule(),
                        opt: self.opt,
                    },
                    area.width as usize,
                    (area.height as usize).saturating_sub(16).clamp(2, 6),
                    area.height >= 24,
                )
            })
        });
        let chips = self.chips_line(area.width as usize);
        // Thumbnails of the pending images sit above the chips (graphics terminals).
        let pending = if chips.is_some() {
            self.split_input().1
        } else {
            vec![]
        };
        let thumbs = super::image::thumb_rows(&pending, area.height);
        let working = self.activity_line(area.width as usize);
        let agents = self.agents_running();
        let queued = self.queue_line(area.width as usize);
        // The row is there while the view is off the bottom (decided before the lines are laid out,
        // so it is blank for the moment a short transcript clamps the offset back to 0).
        let off_bottom = self.scroll > 0;
        // Room to breathe under the header, when the screen has some.
        let [
            _,
            chat,
            pos,
            agents_a,
            _,
            waiting,
            queue_a,
            chips_a,
            work,
            input,
            foot,
        ] = Layout::vertical([
            Constraint::Length(u16::from(area.height >= 24)),
            Constraint::Fill(1),
            Constraint::Length(u16::from(off_bottom)),
            Constraint::Length(u16::from(agents > 0)),
            // A blank row apart from the transcript for what needs the user (a card's own top edge
            // is that row).
            Constraint::Length(u16::from(area.height >= 24 && working.is_some())),
            Constraint::Length(card.as_ref().map_or(0, |c| c.lines.len() as u16)),
            Constraint::Length(u16::from(queued.is_some())),
            Constraint::Length(u16::from(chips.is_some()) + thumbs),
            // The status line sits right on the prompt.
            Constraint::Length(u16::from(working.is_some())),
            Constraint::Length(self.input_h(area.width)),
            // The design has no row of key hints: this one is there for what has to be said.
            Constraint::Length(u16::from(self.foot_has_text())),
        ])
        .areas(area);
        let chat = self.panel_chat(chat);

        let lines = self.chat_lines(chat.width as usize, chat.height as usize);
        // A tool group or subagent line (not one of its children, which are indented) opens the
        // full output of its turn.
        let first = self.anchor.1.saturating_sub(self.scroll + lines.len());
        self.chat_at = (chat, first);
        self.sel_keep(chat.width as usize);
        let extents: Vec<_> = if self.sel.is_some() {
            lines.iter().map(super::select::extent).collect()
        } else {
            vec![]
        };
        for (i, l) in lines.iter().enumerate() {
            let (row, at) = (first + i, chat.y + i as u16);
            let whole = Rect::new(chat.x, at, chat.width, 1);
            if self.group_rows.iter().any(|(r, _)| *r == row) {
                // A band: the whole row opens or closes it.
                self.hit(whole, Hit::Fold(row));
            } else if super::chat::is_fold_line(l) {
                // A tool call or subagent line opens the full output of its turn.
                self.hit(whole, Hit::Tool(row));
            }
            if self.code_rows.iter().any(|(r, _)| *r == row)
                && let Some(x) = super::nav::button_x(l, super::md::COPY)
            {
                let w = super::md::COPY.len() as u16;
                self.hit(Rect::new(chat.x + x, at, w, 1), Hit::Copy(row));
            }
            if let Some(c) = self.card_rows.iter().find(|c| c.row == row)
                && let Some(label) = c.url.as_deref().map(super::cards::url_button)
                && let Some(x) = super::nav::button_x(l, &label)
            {
                self.hit(
                    Rect::new(chat.x + x, at, label.len() as u16, 1),
                    Hit::Url(row),
                );
            }
            if let Some(c) = self.card_rows.iter().find(|c| c.row == row)
                && c.block.is_some()
                && let Some((x, label)) = [super::cards::OPEN, super::cards::CLOSE]
                    .into_iter()
                    .find_map(|b| super::nav::button_x(l, b).map(|x| (x, b)))
            {
                self.hit(
                    Rect::new(chat.x + x, at, label.len() as u16, 1),
                    Hit::Open(row),
                );
            }
            if let Some((_, id)) = self.thread_rows.iter().find(|(r, _)| *r == row)
                && !id.is_empty()
                && let Some(x) = super::nav::button_x(l, super::cards::OPEN)
            {
                self.hit(
                    Rect::new(chat.x + x, at, super::cards::OPEN.len() as u16, 1),
                    Hit::Thread(row),
                );
            }
            if let Some(&(_, _, qi)) = self
                .queued_rows
                .iter()
                .find(|(s, n, _)| (*s..s + n).contains(&row))
            {
                self.hit(whole, Hit::Queued(qi));
            }
        }
        // The pictures of the transcript: their rows are blank lines, painted over after the text.
        let pics = super::image::scan(&lines);
        for p in &pics {
            self.hit(
                super::image::rect(p, chat),
                Hit::Image(super::image::key(p)),
            );
        }
        let used = (lines.len() as u16).min(chat.height);
        let blank: Vec<bool> = if self.block_at.is_some() {
            lines
                .iter()
                .map(|l| l.spans.iter().all(|s| s.content.trim().is_empty()))
                .collect()
        } else {
            vec![]
        };
        f.render_widget(Paragraph::new(lines), chat);
        super::image::paint(f.buffer_mut(), chat, &pics);
        self.sel_paint(f.buffer_mut(), &extents);
        // The block that is selected (a click, or the last jump).
        self.block_paint(f.buffer_mut(), &blank);
        if off_bottom && self.scroll > 0 {
            self.bottom_pill(f, chat, pos);
        }
        if agents > 0 {
            let text = format!(
                "{} {agents} agent{} running",
                icon(Icon::Subagent),
                if agents == 1 { "" } else { "s" }
            );
            f.render_widget(
                Line::styled(clip(&text, agents_a.width as usize), th::ACCENT.fg()),
                agents_a,
            );
        }
        if let Some((line, stoppable)) = working {
            f.render_widget(line, work);
            // `[esc] stop` ends the row, like Esc Esc and ctrl+c.
            if stoppable {
                let n = super::status::STOP.len() as u16;
                self.hit(
                    Rect::new(work.right().saturating_sub(n), work.y, n, 1),
                    Hit::Stop,
                );
            }
        }
        if let Some(line) = queued {
            f.render_widget(line, queue_a);
        }

        if let Some(v) = card {
            // Under the last line of the turn it belongs to (a blank row apart: the card's top edge
            // is tinted, so it is not that row), when the transcript is shorter than the room it
            // has; else on the prompt's
            // side as the layout left it. Never taller than what the layout gave it: a squeezed card loses its top
            // (the request), the options stay under the user's hands.
            let n = v.lines.len();
            let skip = n.saturating_sub(usize::from(waiting.height));
            let top = if off_bottom || agents > 0 {
                waiting.y
            } else {
                (chat.y + used + 1).min(waiting.y)
            };
            let at = Rect::new(waiting.x, top, waiting.width, (n - skip) as u16);
            for (x, row, w, hit) in &v.hits {
                let Some(row) = usize::from(*row).checked_sub(skip) else {
                    continue;
                };
                let w = (*w).min(at.width.saturating_sub(*x));
                self.hit(Rect::new(at.x + x, at.y + row as u16, w, 1), *hit);
            }
            f.render_widget(Paragraph::new(v.lines).scroll((skip as u16, 0)), at);
        }

        if let Some(c) = chips {
            if chips_a.height > thumbs && thumbs > 0 {
                let top = Rect::new(chips_a.x, chips_a.y, chips_a.width, thumbs);
                super::image::thumbs(f.buffer_mut(), top, &pending);
            }
            let row = Rect::new(
                chips_a.x,
                chips_a.bottom().saturating_sub(1),
                chips_a.width,
                1,
            );
            f.render_widget(c, row.intersection(chips_a));
        }
        let caption = self.inline_caption(input.width);
        let rich = self.rich_approvals();
        // The prompt that has the keys shows its cursor and no placeholder.
        let typing = self.focus && self.overlay.is_none() && !self.browsing();
        self.draw_input(
            f,
            input,
            match (pend.is_empty(), choice, rich) {
                // The placeholder is for the prompt that waits unfocused; with the keys, the
                // cursor is all there is.
                (true, ..) if !typing => "message",
                (true, ..) => "",
                _ if asking => "type your own answer",
                (_, Some(Choice::Always), _) => "y saves the rule · esc cancels",
                (_, Some(Choice::Reason), _) => "why? enter sends · esc cancels",
                // The card has the answers (1-4); a letter starts the reason.
                (_, None, _) => "",
            },
            &caption,
            true,
        );
        self.hit(input, Hit::Input);
        if self.mode_clickable() && !caption.is_empty() {
            self.hit_thread_caption(input, &caption);
        }
        complete::draw(f, input, self.pop.as_ref());

        let w = area.width as usize;
        let line = if !self.link_up(self.current.as_deref()) {
            Line::styled(
                fit(&["disconnected: reconnecting to ripd…", "disconnected"], w),
                th::ERROR.fg().bold(),
            )
        } else if !self.status.is_empty() {
            Line::styled(clip(&self.status, w), th::ERROR.fg())
        } else if let Some(n) = self.drain {
            Line::styled(clip(&reloading(n), w), th::WARNING.fg())
        } else if self.armed.is_some() {
            Line::styled(
                fit(&["esc again to stop the agent", "esc again to stop"], w),
                th::WARNING.fg().bold(),
            )
        } else if self.quit_at.is_some() {
            Line::styled(
                fit(&["press Ctrl+c again to quit", "Ctrl+c again to quit"], w),
                th::WARNING.fg().bold(),
            )
        } else if let Some((t, _)) = &self.toast {
            let t = format!("{} {t}", icon(Icon::Check));
            spread(vec![], vec![Span::styled(t, th::OK.recede(0.35).fg())], w)
        } else if self.pop.is_some() {
            // The one hint the design keeps: the keys of the list that is open.
            hints(&keys::footer(keys::Ctx::Popup, keys::Flags::default()), w)
        } else {
            return;
        };
        f.render_widget(line, foot);
    }

    /// Is there something for the row under the prompt to say (the design has no hints there):
    /// the link is down, a message, a reload, an armed stop or quit, a toast, an open list.
    fn foot_has_text(&self) -> bool {
        !self.link_up(self.current.as_deref())
            || !self.status.is_empty()
            || self.drain.is_some()
            || self.armed.is_some()
            || self.quit_at.is_some()
            || self.toast.is_some()
            || self.pop.is_some()
    }

    /// Above the prompt: a failed turn that waits for a limit to reset, or a queue that is held.
    fn queue_line(&self, w: usize) -> Option<Line<'static>> {
        let id = self.current.as_ref()?;
        // `⏸ limit — resumes at 14:40`: a failed turn that ripd will continue after the reset.
        if let Some((reset, auto)) = self.limit_hold.get(id)
            && self.cur().is_some_and(|t| t.state == State::Failed)
        {
            let at = super::chat::clock(reset * 1000).unwrap_or_default();
            let text = format!(
                "{} limit — {} at {at}",
                icon(Icon::Paused),
                if *auto { "resumes" } else { "resets" }
            );
            return Some(Line::styled(clip(&text, w), th::WARNING.fg().bold()));
        }
        // The messages that wait are drawn in the transcript, as the messages they will be.
        let q = self.queue.get(id)?;
        if q.paused && !q.items.is_empty() {
            let head = format!(
                "{} queue paused ({}) — Enter to resume",
                icon(Icon::Paused),
                q.items.len()
            );
            return Some(Line::styled(clip(&head, w), th::WARNING.fg().bold()));
        }
        None
    }

    /// `⎇ main ~/.t/projects/rip  Fix the tests` left, the context chip right once ripd reports
    /// the usage.
    pub(super) fn header(&self, head: Rect) -> Line<'static> {
        let w = head.width as usize;
        let Some(id) = &self.current else {
            return Line::default();
        };
        let Some(t) = self.cur() else {
            return Line::styled(format!("{} …", super::hosts::short(id)), th::MUTED.fg());
        };
        // What the Figma header says and nothing else: the brand and the counts on the left, the
        // context, the pressing limit and the eco estimate on the right. The title, the folder and
        // the branch are the sidebar's and the card's; the terminal title has the title too.
        let (lead, need_at) = self.header_lead(w);
        if let Some((x, n)) = need_at {
            self.hit(Rect::new(head.x + x, head.y, n, 1), Hit::Need);
        }
        self.where_line(
            w,
            lead,
            "",
            None,
            "",
            self.context_chip(w)
                .map(|c| (2, c, Some(Hit::Usage)))
                .into_iter()
                .chain(self.usage_chip(w).map(|c| (3, c, Some(Hit::Usage))))
                .chain(self.eco_chip(w).map(|c| (4, c, Some(Hit::Usage))))
                .chain(self.warning_chip().map(|c| (0, c, None)))
                .chain(self.host_chip(&t.id))
                .chain(self.link_chip())
                .collect(),
            head,
        )
    }

    /// `▍RIPPERDOC · 4 threads · 1 needs you`: the brand and the counts, the line's lead (the threads
    /// from 80 columns), and where the click target of `needs you` is (column, width) when the
    /// picker has threads to list.
    fn header_lead(&self, w: usize) -> (Vec<Span<'static>>, Option<(u16, u16)>) {
        let mut lead = vec![
            Span::styled("▍", th::MARK.fg()),
            Span::styled(brand(w), th::TEXT.fg().bold()),
        ];
        let threads = self
            .threads
            .iter()
            .filter(|t| !matches!(t.role, Role::Worker { .. }))
            .count();
        if w >= 80 && threads > 0 {
            let s = if threads == 1 { "" } else { "s" };
            lead.push(Span::styled(
                format!(" · {threads} thread{s}"),
                th::MUTED.fg(),
            ));
        }
        let waiting = self.threads.iter().filter(|t| self.waits(t)).count();
        let mut at = None;
        // The link chip needs the room more than the count of what waits does.
        if waiting > 0 && self.link_up(self.current.as_deref()) {
            lead.push(Span::styled(" · ", th::MUTED.fg()));
            let x: usize = lead.iter().map(Span::width).sum();
            let text = needs_you(waiting);
            at = (!self.needing().is_empty()).then_some((x as u16, text.width() as u16));
            lead.push(Span::styled(text, th::ATTENTION.fg().bold()));
        }
        (lead, at)
    }

    /// `○ reconnecting…` (red) while ripd does not answer: the first thing a phone on a bad
    /// network needs to know. Nothing while it does.
    fn link_chip(&self) -> Option<Chip> {
        (!self.link_up(self.current.as_deref())).then(|| {
            (
                0,
                vec![Span::styled("○ reconnecting…", th::ERROR.fg().bold())],
                None,
            )
        })
    }

    /// `@mini`: the thread runs on a saved host.
    fn host_chip(&self, id: &str) -> Option<Chip> {
        let name = &self.peers[self.host_of(id)?].name;
        Some((
            4,
            vec![Span::styled(format!("@{name}"), th::ACCENT.fg())],
            None,
        ))
    }

    /// `○ mini offline`: saved hosts that do not answer (their rows stay, dimmed).
    fn hosts_chip(&self) -> Option<Span<'static>> {
        let down = self.down_hosts();
        let text = match down.as_slice() {
            [] => return None,
            [one] => format!("○ {one} offline"),
            more => format!("○ {} hosts offline", more.len()),
        };
        Some(Span::styled(text, th::WARNING.fg()))
    }

    /// A thread that waits for an answer (approval or question) and that the person can reach.
    fn waits(&self, t: &Thread) -> bool {
        t.state == State::AwaitingApproval
            && !self.offline(&t.id)
            && !matches!(t.role, Role::Worker { .. })
    }

    /// Threads other than the open one that wait for an answer (approval or question).
    pub(super) fn needing(&self) -> Vec<&Thread> {
        self.threads
            .iter()
            .filter(|t| {
                self.waits(t)
                    && !(self.screen == Screen::Thread && self.current.as_deref() == Some(&t.id))
            })
            .collect()
    }

    /// The row above the prompt while the view is off the end: a small pill in the middle of the
    /// transcript, `↓ bottom · 2 new  Ctrl+e` (the count of rows that came in meanwhile, once there
    /// are some, and the key). A click, or Ctrl+e, is back at the end.
    ///
    /// Grok Build (Apache-2.0) has a lone `▼` there (`app/agent_view/render.rs`
    /// `draw_scroll_arrow`, `hit_follow_indicator`: centred on the row under the transcript, grey,
    /// brighter under the pointer, a click goes to the end); here it is the design's label on a
    /// surface.
    fn bottom_pill(&self, f: &mut Frame, chat: Rect, row: Rect) {
        let new = self.anchor.1.saturating_sub(self.bottom);
        let mut spans = vec![
            Span::styled(" ↓ ", th::ACCENT.fg()),
            Span::styled("bottom", th::TEXT.fg()),
        ];
        if new > 0 {
            spans.push(Span::styled(format!(" · {new} new"), th::MUTED.fg()));
        }
        spans.push(Span::styled("  Ctrl+e ", th::MARK.fg()));
        let line = Line::from(spans);
        let w = (line.width() as u16).min(chat.width);
        let at = Rect::new(chat.x + (chat.width - w) / 2, row.y, w, 1);
        f.render_widget(line.style(th::RAISED.bg_style()), at);
        self.hit(at, Hit::Bottom);
    }

    // ---- overlays ----------------------------------------------------------------------

    fn draw_overlay(&self, f: &mut Frame) {
        let area = f.area();
        f.render_widget(Clear, area);
        th::wash(f.buffer_mut(), area);
        let w = area.width as usize;
        // A delete asks in the footer, over two rows when it does not fit in one.
        let ask: Vec<Line> = match &self.overlay {
            Some(Overlay::Picker(Picker {
                confirm: Some(id),
                ignored,
                ..
            })) => self.threads.iter().find(|t| &t.id == id).map(|t| {
                let mut rows = vec![];
                // The title gives way so that the `y / N` always stays in the two rows.
                let room = (2 * w).saturating_sub(48);
                let q = match ignored {
                    Some(what) => format!("{what} — y / N"),
                    // The worktree and its branch go with the thread: say so before the y.
                    None if t.worktree.is_some() => format!(
                        "delete \"{}\", its history, worktree and branch? y / N",
                        clip(&self.label(t), room.saturating_sub(24).max(6))
                    ),
                    None => format!(
                        "delete \"{}\" and its history? y / N",
                        clip(&self.label(t), room.max(6))
                    ),
                };
                wrap(&mut rows, &q, w, th::WARNING.fg().bold(), " ");
                rows.truncate(2);
                rows
            }),
            _ => None,
        }
        .unwrap_or_default();
        // A refusal (the reason first, the way out after it) wraps over up to four rows
        // instead of being cut at the end of one.
        let ask = if ask.is_empty() && !self.status.is_empty() {
            let mut rows = vec![];
            wrap(
                &mut rows,
                &self.status,
                w.saturating_sub(1),
                th::ERROR.fg(),
                " ",
            );
            rows.truncate(4);
            rows
        } else {
            ask
        };
        let [head, body, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(ask.len().max(1) as u16),
        ])
        .areas(area);
        // The keys of the layer (`keys`, the footer's own table), or, for Orchestrate, its wordings.
        let keyed: Vec<(&str, &str)> = match &self.overlay {
            Some(Overlay::Picker(p)) => {
                self.draw_picker(f, p, head, body);
                keys::footer(keys::Ctx::Picker, keys::Flags::default())
            }
            Some(Overlay::Import(m)) => {
                self.draw_import(f, m, head, body);
                keys::footer(keys::Ctx::Import, keys::Flags::default())
            }
            Some(Overlay::Orch(o)) => self.draw_orch(f, o, head, body).to_vec(),
            Some(
                Overlay::Settings(_)
                | Overlay::Model(_)
                | Overlay::Diff(_)
                | Overlay::Viewer(_)
                | Overlay::Rows(_)
                | Overlay::List(_)
                | Overlay::Usage(_),
            )
            | None => vec![],
        };
        if !ask.is_empty() {
            return f.render_widget(Paragraph::new(ask), foot);
        }
        f.render_widget(foot_hints(&keyed, w), foot);
    }

    /// The resume picker: a bordered dialog (pad 2) with a search row and the count at its right and
    /// one flat list of threads, newest first: the picked one over four rows (title and age,
    /// `project / agent / branch / state` with `@host` for another machine, the last prompt and the
    /// last reply, the last two where the transcript is known here), the others over two and a gap.
    /// On a narrow screen two rows for the picked one and one for the others.
    fn draw_picker(&self, f: &mut Frame, p: &Picker, head: Rect, body: Rect) {
        let rows = self.picked_in(p);
        let hidden = self
            .threads
            .iter()
            .filter(|t| t.archived_at.is_some())
            .count();
        let n = plural(rows.len(), "session");
        let counts = match (p.archived, hidden) {
            _ if p.need => vec![format!("{} need you", rows.len())],
            (_, 0) => vec![n],
            (true, _) => vec![format!("{n} · archived shown"), n],
            (false, h) => vec![
                format!("{n} · {h} archived (Ctrl+l)"),
                format!("{n} · {h} archived"),
                n,
            ],
        };
        // The card is as tall as its list, not as the screen.
        let m = margin(head.width);
        let dw = head.width.saturating_sub(2 * m);
        let fw = dw.saturating_sub(2) as usize;
        let pad = layout::FRAME_PAD as usize;
        let w = fw.saturating_sub(2 * pad);
        let sel = p.sel.min(rows.len().saturating_sub(1));
        // Blocks of lines: a thread (what its click is, its lines).
        let tall = w >= 56;
        // The rows span the frame (the highlight reaches both edges); their text keeps the padding.
        let padded = |l: Line<'static>| {
            let style = l.style;
            let mut spans = vec![Span::raw(" ".repeat(pad))];
            spans.extend(l.spans);
            let used: usize = spans.iter().map(Span::width).sum();
            // To the edge, so the highlight of the picked row reaches it.
            spans.push(Span::raw(" ".repeat(fw.saturating_sub(used))));
            Line::from(spans).style(style)
        };
        // `None` is a day's separator: a row of its own, never the selected one.
        let mut blocks: Vec<(Option<usize>, Vec<Line>)> = vec![];
        let mut day = None;
        for (i, t) in rows.iter().enumerate() {
            let d = self.day_of(t);
            if day != Some(d) {
                day = Some(d);
                blocks.push((None, vec![padded(Line::styled(d.word(), th::MUTED.fg()))]));
            }
            blocks.push((
                Some(i),
                self.picker_item(t, i == sel, w, tall)
                    .into_iter()
                    .map(&padded)
                    .collect(),
            ));
        }
        // The gap after the last thread is not a row of the card.
        if let Some((_, l)) = blocks.last_mut()
            && l.last()
                .is_some_and(|l| l.spans.iter().all(|s| s.content.trim().is_empty()))
        {
            l.pop();
        }
        let want: usize = blocks.iter().map(|(_, l)| l.len()).sum::<usize>().max(1);
        // Border, a blank row, the search row, its rule and the list.
        let dh = ((want + 5) as u16).min(head.height + body.height);
        let dialog = Rect::new(head.x + m, head.y, dw, dh);
        let layout::Card { frame, inner } = layout::card(f, dialog, "Resume session", true);
        self.hit(
            Rect::new(dialog.right().saturating_sub(6), dialog.y, 5, 1),
            Hit::SettingsClose,
        );
        let [filter_a, rule_a, list_a] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(inner);
        // `THREADS › filter`, and at the right the machine chip (once there is more than one
        // machine) and the count; the count gives way on a narrow screen, the filter's room first.
        let chip = (!self.peers.is_empty()).then(|| {
            let name = match p.machine {
                0 => "all machines".to_string(),
                1 => self.this_name(),
                m => self.peers[m - 2].name.clone(),
            };
            let bg = if self.hover == Some(Hit::PickHost) {
                th::HOVER
            } else {
                th::RAISED
            }
            .bg_style();
            chips::chip(
                &icon(Icon::Host),
                th::ACCENT,
                &name,
                true,
                bg,
                th::TEXT.fg(),
            )
        });
        let chip_w: usize = chip.iter().flatten().map(Span::width).sum();
        let narrow = w < 50;
        let lead = if narrow { "› " } else { "THREADS › " };
        let count = fit(&counts, w.saturating_sub(lead.width() + 6 + chip_w + 2));
        let room = w.saturating_sub(lead.width() + count.width() + chip_w + 2);
        let shown = tail(&p.filter, room);
        let field = if p.filter.is_empty() {
            Span::styled(
                clip(if narrow { "filter" } else { "type to filter" }, room),
                th::MUTED.fg(),
            )
        } else {
            Span::raw(shown.clone())
        };
        let used = lead.width() + field.width() + count.width() + chip_w + usize::from(chip_w > 0);
        let mut head = vec![
            Span::styled(lead, th::MUTED.fg()),
            field,
            Span::raw(" ".repeat(w.saturating_sub(used))),
            Span::styled(count, th::MUTED.fg()),
        ];
        if let Some(c) = chip {
            head.push(Span::raw(" "));
            self.hit(
                Rect::new(
                    filter_a.x + (w - chip_w) as u16,
                    filter_a.y,
                    chip_w as u16,
                    1,
                ),
                Hit::PickHost,
            );
            head.extend(c);
        }
        f.render_widget(Line::from(head), filter_a);
        f.render_widget(Line::styled("─".repeat(w), th::BORDER.fg()), rule_a);
        f.set_cursor_position((
            filter_a.x + lead.width() as u16 + shown.width() as u16,
            filter_a.y,
        ));
        if rows.is_empty() {
            let none = if self.threads.is_empty() {
                "no sessions yet"
            } else {
                "no matching sessions"
            };
            f.render_widget(Line::styled(none, th::MUTED.fg()), list_a);
            return;
        }
        let h = list_a.height as usize;
        let list_full = Rect::new(frame.x, list_a.y, frame.width, list_a.height);
        let on = blocks
            .iter()
            .position(|(i, _)| *i == Some(sel))
            .unwrap_or_default();
        let (mut top, mut used) = (on, blocks[on].1.len());
        while top > 0 && used + blocks[top - 1].1.len() <= h {
            top -= 1;
            used += blocks[top].1.len();
        }
        let mut lines: Vec<Line> = vec![];
        for (i, l) in blocks.into_iter().skip(top) {
            if lines.len() >= h {
                break;
            }
            let at = list_a.y + lines.len() as u16;
            let n = l.len().min(h - lines.len()) as u16;
            if let Some(i) = i {
                self.hit(Rect::new(list_full.x, at, list_full.width, n), Hit::Pick(i));
            }
            lines.extend(l);
        }
        lines.truncate(h);
        f.render_widget(Paragraph::new(lines), list_full);
    }

    /// The last text of `kind` the transcript of `id` has here, in one line.
    fn last_text(&self, id: &str, kind: EventKind) -> Option<String> {
        let e = self.events.get(id)?.iter().rev().find(|e| e.kind == kind)?;
        let text = flat(&e.payload["text"])
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        Some(text).filter(|t| !t.is_empty())
    }

    /// The day a thread was last active on, in local time, for the separators of the picker.
    fn day_of(&self, t: &Thread) -> Day {
        let day = |ts| super::chat::local_day(ts);
        match (day(self.ripd_now()), self.last_active(t).and_then(day)) {
            (Some(now), Some(d)) if d >= now => Day::Today,
            (Some(now), Some(d)) if d == now - 1 => Day::Yesterday,
            _ => Day::Earlier,
        }
    }

    /// One thread of the picker: see `draw_picker`.
    fn picker_item(&self, t: &Thread, on: bool, w: usize, tall: bool) -> Vec<Line<'static>> {
        let (state, glyph, color) = state_style(t.state);
        let glyph = if t.state == State::Running {
            self.spinner().to_string()
        } else {
            glyph
        };
        let role = match (&t.role, &t.created_by) {
            (Role::Plain, Some(_)) => "↳ ",
            (Role::Plain, None) => "",
            (Role::Coordinator { .. }, _) => "C ",
            (Role::Worker { .. }, _) => "  W ",
        };
        let (badge, off) = (self.badge(&t.id), self.offline(&t.id));
        let age = self.last_active(t).map_or(String::new(), age);
        let lead = if on {
            format!("{} ", icon(Icon::Select))
        } else {
            "  ".into()
        };
        // Title, then the age flush right.
        let head = format!("{lead}{role}");
        let room = w.saturating_sub(head.width() + 2 + age.width() + 1);
        let title = clip(&self.label(t), room);
        let pad = " ".repeat(room.saturating_sub(title.width()) + 1);
        let mut out = vec![Line::from(vec![
            Span::styled(
                head,
                if on {
                    th::ACCENT.fg().bold()
                } else {
                    Style::new()
                },
            ),
            Span::styled(
                format!("{glyph} "),
                if off { th::MUTED.fg() } else { color.fg() },
            ),
            Span::styled(
                title,
                match (on, off) {
                    (_, true) => th::MUTED.fg(),
                    (true, _) => th::TEXT.fg().bold(),
                    _ => th::TEXT.fg(),
                },
            ),
            Span::raw(pad),
            Span::styled(age, th::MUTED.fg()),
        ])];
        let indent = " ".repeat(lead.width() + role.width() + 2);
        let plain = |text: String, st: Style| {
            Line::from(vec![
                Span::raw(indent.clone()),
                Span::styled(clip(&text, w.saturating_sub(indent.width() + 1)), st),
            ])
        };
        let mut meta = vec![
            crate::activity::folder(&t.project).to_string(),
            provider_name(&t.provider),
        ];
        if let Some(wt) = &t.worktree {
            meta.push(wt.branch.clone());
        }
        if let (true, Some(p)) = (tall, &t.created_by) {
            meta.push(format!("from {}", clip(&self.parent_label(p), 24)));
        }
        meta.push(state.to_string());
        if t.archived_at.is_some() {
            meta.push("archived".into());
        }
        if t.imported_from.is_some() {
            meta.push("t3".into());
        }
        if off {
            meta.push("offline".into());
        }
        if on || tall {
            // The machine, once there is more than one: another machine is a tag (` ◇ mini `, as on
            // Home), this one is plain text.
            let (at, tag) = match (badge, self.host_of(&t.id)) {
                (Some(h), Some(_)) => {
                    let tag = chips::host_tag(h, on);
                    (tag.iter().map(Span::width).sum::<usize>() + 1, tag)
                }
                (Some(h), None) => (
                    format!(" · {h}").width(),
                    vec![Span::styled(format!(" · {h}"), th::MUTED.fg())],
                ),
                _ => (0, vec![]),
            };
            let room = w.saturating_sub(indent.width() + 1 + at);
            let mut line = vec![
                Span::raw(indent.clone()),
                Span::styled(clip(&meta.join(" / "), room), th::MUTED.fg()),
            ];
            if self.host_of(&t.id).is_some() {
                line.push(Span::raw(" "));
            }
            line.extend(tag);
            out.push(Line::from(line));
        }
        if on && tall {
            if let Some(p) = self.last_text(&t.id, EventKind::UserMsg) {
                out.push(plain(p, th::TEXT.fg()));
            }
            if let Some(a) = self.last_text(&t.id, EventKind::AgentText) {
                out.push(plain(a, th::MUTED.fg()));
            }
        }
        if tall && !on {
            out.push(Line::default());
        }
        if on {
            out = out.into_iter().map(th::lift).collect();
        }
        out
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
            let ok = format!("[{}]", icon(Icon::Check));
            let mark = if done {
                ok.as_str()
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
                    if i == sel {
                        format!("{} ", icon(Icon::Select))
                    } else {
                        "  ".into()
                    },
                    clip(&t.title, w.saturating_sub(7))
                ),
                format!("      {}", fit(&tiers, w.saturating_sub(6))),
            ];
            lines.extend(two.into_iter().map(|s| {
                let pad = " ".repeat(w.saturating_sub(s.width()));
                let line = Line::styled(
                    format!("{s}{pad}"),
                    if done { th::MUTED.fg() } else { Style::new() },
                );
                if i == sel { th::lift(line) } else { line }
            }));
        }
        f.render_widget(Paragraph::new(lines), body);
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

/// The groups of the picker's list.
#[derive(Clone, Copy, PartialEq)]
enum Day {
    Today,
    Yesterday,
    Earlier,
}

impl Day {
    fn word(self) -> &'static str {
        match self {
            Day::Today => "TODAY",
            Day::Yesterday => "YESTERDAY",
            Day::Earlier => "EARLIER",
        }
    }
}

fn item_text(it: Item) -> (String, &'static str) {
    match it {
        Item::New => ("New thread".into(), keys::key("new")),
        Item::Resume => ("Resume".into(), keys::key("threads")),
        Item::Orch => ("Orchestrate".into(), keys::key("orch")),
        Item::Settings => ("Settings".into(), keys::key("settings")),
        Item::Help => ("Help & keys".into(), keys::key("help")),
        Item::Import(n) => (
            format!("Import from T3 Code ({n})"),
            keys::key("home_import"),
        ),
        Item::Quit => ("Quit".into(), keys::key("quit")),
    }
}

/// The title row at `y` and the `n` threads under it, `w` columns from `x`, one row each (nothing
/// for `n` = 0).
fn recent_rects(x: u16, y: u16, w: u16, n: usize) -> (Rect, Vec<Rect>) {
    if n == 0 {
        return (Rect::default(), vec![]);
    }
    (
        Rect::new(x, y, w, 1),
        (0..n as u16)
            .map(|i| Rect::new(x, y + 1 + i, w, 1))
            .collect(),
    )
}

/// The longest option that fits in `w` columns; when none does, the last one clipped.
pub(super) fn fit<S: AsRef<str>>(opts: &[S], w: usize) -> String {
    opts.iter()
        .map(AsRef::as_ref)
        .find(|o| o.width() <= w)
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
            spans.push(Span::styled(sep, th::DIM.fg()));
        }
        spans.push(Span::styled(k.to_string(), th::SECONDARY.fg().bold()));
        spans.push(Span::styled(format!(":{d}"), th::MUTED.fg()));
        used += need;
    }
    Line::from(spans)
}

/// The footer of a layer: `hints` from the left rail of the grid (`pad_x`), as a thread's footer.
pub(super) fn foot_hints(items: &[(&str, &str)], w: usize) -> Line<'static> {
    let pad = pad_x(w as u16) as usize;
    let mut line = hints(items, w.saturating_sub(2 * pad));
    line.spans.insert(0, Span::raw(" ".repeat(pad)));
    line
}

/// `1 needs you`, `3 need you`.
fn needs_you(n: usize) -> String {
    format!("{n} need{} you", if n == 1 { "s" } else { "" })
}

/// `left`, then `right` flush against the right edge.
fn spread<'a>(mut left: Vec<Span<'a>>, right: Vec<Span<'a>>, w: usize) -> Line<'a> {
    let l: usize = left.iter().map(Span::width).sum();
    let r: usize = right.iter().map(Span::width).sum();
    left.push(Span::raw(" ".repeat(w.saturating_sub(l + r).max(1))));
    left.extend(right);
    Line::from(left)
}

pub(super) fn bar(title: &str, right: &str, w: usize) -> Line<'static> {
    let pad = pad_x(w as u16) as usize;
    let room = w.saturating_sub(title.width() + 2 + 2 * pad);
    Line::from(vec![
        Span::styled(format!("{}{title}", " ".repeat(pad)), th::TEXT.fg().bold()),
        Span::styled(format!("  {}", clip(right, room)), th::MUTED.fg()),
    ])
}

pub(super) fn state_style(s: State) -> (&'static str, String, th::Role) {
    match s {
        State::Idle => ("idle", icon(Icon::Idle), th::OK),
        State::Running => ("running", icon(Icon::Running), th::WARNING),
        State::AwaitingApproval => ("approval", icon(Icon::Approval), th::ACCENT),
        State::Failed => ("failed", icon(Icon::Failed), th::ERROR),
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

/// `now`, `12m`, `3h`, `2d` for `ms` milliseconds ago.
fn home_age(ms: i64) -> String {
    match (ms / 1000).max(0) {
        0..60 => "now".into(),
        s @ 60..3600 => format!("{}m", s / 60),
        s @ 3600..86400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86400),
    }
}

/// The one way a folder is written on screen: `$HOME` as `~`; when still longer than `max`, the
/// middle goes (`~/…/ripperdoc-tui`, `/…/tmp/acme-api`): the start and the last folders stay whole,
/// whatever the room, so the same folder reads the same everywhere and only gets shorter.
pub(super) fn short_path(p: &str, max: usize) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let p = match p.strip_prefix(&home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => p.to_string(),
    };
    if p.width() <= max {
        return p;
    }
    let parts: Vec<&str> = p.split('/').collect();
    // `~` (or the root) stays in front; then as many of the last folders as fit after the `…`.
    for first in 2..parts.len() {
        let s = format!("{}/…/{}", parts[0], parts[first..].join("/"));
        if s.width() <= max {
            return s;
        }
    }
    format!("…{}", tail(&p, max.saturating_sub(1)))
}

pub(super) fn approval_what(p: &Value) -> String {
    // A question: what is asked (the first one; `+2` for the others).
    if let Some(qs) = p["questions"].as_array().filter(|q| !q.is_empty()) {
        let first = flat(&qs[0]["question"]);
        return match qs.len() {
            1 => first,
            n => format!("{first} (+{})", n - 1),
        };
    }
    let tc = &p["tool_call"];
    format!("{} {}", flat(&tc["title"]), brief(&tc["rawInput"])).replace('\n', " ")
}

/// Word-wrap at `w` columns, keeping the message's own newlines and indentation; `first` leads
/// the first row and the rest are indented by its width. Words longer than a row are split.
/// Everything is measured in display columns, so a wide character (CJK, emoji) never overflows.
pub(super) fn wrap(out: &mut Vec<Line<'static>>, text: &str, w: usize, style: Style, first: &str) {
    if text.is_empty() {
        return;
    }
    let pad = first.width();
    let room = w.saturating_sub(pad).max(1);
    let mut lead = first.to_string();
    for para in text.replace('\t', "    ").split('\n') {
        for row in fold(para, room) {
            out.push(Line::styled(format!("{lead}{row}"), style));
            lead = " ".repeat(pad);
        }
    }
}

pub(super) fn fold(para: &str, room: usize) -> Vec<String> {
    fold_rows(para, room).into_iter().map(|r| r.text).collect()
}

/// A row of a folded paragraph: its text, the byte offset in the paragraph of its first source
/// character and the columns of indentation in front of it.
struct Folded {
    text: String,
    from: usize,
    ind: usize,
}

fn fold_rows(para: &str, room: usize) -> Vec<Folded> {
    let room = room.max(1);
    let body = para.trim_start_matches(' ');
    let lead = para.len() - body.len();
    let ind = lead.min(room / 2);
    let blank = || " ".repeat(ind);
    let (mut rows, mut cur, mut n, mut fresh) = (vec![], blank(), ind, true);
    let (mut from, mut pos) = (lead, lead);
    let done = |rows: &mut Vec<Folded>, cur: &mut String, from: usize| {
        rows.push(Folded {
            text: std::mem::replace(cur, blank()),
            from,
            ind,
        });
    };
    for word in body.split(' ') {
        if !fresh && n + 1 + word.width() > room {
            done(&mut rows, &mut cur, from);
            (n, fresh, from) = (ind, true, pos);
        }
        if !fresh {
            cur.push(' ');
            n += 1;
        }
        for (i, ch) in word.char_indices() {
            let cw = ch.width().unwrap_or(0);
            // A row takes at least one character, whatever its width.
            if n + cw > room && n > ind {
                done(&mut rows, &mut cur, from);
                (n, from) = (ind, pos + i);
            }
            cur.push(ch);
            n += cw;
        }
        fresh = false;
        pos += word.len() + 1;
    }
    done(&mut rows, &mut cur, from);
    rows
}

/// The prompt text folded at `room` columns, and where byte offset `at` of it falls on screen:
/// (row, column). Empty text has no rows.
pub(super) fn layout(text: &str, room: usize, at: usize) -> (Vec<String>, (usize, usize)) {
    if text.is_empty() {
        return (vec![], (0, 0));
    }
    let at = super::edit::clamp(text, at);
    let (mut out, mut found, mut base) = (vec![], (0, 0), 0);
    for para in text.split('\n') {
        let tabs = para.replace('\t', "    ");
        let rows = fold_rows(&tabs, room);
        if (base..=base + para.len()).contains(&at) {
            let q = at - base;
            // Offset in the paragraph with its tabs spread out.
            let q = q + 3 * para[..q].matches('\t').count();
            let i = rows.iter().rposition(|r| r.from <= q).unwrap_or(0);
            let r = &rows[i];
            let col = if q < r.from {
                q.min(r.ind)
            } else {
                r.ind + tabs[r.from..q].width()
            };
            found = (out.len() + i, col);
        }
        out.extend(rows.into_iter().map(|r| r.text));
        base += para.len() + 1;
    }
    (out, found)
}

/// The last `w` columns of `s` (a field that scrolls so its end stays visible).
pub(crate) fn tail(s: &str, w: usize) -> String {
    let (mut n, mut at) = (0, s.len());
    for (i, c) in s.char_indices().rev() {
        let cw = c.width().unwrap_or(0);
        if n + cw > w {
            break;
        }
        n += cw;
        at = i;
    }
    s[at..].to_string()
}

/// `1 thread`, `2 threads`.
pub(super) fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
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
        // An image of a tool result (a file of ripd, or data from before it stored files).
        Value::Object(o) if o.get("type").is_some_and(|t| t == "image") => "[image]".into(),
        Value::Object(o) => o
            .get("text")
            .or_else(|| o.get("content"))
            .map_or_else(|| v.to_string(), flat),
        _ => v.to_string(),
    }
}

/// The text of an error payload without a dangling colon: ripd says `claude exited (...):` and
/// then what the agent wrote to stderr, which may be nothing.
pub(super) fn error_text(v: &Value) -> String {
    let text = flat(v);
    let text = text.trim_end().trim_end_matches(':').trim_end();
    // `Claude AI usage limit reached|1796466986`: the number is the reset (ripd reads it; a person
    // has no use for it).
    match text.rsplit_once('|') {
        Some((what, epoch))
            if epoch.len() >= 9
                && epoch.bytes().all(|b| b.is_ascii_digit())
                && what.to_lowercase().contains("limit") =>
        {
            what.trim_end().to_string()
        }
        _ => text.to_string(),
    }
}

/// One-line summary of a tool input: its command or path when it has one.
pub(super) fn brief(input: &Value) -> String {
    ["command", "file_path", "path", "pattern", "url"]
        .iter()
        .find_map(|k| input[k].as_str())
        .map_or_else(|| flat(input), String::from)
}
