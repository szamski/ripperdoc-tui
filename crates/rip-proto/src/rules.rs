//! "Always allow" rules in Claude Code's own syntax: `Tool` or `Tool(specifier)`.
//! The TUI shows `rule_for` before the user confirms; ripd saves the same text and checks every
//! later request with `rule_matches`.

use serde_json::Value;

/// Programs whose first argument is the real command (`cargo test`, `git status`).
const SUB: &[&str] = &[
    "git",
    "cargo",
    "npm",
    "pnpm",
    "yarn",
    "bun",
    "docker",
    "kubectl",
    "make",
    "go",
    "uv",
    "pip",
    "brew",
    "gh",
    "swift",
    "xcodebuild",
    "rustup",
];

/// Programs that destroy, escalate, reach the network or run any other command: "always allow"
/// covers only the exact command, never `prog:*`.
const DANGEROUS: &[&str] = &[
    "rm", "sudo", "su", "doas", "dd", "chmod", "chown", "mv", "kill", "pkill", "killall", "mkfs",
    "shutdown", "reboot", "curl", "wget", "ssh", "scp", "sh", "bash", "zsh", "eval", "xargs",
    "env",
];

/// The git subcommands that rewrite or publish: exact only, like `DANGEROUS`.
const DANGEROUS_GIT: &[&str] = &["push", "reset", "clean"];

/// Whether a prefix rule must never cover `prog` (and its first argument `sub`).
fn dangerous(prog: &str, sub: Option<&str>) -> bool {
    DANGEROUS.contains(&prog) || (prog == "git" && sub.is_some_and(|s| DANGEROUS_GIT.contains(&s)))
}

/// A command that chains, pipes, redirects or substitutes is never covered by a prefix rule.
fn compound(cmd: &str) -> bool {
    cmd.contains(['\n', ';', '&', '|', '`', '<', '>', '$', '(', ')'])
}

fn host(url: &Value) -> Option<String> {
    let rest = url.as_str()?.split_once("://")?.1;
    let auth = rest.split(['/', '?', '#']).next()?;
    let host = auth.rsplit('@').next()?.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// The rule "always allow" saves for this request: a command prefix for Bash (`Bash(cargo test:*)`),
/// the exact command when it is compound or has no clear subcommand, the domain for WebFetch, and
/// the whole tool otherwise.
pub fn rule_for(tool: &str, input: &Value) -> String {
    match (tool, input["command"].as_str(), host(&input["url"])) {
        ("Bash", Some(cmd), _) => {
            let cmd = cmd.trim();
            let mut w = cmd.split_whitespace();
            let spec = match (w.next(), w.next()) {
                _ if compound(cmd) => cmd.into(),
                (Some(p), s) if dangerous(p, s) => cmd.into(),
                (Some(p), Some(s)) if SUB.contains(&p) && !s.starts_with('-') => {
                    format!("{p} {s}:*")
                }
                (Some(p), _) if !SUB.contains(&p) => format!("{p}:*"),
                _ => cmd.into(),
            };
            format!("Bash({spec})")
        }
        ("WebFetch", _, Some(h)) => format!("WebFetch(domain:{h})"),
        _ => tool.into(),
    }
}

/// Whether the saved `rule` covers this request. Unknown or malformed rules cover nothing.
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
                    let mut w = p.split_whitespace();
                    !p.is_empty()
                        && !dangerous(w.next().unwrap_or(""), w.next())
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
            // No subcommand to name: only this very command.
            ("Bash", bash("git -C x push"), "Bash(git -C x push)"),
            ("Bash", bash("git"), "Bash(git)"),
            // Destroying, escalating, networked or wrapping programs: exact command only.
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
            ("Bash", bash("git clean -fd"), "Bash(git clean -fd)"),
            ("Bash", bash("git status"), "Bash(git status:*)"),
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

    #[test]
    fn a_dangerous_prefix_rule_covers_nothing_even_when_it_was_stored() {
        let m = |r, i: &str| rule_matches(r, "Bash", &bash(i));
        assert!(!m("Bash(rm:*)", "rm -rf /"));
        assert!(!m("Bash(git push:*)", "git push --force"));
        assert!(m("Bash(rm -rf target)", "rm -rf target"));
        assert!(m("Bash(git push origin main)", "git push origin main"));
        assert!(m("Bash(git status:*)", "git status -s"));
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
        ] {
            let rule = rule_for("Bash", &bash(cmd));
            assert!(rule_matches(&rule, "Bash", &bash(cmd)), "{rule}");
        }
    }
}
