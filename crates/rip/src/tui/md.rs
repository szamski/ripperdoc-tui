//! Markdown for the transcript: pulldown-cmark events become word-wrapped ratatui lines that fit a
//! given width (the caller decides how wide). A message that is still streaming is rendered the
//! same way, so an unclosed code fence or emphasis just shows as far as it got.

use super::{layout, theme as th};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Rules, quote bars, labels: seen, but not read.
fn dim() -> Style {
    th::MUTED.recede(0.25).fg()
}

/// Without surfaces (the terminal theme on a ground it did not report) a code block is no raised
/// panel: a gutter on its left sets it off instead.
fn gutter() -> bool {
    !th::theme().has_surfaces()
}

/// Styled inline text of the block being collected; a `\n` is a hard line break.
type Seg = (String, Style);

pub(crate) fn render(src: &str, w: usize) -> Vec<Line<'static>> {
    render_blocks(src, w).0
}

/// `render`, and the code blocks it drew: the row of each one's header (where its `[Copy]` is) and
/// its code.
pub(crate) fn render_blocks(src: &str, w: usize) -> (Vec<Line<'static>>, Vec<(usize, String)>) {
    let mut r = Renderer {
        w: w.max(1),
        ..Default::default()
    };
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for (ev, range) in Parser::new_ext(src, opts).into_offset_iter() {
        if matches!(ev, Event::End(TagEnd::CodeBlock)) {
            r.fenced = super::mermaid::closed(&src[range]);
        }
        r.event(ev);
    }
    r.flush();
    if r.blank {
        r.out.pop();
    }
    (r.out, r.copies)
}

/// The button on the header row of a code block.
pub(crate) const COPY: &str = "[Copy]";

/// A container that puts something in front of each of its lines (a quote bar, a list marker).
struct Ctx {
    /// For the first line written inside it; `cont` for every later one.
    first: Vec<Span<'static>>,
    cont: Vec<Span<'static>>,
    used: bool,
    item: bool,
}

struct Code {
    lang: String,
    text: String,
}

#[derive(Default)]
struct Table {
    aligns: Vec<Alignment>,
    head: Vec<Vec<Seg>>,
    rows: Vec<Vec<Vec<Seg>>>,
    row: Vec<Vec<Seg>>,
}

#[derive(Default)]
struct Renderer {
    w: usize,
    /// The code block that just ended has its closing fence (a streaming message may not yet).
    fenced: bool,
    out: Vec<Line<'static>>,
    /// The last line written is an empty separator.
    blank: bool,
    ctx: Vec<Ctx>,
    segs: Vec<Seg>,
    style: Vec<Style>,
    /// Open links: destination and where their text starts in `segs`.
    links: Vec<(String, usize)>,
    /// Open lists: the next number of an ordered one.
    lists: Vec<Option<u64>>,
    code: Option<Code>,
    table: Option<Table>,
    copies: Vec<(usize, String)>,
}

impl Renderer {
    fn cur(&self) -> Style {
        self.style.last().copied().unwrap_or_default()
    }

    /// Columns left for text inside the open containers.
    fn avail(&self) -> usize {
        let used: usize = self
            .ctx
            .iter()
            .map(|c| c.cont.iter().map(Span::width).sum::<usize>())
            .sum();
        self.w.saturating_sub(used).max(4)
    }

