//! Inline images (stage 2): the kitty graphics protocol in a terminal that has it (Rex, Ghostty,
//! kitty), a one-line text everywhere else.
//!
//! The picture is drawn with Unicode placeholders (`ratatui-image`): the cells of the image carry
//! the image id in their colour, the terminal paints the picture under them. So it scrolls, is
//! covered by popups and goes away with a redraw like any text; nothing is positioned. The image
//! data is sent once, outside the frame (`ratatui-image` would hide it in a cell, which a popup
//! can overwrite before it is flushed).
//!
//! The transcript keeps lines only: [`block`] reserves a caption and `rows` rows, each carrying a
//! sentinel span, and the frame calls [`scan`] on the visible lines and [`paint`] over them.
//! Decoding runs on a worker thread; the size of the block comes from the header of the file.

use image::{DynamicImage, ImageReader, Limits};
use ratatui::{
    buffer::Buffer,
    layout::{Rect, Size},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear, Widget},
};
use ratatui_image::{
    protocol::kitty::Kitty,
    sliced::{SignedPosition, SlicedImage, SlicedProtocol},
};
use std::{
    cell::RefCell,
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
};

use super::theme as th;
use unicode_width::UnicodeWidthStr;

/// A block is at most this wide (cells) and this high.
const MAX_COLS: u16 = 72;
const MAX_ROWS: u16 = 14;
/// The decoded image is kept at most this many pixels on its longer side.
const MAX_SRC: u32 = 1600;
/// A file bigger than this is not read (ripd's limit for an attachment).
const MAX_FILE: u64 = 20 * 1024 * 1024;
/// Images the terminal holds for us; the least recently drawn go first.
const KEEP: usize = 12;
/// The rows of a thumbnail in the prompt.
pub(super) const THUMB: u16 = 3;
/// The private-use character a sentinel span starts with.
const MARK: char = '\u{E5E5}';

/// Bumped when something that changes lines is ready (a rendered diagram): the transcript cache
/// includes it.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// Something was sent to the terminal that [`clear`] has to take back.
static SENT: AtomicBool = AtomicBool::new(false);

pub(super) fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// Whether pictures are drawn at all in this terminal.
pub(super) fn enabled() -> bool {
    with(|s| s.enabled)
}

/// Nothing goes to the terminal (a dump of the screens draws pictures into its cells only).
pub(super) fn disable() {
    with(|s| s.enabled = false);
}

pub(super) fn bump() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

// ---- the terminal ------------------------------------------------------------------------------

/// Whether this terminal draws kitty graphics with Unicode placeholders. WezTerm speaks the
/// protocol but not the placeholders, tmux needs a passthrough: both get the text. Never in a test
/// (unless it asks), and `RIPPERDOC_IMAGES=0|1` decides when the guess is wrong.
pub(super) fn detect(var: impl Fn(&str) -> Option<String>) -> bool {
    match var("RIPPERDOC_IMAGES").as_deref() {
        Some("0") => return false,
        Some("1") => return true,
        _ => {}
    }
    if var("TMUX").is_some() {
        return false;
    }
    let (prog, term) = (
        var("TERM_PROGRAM").unwrap_or_default(),
        var("TERM").unwrap_or_default(),
    );
    matches!(prog.as_str(), "rex" | "ghostty")
        || term.contains("kitty")
        || term.contains("ghostty")
        || var("KITTY_WINDOW_ID").is_some()
}

/// Pixels of a cell, from the terminal's size report; a terminal that reports none gets 10x20.
pub(super) fn font() -> (u16, u16) {
    // SAFETY: `ioctl` only fills the struct it is given.
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut ws) } == 0;
    cell_px(ok.then_some((ws.ws_col, ws.ws_row, ws.ws_xpixel, ws.ws_ypixel)))
}

