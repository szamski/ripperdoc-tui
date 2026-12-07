//! Ports of a job: what Rex says its block listens on (real listeners: the `ports_changed` event
//! of the block says so when they change, `query` asks once for a block that was there before the
//! TUI), else the addresses its output says it listens on (`urls`: a job without Rex, or before
//! Rex said anything); and opening one where the user is (`open`): `rex open` puts it on the
//! machine of the Rex client, a phone included; for a job on another machine's ripd the port is
//! forwarded first (`rex forward open`).

use super::drawer::Rex;
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::process::{Command, Stdio};

/// Words that say a server is up; with `on` / `port` / `at` before a bare port they make it one.
const CUES: [&str; 6] = [
    "listening",
    "running",
    "started",
    "serving",
    "ready",
    "available",
];

/// The `http(s)://host:port[/path]` addresses on this machine that `text` (the tail or the output of
/// a job) names, in the order they appear, each once: full URLs of localhost, `127.0.0.1` or a
/// wildcard address (`0.0.0.0`, `[::]`, shown as `localhost`), `host:port` of those, and a bare
/// port after "listening on", "running on port" and the like. Versions (`1.2.3:4`) and other hosts
/// are not ports.
pub fn urls(text: &str) -> Vec<String> {
    let text = strip_escapes(text);
    let words: Vec<&str> = text
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c| matches!(c, '(' | ')' | '<' | '>' | '"' | '\'' | '`' | ',' | ';'))
        })
        .collect();
    let mut out: Vec<String> = vec![];
    for (i, w) in words.iter().enumerate() {
        let found = full_url(w).or_else(|| host_port(w)).or_else(|| {
            let port = w.strip_prefix(':').unwrap_or(w);
            let after = i.checked_sub(1).map(|j| words[j].to_lowercase());
            let up = words[i.saturating_sub(5)..i]
                .iter()
                .any(|p| CUES.contains(&p.to_lowercase().trim_end_matches(':')));
            let bare = match after.as_deref() {
                Some("port") => true,
                Some("on" | "at") => w.starts_with(':'),
                _ => false,
            };
            (up && bare)
                .then(|| port_of(port))
                .flatten()
                .map(|p| format!("http://localhost:{p}"))
        });
        // `http://localhost:8000` and `http://localhost:8000/` are one address.
        if let Some(u) = found
            && !out
                .iter()
                .any(|o| o.trim_end_matches('/') == u.trim_end_matches('/'))
        {
            out.push(u);
        }
    }
    out
}

/// What Rex says a block listens on, asked once (`com.superlogical.terminal.ports`; it does not
/// wake an idle terminal). `None`: no answer, or no listener yet: the event will say.
pub(super) fn query(rex: &dyn Rex, session: &str, block: &str) -> Option<Vec<String>> {
    let args = serde_json::json!({"block_id": block, "args": {}}).to_string();
    let reply = rex
        .rex(&[
            "--autostart=false",
            "api",
            "call",
            "-s",
            session,
            "com.superlogical.terminal.ports",
            &args,
        ])
        .ok()?;
    ports_urls(&serde_json::from_str(&reply).ok()?)
        .ok()
        .filter(|u| !u.is_empty())
}

/// The addresses of a `ports` reply (or of the payload of a `ports_changed` event, the same
/// object): `{"status":"ok","ports":[{"port":5173,"address":"::1","protocol":"tcp",..}]}`.
/// Wildcards are `localhost`.
pub(super) fn ports_urls(v: &Value) -> Result<Vec<String>> {
    let ports = v["ports"].as_array().context("not a ports reply")?;
    let mut out: Vec<String> = vec![];
    for p in ports.iter().filter(|p| p["protocol"] == "tcp") {
        let (Some(port), Some(addr)) = (p["port"].as_u64(), p["address"].as_str()) else {
            continue;
        };
        // What `open` takes: this machine's own addresses (a socket bound to one network
        // interface is not a dev server's localhost).
        let host = match addr {
            "0.0.0.0" | "::" => "localhost",
            "127.0.0.1" => "127.0.0.1",
            "::1" => "[::1]",
            _ => continue,
        };
        let u = format!("http://{host}:{port}");
        if !out.contains(&u) {
            out.push(u);
        }
    }
    Ok(out)
}

/// `text` without terminal colour and cursor sequences (`ESC [ ... letter`).
fn strip_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.by_ref().find(|c| c.is_ascii_alphabetic());
        } else {
            out.push(c);
        }
    }
    out
}