    fn event(&mut self, ev: Event<'_>) {
        match ev {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => match &mut self.code {
                Some(c) => c.text.push_str(&t),
                None => self.text(&t),
            },
            Event::Code(t) => self
                .segs
                .push((t.into_string(), self.cur().patch(th::CODE.fg()))),
            // No HTML here: a tag is shown as the text it is.
            Event::Html(t) | Event::InlineHtml(t) => self.text(&t),
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => self.segs.push(("\n".into(), Style::new())),
            Event::Rule => {
                self.flush();
                self.gap();
                let rule = "─".repeat(self.avail());
                self.emit(vec![Span::styled(rule, dim())]);
            }
            Event::TaskListMarker(done) => {
                if let Some(c) = self.ctx.last_mut().filter(|c| c.item) {
                    let width: usize = c.cont.iter().map(Span::width).sum();
                    let (glyph, st) = if done {
                        ("☑", th::OK.fg())
                    } else {
                        ("☐", dim())
                    };
                    c.first = vec![
                        Span::styled(glyph, st),
                        Span::raw(" ".repeat(width.saturating_sub(1))),
                    ];
                }
            }
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph | Tag::HtmlBlock => {
                self.flush();
                self.gap();
            }
            Tag::Heading { level, .. } => {
                self.flush();
                self.gap();
                let s = th::TEXT.fg().bold();
                self.style.push(if level == HeadingLevel::H1 {
                    s.underlined()
                } else {
                    s
                });
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.gap();
                let bar = vec![Span::styled("│ ", dim())];
                self.ctx.push(Ctx {
                    first: bar.clone(),
                    cont: bar,
                    used: false,
                    item: false,
                });
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                self.gap();
                let lang = match kind {
                    CodeBlockKind::Fenced(l) => l.split_whitespace().next().unwrap_or("").into(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some(Code {
                    lang,
                    text: String::new(),
                });
            }
            Tag::List(first) => {
                self.flush();
                if !self.ctx.last().is_some_and(|c| c.item) {
                    self.gap();
                }
                self.lists.push(first);
            }
            Tag::Item => {
                self.flush();
                let depth = self.lists.len();
                let marker = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        *n += 1;
                        format!("{}. ", *n - 1)
                    }
                    _ if depth <= 1 => "• ".into(),
                    _ => "◦ ".into(),
                };
                let cont = vec![Span::raw(" ".repeat(marker.width()))];
                self.ctx.push(Ctx {
                    first: vec![Span::styled(marker, th::MUTED.fg())],
                    cont,
                    used: false,
                    item: true,
                });
            }
            Tag::Emphasis => self.style.push(self.cur().italic()),
            Tag::Strong => self.style.push(self.cur().bold()),
            Tag::Strikethrough => self.style.push(self.cur().crossed_out()),
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                self.style
                    .push(self.cur().patch(th::LINK.fg()).underlined());
                self.links.push((dest_url.into_string(), self.segs.len()));
            }
            Tag::Table(aligns) => {
                self.flush();
                self.gap();
                self.table = Some(Table {
                    aligns,
                    ..Default::default()
                });
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::HtmlBlock => self.flush(),
            TagEnd::Heading(_) => {
                self.flush();
                self.style.pop();
            }
            TagEnd::BlockQuote(_) | TagEnd::Item => {
                self.flush();
                self.ctx.pop();
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
            }
            TagEnd::CodeBlock => {
                if let Some(c) = self.code.take() {
                    self.code_block(&c);
                }
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.style.pop();
            }
            TagEnd::Link | TagEnd::Image => {
                self.style.pop();
                if let Some((url, at)) = self.links.pop() {
                    let text: String = self.segs[at..].iter().map(|s| s.0.as_str()).collect();
                    if text != url {
                        self.segs.push((format!(" ({url})"), dim()));
                    }
                }
            }
            TagEnd::TableCell => {
                let cell = std::mem::take(&mut self.segs);
                if let Some(t) = &mut self.table {
                    t.row.push(cell);
                }
            }
            TagEnd::TableHead => {
                if let Some(t) = &mut self.table {
                    t.head = std::mem::take(&mut t.row);
                }
            }
            TagEnd::TableRow => {
                if let Some(t) = &mut self.table {
                    let row = std::mem::take(&mut t.row);
                    t.rows.push(row);
                }
            }
            TagEnd::Table => {
                if let Some(t) = self.table.take() {
                    self.table(t);
                }
            }
            _ => {}
        }
    }

    fn text(&mut self, t: &str) {
        let st = self.cur();
        for (i, part) in t.split('\n').enumerate() {
            if i > 0 {
                self.segs.push(("\n".into(), st));
            }
            if !part.is_empty() {
                self.segs.push((part.into(), st));
            }
        }
    }

    /// One empty line between blocks; none at the start of a container or of the document.
    fn gap(&mut self) {
        if self.out.is_empty() || self.blank || self.ctx.last().is_some_and(|c| !c.used) {
            return;
        }
        let line: Vec<Span> = self.ctx.iter().flat_map(|c| c.cont.clone()).collect();
        self.out.push(Line::from(line));
        self.blank = true;
    }

    /// Write one row of a block behind the prefixes of the open containers.
    fn emit(&mut self, spans: Vec<Span<'static>>) {
        let mut line = vec![];
        for c in &mut self.ctx {
            if c.used {
                line.extend(c.cont.clone());
            } else {
                line.extend(c.first.clone());
                c.used = true;
            }
        }
        line.extend(spans);
        self.out.push(Line::from(line));
        self.blank = false;
    }

