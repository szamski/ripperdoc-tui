//! A human label for a shell command, for the history of the rx-home pane.
//!
//! The command is split into statements on `;`, `&&`, `||` and `|` (outside quotes and brackets).
//! A pipeline stands for its first command (the producer: `| head` and friends are dropped). `cd`,
//! `export`, `set`, `mkdir -p` and bare `X=1` statements only set the scene: the directory of the
//! last `cd` is the context. A `for x in a b; do CMD; done` is CMD with `{a,b}` for `$x`. Of the
//! first real statement the label keeps the program, up to two sub-commands (`git worktree add`),
//! the `-p NAME` of cargo and friends, and else the first plain argument; other flags, redirects
//! and leading `X=1` assignments are dropped. Every further real statement is counted in `more`.

#[derive(Debug, PartialEq, Eq, Default)]
pub struct Label {
    pub label: String,
    /// Where it ran (the last `cd`), shortened.
    pub ctx: Option<String>,
    /// Real statements besides the one the label shows.
    pub more: usize,
}

/// The place column: the directory, then `+N` for the statements the label leaves out.
pub fn place(l: &Label) -> String {
    let more = (l.more > 0).then(|| format!("+{}", l.more));
    [l.ctx.clone(), more]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}

/// `text` as a label; `home` is shown as `~`.
pub fn label(text: &str, home: &str) -> Label {
    let mut out = Label::default();
    let mut shown = false;
    let stmts = statements(text);
    let mut i = 0;
    let mut looping: Option<(String, String)> = None;
    while i < stmts.len() {
        let mut words = words(&stmts[i]);
        i += 1;
        // `for x in a b; do CMD; done`: the loop is its body, with the items for the variable.
        if words.first().map(String::as_str) == Some("for")
            && words.get(2).map(String::as_str) == Some("in")
        {
            let items: Vec<&str> = words[3..].iter().map(String::as_str).collect();
            let list = if items.len() == 1 {
                items[0].to_string()
            } else {
                format!("{{{}}}", items.join(","))
            };
            looping = Some((words[1].clone(), list));
            continue;
        }
        match words.first().map(String::as_str) {
            Some("do") => {
                words.remove(0);
                if words.is_empty() {
                    continue;
                }
            }
            Some("done") => {
                looping = None;
                continue;
            }
            _ => {}
        }
        if let Some((var, list)) = &looping {
            for w in &mut words {
                *w = w
                    .replace(&format!("${{{var}}}"), list)
                    .replace(&format!("${var}"), list);
            }
        }
        // Assignments in front are the environment of the command, not part of it.
        while words.first().is_some_and(|w| assignment(w)) {
            words.remove(0);
        }
        let Some(prog) = words.first().cloned() else {
            continue;
        };
        match prog.as_str() {
            "cd" => {
                if let Some(dir) = words.get(1).filter(|d| !d.starts_with('-')) {
                    out.ctx = Some(path(dir, home));
                }
            }
            "export" | "set" | "unset" | "source" | "." => {}
            "mkdir" if words.iter().any(|w| w == "-p") => {}
            _ if !shown => {
                out.label = describe(&words, home);
                shown = true;
            }
            _ => out.more += 1,
        }
    }
    if !shown {
        // Only scene-setting (or nothing): the text itself, first statement.
        out.label = stmts
            .first()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
    }
    out
}

fn assignment(w: &str) -> bool {
    w.split_once('=').is_some_and(|(k, _)| {
        !k.is_empty()
            && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !k.starts_with(|c: char| c.is_ascii_digit())
    })
}