/// A cell in pixels from a size report `(cols, rows, width_px, height_px)`; no report, or one
/// without pixels (many terminals send zeros), gives 10x20.
pub(super) fn cell_px(report: Option<(u16, u16, u16, u16)>) -> (u16, u16) {
    match report {
        Some((c, r, w, h)) if c > 0 && r > 0 && w >= c && h >= r => (w / c, h / r),
        _ => (10, 20),
    }
}

// ---- the store -----------------------------------------------------------------------------------

enum Src {
    Loading,
    Ready(Arc<DynamicImage>),
    Failed,
}

struct Proto {
    sliced: SlicedProtocol,
    id: Option<u32>,
    used: u64,
}

type Key = (PathBuf, u16, u16, (u16, u16));

struct Store {
    /// Pixels of a file, from its header (`None`: not readable, not allowed, not an image).
    dims: HashMap<PathBuf, Option<(u32, u32)>>,
    src: HashMap<PathBuf, Src>,
    protos: HashMap<Key, Proto>,
    /// Sentinel key to the file of a block built by [`block`].
    keys: HashMap<u64, PathBuf>,
    tick: u64,
    tx: Sender<(PathBuf, Option<DynamicImage>)>,
    rx: Receiver<(PathBuf, Option<DynamicImage>)>,
    enabled: bool,
    /// Where the files of the transcript live; nothing else is read for it.
    root: PathBuf,
    /// What went to the terminal, in a test.
    #[cfg(test)]
    out: Vec<String>,
}

impl Store {
    fn new() -> Self {
        let (tx, rx) = channel();
        Self {
            dims: HashMap::new(),
            src: HashMap::new(),
            protos: HashMap::new(),
            keys: HashMap::new(),
            tick: 0,
            tx,
            rx,
            enabled: !cfg!(test) && detect(|k| std::env::var(k).ok()),
            root: rip_proto::home_dir().join("attachments"),
            #[cfg(test)]
            out: vec![],
        }
    }

    /// Bytes for the terminal, now: before whatever the frame writes.
    fn send(&mut self, s: &str) {
        #[cfg(test)]
        self.out.push(s.into());
        // Only where pictures are drawn at all (a dump of the screens builds them without).
        #[cfg(not(test))]
        if self.enabled {
            let mut o = std::io::stdout();
            let _ = o.write_all(s.as_bytes());
            let _ = o.flush();
            SENT.store(true, Ordering::Relaxed);
        }
        #[cfg(test)]
        SENT.store(true, Ordering::Relaxed);
    }

    /// The size of the picture of `p` in pixels. A file counts only when it is a regular file (not
    /// a link) of a sane size, which `root` (the transcript) must also hold.
    fn dims(&mut self, p: &Path, within_root: bool) -> Option<(u32, u32)> {
        if within_root && !readable(p, &self.root) {
            return None;
        }
        *self.dims.entry(p.to_path_buf()).or_insert_with(|| {
            let m = std::fs::symlink_metadata(p).ok()?;
            if !m.is_file() || m.len() > MAX_FILE {
                return None;
            }
            ImageReader::open(p)
                .ok()?
                .with_guessed_format()
                .ok()?
                .into_dimensions()
                .ok()
        })
    }

    /// Start decoding `p` (once).
    fn want(&mut self, p: &Path) {
        if self.src.contains_key(p) {
            return;
        }
        self.src.insert(p.to_path_buf(), Src::Loading);
        let (tx, p) = (self.tx.clone(), p.to_path_buf());
        std::thread::spawn(move || {
            let img = decode(&p);
            let _ = tx.send((p, img));
        });
    }