    fn flush(&mut self) {
        let segs = std::mem::take(&mut self.segs);
        if segs.is_empty() {
            return;
        }
        for row in wrap_segs(&segs, self.avail()) {
            self.emit(row);
        }
    }

    fn code_block(&mut self, c: &Code) {
        // A mermaid diagram that is rendered replaces its code; else a line under it says why not.
        let mut hint = None;
        if c.lang == "mermaid" {
            match super::mermaid::show(&c.text, self.fenced, self.avail()) {
                super::mermaid::Shown::Image(lines) => {
                    return lines.into_iter().for_each(|l| self.emit(l.spans));
                }
                super::mermaid::Shown::Code(h) => hint = h,
            }
        }
        // Two columns of margin on the left, as the design has them (a `│ ` gutter where there is no
        // band), and two on the right, the first the `↩` of a token that had to be cut; `[Copy]`
        // stops before them. Half a row above and below (`half_row`), as every block on a surface.
        let inner = self.avail().saturating_sub(4).max(1);
        let bg = th::RAISED.bg_style();
        let left = || {
            if gutter() {
                Span::styled("│ ", th::DIM.fg())
            } else {
                Span::styled("  ", bg)
            }
        };
        let row = |spans: Vec<Span<'static>>, cut: bool| {
            let used: usize = spans.iter().map(Span::width).sum();
            let mut v = vec![left()];
            v.extend(spans);
            v.push(Span::styled(" ".repeat(inner.saturating_sub(used)), bg));
            v.push(if cut {
                Span::styled("↩ ", bg.patch(dim()))
            } else {
                Span::styled("  ", bg)
            });
            v
        };
        // The header row: the language left, `[Copy]` right (a click copies the code).
        let button = inner > COPY.len() + 2;
        let room = if button {
            inner - COPY.len() - 1
        } else {
            inner + 2
        };
        let label = clip_to(&c.lang, room);
        let mut head = vec![
            left(),
            Span::styled(label.clone(), bg.patch(dim()).italic()),
        ];
        if button {
            let fill = inner.saturating_sub(label.width() + COPY.len());
            head.push(Span::styled(" ".repeat(fill), bg));
            head.push(Span::styled(COPY, bg.patch(th::MUTED.fg()).bold()));
            head.push(Span::styled("  ", bg));
        } else {
            head.push(Span::styled(
                " ".repeat((inner + 2).saturating_sub(label.width())),
                bg,
            ));
        }
        if let Some(pad) = layout::half_row(self.avail(), th::RAISED, true) {
            self.emit(pad.spans);
        }
        self.copies
            .push((self.out.len(), c.text.trim_end_matches('\n').to_string()));
        self.emit(head);
        let mut hl = Hl::new(&c.lang);
        for line in c.text.trim_end_matches('\n').split('\n') {
            for (r, cut) in wrap_code(hl.line(&line.replace('\t', "    "), bg), inner) {
                self.emit(row(r, cut));
            }
        }
        // Half a row under the last row of code, as the header row is the top of the block.
        if let Some(pad) = layout::half_row(self.avail(), th::RAISED, false) {
            self.emit(pad.spans);
        }
        if let Some(h) = hint {
            self.emit(h.spans);
        }
    }

    /// Columns aligned when they fit; else every row becomes a record of `header: value` lines.
    fn table(&mut self, t: Table) {
        let flat = |cell: &Vec<Seg>| -> Vec<Seg> {
            cell.iter()
                .map(|(s, st)| (s.replace('\n', " "), *st))
                .collect()
        };
        let head: Vec<Vec<Seg>> = t.head.iter().map(flat).collect();
        let rows: Vec<Vec<Vec<Seg>>> = t
            .rows
            .iter()
            .map(|r| r.iter().map(flat).collect())
            .collect();
        let cols = head.len().max(rows.iter().map(Vec::len).max().unwrap_or(0));
        let width = |c: &[Seg]| c.iter().map(|(s, _)| s.width()).sum::<usize>();
        let widths: Vec<usize> = (0..cols)
            .map(|i| {
                std::iter::once(&head)
                    .chain(&rows)
                    .map(|r| r.get(i).map_or(0, |c| width(c)))
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        let total = widths.iter().sum::<usize>() + 3 * cols.saturating_sub(1);
        if total <= self.avail() {
            let line = |cells: &[Vec<Seg>], bold: bool| -> Vec<Span<'static>> {
                let mut v = vec![];
                for (i, w) in widths.iter().enumerate() {
                    if i > 0 {
                        v.push(Span::styled(" │ ", dim()));
                    }
                    let cell = cells.get(i).map_or(&[][..], Vec::as_slice);
                    let gap = w - width(cell);
                    let left = match t.aligns.get(i) {
                        Some(Alignment::Right) => gap,
                        Some(Alignment::Center) => gap / 2,
                        _ => 0,
                    };
                    v.push(Span::raw(" ".repeat(left)));
                    for (s, st) in cell {
                        let st = if bold { st.bold() } else { *st };
                        v.push(Span::styled(s.clone(), st));
                    }
                    v.push(Span::raw(" ".repeat(gap - left)));
                }
                v
            };
            self.emit(line(&head, true));
            let rule = widths
                .iter()
                .map(|w| "─".repeat(*w))
                .collect::<Vec<_>>()
                .join("─┼─");
            self.emit(vec![Span::styled(rule, dim())]);
            for r in &rows {
                self.emit(line(r, false));
            }
            return;
        }
        let name = |i: usize| -> String {
            head.get(i)
                .map(|c| c.iter().map(|s| s.0.as_str()).collect())
                .unwrap_or_default()
        };
        for (n, r) in rows.iter().enumerate() {
            if n > 0 {
                let line: Vec<Span> = self.ctx.iter().flat_map(|c| c.cont.clone()).collect();
                self.out.push(Line::from(line));
                self.blank = true;
            }
            for (i, cell) in r.iter().enumerate() {
                let mut segs = vec![(format!("{}: ", name(i)), th::TEXT.fg().bold())];
                segs.extend(cell.iter().cloned());
                let room = self.avail().saturating_sub(2).max(1);
                for (k, mut row) in wrap_segs(&segs, room).into_iter().enumerate() {
                    if k > 0 {
                        row.insert(0, Span::raw("  "));
                    }
                    self.emit(row);
                }
            }
        }
    }
}

