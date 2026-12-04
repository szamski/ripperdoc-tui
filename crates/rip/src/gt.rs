//! `orch frontier set`: discover the Graphite stack with `gt` and pin every branch's head SHA.
//! A port of store.ts, including its wording; it runs in the client because `gt` and the repo
//! belong to the caller's environment, not the daemon's.

use rip_proto::orch::{FrontierPr, FrontierPrState};
use std::{
    io::Read,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const OPEN_STATUSES: [&str; 23] = [
    "Trunk branch locked",
    "Changes requested",
    "Waiting on PRs in this stack to merge",
    "Waiting on downstack merge state",
    "Draft",
    "Required checks failed",
    "Undergoing failure detection",
    "Merge queue failed on current head commit",
    "Handed off to merge queue...",
    "Waiting on downstack",
    "Merge conflicts",
    "Needs reviewers",
    "Needs approvals",
    "Needs restack",
    "Queued to merge...",
    "Ready to merge",
    "Ready to merge as stack",
    "Rebasing...",
    "Waiting on CI...",
    "Stale, needs rebase onto trunk",
    "Unresolved comments",
    "Waiting on required CI",
    "Waiting to merge...",
];

/// `stripVTControlCharacters`: CSI and OSC sequences (colours, hyperlinks) out.
fn strip_vt(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match (c, it.peek().copied()) {
            ('\u{1b}', Some('[')) | ('\u{9b}', _) => {
                if c == '\u{1b}' {
                    it.next();
                }
                while let Some(&p) = it.peek() {
                    it.next();
                    if ('@'..='~').contains(&p) {
                        break;
                    }
                }
            }
            ('\u{1b}', Some(']')) => {
                it.next();
                while let Some(p) = it.next() {
                    if p == '\u{7}' || p == '\u{9c}' || (p == '\u{1b}' && it.peek() == Some(&'\\'))
                    {
                        if p == '\u{1b}' {
                            it.next();
                        }
                        break;
                    }
                }
            }
            ('\u{1b}', Some(_)) => {
                it.next();
            }
            _ => out.push(c),
        }
    }
    out
}

/// stdout of `program args` in `repo`, or the message `orch` (under bun) would have shown.
fn run(program: &str, args: &[&str], repo: &Path) -> Result<String, String> {
    let timeout = Duration::from_millis(
        std::env::var("RIP_GT_TIMEOUT_MS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(60_000),
    );
    let mut child = Command::new(program)
        .args(args)
        .current_dir(repo)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            // bun words a missing cwd and a missing binary differently; both are NotFound here.
            std::io::ErrorKind::NotFound if !repo.is_dir() => {
                format!("ENOENT: no such file or directory, posix_spawn '{program}'")
            }
            std::io::ErrorKind::NotFound => format!("Executable not found in $PATH: \"{program}\""),
            _ => e.to_string(),
        })?;
    let drain = |mut r: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut b = vec![];
            let _ = r.read_to_end(&mut b);
            String::from_utf8_lossy(&b).into_owned()
        })
    };
    let (out, err) = (
        drain(Box::new(child.stdout.take().unwrap())),
        drain(Box::new(child.stderr.take().unwrap())),
    );
    let started = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s,
            None if started.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("spawnSync {program} ETIMEDOUT"));
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let (out, err) = (
        out.join().unwrap_or_default(),
        err.join().unwrap_or_default(),
    );
    if status.success() {
        Ok(out)
    } else {
        Err(format!(
            "Command failed: {program} {}\n{err}",
            args.join(" ")
        ))
    }
}

/// One ` (...)` group: no parentheses inside.
fn paren_groups(mut rest: &str) -> bool {
    while !rest.is_empty() {
        let Some(inner) = rest.strip_prefix(" (") else {
            return false;
        };
        let Some(end) = inner.find(')') else {
            return false;
        };
        if inner[..end].contains(['(', '\r', '\n']) {
            return false;
        }
        rest = &inner[end + 1..];
    }
    true
}