    /// The decoded image, as a protocol of `cols` x `rows` cells: made on first use, and its
    /// data sent to the terminal then.
    fn proto(&mut self, p: &Path, cols: u16, rows: u16) -> Option<&Proto> {
        let font = font();
        let key = (p.to_path_buf(), cols, rows, font);
        if !self.protos.contains_key(&key) {
            self.want(p);
            let Some(Src::Ready(img)) = self.src.get(p) else {
                return None;
            };
            let built = build(img, cols, rows);
            let (sliced, apc) = match built {
                Some(b) => b,
                None => {
                    self.src.insert(p.to_path_buf(), Src::Failed);
                    return None;
                }
            };
            // The pixels are not needed once encoded; a resize decodes the file again.
            self.src.remove(p);
            let id = apc
                .split(',')
                .find_map(|t| t.strip_prefix("i=")?.parse().ok());
            self.send(&apc);
            self.protos.insert(
                key.clone(),
                Proto {
                    sliced,
                    id,
                    used: 0,
                },
            );
        }
        let tick = self.tick;
        let pr = self.protos.get_mut(&key)?;
        pr.used = tick;
        Some(&*pr)
    }

    /// After a frame: the images drawn longest ago are taken back from the terminal.
    fn evict(&mut self) {
        self.tick += 1;
        if self.protos.len() <= KEEP {
            return;
        }
        let mut by_age: Vec<_> = self
            .protos
            .iter()
            .map(|(k, p)| (p.used, k.clone()))
            .collect();
        by_age.sort();
        let drop = self.protos.len() - KEEP;
        for (_, k) in by_age.into_iter().take(drop) {
            if let Some(Proto { id: Some(id), .. }) = self.protos.remove(&k) {
                self.send(&format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\"));
            }
        }
    }
}

thread_local! {
    static STORE: RefCell<Store> = RefCell::new(Store::new());
}

fn with<R>(f: impl FnOnce(&mut Store) -> R) -> R {
    STORE.with(|s| f(&mut s.borrow_mut()))
}

/// A file of the transcript: absolute, inside `root`, no `..`.
fn readable(p: &Path, root: &Path) -> bool {
    p.is_absolute()
        && p.starts_with(root)
        && !p
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
}

fn decode(p: &Path) -> Option<DynamicImage> {
    let mut r = ImageReader::open(p).ok()?.with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(10_000);
    limits.max_image_height = Some(10_000);
    limits.max_alloc = Some(400 * 1024 * 1024);
    r.limits(limits);
    let img = r.decode().ok()?;
    Some(if img.width().max(img.height()) > MAX_SRC {
        img.thumbnail(MAX_SRC, MAX_SRC)
    } else {
        img
    })
}

/// The protocol for a `cols` x `rows` box and the escape sequence that sends its data (`None`
/// when the crate gave none, which would draw nothing). The source is sent as it is (at most
/// `MAX_SRC` pixels) and placed with `c=cols,r=rows`: the terminal scales it to the box, so a
/// zoom is as cheap as a thumbnail (the crate's own resize would build a window-sized bitmap).
fn build(img: &DynamicImage, cols: u16, rows: u16) -> Option<(SlicedProtocol, String)> {
    use std::hash::BuildHasher;
    // A random non-zero id, like the crate's own (`Picker::new_protocol_raw`).
    let id = (std::collections::hash_map::RandomState::new().hash_one(0u8) as u32).max(1);
    let kitty = Kitty::new(img.clone(), Size::new(cols, rows), id, false, false, false).ok()?;
    let sliced = SlicedProtocol::Kitty(kitty);
    // The first render carries the data in its first cell, before the placeholder.
    let size = sliced.size();
    let mut scratch = Buffer::empty(Rect::new(0, 0, size.width.max(1), size.height.max(1)));
    SlicedImage::new(&sliced, SignedPosition::from((0, 0))).render(scratch.area, &mut scratch);
    let symbol = scratch[(0, 0)].symbol();
    let apc = &symbol[..symbol.find('\u{10EEEE}')?];
    (!apc.is_empty()).then(|| (sliced, apc.to_string()))
}

/// Take back everything sent: on leaving, and with a panic.
pub(super) fn clear() {
    if SENT.swap(false, Ordering::Relaxed) {
        let mut o = std::io::stdout();
        let _ = o.write_all(b"\x1b_Ga=d,d=A,q=2\x1b\\");
        let _ = o.flush();
    }
}

/// Between frames: the decodes that finished. True when the screen has something new to show.
pub(super) fn poll() -> bool {
    with(|s| {
        let mut any = false;
        while let Ok((p, img)) = s.rx.try_recv() {
            s.src
                .insert(p, img.map_or(Src::Failed, |i| Src::Ready(Arc::new(i))));
            any = true;
        }
        any
    })
}

/// A picture is being decoded.
pub(super) fn busy() -> bool {
    with(|s| s.src.values().any(|v| matches!(v, Src::Loading)))
}

// ---- blocks of the transcript -----------------------------------------------------------------

/// Cells of a `img`-pixel picture in a box of `max_cols` x `max_rows`, kept in proportion and
/// never above its own size.
pub(super) fn fit(img: (u32, u32), font: (u16, u16), max_cols: u16, max_rows: u16) -> (u16, u16) {
    fit_to(img, font, max_cols, max_rows, false)
}

/// [`fit`], and with `grow` a small picture is enlarged to fill the box too.
fn fit_to(
    img: (u32, u32),
    font: (u16, u16),
    max_cols: u16,
    max_rows: u16,
    grow: bool,
) -> (u16, u16) {
    let (iw, ih) = (f64::from(img.0.max(1)), f64::from(img.1.max(1)));
    let (fw, fh) = (f64::from(font.0.max(1)), f64::from(font.1.max(1)));
    let s = (f64::from(max_cols) * fw / iw).min(f64::from(max_rows) * fh / ih);
    let s = if grow { s } else { s.min(1.0) };
    (
        ((iw * s / fw).ceil() as u16).clamp(1, max_cols.max(1)),
        ((ih * s / fh).ceil() as u16).clamp(1, max_rows.max(1)),
    )
}

fn hash(p: &Path) -> u64 {
    p.as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
        })
}