fn push_styled(row: &mut Vec<Span<'static>>, text: &str, style: Style) {
    if let Some(last) = row.last_mut()
        && last.style == style
    {
        last.content.to_mut().push_str(text);
        return;
    }
    row.push(Span::styled(text.to_string(), style));
}

/// Greedy word wrap of styled text to `width` columns. A word longer than a row is split, a `\n`
/// segment starts a new row, and the space between words keeps the style it had in the text (so
/// inline code stays one stripe of colour).
fn wrap_segs(segs: &[Seg], width: usize) -> Vec<Vec<Span<'static>>> {
    let (mut rows, mut cur, mut n) = (vec![], vec![], 0usize);
    let mut word: Vec<(char, Style)> = vec![];
    let mut space = Style::new();
    let flush = |word: &mut Vec<(char, Style)>,
                 cur: &mut Vec<Span<'static>>,
                 n: &mut usize,
                 rows: &mut Vec<Vec<Span<'static>>>,
                 space: Style| {
        let ww: usize = word.iter().map(|(c, _)| c.width().unwrap_or(0)).sum();
        if ww == 0 {
            word.clear();
            return;
        }
        if *n > 0 {
            if *n + 1 + ww <= width {
                push_styled(cur, " ", space);
                *n += 1;
            } else {
                rows.push(std::mem::take(cur));
                *n = 0;
            }
        }
        for (c, st) in word.drain(..) {
            let cw = c.width().unwrap_or(0);
            if *n > 0 && *n + cw > width {
                rows.push(std::mem::take(cur));
                *n = 0;
            }
            push_styled(cur, c.encode_utf8(&mut [0; 4]), st);
            *n += cw;
        }
    };
    for (text, style) in segs {
        for c in text.chars() {
            if c == '\n' {
                flush(&mut word, &mut cur, &mut n, &mut rows, space);
                rows.push(std::mem::take(&mut cur));
                n = 0;
            } else if c.is_whitespace() {
                flush(&mut word, &mut cur, &mut n, &mut rows, space);
                space = *style;
            } else {
                word.push((c, *style));
            }
        }
    }
    flush(&mut word, &mut cur, &mut n, &mut rows, space);
    if !cur.is_empty() || rows.is_empty() {
        rows.push(cur);
    }
    rows
}

