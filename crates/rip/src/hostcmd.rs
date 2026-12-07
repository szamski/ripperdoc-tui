//! `rip host`: the machines whose ripd this one can reach (`$RIPPERDOC_HOME/hosts`), and the
//! merged thread list over all of them (`rip ls --all-hosts`).

use crate::conn::{self, Conn, RpcFail, Target, TokenRejected};
use anyhow::{Context, Result, anyhow, bail};
use clap::Subcommand;
use rip_proto::{
    Thread, home_dir,
    hosts::{self, Host},
    token_path,
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Subcommand)]
pub enum HostCmd {
    /// Save a host: the ripd of another machine, reached over WebSocket (`ripd --ws` behind
    /// `tailscale serve`). Takes the token from --token / RIPPERDOC_TOKEN or --token-file, connects
    /// once to check it and says ok or offline; a rejected token is not saved, an offline host is.
    /// Adding an existing name replaces it. Then: `rip --host NAME ls`, `rip ls --all-hosts`.
    Add {
        /// Lowercase letters, digits and `-`; `local` (this machine) is taken.
        name: String,
        /// ws://host[:port] or wss://host[:port]
        url: String,
        /// File holding the token (`-` reads stdin); keeps it out of the process list.
        #[arg(long, value_name = "FILE")]
        token_file: Option<PathBuf>,
    },
    /// Link another machine (run what `rip host invite` printed there): like `add`, but the host
    /// must answer now, else nothing is saved. Afterwards `rip --host NAME ...` works and agents
    /// here can delegate to it (the `host` argument of their thread tools).
    Link {
        /// Lowercase letters, digits and `-`; `local` (this machine) is taken.
        name: String,
        /// ws://host[:port] or wss://host[:port]
        url: String,
        /// The host's token; --token-file or RIPPERDOC_TOKEN do the same without leaving it in
        /// the shell history and the process list.
        #[arg(value_name = "TOKEN")]
        secret: Option<String>,
        /// File holding the token (`-` reads stdin).
        #[arg(long, value_name = "FILE")]
        token_file: Option<PathBuf>,
    },
    /// On the machine to reach (its ripd runs with --ws): print the `rip host link` line to paste
    /// on the machine that will use it. The line holds this ripd's token (full control of this
    /// machine), so share it like an SSH key. The address comes from --url, else from tailscale,
    /// else is a placeholder to edit.
    Invite {
        /// How the other machine reaches this ripd (ws:// or wss://).
        #[arg(long)]
        url: Option<String>,
        /// The name the other machine will know this one by (default: this machine's name).
        #[arg(long)]
        name: Option<String>,
    },
    /// This machine and every saved host: online or offline, and the version of its ripd.
    Ls,
    /// Forget a saved host (nothing on that machine changes).
    Rm { name: String },
    /// Used by ripd: follow one thread of a saved host until it ends a turn, printing a JSON line
    /// per event (what makes an agent's delegated thread report back).
    #[command(hide = true)]
    Wait { name: String, thread: String },
}

/// The version `daemon.status` reports (`None` from a ripd that predates it).
fn version(c: &mut Conn) -> Result<Option<String>> {
    let v = c.call("daemon.status", json!({}))?;
    Ok(v["version"].as_str().map(String::from))
}

fn token_from(token: Option<&str>, file: Option<&PathBuf>) -> Result<String> {
    match (token.filter(|t| !t.is_empty()), file) {
        (Some(_), Some(_)) => {
            bail!("give the token once: --token (or RIPPERDOC_TOKEN) or --token-file")
        }
        (Some(t), None) => Ok(t.into()),
        (None, Some(f)) => {
            let mut s = String::new();
            if f.as_os_str() == "-" {
                std::io::stdin().read_to_string(&mut s)?;
            } else {
                s = std::fs::read_to_string(f)
                    .with_context(|| format!("reading {}", f.display()))?;
            }
            Ok(s.trim().into())
        }
        (None, None) => bail!(
            "the host's token is needed: --token-file FILE, or RIPPERDOC_TOKEN (`rip token` on that machine prints it)"
        ),
    }
}