fn row_span(key: u64, row: u16, rows: u16, cols: u16) -> Span<'static> {
    Span::raw(format!("{MARK}{key:x} {row} {rows} {cols}"))
}

/// `[image 1280x720 name]`: what a terminal without kitty graphics shows, and a file that cannot
/// be shown.
fn text(name: &str, dims: Option<(u32, u32)>, w: usize) -> Line<'static> {
    let size = dims.map_or(String::new(), |(x, y)| format!(" {x}×{y}"));
    let full = format!("[image{size} {name}]");
    Line::styled(super::ui::clip(&full, w.max(1)), th::PATH.fg())
}

/// The lines of the image `path` (called `name`) in `w` columns: a caption and the rows of the
/// picture (as sentinels, painted over after the frame's text), or one line of text.
pub(super) fn block(path: &Path, name: &str, w: usize) -> Vec<Line<'static>> {
    with(|s| {
        let dims = s.dims(path, true);
        let Some(d) = dims.filter(|_| s.enabled && w >= 12) else {
            return vec![text(name, dims, w)];
        };
        let (cols, rows) = fit(d, font(), (w as u16).min(MAX_COLS), MAX_ROWS);
        let key = hash(path);
        s.keys.insert(key, path.to_path_buf());
        let caption = format!("{name}  {}×{}", d.0, d.1);
        let hint = "  F4 enlarge";
        let room = w.saturating_sub(caption.width());
        let mut lines = vec![Line::from(vec![
            Span::styled(super::ui::clip(&caption, w.max(1)), th::PATH.fg()),
            Span::styled(if hint.width() <= room { hint } else { "" }, th::FAINT.fg()),
        ])];
        lines.extend((0..rows).map(|r| Line::from(row_span(key, r, rows, cols))));
        lines
    })
}