fn parse_branches(raw: &str) -> Result<Vec<String>, String> {
    let mut branches: Vec<String> = vec![];
    for (i, l) in raw.replace('\r', "").split('\n').enumerate() {
        if l.is_empty() {
            continue;
        }
        let mut rest = l;
        while let Some(r) = rest.strip_prefix("│ ") {
            rest = r;
        }
        let branch = rest
            .strip_prefix(['◯', '◉'])
            .filter(|r| r.starts_with(' '))
            .map(|r| r.trim_start_matches(' '))
            .and_then(|r| {
                let end = r.find(char::is_whitespace).unwrap_or(r.len());
                let (b, tail) = r.split_at(end);
                (!b.is_empty() && !b.starts_with('-') && paren_groups(tail)).then_some(b)
            });
        let Some(branch) = branch else {
            return Err(format!(
                "gt log short output has an unparseable line {}: {}",
                i + 1,
                serde_json::to_string(l).unwrap_or_default()
            ));
        };
        if branches.iter().any(|b| b == branch) {
            return Err(format!(
                "gt log short output contains duplicate branch {branch}"
            ));
        }
        branches.push(branch.into());
    }
    if branches.is_empty() {
        return Err("gt log short output did not contain a stack".into());
    }
    Ok(branches.split_off(1))
}

fn parse_pr(branch: &str, detail: &str) -> Result<(u64, FrontierPrState), String> {
    let bad = || format!("gt info output has an invalid PR row for branch {branch}: {detail}");
    let rest = detail.strip_prefix("[origin] ").unwrap_or(detail);
    let rest = rest.strip_prefix("PR #").ok_or_else(bad)?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let num = &rest[..digits];
    if num.is_empty() || num.starts_with('0') {
        return Err(bad());
    }
    let pr: u64 = num.parse().map_err(|_| bad())?;
    let tail = &rest[digits..];
    // ` (status)` first, then ` free text`; a status holding parentheses fails the first and is
    // read as free text, which the guard below turns into an error instead of "open".
    let free = |t: &str| t.is_empty() || (t.starts_with(' ') && t.len() > 1);
    let status = tail
        .strip_prefix(" (")
        .and_then(|t| t.split_once(')'))
        .filter(|(s, after)| !s.is_empty() && !s.contains(['\r', '\n']) && free(after))
        .map(|(s, _)| s);
    if status.is_none() {
        if !free(tail) {
            return Err(bad());
        }
        if tail.starts_with(" (") {
            return Err(bad());
        }
    }
    match status {
        Some("Merged") => Ok((pr, FrontierPrState::Merged)),
        Some("Closed") => Ok((pr, FrontierPrState::Closed)),
        None => Ok((pr, FrontierPrState::Open)),
        Some(s) if OPEN_STATUSES.contains(&s) => Ok((pr, FrontierPrState::Open)),
        Some(s) => Err(format!(
            "gt info output has an unknown PR state for branch {branch}: {s}"
        )),
    }
}

fn branch_pr(branch: &str, repo: &Path) -> Result<(u64, FrontierPrState), String> {
    let raw = run("gt", &["--no-interactive", "info", branch], repo)
        .map_err(|e| format!("gt info {branch} failed: {e}"))?;
    let raw = strip_vt(&raw);
    let raw = raw.replace('\r', "");
    let rows: Vec<&str> = raw
        .lines()
        .filter(|l| l.starts_with("PR #") || l.starts_with("[origin] PR #"))
        .collect();
    match rows.as_slice() {
        [] => Err(format!(
            "gt info output branch {branch} has no pull request; this clone's gt metadata may predate the submit, so resolve the frontier from the stacker's clone or after gt sync"
        )),
        [one] => parse_pr(branch, one),
        _ => Err(format!(
            "gt info output contains multiple PRs for branch {branch}"
        )),
    }
}

fn branch_sha(branch: &str, repo: &Path) -> Result<String, String> {
    let raw = run(
        "git",
        &[
            "rev-parse",
            "--verify",
            &format!("refs/heads/{branch}^{{commit}}"),
        ],
        repo,
    )
    .map_err(|e| format!("git rev-parse {branch} failed: {e}"))?;
    let sha = raw.trim();
    if !(40..=64).contains(&sha.len()) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("git rev-parse {branch} returned an invalid SHA"));
    }
    Ok(sha.into())
}

