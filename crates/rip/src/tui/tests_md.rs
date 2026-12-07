//! Markdown: every element at 45 columns (a phone) and at 100, as literal rows.

use super::md::render;
use super::theme as th;
use ratatui::{
    style::{Modifier, Style},
    text::Line,
};

/// The rows as the screen shows them, without the blanks trailing a row (code rows are padded).
fn rows(src: &str, w: usize) -> Vec<String> {
    let rows: Vec<String> = render(src, w)
        .iter()
        .map(|l| l.to_string().trim_end().to_string())
        .collect();
    for (r, l) in rows.iter().zip(render(src, w)) {
        assert!(l.width() <= w, "{r:?} is wider than {w}");
    }
    rows
}

fn style_of(lines: &[Line<'static>], text: &str) -> Style {
    lines
        .iter()
        .flat_map(|l| &l.spans)
        .find(|s| s.content == text)
        .unwrap_or_else(|| panic!("no span {text:?} in {lines:?}"))
        .style
}

#[test]
fn headings_and_inline_styles() {
    let src = "# Title\n\nSome **bold** and *italic* and ~~gone~~ and `code` text.\n\n### Third";
    for w in [45, 100] {
        assert_eq!(
            rows(src, w),
            [
                "Title",
                "",
                "Some bold and italic and gone and code text.",
                "",
                "Third"
            ],
            "{w}"
        );
    }
    let l = render(src, 45);
    let h = style_of(&l, "Title");
    assert!(h.add_modifier.contains(Modifier::BOLD) && h.fg == Some(th::TEXT.color()));
    assert!(h.add_modifier.contains(Modifier::UNDERLINED));
    assert!(style_of(&l, "bold").add_modifier.contains(Modifier::BOLD));
    assert!(
        style_of(&l, "italic")
            .add_modifier
            .contains(Modifier::ITALIC)
    );
    assert!(
        style_of(&l, "gone")
            .add_modifier
            .contains(Modifier::CROSSED_OUT)
    );
    let code = style_of(&l, "code");
    // One colour, no band behind it.
    assert!(code.bg.is_none() && code.fg.is_some());
    assert!(style_of(&l, "Third").add_modifier.contains(Modifier::BOLD));
}

#[test]
fn paragraphs_wrap_at_words_and_split_what_is_too_long() {
    let src = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron";
    assert_eq!(
        rows(src, 45),
        [
            "alpha beta gamma delta epsilon zeta eta theta",
            "iota kappa lambda mu nu xi omicron"
        ]
    );
    assert_eq!(rows(src, 100), [src]);
    assert_eq!(rows("0123456789abcdef", 6), ["012345", "6789ab", "cdef"]);
    // Wide characters count two columns.
    assert_eq!(rows("日本語のテキスト", 8), ["日本語の", "テキスト"]);
    // A hard break keeps its row.
    assert_eq!(rows("one  \ntwo", 45), ["one", "two"]);
}

#[test]
fn links_show_their_address_dimmed() {
    let src = "see [the docs](https://example.com/docs) or <https://example.com>.";
    for w in [45, 100] {
        let r = rows(src, w);
        assert_eq!(
            r.join(" ").split_whitespace().collect::<Vec<_>>().join(" "),
            "see the docs (https://example.com/docs) or https://example.com .".replace(" .", "."),
            "{w}"
        );
    }
    let l = render(src, 100);
    assert!(
        style_of(&l, "the docs")
            .add_modifier
            .contains(Modifier::UNDERLINED)
    );
    let url = style_of(&l, " (https://example.com/docs)");
    assert!(!url.add_modifier.contains(Modifier::UNDERLINED) && url.fg.is_some());
    // The address is not repeated when it is the text.
    assert_eq!(rows("<https://a.b/c>", 45), ["https://a.b/c"]);
}

#[test]
fn nested_lists_hang_their_wrapped_lines() {
    let src = "- first item that is rather long and wraps around the screen edge\n  - nested bullet with some more words to wrap on narrow screens\n- second\n\n1. one\n2. two\n   - under two";
    assert_eq!(
        rows(src, 45),
        [
            "• first item that is rather long and wraps",
            "  around the screen edge",
            "  ◦ nested bullet with some more words to",
            "    wrap on narrow screens",
            "• second",
            "",
            "1. one",
            "2. two",
            "   ◦ under two",
        ]
    );
    assert_eq!(
        rows(src, 100),
        [
            "• first item that is rather long and wraps around the screen edge",
            "  ◦ nested bullet with some more words to wrap on narrow screens",
            "• second",
            "",
            "1. one",
            "2. two",
            "   ◦ under two",
        ]
    );
}

#[test]
fn task_lists_quotes_and_rules() {
    for w in [45, 100] {
        assert_eq!(
            rows("- [ ] todo\n- [x] done", w),
            ["☐ todo", "☑ done"],
            "{w}"
        );
        assert_eq!(
            rows("> quoted *text*\n> second line\n\nafter", w),
            ["│ quoted text second line", "", "after"],
            "{w}"
        );
        assert_eq!(
            rows("a\n\n---\n\nb", w),
            ["a", "", &"─".repeat(w), "", "b"],
            "{w}"
        );
    }
    // A quote wraps behind its bar, and holds a list.
    assert_eq!(
        rows(
            "> aaa bbb ccc ddd eee fff ggg hhh iii jjj kkk lll mmm nnn ooo\n>\n> - x",
            20
        ),
        [
            "│ aaa bbb ccc ddd",
            "│ eee fff ggg hhh",
            "│ iii jjj kkk lll",
            "│ mmm nnn ooo",
            "│",
            "│ • x"
        ]
    );
}

#[test]
fn code_blocks_keep_indentation_and_wrap_at_spaces() {
    let src = "```rust\nfn main() {\n    let greeting = \"hello there\"; println!(\"{}\", greeting);\n}\n```";
    // The header row: the language, and `[Copy]` flush right, one column in from where the prose ends (PAD_RIGHT, like a time).
    for w in [45, 100] {
        let head = rows(src, w).remove(0);
        assert!(
            head.starts_with("│ rust ") && head.trim_end().ends_with("[Copy]"),
            "{head:?}"
        );
        assert_eq!(
            head.trim_end().chars().count(),
            w - 1,
            "[Copy] ends inside the edge: {head:?}"
        );
    }
    let body = |w| rows(src, w).split_off(1);
    // A line that does not fit breaks at a space and hangs two columns past its own indent: no
    // token is cut, so no marker.
    assert_eq!(
        body(45),
        [
            "│ fn main() {",
            "│     let greeting = \"hello there\";",
            "│       println!(\"{}\", greeting);",
            "│ }",
        ]
    );
    assert_eq!(
        body(100),
        [
            "│ fn main() {",
            "│     let greeting = \"hello there\"; println!(\"{}\", greeting);",
            "│ }",
        ]
    );
    // A token longer than a row has no space to break at: it is cut at the edge and says so.
    let long = format!("```\nx = {}\n```", "a".repeat(60));
    let b = rows(&long, 30).split_off(1);
    assert!(b[1..b.len() - 1].iter().all(|r| r.ends_with("↩")), "{b:?}");
    assert!(
        !b[0].contains('↩') && !b.last().unwrap().contains('↩'),
        "{b:?}"
    );
    assert_eq!(
        b.iter().map(|r| r.matches('a').count()).sum::<usize>(),
        60,
        "{b:?}"
    );
    // Every row is as wide as the screen, so the background is one block.
    for w in [45, 100] {
        assert!(render(src, w).iter().all(|l| l.width() == w), "{w}");
    }
    // Keywords, strings and comments get colours; the text itself is untouched.
    let l = render("```rust\nfn x() { \"s\" } // c\n```", 100);
    let fg = |t: &str| style_of(&l, t).fg;
    assert_eq!(fg("fn"), Some(th::ERROR.blend(th::TEXT, 0.2).color()));
    assert_eq!(fg("\"s\""), Some(th::OK.color()));
    assert_eq!(fg("// c"), Some(th::MUTED.color()));
    assert!(style_of(&l, "fn").bg.is_none());
    // No language: the header row only has the button.
    let plain = rows("```\nplain\n```", 45);
    assert_eq!(plain.len(), 2);
    assert!(
        plain[0].starts_with("│ ") && plain[0].ends_with("[Copy]") && !plain[0].contains("rust")
    );
    assert_eq!(plain[1], "│ plain");
}

#[test]
fn every_language_has_its_comments_strings_and_keywords() {
    let fg = |lang: &str, code: &str, text: &str| {
        let l = render(&format!("```{lang}\n{code}\n```"), 100);
        style_of(&l, text).fg
    };
    let (kw, st, cm, num) = (
        Some(th::ERROR.blend(th::TEXT, 0.2).color()),
        Some(th::OK.color()),
        Some(th::MUTED.color()),
        Some(th::PATH.color()),
    );
    assert_eq!(fg("swift", "let x = \"a\" // c", "let"), kw);
    assert_eq!(fg("ts", "const s = `t`; /* c */", "const"), kw);
    assert_eq!(fg("ts", "const s = `t`; /* c */", "`t`"), st);
    assert_eq!(fg("ts", "const s = `t`; /* c */", "/* c */"), cm);
    assert_eq!(fg("py", "x = 'a' # c", "'a'"), st);
    assert_eq!(fg("py", "x = 'a' # c", "# c"), cm);
    assert_eq!(fg("sh", "if true; then echo 42; fi", "then"), kw);
    assert_eq!(fg("json", "{\"a\": 1, \"b\": null}", "\"a\""), st);
    assert_eq!(fg("json", "{\"a\": 1, \"b\": null}", "null"), kw);
    assert_eq!(fg("js", "let n = 42;", "42"), num);
    // A Rust lifetime is no string, a char literal is.
    let l = render("```rust\nfn f<'a>(c: char) { 'x' }\n```", 100);
    assert_eq!(
        style_of(&l, " f<'a>(c: char) { ").fg,
        Some(th::SECONDARY.color())
    );
    assert_eq!(style_of(&l, "'x'").fg, st);
    // A block comment goes on over lines.
    let l = render("```rust\n/* one\ntwo */ let\n```", 100);
    assert_eq!(style_of(&l, "/* one").fg, cm);
    assert_eq!(style_of(&l, "two */").fg, cm);
    // Unknown languages are left as they are.
    let l = render("```cobol\nIF X\n```", 100);
    assert_eq!(style_of(&l, "IF X").fg, Some(th::SECONDARY.color()));
}

#[test]
fn tables_align_when_they_fit_and_become_records_when_they_do_not() {
    let src = "| Component | Responsibility | Status |\n|---|---|---|\n| ripd daemon | owns threads and agents | stable |\n| rip tui | renders the conversation | new |";
    assert_eq!(
        rows(src, 100),
        [
            "Component   │ Responsibility           │ Status",
            "────────────┼──────────────────────────┼───────",
            "ripd daemon │ owns threads and agents  │ stable",
            "rip tui     │ renders the conversation │ new",
        ]
    );
    // 47 columns of table on a 45 column screen.
    assert_eq!(
        rows(src, 45),
        [
            "Component: ripd daemon",
            "Responsibility: owns threads and agents",
            "Status: stable",
            "",
            "Component: rip tui",
            "Responsibility: renders the conversation",
            "Status: new",
        ]
    );
    // Narrower still, a long value wraps under its name.
    assert_eq!(
        rows("| k | v |\n|---|---|\n| a | one two three four |", 14),
        ["k: a", "v: one two", "  three four"]
    );
    // Alignment of the columns, and inline styles in cells.
    assert_eq!(
        rows(
            "| n | Qty | c |\n|:--|--:|:-:|\n| apple | 3 | **x** |\n| kiwi | 12 | yy |",
            45
        ),
        [
            "n     │ Qty │ c",
            "──────┼─────┼───",
            "apple │   3 │ x",
            "kiwi  │  12 │ yy",
        ]
    );
    assert!(
        style_of(&render(src, 100), "Component")
            .add_modifier
            .contains(Modifier::BOLD)
    );
}

#[test]
fn a_message_that_is_still_streaming_renders_as_far_as_it_got() {
    // An unclosed fence is a code block up to the end.
    let streamed = rows("Intro\n\n```rust\nlet x = 1;", 45);
    assert_eq!(streamed.len(), 4);
    assert!(streamed[2].starts_with("│ rust") && streamed[2].ends_with("[Copy]"));
    assert_eq!(streamed[3], "│ let x = 1;");
    // Unclosed emphasis stays literal; half a table is a paragraph; a lone fence opens a block.
    assert_eq!(rows("**not closed yet", 45), ["**not closed yet"]);
    assert_eq!(rows("| a | b", 45), ["| a | b"]);
    let lone = rows("text\n\n```", 45);
    assert_eq!(
        (lone[0].as_str(), lone[1].as_str(), lone[3].as_str()),
        ("text", "", "│")
    );
    assert!(lone[2].ends_with("[Copy]") && lone.len() == 4);
    assert_eq!(rows("", 45), Vec::<String>::new());
    assert_eq!(rows("\n\n", 45), Vec::<String>::new());
    // A header with its separator but no row yet.
    assert_eq!(rows("| a | b |\n|---|---|", 45), ["a │ b", "──┼──"]);
}

#[test]
fn the_cyberpunk_theme_keeps_the_band_behind_code_and_the_terminal_theme_has_none() {
    let src = "```rust\nfn x() {}\n```\n\n`inline`";
    let cyber = th::scoped(th::Theme::Cyberpunk, || render(src, 45));
    // The code rows are one block as wide as the screen, with the band behind them.
    let code = cyber.iter().find(|l| l.to_string().contains("fn")).unwrap();
    assert!(
        code.width() == 45 && style_of(&cyber, "fn").bg.is_some(),
        "{cyber:?}"
    );
    let term = th::scoped(th::Theme::Terminal, || render(src, 45));
    assert!(
        term.iter()
            .flat_map(|l| &l.spans)
            .all(|s| s.style.bg.is_none())
    );
}

#[test]
fn prose_breaks_between_words_never_inside_one() {
    let src = "Every word of this sentence, including `inline_code` and a-hyphenated-word, stays whole when it fits the row: sequence, configuration, internationalisation.";
    let words: Vec<&str> = src.split_whitespace().collect();
    for w in 24..70 {
        let got = rows(src, w).join(" ");
        let got = got.split_whitespace().collect::<Vec<_>>();
        assert_eq!(
            got.len(),
            words.len(),
            "a word was cut at {w}: {:?}",
            rows(src, w)
        );
    }
}

#[test]
fn code_has_a_gutter_without_surfaces_and_a_raised_panel_with_them() {
    use th::Rgb;
    let src = "```rust\nfn x() {}\n```";
    let has_bg = |l: &[Line<'static>]| {
        l.iter()
            .flat_map(|l| &l.spans)
            .any(|s| s.style.bg.is_some())
    };
    let gutter = |l: &[Line<'static>]| l[1].spans[0].content == "│ ";
    // An RGB theme: the panel, no gutter.
    let rgb = th::scoped(th::Theme::Cyberpunk, || render(src, 45));
    assert!(has_bg(&rgb) && !gutter(&rgb));
    // The terminal theme that does not know its ground: the gutter, never a fill.
    let plain = th::scoped(th::Theme::Terminal, || {
        th::with_reported_bg(None, || render(src, 45))
    });
    assert!(!has_bg(&plain) && gutter(&plain));
    // The same theme on a ground it reported: the panel (when it has surfaces at all here).
    let ground = th::scoped(th::Theme::Terminal, || {
        th::with_reported_bg(Some(Rgb(20, 20, 24)), || {
            (th::theme().has_surfaces(), render(src, 45))
        })
    });
    assert_eq!(ground.0, has_bg(&ground.1));
    assert_eq!(ground.0, !gutter(&ground.1));
}