/// The sentinel rows of a frame's lines that belong to one picture.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Place {
    key: u64,
    /// The index (in the lines given to `scan`) of its first visible row.
    pub line: usize,
    /// Columns before it.
    x: u16,
    /// First visible row of the picture (earlier ones are scrolled off) and how many are shown.
    first: u16,
    shown: u16,
    rows: u16,
    cols: u16,
}

/// A sentinel line (so a selection does not copy it).
pub(super) fn is_row(l: &Line) -> bool {
    l.spans.iter().any(|s| s.content.starts_with(MARK))
}

fn parse(l: &Line) -> Option<(u16, u64, u16, u16, u16)> {
    let at = l.spans.iter().position(|s| s.content.starts_with(MARK))?;
    let x: usize = l.spans[..at].iter().map(Span::width).sum();
    let body = l.spans[at].content.strip_prefix(MARK)?;
    let mut it = body.split(' ');
    let key = u64::from_str_radix(it.next()?, 16).ok()?;
    let mut n = || it.next()?.parse::<u16>().ok();
    Some((x as u16, key, n()?, n()?, n()?))
}

/// The pictures in the visible `lines`, with where they start.
pub(super) fn scan(lines: &[Line]) -> Vec<Place> {
    let mut out: Vec<Place> = vec![];
    for (i, l) in lines.iter().enumerate() {
        let Some((x, key, row, rows, cols)) = parse(l) else {
            continue;
        };
        match out.last_mut() {
            Some(p) if p.key == key && p.line + usize::from(p.shown) == i => p.shown += 1,
            _ => out.push(Place {
                key,
                line: i,
                x,
                first: row,
                shown: 1,
                rows,
                cols,
            }),
        }
    }
    out
}

/// Where a place is on the screen, for a click.
pub(super) fn rect(p: &Place, area: Rect) -> Rect {
    Rect::new(area.x + p.x, area.y + p.line as u16, p.cols, p.shown).intersection(area)
}

pub(super) fn path_of(key: u64) -> Option<PathBuf> {
    with(|s| s.keys.get(&key).cloned())
}

pub(super) fn key(p: &Place) -> u64 {
    p.key
}

/// Draw the pictures of `places` over `area`, which the text of those lines was drawn in.
pub(super) fn paint(buf: &mut Buffer, area: Rect, places: &[Place]) {
    with(|s| {
        for p in places {
            let Some(path) = s.keys.get(&p.key).cloned() else {
                continue;
            };
            let at =
                Rect::new(area.x + p.x, area.y + p.line as u16, p.cols, p.shown).intersection(area);
            // The sentinel text is under the picture: wipe the rows (keeping their colours).
            for y in at.y..at.bottom() {
                for x in at.x..area.right() {
                    if let Some(c) = buf.cell_mut((x, y)) {
                        c.set_symbol(" ");
                    }
                }
            }
            let (cols, rows, first) = (p.cols, p.rows, p.first);
            match s.proto(&path, cols, rows) {
                Some(pr) => {
                    SlicedImage::new(&pr.sliced, SignedPosition::from((0, -(first as i16))))
                        .render(at, buf)
                }
                None => {
                    let note = if matches!(s.src.get(&path), Some(Src::Failed)) {
                        "[image: cannot be shown]"
                    } else {
                        "loading image…"
                    };
                    if first == 0 {
                        buf.set_stringn(
                            at.x,
                            at.y,
                            note,
                            at.width.max(24) as usize,
                            th::MUTED.fg(),
                        );
                    }
                }
            }
        }
        s.evict();
    });
}

// ---- the prompt's thumbnails, the full-screen view --------------------------------------------

/// Rows the prompt's thumbnails take above its chips: none without graphics or pending images.
pub(super) fn thumb_rows(paths: &[PathBuf], screen_h: u16) -> u16 {
    if screen_h < 24 || paths.is_empty() || !with(|s| s.enabled) {
        return 0;
    }
    THUMB
}