/// Checks the host (one connection, asking for its version) and saves it. A rejected token is never
/// saved; an unreachable host is saved by `add` (the machine may be asleep) and refused by `link`
/// (`strict`), which is there to prove the link works.
fn save_host(home: &Path, name: &str, url: &str, token: &str, strict: bool) -> Result<()> {
    let host = Host::new(name, url, token).map_err(|e| anyhow!(e))?;
    let probe = Target::from_host(&host)
        .and_then(|t| Conn::attach_to(&t))
        .and_then(|mut c| version(&mut c));
    if let Err(e) = &probe {
        if e.downcast_ref::<TokenRejected>().is_some() {
            bail!("not saved: {e:#}");
        }
        if strict {
            bail!(
                "not saved: cannot reach {name} at {url}: {e:#}\nCheck that ripd runs there with --ws, that tailscale serve (or an SSH tunnel) exposes it, and that this machine can reach the address; `rip host add` saves a host that is only offline for now"
            );
        }
    }
    let replaced = hosts::add(home, host).map_err(|e| anyhow!(e))?;
    let verb = if replaced { "updated" } else { "saved" };
    match probe {
        Ok(v) => println!(
            "ok       {name}  {verb}  ripd {}",
            v.as_deref().unwrap_or("(version unknown)")
        ),
        Err(e) => println!("offline  {name}  {verb} anyway: {e:#}"),
    }
    Ok(())
}

/// The `Self` of `tailscale status --json`: its DNS name (no trailing dot) and host name.
fn tailscale_self(status: &str) -> Option<(String, String)> {
    let v: Value = serde_json::from_str(status).ok()?;
    let me = &v["Self"];
    let dns = me["DNSName"].as_str()?.trim_end_matches('.');
    (!dns.is_empty()).then(|| {
        (
            dns.into(),
            me["HostName"].as_str().unwrap_or_default().into(),
        )
    })
}

/// A machine name in the shape `rip host` accepts: the first label, lowercase, other characters `-`.
fn host_label(raw: &str) -> Option<String> {
    let label: String = raw
        .trim()
        .split('.')
        .next()?
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let label: String = label.trim_matches('-').chars().take(32).collect();
    hosts::validate_name(&label).ok().map(|()| label)
}

/// The line the other machine runs.
fn invite_line(name: &str, url: &str, token: &str) -> String {
    format!("rip host link {name} {url} {token}")
}

/// The port of `tailscale serve --https=8443` in docs/hosts.md.
const SERVE_PORT: u16 = 8443;