/// The stack `gt` knows in `repo`, bottom first, with each branch's head SHA.
pub fn resolve_frontier(repo: &Path) -> Result<Vec<FrontierPr>, String> {
    let raw = run(
        "gt",
        &["--no-interactive", "log", "short", "--stack", "--reverse"],
        repo,
    )
    .map_err(|e| format!("gt log short --stack --reverse failed: {e}"))?;
    let mut prs = vec![];
    for branch in parse_branches(&strip_vt(&raw))? {
        let (pr, state) = branch_pr(&branch, repo)?;
        prs.push(FrontierPr {
            pr,
            branches: branch,
            sha: String::new(),
            state,
        });
    }
    for (i, p) in prs.iter().enumerate() {
        if prs[..i].iter().any(|q| q.pr == p.pr) {
            return Err("gt info output contains duplicate pull requests".into());
        }
    }
    for p in &mut prs {
        p.sha = branch_sha(&p.branches, repo)?;
    }
    Ok(prs)
}

pub fn validate_pin(actual: &[u64], expected: &[u64]) -> Result<(), String> {
    if actual == expected {
        return Ok(());
    }
    let list = |v: &[u64]| v.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
    let missing: Vec<u64> = expected
        .iter()
        .filter(|p| !actual.contains(p))
        .copied()
        .collect();
    let extra: Vec<u64> = actual
        .iter()
        .filter(|p| !expected.contains(p))
        .copied()
        .collect();
    let mut drift = vec![];
    if !missing.is_empty() {
        drift.push(format!("missing from gt: {}", list(&missing)));
    }
    if !extra.is_empty() {
        drift.push(format!("extra in gt: {}", list(&extra)));
    }
    if missing.is_empty() && extra.is_empty() {
        drift.push(format!(
            "order differs: expected {}; gt {}",
            list(expected),
            list(actual)
        ));
    }
    Err(format!("frontier pin mismatch: {}", drift.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branches_skip_trunk_and_survive_colour_codes() {
        let plain = "◯ main\n◯ stack/merged\n◉ stack/open (current)\n";
        assert_eq!(
            parse_branches(plain).unwrap(),
            ["stack/merged", "stack/open"]
        );
        let coloured = "\u{1b}[2m◯ main\u{1b}[0m\n\u{1b}[38:5:2m◉ \u{1b}]8;;https://example.test/stack\u{7}stack/open\u{1b}]8;;\u{7}\u{1b}[39m \u{1b}[2m(current)\u{1b}[22m\n";
        assert_eq!(parse_branches(&strip_vt(coloured)).unwrap(), ["stack/open"]);
    }

    #[test]
    fn rejects_what_orch_rejects() {
        assert_eq!(
            parse_branches("◯ main\nthis line is not Graphite output\n").unwrap_err(),
            "gt log short output has an unparseable line 2: \"this line is not Graphite output\""
        );
        assert!(
            parse_branches("◯ main\n◉ --upload-pack=/tmp/pwn\n")
                .unwrap_err()
                .contains("unparseable line 2")
        );
        assert!(
            parse_branches("◯ main\n◯ a\n◯ a\n")
                .unwrap_err()
                .contains("duplicate branch a")
        );
        assert!(
            parse_branches("")
                .unwrap_err()
                .contains("did not contain a stack")
        );
    }

    #[test]
    fn pr_rows() {
        let p = |d: &str| parse_pr("b", d);
        assert_eq!(
            p("PR #10 (Merged) merged change").unwrap(),
            (10, FrontierPrState::Merged)
        );
        assert_eq!(
            p("[origin] PR #13 (Closed) x").unwrap(),
            (13, FrontierPrState::Closed)
        );
        assert_eq!(
            p("PR #11 (Needs approvals) open change").unwrap(),
            (11, FrontierPrState::Open)
        );
        assert_eq!(p("PR #12").unwrap(), (12, FrontierPrState::Open));
        assert!(
            p("PR #14 (Needs approvals (2)) tricky change")
                .unwrap_err()
                .contains("invalid PR row for branch b")
        );
        assert!(
            p("PR #15 (Exploded) x")
                .unwrap_err()
                .contains("unknown PR state for branch b: Exploded")
        );
        assert!(p("PR #0 (Merged)").is_err());
    }

    #[test]
    fn pin_messages() {
        assert_eq!(
            validate_pin(&[10, 13, 11], &[10, 11, 12]).unwrap_err(),
            "frontier pin mismatch: missing from gt: 12; extra in gt: 13"
        );
        assert_eq!(
            validate_pin(&[10, 13, 11], &[13, 10, 11]).unwrap_err(),
            "frontier pin mismatch: order differs: expected 13,10,11; gt 10,13,11"
        );
        assert!(validate_pin(&[1, 2], &[1, 2]).is_ok());
    }
}
