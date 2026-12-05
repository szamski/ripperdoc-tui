//! "Always allow" rules in Claude Code's own syntax: `Tool` or `Tool(specifier)`.
//! The TUI shows `rule_for` before the user confirms; ripd saves the same text and checks every
//! later request with `rule_matches`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A saved rule as `rules.list` answers: `id` names it for `rules.delete` (stable, derived from
/// the project and the rule, since the table has no row number).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedRule {
    pub id: String,
    pub project: String,
    pub rule: String,
}

/// `rules.delete`: the rule with this id, or the only one that starts with it.
#[derive(Debug, Serialize, Deserialize)]
pub struct DeleteRule {
    pub id: String,
}

/// 8 hex digits of FNV-1a over `project`, a NUL and `rule`.
pub fn rule_id(project: &str, rule: &str) -> String {
    let h = project
        .bytes()
        .chain([0])
        .chain(rule.bytes())
        .fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
        });
    format!("{:08x}", h as u32)
}

/// The only commands a prefix rule (`Bash(prog sub:*)`) may cover: read-only ones, as a word
/// prefix, with the flags that make them write or run something else (`long` names, matched as
/// `--name` or `--name=..`; `short` letters, matched inside `-abc` bundles). Everything else
/// (`find`, `sed`, `node`, wrappers like `env`/`sudo`/`nohup`, `FOO=1 ls`, `/bin/ls`, `git
/// checkout`, ...) is covered by the exact command only, so a new program is safe by default.
const SAFE: &[(&str, &[&str], &str)] = &[
    ("ls", &[], ""),
    ("cat", &[], ""),
    ("head", &[], ""),
    ("tail", &[], ""),
    ("wc", &[], ""),
    ("pwd", &[], ""),
    ("echo", &[], ""),
    ("which", &[], ""),
    ("uname", &[], ""),
    ("whoami", &[], ""),
    ("stat", &[], ""),
    ("file", &[], ""),
    ("du", &[], ""),
    ("df", &[], ""),
    ("diff", &[], ""),
    ("basename", &[], ""),
    ("dirname", &[], ""),
    ("realpath", &[], ""),
    ("grep", &[], ""),
    ("rg", &["pre", "hostname-bin"], ""),
    ("git status", &["output", "ext-diff"], ""),
    ("git log", &["output", "ext-diff"], ""),
    ("git diff", &["output", "ext-diff"], ""),
    ("git show", &["output", "ext-diff"], ""),
    ("git rev-parse", &[], ""),
    ("git ls-files", &[], ""),
    // `branch` lists only with --list; -d/-D/-m/-c/-f/-u change or create branches.
    (
        "git branch --list",
        &["delete", "move", "copy", "force"],
        "dDmMcCfu",
    ),
    ("cargo test", &["config"], ""),
    ("cargo check", &["config"], ""),
    ("cargo build", &["config"], ""),
    ("cargo clippy", &["config", "fix"], ""),
    ("cargo fmt --check", &["config"], ""),
    ("npm test", &[], ""),
    ("pnpm test", &[], ""),
    ("yarn test", &[], ""),
    ("go test", &[], ""),
    ("go vet", &[], ""),
    ("swift build", &[], ""),
    ("swift test", &[], ""),
];

/// A command that chains, pipes, redirects or substitutes is never covered by a prefix rule.
fn compound(cmd: &str) -> bool {
    cmd.contains(['\n', ';', '&', '|', '`', '<', '>', '$', '(', ')'])
}

/// Whether the flag-like word `w` is one of `long`/`short` of an entry. Quotes and backslashes
/// are dropped first (`--p're'=sh` is `--pre=sh`), and a flag with a glob or brace in it is
/// refused outright (a file named like a flag could be what it expands to).
fn bad_flag(w: &str, long: &[&str], short: &str) -> bool {
    let w: String = w.chars().filter(|c| !"'\"\\".contains(*c)).collect();
    if !w.starts_with('-') {
        return false;
    }
    if w.contains(['*', '?', '[', '{', '~']) {
        return true;
    }
    match w.strip_prefix("--") {
        Some(l) => long
            .iter()
            .any(|f| l == *f || l.strip_prefix(f).is_some_and(|r| r.starts_with('='))),
        None => w[1..].chars().any(|c| short.contains(c)),
    }
}