fn invite(url: Option<String>, name: Option<String>) -> Result<()> {
    let token = std::fs::read_to_string(token_path()).with_context(|| {
        format!(
            "reading {} (start ripd with --ws first: `rip service install --ws 127.0.0.1:7878`)",
            token_path().display()
        )
    })?;
    let ts = std::process::Command::new("tailscale")
        .args(["status", "--json"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| tailscale_self(&String::from_utf8_lossy(&o.stdout)));
    let name = name
        .map(|n| host_label(&n).ok_or_else(|| anyhow!("'{n}' is not a usable host name")))
        .transpose()?
        .or_else(|| ts.as_ref().and_then(|(_, h)| host_label(h)))
        .or_else(|| {
            let o = std::process::Command::new("hostname").output().ok()?;
            host_label(&String::from_utf8_lossy(&o.stdout))
        })
        .unwrap_or_else(|| "remote".into());
    let (url, note) = match (url, &ts) {
        (Some(u), _) => (u, None),
        (None, Some((dns, _))) => (
            format!("wss://{dns}:{SERVE_PORT}"),
            Some(format!(
                "the address assumes `tailscale serve --bg --https={SERVE_PORT} http://127.0.0.1:7878` here (docs/hosts.md); change the port in the line if you used another"
            )),
        ),
        (None, None) => (
            format!("wss://HOST:{SERVE_PORT}"),
            Some(format!(
                "no tailscale found: replace wss://HOST:{SERVE_PORT} with the address where this ripd is reachable (docs/hosts.md), or pass --url"
            )),
        ),
    };
    hosts::validate_url(&url).map_err(|e| anyhow!(e))?;
    eprintln!(
        "Paste this on the other machine. It holds this machine's token (full control: share it like an SSH key):"
    );
    if let Some(n) = note {
        eprintln!("({n})");
    }
    println!("{}", invite_line(&name, &url, token.trim()));
    Ok(())
}

/// How often `wait` asks the host how the thread is doing.
const WAIT_POLL: Duration = Duration::from_secs(2);
/// The longest `wait` pauses while the host is unreachable.
const WAIT_POLL_MAX: Duration = Duration::from_secs(60);

/// The pause after a poll: back to `WAIT_POLL` when the host answered, doubled (up to
/// `WAIT_POLL_MAX`) when it did not, so a host that is off is not asked every two seconds.
fn next_pause(answered: bool, pause: Duration) -> Duration {
    if answered {
        WAIT_POLL
    } else {
        (pause * 2).min(WAIT_POLL_MAX)
    }
}

/// `rip host wait NAME THREAD`: tell ripd (on stdout, one JSON line per event) when the thread of
/// a saved host asks for an answer (`asking`) and when its turn ended (`finished`, `failed`), or
/// that it cannot be followed (`gone`: the thread, the host's entry or the token is gone). An
/// unreachable host is waited for, with growing pauses. Ends when stdin closes, which is ripd going away.
fn wait(name: &str, thread: &str) {
    std::thread::spawn(|| {
        let mut b = [0u8; 64];
        while std::io::stdin().read(&mut b).is_ok_and(|n| n > 0) {}
        std::process::exit(0);
    });
    let say = |ev: Value| {
        println!("{ev}");
        let _ = std::io::stdout().flush();
    };
    let gone = |why: &anyhow::Error| say(json!({"event": "gone", "why": format!("{why:#}")}));
    let (mut conn, mut asked, mut pause) = (None::<Conn>, false, WAIT_POLL);
    loop {
        // Read each time: `rip host add` may have replaced the address or the token meanwhile.
        let target = hosts::load(&home_dir())
            .map_err(|e| anyhow!(e))
            .and_then(|saved| conn::resolve(&saved, name));
        let target = match target {
            Ok(t) => t,
            Err(e) => return gone(&e),
        };
        let state = match conn.take().map_or_else(|| Conn::attach_to(&target), Ok) {
            Ok(mut c) => {
                let r = c.call("thread.result", json!({"thread": thread}));
                conn = Some(c);
                r
            }
            Err(e) => Err(e),
        };
        pause = next_pause(state.is_ok(), pause);
        match state {
            Ok(v) => match v["state"].as_str() {
                Some(s @ ("idle" | "failed")) => {
                    let event = if s == "idle" { "finished" } else { "failed" };
                    return say(
                        json!({"event": event, "title": v["title"], "result": v["result"]}),
                    );
                }
                Some("awaiting_approval") if !asked => {
                    asked = true;
                    say(json!({"event": "asking", "title": v["title"]}));
                }
                Some("awaiting_approval") => {}
                _ => asked = false,
            },
            Err(e) if e.downcast_ref::<RpcFail>().is_some() => return gone(&e),
            Err(e) if e.downcast_ref::<TokenRejected>().is_some() => return gone(&e),
            // Offline, or the connection broke: connect again next time.
            Err(_) => conn = None,
        }
        std::thread::sleep(pause);
    }
}

pub fn run(cmd: HostCmd, token: Option<&str>) -> Result<()> {
    let home = home_dir();
    match cmd {
        HostCmd::Add {
            name,
            url,
            token_file,
        } => save_host(
            &home,
            &name,
            &url,
            &token_from(token, token_file.as_ref())?,
            false,
        )?,
        HostCmd::Link {
            name,
            url,
            secret,
            token_file,
        } => {
            let t = token_from(secret.as_deref().or(token), token_file.as_ref())?;
            save_host(&home, &name, &url, &t, true)?;
            println!("agents on this machine can now pass host=\"{name}\" to their thread tools");
        }
        HostCmd::Invite { url, name } => invite(url, name)?,
        HostCmd::Wait { name, thread } => wait(&name, &thread),
        HostCmd::Ls => {
            let saved = hosts::load(&home).map_err(|e| anyhow!(e))?;
            let targets = conn::targets_of(&saved)?;
            let out = conn::on_each(&targets, false, version);
            for ((t, r), url) in out.iter().zip(
                [String::new()]
                    .into_iter()
                    .chain(saved.iter().map(|h| h.url.clone())),
            ) {
                let (state, v) = match r {
                    Ok(v) => (
                        "online".to_string(),
                        v.clone().unwrap_or_else(|| "?".into()),
                    ),
                    Err(e) => (format!("offline ({e:#})"), "-".into()),
                };
                println!("{:<12} {:<9} {:<28} {}", t.label(), v, url, state);
            }
        }
        HostCmd::Rm { name } => {
            if !hosts::remove(&home, &name).map_err(|e| anyhow!(e))? {
                bail!("no saved host '{name}' (see `rip host ls`)");
            }
        }
    }
    Ok(())
}

/// `rip ls --all-hosts`: the threads of this machine and every saved host as one list, newest
/// first, with the host in the first column. A host that does not answer is a line saying so (and a
/// note on stderr with `--json`, whose stdout stays an array of threads, each with a `host`).
pub fn ls_all(json: bool, archived: bool) -> Result<()> {
    let mut rows: Vec<(String, Thread)> = Vec::new();
    let mut offline: Vec<(String, String)> = Vec::new();
    for (t, r) in conn::threads_everywhere()? {
        match r {
            Ok(list) => rows.extend(
                list.into_iter()
                    .filter(|x| archived || x.archived_at.is_none())
                    .map(|x| (t.label(), x)),
            ),
            Err(e) => offline.push((t.label(), format!("{e:#}"))),
        }
    }
    rows.sort_by_key(|(_, t)| std::cmp::Reverse(t.updated_at));
    if json {
        let out: Vec<Value> = rows
            .iter()
            .map(|(h, t)| {
                let mut row = crate::ls_json_row(t);
                row["host"] = json!(h);
                row
            })
            .collect();
        for (h, why) in &offline {
            eprintln!("host {h}: offline ({why})");
        }
        println!("{}", serde_json::to_string(&out)?);
        return Ok(());
    }
    let w = rows
        .iter()
        .map(|(h, _)| h.len())
        .chain(offline.iter().map(|(h, _)| h.len()))
        .max()
        .unwrap_or(0);
    for (h, t) in &rows {
        println!("{h:<w$}  {}", crate::ls_line(t)?);
    }
    for (h, why) in &offline {
        println!("{h:<w$}  offline  ({why})");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_backs_off_while_the_host_is_offline_and_resets_when_it_answers() {
        let mut p = WAIT_POLL;
        let mut seen = vec![];
        for _ in 0..7 {
            p = next_pause(false, p);
            seen.push(p.as_secs());
        }
        assert_eq!(seen, [4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(next_pause(true, p), WAIT_POLL);
    }

    #[test]
    fn tailscale_status_gives_the_dns_name_without_its_trailing_dot() {
        let s = r#"{"Version":"1","Self":{"HostName":"Mac-Mini","DNSName":"mac-mini.tail1234.ts.net."}}"#;
        assert_eq!(
            tailscale_self(s),
            Some(("mac-mini.tail1234.ts.net".into(), "Mac-Mini".into()))
        );
        for bad in [
            "",
            "not json",
            r#"{"Self":{}}"#,
            r#"{"Self":{"DNSName":"."}}"#,
        ] {
            assert_eq!(tailscale_self(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_machine_name_becomes_a_host_name_or_nothing() {
        for (raw, want) in [
            ("Mac-Mini.local\n", Some("mac-mini")),
            ("my_box", Some("my-box")),
            ("  vps01 ", Some("vps01")),
            ("local", None),
            ("", None),
            ("...", None),
            ("ż", None),
        ] {
            assert_eq!(host_label(raw).as_deref(), want, "{raw:?}");
        }
        assert_eq!(host_label(&"x".repeat(40)).unwrap().len(), 32);
    }

    #[test]
    fn the_invite_line_is_what_link_takes() {
        let line = invite_line("vps", "wss://vps.ts.net:8443", "tok");
        assert_eq!(line, "rip host link vps wss://vps.ts.net:8443 tok");
        // NAME URL TOKEN, in that order, each valid for `Host`.
        let f: Vec<&str> = line.split_whitespace().skip(3).collect();
        assert!(Host::new(f[0], f[1], f[2]).is_ok());
    }
}