/// The pending images side by side in `area`, `THUMB` rows high.
pub(super) fn thumbs(buf: &mut Buffer, area: Rect, paths: &[PathBuf]) {
    with(|s| {
        let font = font();
        let mut x = area.x;
        for p in paths {
            let Some(d) = s.dims(p, false) else { continue };
            let (cols, rows) = fit(d, font, 12, THUMB);
            if x + cols > area.right() {
                break;
            }
            if let Some(pr) = s.proto(p, cols, rows) {
                let at = Rect::new(x, area.y + THUMB.saturating_sub(rows), cols, rows);
                SlicedImage::new(&pr.sliced, SignedPosition::from((0, 0))).render(at, buf);
            }
            x += cols + 1;
        }
        s.evict();
    });
}

/// Where the zoomed picture and the line under it go in `area`: the largest picture that fits
/// above a one-row hint (enlarged if it is small), the two as one block centred in both
/// directions, the hint centred on the picture. Returns `(picture, hint)`; the hint is `hint_w`
/// wide at most.
pub(super) fn zoom(area: Rect, img: (u32, u32), font: (u16, u16), hint_w: u16) -> (Rect, Rect) {
    let (cols, rows) = fit_to(img, font, area.width, area.height.saturating_sub(1), true);
    let x = area.x + (area.width - cols) / 2;
    let y = area.y + (area.height.saturating_sub(rows + 1)) / 2;
    let pic = Rect::new(x, y, cols, rows);
    let hw = hint_w.min(area.width);
    let hx = (i32::from(x) + i32::from(cols) / 2 - i32::from(hw) / 2)
        .clamp(i32::from(area.x), i32::from(area.right() - hw)) as u16;
    (pic, Rect::new(hx, pic.bottom(), hw, 1))
}

/// The picture of `path` as large as the screen allows, in a frame of the modals (the title in it:
/// `image · name  1280×720`) centred in the window, with the way out centred directly under the frame.
pub(super) fn view(buf: &mut Buffer, area: Rect, path: &Path) {
    with(|s| {
        let keys = super::modal::hint(&[("Esc", "close")], area.width as usize);
        let kw = keys.width() as u16;
        let Some(d) = s.dims(path, false) else {
            let note = "[image: cannot be shown]";
            let nw = note.width() as u16;
            let (x, y) = (
                area.x + area.width.saturating_sub(nw) / 2,
                area.y + area.height / 2,
            );
            buf.set_stringn(x, y, note, area.width as usize, th::MUTED.fg());
            buf.set_line(
                area.x + area.width.saturating_sub(kw) / 2,
                y + 1,
                &keys,
                area.width,
            );
            return;
        };
        // The picture and the line under it fit in what the frame leaves: its border and a title
        // row above, its border below.
        let room = Rect::new(
            area.x + 1,
            area.y + 2,
            area.width.saturating_sub(2),
            area.height.saturating_sub(3),
        );
        let (at, _) = zoom(room, d, font(), kw);
        let frame = Rect::new(
            at.x.saturating_sub(1),
            at.y.saturating_sub(2),
            at.width + 2,
            at.height + 3,
        );
        Clear.render(frame, buf);
        th::wash(buf, frame);
        Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(th::BORDER_FOCUS.fg())
            .render(frame, buf);
        let name = path
            .file_name()
            .map_or(String::new(), |n| n.to_string_lossy().into_owned());
        let title = Line::from(vec![
            Span::styled("image · ", th::MUTED.fg()),
            Span::styled(name, th::TEXT.fg().bold()),
            Span::styled(format!("  {}×{}", d.0, d.1), th::MUTED.fg()),
        ]);
        let tw = (title.width() as u16).min(frame.width.saturating_sub(2));
        buf.set_line(frame.x + (frame.width - tw) / 2, frame.y + 1, &title, tw);
        if let Some(pr) = s.proto(path, at.width, at.height) {
            SlicedImage::new(&pr.sliced, SignedPosition::from((0, 0))).render(at, buf);
        } else {
            let note = "loading image…";
            let x = at.x + at.width.saturating_sub(note.width() as u16) / 2;
            buf.set_stringn(x, at.y, note, area.width as usize, th::MUTED.fg());
        }
        let hint = Rect::new(
            (i32::from(frame.x) + i32::from(frame.width) / 2 - i32::from(kw) / 2).clamp(
                i32::from(area.x),
                i32::from(area.right().saturating_sub(kw)),
            ) as u16,
            frame.bottom(),
            kw.min(area.width),
            1,
        );
        if hint.bottom() <= area.bottom() {
            buf.set_line(hint.x, hint.y, &keys, hint.width);
        }
        s.evict();
    });
}