/// The `SAFE` command `words` start with (read-only, none of its flags), as its own text.
fn safe_prefix(words: &[&str]) -> Option<&'static str> {
    SAFE.iter().find_map(|(p, long, short)| {
        let n = p.split(' ').count();
        (words.len() >= n
            && words.iter().zip(p.split(' ')).all(|(a, b)| *a == b)
            && !words[n..].iter().any(|w| bad_flag(w, long, short)))
        .then_some(*p)
    })
}

/// The host of a URL, lower case; an IPv6 literal keeps its brackets (`[::1]`).
fn host(url: &Value) -> Option<String> {
    let rest = url.as_str()?.split_once("://")?.1;
    // `\` ends the authority too: browsers read `http://evil.com\@docs.rs` as evil.com.
    let auth = rest.split(['/', '\\', '?', '#']).next()?;
    let hostport = auth.rsplit('@').next()?;
    let host = match hostport.strip_prefix('[') {
        Some(v6) => &hostport[..v6.find(']')? + 2],
        None => hostport.split(':').next()?,
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// The rule "always allow" saves for this request: a command prefix for a read-only command
/// (`Bash(cargo test:*)`), the exact command for anything else, the domain for WebFetch, and the
/// whole tool otherwise.
pub fn rule_for(tool: &str, input: &Value) -> String {
    match (tool, input["command"].as_str(), host(&input["url"])) {
        ("Bash", Some(cmd), _) => {
            let cmd = cmd.trim();
            let words: Vec<_> = cmd.split_whitespace().collect();
            match safe_prefix(&words).filter(|_| !compound(cmd)) {
                Some(p) => format!("Bash({p}:*)"),
                None => format!("Bash({cmd})"),
            }
        }
        ("WebFetch", _, Some(h)) => format!("WebFetch(domain:{h})"),
        _ => tool.into(),
    }
}

/// Whether the saved `rule` covers this request. Unknown or malformed rules cover nothing, and so
/// does a prefix rule for anything that is not a read-only command (a rule saved by an older
/// version, or typed by hand): only the exact command is covered then.
pub fn rule_matches(rule: &str, tool: &str, input: &Value) -> bool {
    let (name, spec) = match rule.split_once('(') {
        None => return rule == tool,
        Some((name, rest)) => match rest.strip_suffix(')') {
            Some(spec) => (name, spec),
            None => return false,
        },
    };
    if name != tool {
        return false;
    }
    match tool {
        "Bash" => {
            let Some(cmd) = input["command"].as_str().map(str::trim) else {
                return false;
            };
            match spec.strip_suffix(":*") {
                Some(p) => {
                    let words: Vec<_> = cmd.split_whitespace().collect();
                    let spec_words: Vec<_> = p.split_whitespace().collect();
                    // The rule must itself name a read-only command (it may add more words), and
                    // the request must be one, whatever the rule says.
                    !spec_words.is_empty()
                        && safe_prefix(&spec_words).is_some()
                        && safe_prefix(&words).is_some()
                        && !compound(cmd)
                        && cmd
                            .strip_prefix(p)
                            .is_some_and(|r| r.is_empty() || r.starts_with(' '))
                }
                None => cmd == spec,
            }
        }
        "WebFetch" => spec
            .strip_prefix("domain:")
            .is_some_and(|d| host(&input["url"]).as_deref() == Some(d)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bash(cmd: &str) -> Value {
        json!({ "command": cmd })
    }

    #[test]
    fn the_rule_is_the_narrowest_one_that_still_helps() {
        for (tool, input, want) in [
            ("Bash", bash("cargo test --all"), "Bash(cargo test:*)"),
            ("Bash", bash("ls -la /tmp"), "Bash(ls:*)"),
            ("Bash", bash("git status -s"), "Bash(git status:*)"),
            (
                "Bash",
                bash("git branch --list"),
                "Bash(git branch --list:*)",
            ),
            (
                "Bash",
                bash("cargo fmt --check"),
                "Bash(cargo fmt --check:*)",
            ),
            // Not read-only, or no known read-only command: only this very command.
            ("Bash", bash("cargo fmt"), "Bash(cargo fmt)"),
            ("Bash", bash("git -C x push"), "Bash(git -C x push)"),
            ("Bash", bash("git"), "Bash(git)"),
            ("Bash", bash("rm -rf target"), "Bash(rm -rf target)"),
            ("Bash", bash("sudo ls"), "Bash(sudo ls)"),
            ("Bash", bash("curl https://x.io"), "Bash(curl https://x.io)"),
            ("Bash", bash("bash -c ls"), "Bash(bash -c ls)"),
            (
                "Bash",
                bash("git push origin main"),
                "Bash(git push origin main)",
            ),
            ("Bash", bash("git reset --hard"), "Bash(git reset --hard)"),
            (
                "Bash",
                bash("cargo test && rm -rf x"),
                "Bash(cargo test && rm -rf x)",
            ),
            ("Bash", bash("echo $(id)"), "Bash(echo $(id))"),
            (
                "WebFetch",
                json!({"url": "https://User@Docs.rs:8080/x?y"}),
                "WebFetch(domain:docs.rs)",
            ),
            ("WebFetch", json!({"url": "nope"}), "WebFetch"),
            ("Edit", json!({"file_path": "/a"}), "Edit"),
            ("mcp__srv__tool", json!({}), "mcp__srv__tool"),
        ] {
            assert_eq!(rule_for(tool, &input), want, "{input}");
        }
    }

    /// R5-5: every one of these used to get a `prog:*` rule that then covered a destructive
    /// command. Now the rule is the exact command, and no prefix rule covers the destructive one.
    #[test]
    fn what_is_not_known_to_be_read_only_gets_the_exact_command() {
        for (safe, evil) in [
            ("/bin/rm foo", "/bin/rm -rf /Users/x"),
            ("command ls", "command rm -rf x"),
            ("FOO=1 ls", "FOO=1 rm -rf x"),
            ("find .", "find . -delete"),
            ("find .", "find . -exec rm {} +"),
            ("sed -n 1p f", "sed -i s/a/b/ f"),
            ("node a.js", "node -e 1"),
            ("nohup ls", "nohup rm -rf x"),
            ("env ls", "env rm -rf x"),
            ("time ls", "time rm -rf x"),
            ("git checkout main", "git checkout -- ."),
            ("git stash list", "git stash drop"),
            ("git restore a", "git restore ."),
            ("tee a", "tee /etc/hosts"),
            ("rsync a b", "rsync --delete a b"),
            ("./run.sh", "./run.sh --wipe"),
            ("osascript x", "osascript -e y"),
        ] {
            let rule = rule_for("Bash", &bash(safe));
            assert_eq!(rule, format!("Bash({safe})"), "{safe}");
            assert!(rule_matches(&rule, "Bash", &bash(safe)));
            assert!(
                !rule_matches(&rule, "Bash", &bash(evil)),
                "{rule} vs {evil}"
            );
            // A prefix rule on the same program, as an older ripd or a hand edit stored it.
            let prog = safe.split(' ').next().unwrap();
            let old = format!("Bash({prog}:*)");
            assert!(!rule_matches(&old, "Bash", &bash(evil)), "{old} vs {evil}");
            assert!(!rule_matches(&old, "Bash", &bash(safe)), "{old} vs {safe}");
        }
    }

    #[test]
    fn a_read_only_prefix_rule_stops_at_the_flags_that_write() {
        let m = |r, i: &str| rule_matches(r, "Bash", &bash(i));
        assert!(m("Bash(git diff:*)", "git diff HEAD~1 -- src"));
        assert!(!m("Bash(git diff:*)", "git diff --output=x"));
        assert!(!m("Bash(git diff:*)", "git diff --out''put=x"));
        assert!(!m("Bash(git diff:*)", "git diff --outp*"));
        assert!(!m("Bash(rg:*)", "rg --pre=sh x"));
        assert!(m("Bash(rg:*)", "rg -n pre src"));
        assert!(!m("Bash(cargo build:*)", "cargo build --config x=y"));
        assert!(!m("Bash(cargo clippy:*)", "cargo clippy --fix"));
        assert!(m("Bash(git branch --list:*)", "git branch --list 'x*'"));
        assert!(!m("Bash(git branch --list:*)", "git branch --list -D x"));
        assert!(!m(
            "Bash(git branch --list:*)",
            "git branch --list --delete x"
        ));
        // A rule must itself name a read-only command: not `git branch:*` (creates branches).
        assert!(!m("Bash(git branch:*)", "git branch --list"));
        assert!(!m("Bash(git:*)", "git status"));
        assert!(!m("Bash(rm:*)", "rm -rf /"));
        assert!(!m("Bash(git push:*)", "git push --force"));
        assert!(m("Bash(rm -rf target)", "rm -rf target"));
        assert!(m("Bash(git push origin main)", "git push origin main"));
        assert!(m("Bash(git status:*)", "git status -s"));
    }

    #[test]
    fn a_web_rule_names_the_host_and_ipv6_literals_keep_theirs() {
        let rule = |u: &str| rule_for("WebFetch", &json!({ "url": u }));
        assert_eq!(rule("http://[::1]:8080/x"), "WebFetch(domain:[::1])");
        assert_eq!(rule("https://[FE80::1]/"), "WebFetch(domain:[fe80::1])");
        assert_eq!(
            rule("http://u@[2001:db8::1]:9/p"),
            "WebFetch(domain:[2001:db8::1])"
        );
        assert_eq!(rule("http://[::1/x"), "WebFetch");
        // One IPv6 host does not cover another, nor `[`.
        let m = |r: &str, u: &str| rule_matches(r, "WebFetch", &json!({ "url": u }));
        assert!(m("WebFetch(domain:[::1])", "http://[::1]:80/"));
        assert!(!m("WebFetch(domain:[::1])", "http://[::2]/"));
        assert!(!m("WebFetch(domain:[)", "http://[::1]/"));
        // `\` ends the authority: this is evil.com, not docs.rs.
        assert_eq!(
            rule("http://evil.com\\@docs.rs/"),
            "WebFetch(domain:evil.com)"
        );
        assert_eq!(
            rule("https://docs.rs@evil.com/"),
            "WebFetch(domain:evil.com)"
        );
    }

    #[test]
    fn a_rule_covers_what_it_names_and_nothing_chained() {
        let m = |r, t, i: Value| rule_matches(r, t, &i);
        assert!(m("Bash(cargo test:*)", "Bash", bash("cargo test")));
        assert!(m("Bash(cargo test:*)", "Bash", bash("cargo test -p ripd")));
        assert!(!m("Bash(cargo test:*)", "Bash", bash("cargo testx")));
        assert!(!m("Bash(cargo test:*)", "Bash", bash("cargo build")));
        assert!(!m(
            "Bash(cargo test:*)",
            "Bash",
            bash("cargo test; rm -rf ~")
        ));
        assert!(!m("Bash(cargo test:*)", "Bash", bash("cargo test | sh")));
        assert!(!m("Bash(cargo test:*)", "Bash", bash("cargo test $(x)")));
        assert!(!m("Bash(:*)", "Bash", bash("anything")));
        assert!(!m("Bash(make:*)", "Bash", bash("make")));
        assert!(m("Bash(git -C x push)", "Bash", bash(" git -C x push ")));
        assert!(!m("Bash(git -C x push)", "Bash", bash("git -C x push -f")));
        assert!(!m("Bash(cargo test:*)", "Edit", bash("cargo test")));
        assert!(m("Edit", "Edit", json!({})));
        assert!(!m("Edit", "Write", json!({})));
        let url = json!({"url": "https://docs.rs/serde"});
        assert!(m("WebFetch(domain:docs.rs)", "WebFetch", url.clone()));
        assert!(!m("WebFetch(domain:evil.rs)", "WebFetch", url));
        // Malformed or unknown specifiers cover nothing (not "the whole tool").
        assert!(!m("Bash(cargo test:*", "Bash", bash("cargo test")));
        assert!(!m("Edit(/a/*)", "Edit", json!({"file_path": "/a/b"})));
    }

    #[test]
    fn what_is_shown_is_what_matches_later() {
        for cmd in [
            "cargo test -p x",
            "ls",
            "a | b",
            "git -C x push",
            "make -j4",
            "find . -delete",
            "FOO=1 ls",
        ] {
            let rule = rule_for("Bash", &bash(cmd));
            assert!(rule_matches(&rule, "Bash", &bash(cmd)), "{rule}");
        }
    }
}