/// A line of code in rows of at most `max` columns. A line that does not fit breaks at a space (the
/// rows after the first hang two columns past the line's own indent); a token longer than a row is
/// cut at the edge and its row is marked (`true`: the `↩`). Code is never re-flowed otherwise.
fn wrap_code(spans: Vec<Span<'static>>, max: usize) -> Vec<(Vec<Span<'static>>, bool)> {
    let cells: Vec<(char, Style)> = spans
        .iter()
        .flat_map(|s| s.content.chars().map(|c| (c, s.style)))
        .collect();
    let lead = cells.iter().take_while(|(c, _)| *c == ' ').count();
    let hang = (lead + 2).min(max / 2);
    let (mut rows, mut at) = (vec![], 0);
    loop {
        let pad = if rows.is_empty() { 0 } else { hang };
        let rest = &cells[at..];
        let mut width = pad;
        let fit = rest
            .iter()
            .take_while(|(c, _)| {
                width += c.width().unwrap_or(0);
                width <= max
            })
            .count();
        // The break: the last space the row can end at (a space right after it ends the row too).
        let first = if rows.is_empty() { lead } else { 0 };
        let space = rest[..(fit + 1).min(rest.len())]
            .iter()
            .rposition(|(c, _)| *c == ' ')
            .filter(|p| *p > first);
        let (take, skip, cut) = match space {
            _ if fit == rest.len() => (rest.len(), 0, false),
            Some(p) => (p, 1, false),
            None => (fit.max(1), 0, true),
        };
        let mut row: Vec<Span<'static>> = vec![];
        if pad > 0 {
            row.push(Span::styled(
                " ".repeat(pad),
                cells.first().map_or(Style::new(), |c| c.1),
            ));
        }
        for (c, st) in &rest[..take] {
            push_styled(&mut row, c.encode_utf8(&mut [0; 4]), *st);
        }
        rows.push((row, cut));
        at += take + skip;
        // Spaces at the break are not carried to the next row.
        while skip > 0 && cells.get(at).is_some_and(|(c, _)| *c == ' ') {
            at += 1;
        }
        if at >= cells.len() {
            return rows;
        }
    }
}

fn clip_to(s: &str, w: usize) -> String {
    let mut out = String::new();
    let mut n = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if n + cw > w {
            break;
        }
        out.push(c);
        n += cw;
    }
    out
}

// ---- syntax colours: a tokenizer for strings, comments, numbers and keywords, nothing more -----

#[derive(Clone, Copy, PartialEq)]
enum Tok {
    Plain,
    Keyword,
    Str,
    Comment,
    Num,
}

struct Hl {
    keywords: &'static [&'static str],
    line_comments: &'static [&'static str],
    block_comments: bool,
    backticks: bool,
    /// `'` opens a string everywhere but in Rust (lifetimes) and Swift (no such string).
    single: Quote,
    in_block: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Quote {
    Always,
    RustChar,
    Never,
}

const RUST: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while",
];
const SWIFT: &[&str] = &[
    "actor",
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "continue",
    "default",
    "defer",
    "do",
    "else",
    "enum",
    "extension",
    "false",
    "final",
    "for",
    "func",
    "guard",
    "if",
    "import",
    "in",
    "init",
    "inout",
    "is",
    "let",
    "nil",
    "private",
    "protocol",
    "public",
    "return",
    "self",
    "Self",
    "static",
    "struct",
    "super",
    "switch",
    "throw",
    "throws",
    "true",
    "try",
    "typealias",
    "var",
    "where",
    "while",
];
const JS: &[&str] = &[
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "from",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "of",
    "private",
    "public",
    "readonly",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "type",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "yield",
];
const PY: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is",
    "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return", "True", "try", "while",
    "with", "yield",
];
const SH: &[&str] = &[
    "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if", "in",
    "local", "return", "then", "until", "while",
];
const JSON: &[&str] = &["true", "false", "null"];