/// The last picture of a thread: a tool's image or one the user attached.
pub(super) fn latest(events: &[rip_proto::Event]) -> Option<PathBuf> {
    events
        .iter()
        .rev()
        .find_map(|e| files(e).into_iter().last().map(|(p, _)| p))
}

/// The picture files an event carries, with their names: attachments of a message (images only)
/// and the images in a tool's result.
pub(super) fn files(e: &rip_proto::Event) -> Vec<(PathBuf, String)> {
    use rip_proto::EventKind;
    let p = &e.payload;
    let mut out = vec![];
    let mut take = |v: &serde_json::Value, name: Option<&str>| {
        if let Some(path) = v["path"].as_str() {
            let name = name
                .map(str::to_owned)
                .or_else(|| {
                    Path::new(path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                })
                .unwrap_or_default();
            out.push((PathBuf::from(path), name));
        }
    };
    match e.kind {
        EventKind::UserMsg => {
            for a in p["attachments"].as_array().into_iter().flatten() {
                if a["mime"].as_str().is_some_and(|m| m.starts_with("image/")) {
                    take(a, a["name"].as_str());
                }
            }
        }
        EventKind::ToolResult if p["parent"].is_null() => {
            images_in(&p["content"], 4, &mut |v| take(v, None))
        }
        _ => {}
    }
    out
}

fn images_in(v: &serde_json::Value, depth: usize, f: &mut dyn FnMut(&serde_json::Value)) {
    match v {
        serde_json::Value::Array(a) => a.iter().for_each(|x| images_in(x, depth, f)),
        serde_json::Value::Object(o) if o.get("type").and_then(|t| t.as_str()) == Some("image") => {
            f(v)
        }
        serde_json::Value::Object(o) if depth > 0 => {
            o.values().for_each(|x| images_in(x, depth - 1, f))
        }
        _ => {}
    }
}

impl super::App {
    /// F4 and `/image`: the last picture of the thread, full screen.
    pub(super) fn open_image(&mut self) {
        if !enabled() {
            self.status =
                "no inline images here: needs kitty graphics (Rex, Ghostty, kitty)".into();
            return;
        }
        let found = self
            .current
            .as_ref()
            .and_then(|id| self.events.get(id))
            .and_then(|e| latest(e));
        match found {
            Some(p) => self.imgview = Some(p),
            None => self.status = "no image in this thread".into(),
        }
    }
}

#[cfg(test)]
pub(super) mod testing {
    use super::*;
    use std::time::Duration;

    /// Graphics on, reading the transcript's files from `root`.
    pub fn on(root: &Path) {
        with(|s| {
            s.enabled = true;
            s.root = root.to_path_buf();
        });
    }

    /// Graphics off, the transcript's files in `root`.
    pub fn off(root: &Path) {
        with(|s| {
            s.enabled = false;
            s.root = root.to_path_buf();
        });
    }

    /// Wait for the worker.
    pub fn settle() {
        for _ in 0..200 {
            poll();
            if !busy() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn sent() -> Vec<String> {
        with(|s| std::mem::take(&mut s.out))
    }
}