fn port_of(s: &str) -> Option<u16> {
    (s.len() <= 5 && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
        .filter(|p| *p > 0)
}

/// The host of an address of this machine, spelled for a browser: wildcards are `localhost`.
fn local_host(h: &str) -> Option<&str> {
    match h {
        "localhost" | "127.0.0.1" | "[::1]" => Some(h),
        "0.0.0.0" | "[::]" | "::" | "*" => Some("localhost"),
        _ => h.strip_suffix(".localhost").map(|_| h),
    }
}

/// `http://localhost:5173/app` (the path stays, a trailing dot of a sentence does not).
fn full_url(w: &str) -> Option<String> {
    let (scheme, rest) = w
        .strip_prefix("https://")
        .map(|r| ("https", r))
        .or_else(|| w.strip_prefix("http://").map(|r| ("http", r)))?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (auth, path) = rest.split_at(end);
    let (host, port) = auth.rsplit_once(':')?;
    let port = port_of(port)?;
    let host = local_host(host)?;
    let path = path.trim_end_matches(['.', ':']);
    Some(format!("{scheme}://{host}:{port}{path}"))
}

/// `localhost:3000`, `127.0.0.1:3000`, `0.0.0.0:8080`, `[::]:8080`, `*:80`, `:::80`.
fn host_port(w: &str) -> Option<String> {
    let (host, port) = w.trim_end_matches(['.', ':', '/']).rsplit_once(':')?;
    let port = port_of(port)?;
    let host = local_host(host)?;
    Some(format!("http://{host}:{port}"))
}

/// Open one of the addresses `urls` found, on the machine of the Rex client. `remote` is the Rex
/// host label of the machine whose ripd runs the job (None: this one): its port is forwarded to
/// this machine first and the forwarded address is opened. Anything that is not an address of
/// `urls` is refused: the text of a job is not for `rex`'s command line.
pub fn open(url: &str, remote: Option<&str>) -> Result<()> {
    ensure!(
        urls(url).first().map(String::as_str) == Some(url),
        "not a local address: {url}"
    );
    let mut rex = Command::new("rex");
    rex.stdin(Stdio::null()).stdout(Stdio::null());
    let Some(host) = remote else {
        let out = rex
            .args(["open", url])
            .output()
            .context("cannot run rex (is Rex installed?)")?;
        if !out.status.success() {
            bail!("rex open: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        return Ok(());
    };
    // The forward lives as long as this process does: `rex forward open` stays in the foreground
    // for it, so it is reaped off the caller's thread. `rex forward close` ends it sooner.
    // ponytail: a failure after the start (no Rex server on the host) is not reported.
    let mut child = rex
        .args(["-S", host, "forward", "open", url])
        .stderr(Stdio::null())
        .spawn()
        .context("cannot run rex (is Rex installed?)")?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<String> {
        urls(text)
    }

    #[test]
    fn dev_servers_say_where_they_listen() {
        assert_eq!(
            found(
                "  \x1b[32m➜\x1b[0m  Local:   \x1b[36mhttp://localhost:\x1b[1m5173\x1b[22m/\x1b[0m\n  Network: use --host"
            ),
            ["http://localhost:5173/"]
        );
        assert_eq!(
            found("ready - started server on 0.0.0.0:3000, url: http://localhost:3000"),
            ["http://localhost:3000"]
        );
        assert_eq!(
            found("Server at 127.0.0.1:3000."),
            ["http://127.0.0.1:3000"]
        );
        assert_eq!(
            found("Serving HTTP on 0.0.0.0 port 8000 (http://0.0.0.0:8000/) ..."),
            ["http://localhost:8000"]
        );
        assert_eq!(found("Listening on :8080"), ["http://localhost:8080"]);
        assert_eq!(
            found("listening on [::]:9000 and https://localhost:8443/api?x=1."),
            ["http://localhost:9000", "https://localhost:8443/api?x=1"]
        );
        assert_eq!(
            found("Server running on port 4000"),
            ["http://localhost:4000"]
        );
    }

    #[test]
    fn versions_and_other_hosts_are_not_ports() {
        for text in [
            "rustc 1.2.3:4 and v10.0.0.1:22 at 12:30:45",
            "see https://example.com:8080/x and db.internal:5432",
            "took 3000 ms on port",
            "listening on 12 sockets",
            "http://localhost/ has no port; localhost:99999 and localhost:0 neither",
            "on 8080 alone is not a cue",
        ] {
            assert!(found(text).is_empty(), "{text:?} -> {:?}", found(text));
        }
    }

    #[test]
    fn every_address_is_listed_once_in_order() {
        assert_eq!(
            found("localhost:3000 http://localhost:5173 localhost:3000 127.0.0.1:3000"),
            [
                "http://localhost:3000",
                "http://localhost:5173",
                "http://127.0.0.1:3000"
            ]
        );
    }

    #[test]
    fn rex_names_the_sockets_a_block_listens_on() {
        let reply = r#"{"status":"ok","ports":[
            {"port":3000,"address":"0.0.0.0","protocol":"tcp","first_seen_at":"2026-12-07T19:05:52Z","pid":1},
            {"port":3000,"address":"::","protocol":"tcp","first_seen_at":"2026-12-07T19:05:52Z","pid":1},
            {"port":5173,"address":"::1","protocol":"tcp","first_seen_at":"2026-12-07T19:05:52Z","pid":2},
            {"port":8080,"address":"127.0.0.1","protocol":"tcp","first_seen_at":"2026-12-07T19:05:52Z"},
            {"port":53,"address":"127.0.0.1","protocol":"udp","first_seen_at":"2026-12-07T19:05:52Z"},
            {"port":9000,"address":"192.168.1.5","protocol":"tcp","first_seen_at":"2026-12-07T19:05:52Z"}
        ],"processes":[]}"#;
        let reply: Value = serde_json::from_str(reply).unwrap();
        assert_eq!(
            ports_urls(&reply).unwrap(),
            [
                "http://localhost:3000",
                "http://[::1]:5173",
                "http://127.0.0.1:8080"
            ]
        );
        assert_eq!(
            ports_urls(&serde_json::json!({"status":"ok","ports":[]})).unwrap(),
            Vec::<String>::new()
        );
        assert!(ports_urls(&serde_json::json!({})).is_err());
    }

    #[test]
    fn open_refuses_what_is_not_an_address() {
        for bad in [
            "--help",
            "https://example.com",
            "file:///etc/passwd",
            "localhost:3000 x",
            "",
        ] {
            assert!(open(bad, None).is_err(), "{bad}");
            assert!(open(bad, Some("mini")).is_err(), "{bad}");
        }
    }
}