impl Hl {
    fn new(lang: &str) -> Self {
        let (keywords, line_comments, block_comments, backticks, single): (_, &[&str], _, _, _) =
            match lang.to_lowercase().as_str() {
                "rust" | "rs" => (RUST, &["//"], true, false, Quote::RustChar),
                "swift" => (SWIFT, &["//"], true, false, Quote::Never),
                "ts" | "tsx" | "typescript" | "js" | "jsx" | "javascript" | "mjs" => {
                    (JS, &["//"], true, true, Quote::Always)
                }
                "py" | "python" => (PY, &["#"], false, false, Quote::Always),
                "sh" | "bash" | "zsh" | "shell" => (SH, &["#"], false, false, Quote::Always),
                "json" | "jsonc" => (JSON, &[], false, false, Quote::Never),
                _ => (&[][..], &[][..], false, false, Quote::Never),
            };
        Self {
            keywords,
            line_comments,
            block_comments,
            backticks,
            single,
            in_block: false,
        }
    }

    fn line(&mut self, s: &str, base: Style) -> Vec<Span<'static>> {
        let cs: Vec<char> = s.chars().collect();
        let at = |i: usize, p: &str| {
            p.chars()
                .enumerate()
                .all(|(k, c)| cs.get(i + k) == Some(&c))
        };
        let mut toks: Vec<(String, Tok)> = vec![];
        let mut put = |text: String, t: Tok| match toks.last_mut() {
            Some((s, last)) if *last == t => s.push_str(&text),
            _ => toks.push((text, t)),
        };
        let mut i = 0;
        while i < cs.len() {
            let c = cs[i];
            let end = if self.in_block {
                let close = (i..cs.len()).find(|&j| at(j, "*/")).map(|j| j + 2);
                self.in_block = close.is_none();
                put(
                    cs[i..close.unwrap_or(cs.len())].iter().collect(),
                    Tok::Comment,
                );
                close.unwrap_or(cs.len())
            } else if self.line_comments.iter().any(|p| at(i, p)) {
                put(cs[i..].iter().collect(), Tok::Comment);
                cs.len()
            } else if self.block_comments && at(i, "/*") {
                self.in_block = true;
                put("/*".into(), Tok::Comment);
                i + 2
            } else if let Some(j) = self.string_end(&cs, i) {
                put(cs[i..j].iter().collect(), Tok::Str);
                j
            } else if c.is_ascii_digit()
                && !(i > 0 && (cs[i - 1].is_alphanumeric() || cs[i - 1] == '_'))
            {
                let j = (i..cs.len())
                    .find(|&j| !(cs[j].is_alphanumeric() || cs[j] == '.' || cs[j] == '_'))
                    .unwrap_or(cs.len());
                put(cs[i..j].iter().collect(), Tok::Num);
                j
            } else if c.is_alphabetic() || c == '_' {
                let j = (i..cs.len())
                    .find(|&j| !(cs[j].is_alphanumeric() || cs[j] == '_'))
                    .unwrap_or(cs.len());
                let word: String = cs[i..j].iter().collect();
                let t = if self.keywords.contains(&word.as_str()) {
                    Tok::Keyword
                } else {
                    Tok::Plain
                };
                put(word, t);
                j
            } else {
                put(c.to_string(), Tok::Plain);
                i + 1
            };
            i = end;
        }
        toks.into_iter()
            .map(|(s, t)| {
                let fg = match t {
                    Tok::Plain => th::SECONDARY,
                    Tok::Keyword => th::ERROR.blend(th::TEXT, 0.2),
                    Tok::Str => th::OK,
                    Tok::Comment => th::MUTED,
                    Tok::Num => th::PATH,
                };
                Span::styled(s, base.patch(fg.fg()))
            })
            .collect()
    }

    /// Where the string or character literal that starts at `i` ends, if one does.
    fn string_end(&self, cs: &[char], i: usize) -> Option<usize> {
        let q = cs[i];
        match q {
            '"' => {}
            '`' if self.backticks => {}
            '\'' => match self.single {
                Quote::Always => {}
                Quote::Never => return None,
                // 'a' and '\n' are characters; 'a is a lifetime.
                Quote::RustChar => {
                    return match (cs.get(i + 1), cs.get(i + 2), cs.get(i + 3)) {
                        (Some('\\'), _, Some('\'')) => Some(i + 4),
                        (Some(c), Some('\''), _) if *c != '\\' => Some(i + 3),
                        _ => None,
                    };
                }
            },
            _ => return None,
        }
        let mut j = i + 1;
        while j < cs.len() {
            match cs[j] {
                '\\' => j += 2,
                c if c == q => return Some(j + 1),
                _ => j += 1,
            }
        }
        Some(cs.len())
    }
}