fn describe(words: &[String], home: &str) -> String {
    let mut out = vec![words[0].clone()];
    let rest = &words[1..];
    let mut k = 0;
    // Up to two leading plain words are sub-commands.
    while k < rest.len() && out.len() < 3 && subcommand(&rest[k]) {
        out.push(rest[k].clone());
        k += 1;
    }
    let mut target = None;
    let mut prev_flag = false;
    let mut j = k;
    while j < rest.len() {
        let w = rest[j].as_str();
        if matches!(w, "-p" | "--package" | "--bin" | "--test") && j + 1 < rest.len() {
            target = Some(format!("{w} {}", rest[j + 1]));
            break;
        }
        if w == "--" {
            break;
        }
        if w.starts_with('-') {
            prev_flag = !w.contains('=');
        } else if prev_flag {
            // Most likely the value of the flag before it.
            prev_flag = false;
        } else if target.is_none() && !w.contains(['$', '`']) {
            target = Some(if w.starts_with(['/', '~']) || w.contains('/') {
                path(w, home)
            } else {
                w.to_string()
            });
        }
        j += 1;
    }
    out.extend(target);
    out.join(" ")
}

fn subcommand(w: &str) -> bool {
    w.starts_with(|c: char| c.is_ascii_alphanumeric())
        && w.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// `~` for the home, and the last two parts of a long or temporary path behind `…/`.
pub fn path(p: &str, home: &str) -> String {
    let p = p.trim_end_matches('/');
    let p = match (home.is_empty(), p.strip_prefix(home)) {
        (false, Some(r)) if r.is_empty() || r.starts_with('/') => format!("~{r}"),
        _ => p.to_string(),
    };
    let tmp = ["/tmp/", "/private/tmp/", "/var/folders/"]
        .iter()
        .any(|t| p.starts_with(t))
        || p.contains("/claude-artifacts/");
    let parts: Vec<&str> = p.split('/').filter(|s| !s.is_empty()).collect();
    if (tmp || p.chars().count() > 28) && parts.len() > 2 {
        format!("…/{}", parts[parts.len() - 2..].join("/"))
    } else {
        p
    }
}

/// The statements of a command line. Quotes, backslashes and brackets keep their contents whole;
/// of a pipeline only the first command is kept.
fn statements(text: &str) -> Vec<String> {
    let cs: Vec<char> = text.chars().collect();
    let (mut out, mut cur) = (vec![], String::new());
    let (mut quote, mut depth, mut piped) = (None::<char>, 0i32, false);
    let mut i = 0;
    let flush = |cur: &mut String, out: &mut Vec<String>, piped: &mut bool| {
        if !*piped && !cur.trim().is_empty() {
            out.push(cur.trim().to_string());
        }
        cur.clear();
        *piped = false;
    };
    while i < cs.len() {
        let c = cs[i];
        if let Some(q) = quote {
            if c == '\\' && q == '"' && i + 1 < cs.len() {
                cur.push(c);
                i += 1;
                cur.push(cs[i]);
            } else {
                cur.push(c);
                if c == q {
                    quote = None;
                }
            }
        } else if c == '\\' && i + 1 < cs.len() {
            cur.push(c);
            i += 1;
            cur.push(cs[i]);
        } else if c == '\'' || c == '"' {
            quote = Some(c);
            cur.push(c);
        } else if c == '(' {
            depth += 1;
            cur.push(c);
        } else if c == ')' {
            depth = (depth - 1).max(0);
            cur.push(c);
        } else if depth == 0 && c == ';' {
            flush(&mut cur, &mut out, &mut piped);
        } else if depth == 0 && c == '&' && cs.get(i + 1) == Some(&'&') {
            flush(&mut cur, &mut out, &mut piped);
            i += 1;
        } else if depth == 0 && c == '|' {
            if cs.get(i + 1) == Some(&'|') {
                flush(&mut cur, &mut out, &mut piped);
                i += 1;
            } else {
                // The producer is what the pipeline is; the consumers are dropped.
                if !piped && !cur.trim().is_empty() {
                    out.push(cur.trim().to_string());
                }
                cur.clear();
                piped = true;
            }
        } else {
            cur.push(c);
        }
        i += 1;
    }
    flush(&mut cur, &mut out, &mut piped);
    out
}

/// The words of a statement, quotes removed, redirects dropped.
fn words(stmt: &str) -> Vec<String> {
    let (mut out, mut cur) = (vec![], String::new());
    let (mut quote, mut has, mut depth) = (None::<char>, false, 0i32);
    let mut chars = stmt.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => (quote, has) = (Some(c), true),
            (None, '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    has = true;
                }
            }
            (None, '(') => {
                depth += 1;
                {
                    cur.push(c);
                    has = true;
                }
            }
            (None, ')') => {
                depth = (depth - 1).max(0);
                {
                    cur.push(c);
                    has = true;
                }
            }
            (None, c) if c.is_whitespace() && depth == 0 => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            (None, c) => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    // Redirects: `2>&1`, `>f`, `2>/dev/null`, `> f`, `< f`.
    let mut kept = vec![];
    let mut skip = false;
    for w in out {
        if skip {
            skip = false;
            continue;
        }
        let r = w.trim_start_matches(|c: char| c.is_ascii_digit());
        if r.starts_with('>') || r.starts_with('<') || r.starts_with("&>") {
            skip = r.trim_start_matches(['>', '<', '&']).is_empty();
            continue;
        }
        kept.push(w);
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/Users/me";

    fn l(t: &str) -> (String, Option<String>, usize) {
        let x = label(t, HOME);
        (x.label, x.ctx, x.more)
    }

    fn s(a: &str, b: Option<&str>, n: usize) -> (String, Option<String>, usize) {
        (a.into(), b.map(Into::into), n)
    }

    #[test]
    fn program_subcommands_and_the_package() {
        assert_eq!(l("cargo test -p ripd"), s("cargo test -p ripd", None, 0));
        assert_eq!(
            l("cargo build -p rip --release"),
            s("cargo build -p rip", None, 0)
        );
        assert_eq!(l("cargo fmt --check"), s("cargo fmt", None, 0));
        assert_eq!(
            l("cargo clippy --workspace --all-targets -- -D warnings"),
            s("cargo clippy", None, 0)
        );
        assert_eq!(l("git write-tree"), s("git write-tree", None, 0));
        assert_eq!(l("rex api list"), s("rex api list", None, 0));
        assert_eq!(l("pgrep ripd"), s("pgrep ripd", None, 0));
        assert_eq!(
            l("git worktree add s20-look -b x"),
            s("git worktree add s20-look", None, 0)
        );
        // At most two sub-commands, then the first plain argument.
        assert_eq!(
            l("rex skill show brand"),
            s("rex skill show brand", None, 0)
        );
        assert_eq!(l("npm run build dev"), s("npm run build dev", None, 0));
        assert_eq!(l("ls"), s("ls", None, 0));
    }

    #[test]
    fn flags_and_their_values_are_dropped() {
        assert_eq!(l("rg -n foo src/main.rs"), s("rg src/main.rs", None, 0));
        assert_eq!(l("ls -la"), s("ls", None, 0));
        assert_eq!(l("grep --color=never TODO"), s("grep TODO", None, 0));
        assert_eq!(
            l("cargo test --features x -p rip"),
            s("cargo test -p rip", None, 0)
        );
        assert_eq!(l("cargo test -- --nocapture"), s("cargo test", None, 0));
    }

    #[test]
    fn redirects_and_pipes_are_dropped() {
        assert_eq!(l("cargo build 2>&1 | tail -n 5"), s("cargo build", None, 0));
        assert_eq!(
            l("cargo build > /tmp/x.log 2>&1"),
            s("cargo build", None, 0)
        );
        assert_eq!(l("make >out.txt"), s("make", None, 0));
        assert_eq!(l("rg foo | head"), s("rg foo", None, 0));
        // The producer is the pipeline, the consumers are not counted.
        assert_eq!(l("cat a.txt | sort | uniq -c"), s("cat a.txt", None, 0));
        assert_eq!(l("cat a.txt | grep x && echo ok"), s("cat a.txt", None, 1));
    }

    #[test]
    fn scene_setting_statements_are_skipped_and_cd_is_the_context() {
        assert_eq!(
            l("cd /Users/me/proj/s20-look && cargo build -p rip"),
            s("cargo build -p rip", Some("~/proj/s20-look"), 0)
        );
        assert_eq!(
            l("export A=1; set -e; mkdir -p out; cd /tmp/x/y/z; ls"),
            s("ls", Some("…/y/z"), 0)
        );
        assert_eq!(
            l(
                "cd ~/proj && CARGO_TARGET_DIR=/private/tmp/claude-artifacts/aa/stage20/build-look cargo test -p ripd"
            ),
            s("cargo test -p ripd", Some("~/proj"), 0)
        );
        // Only scene-setting: the text.
        assert_eq!(l("cd /tmp"), s("cd /tmp", Some("/tmp"), 0));
        assert_eq!(l("X=1"), s("X=1", None, 0));
        assert_eq!(l(""), s("", None, 0));
        // `mkdir` without -p is a real command.
        assert_eq!(l("mkdir out"), s("mkdir out", None, 0));
    }

    #[test]
    fn more_counts_the_other_real_statements() {
        assert_eq!(
            l("git add -A && git write-tree && git status"),
            s("git add", None, 2)
        );
        assert_eq!(
            l("rex skill show; true || false"),
            s("rex skill show", None, 2)
        );
        assert_eq!(l("cd d && a x && b y; c z"), s("a x", Some("d"), 2));
        let x = label("git add -A && git write-tree", HOME);
        assert_eq!(place(&x), "+1");
        let x = label("cd /tmp/a/b/c && a && b", HOME);
        assert_eq!(place(&x), "…/b/c +1");
        assert_eq!(place(&label("ls", HOME)), "");
    }

    #[test]
    fn a_for_loop_is_its_body_with_the_items_in_braces() {
        assert_eq!(
            l("for x in hosts cleanup; do git worktree add s20-$x; done"),
            s("git worktree add s20-{hosts,cleanup}", None, 0)
        );
        assert_eq!(
            l("for x in a b c; do echo ${x}; done; ls"),
            s("echo {a,b,c}", None, 1)
        );
        assert_eq!(
            l("cd /Users/me/p && for n in one; do make $n; done"),
            s("make one", Some("~/p"), 0)
        );
    }

    #[test]
    fn quotes_keep_separators_and_spaces_whole() {
        assert_eq!(l("echo 'a && b; c | d'"), s("echo a && b; c | d", None, 0));
        assert_eq!(l("git commit -m \"fix: a; b\""), s("git commit", None, 0));
        assert_eq!(l("sh -c 'a; b'"), s("sh", None, 0));
        assert_eq!(l("echo $(a; b) && c"), s("echo", None, 1));
        assert_eq!(l("echo hi\\; there"), s("echo hi;", None, 0));
    }

    #[test]
    fn paths_shorten_home_and_long_temporary_ones() {
        assert_eq!(path("/Users/me", HOME), "~");
        assert_eq!(path("/Users/me/p/", HOME), "~/p");
        assert_eq!(path("/Users/mebob/p", HOME), "/Users/mebob/p");
        assert_eq!(
            path(
                "/private/tmp/claude-artifacts/27de/stage20/build-look",
                HOME
            ),
            "…/stage20/build-look"
        );
        assert_eq!(path("/tmp/x", HOME), "/tmp/x");
        assert_eq!(path("/a/b/c", ""), "/a/b/c");
        assert_eq!(
            path(
                "/Users/me/.t3/projects/ripperdoc-tui/.claude/worktrees/s20-brand",
                HOME
            ),
            "…/worktrees/s20-brand"
        );
        assert_eq!(path("/short/dir", HOME), "/short/dir");
    }

    #[test]
    fn hostile_input_does_not_panic() {
        for t in [
            "",
            ";;;",
            "&&",
            "|",
            "||||",
            "'",
            "\"",
            "\\",
            "for",
            "for x in",
            "do",
            "done",
            "(((",
            ")))",
            "> ",
            "2>",
            "cd",
            "x=",
            "=1",
            "for x in ; do ; done",
            "a\u{1b}[31m b",
        ] {
            let _ = label(t, HOME);
        }
    }
}
