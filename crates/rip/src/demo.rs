//! `rip demo`: review mode. The real TUI on a scripted scenario, played by an autopilot.
//!
//! Nothing here touches your threads. `rip demo` starts a ripd of its own in a throwaway ripperdoc
//! home, gives it the scenario's threads whose agent is `rip demo-agent FILE AGENT` (`agent`: a
//! minimal ACP agent that plays a script of the scenario file), and hands the keyboard to the
//! autopilot (`tui::auto`). The scenarios are TOML (`script`, `contrib/demo`).

pub mod agent;
pub mod script;

use crate::conn::Conn;
use anyhow::{Context, Result, bail};
use rip_proto::{Provider, State};
use script::Scenario;
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

/// What `rip demo` was asked.
pub struct Opts {
    pub name: Option<String>,
    pub script: Option<String>,
    pub headless: bool,
    pub dump: Option<PathBuf>,
    pub size: String,
    /// `--record`: no caption bar, no controls but quit, the last frame held, then it exits.
    pub record: bool,
}

const PROJECT: [(&str, &str); 6] = [
    (
        "README.md",
        "# acme-api\n\nPublic REST API for Acme: users and billing.\n",
    ),
    (
        "package.json",
        "{\n  \"name\": \"acme-api\",\n  \"version\": \"2.4.0\",\n  \"private\": true,\n  \"type\": \"module\",\n  \"scripts\": {\n    \"start\": \"node src/server.js\",\n    \"test\": \"node --test\"\n  },\n  \"dependencies\": {\n    \"express\": \"^4.21.0\"\n  }\n}\n",
    ),
    (
        "src/server.js",
        "import express from \"express\";\nimport { users } from \"./routes/users.js\";\nimport { billing } from \"./routes/billing.js\";\n\nconst app = express();\napp.use(express.json());\napp.use(\"/users\", users);\napp.use(\"/billing\", billing);\n\napp.listen(process.env.PORT ?? 3000);\n",
    ),
    (
        "src/routes/users.js",
        "import { Router } from \"express\";\n\nexport const users = Router();\nconst db = new Map();\n\nusers.post(\"/\", (req, res) => {\n  const id = String(db.size + 1);\n  db.set(id, { id, ...req.body });\n  res.status(201).json(db.get(id));\n});\n\nusers.get(\"/:id\", (req, res) => {\n  const user = db.get(req.params.id);\n  if (!user) return res.sendStatus(404);\n  res.json(user);\n});\n",
    ),
    (
        "src/routes/billing.js",
        "import { Router } from \"express\";\n\nconst TAX_RATE = 0.23;\n\nexport function invoiceTotal(items) {\n  const net = items.reduce((sum, i) => sum + i.price * i.qty, 0);\n  return Math.floor(net * (1 + TAX_RATE) * 100) / 100;\n}\n\nexport const billing = Router();\nbilling.post(\"/invoice\", (req, res) => {\n  res.json({ total: invoiceTotal(req.body.items) });\n});\n",
    ),
    (
        "test/billing.test.js",
        "import test from \"node:test\";\nimport assert from \"node:assert/strict\";\nimport { invoiceTotal } from \"../src/routes/billing.js\";\n\ntest(\"adds VAT and rounds to the nearest cent\", () => {\n  assert.equal(invoiceTotal([{ price: 4.99, qty: 1 }]), 6.14);\n});\n",
    ),
];

/// A small git repository to be the threads' directory.
pub(crate) fn write_project(dir: &Path) -> Result<()> {
    for (path, text) in PROJECT {
        let file = dir.join(path);
        fs::create_dir_all(file.parent().unwrap_or(dir))?;
        fs::write(file, text)?;
    }
    let git = |args: &[&str]| -> Result<()> {
        let ok = Command::new("git")
            .args(["-c", "user.name=Acme Dev", "-c", "user.email=dev@acme.test"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .context("running git")?
            .status
            .success();
        anyhow::ensure!(ok, "git {} failed", args.join(" "));
        Ok(())
    };
    git(&["init", "-q", "-b", "main"])?;
    git(&["add", "-A"])?;
    git(&["commit", "-q", "-m", "Initial commit"])
}

/// `120x40` as columns and rows.
fn parse_size(s: &str) -> Result<(u16, u16)> {
    let (w, h) = s.split_once('x').context("--size is WxH, e.g. 120x40")?;
    let (w, h): (u16, u16) = (w.parse()?, h.parse()?);
    anyhow::ensure!(w >= 20 && h >= 8, "--size is at least 20x8");
    Ok((w, h))
}

/// Everything before the TUI: the home, the project, ripd (started by the client's autostart,
/// which finds the home through `RIPPERDOC_HOME`) and the scenario's threads. `rx`: the wrapper
/// the agents run commands through (only when the person's Rex window is known).
fn prepare(root: &Path, sc: &Scenario, text: &str, rx: Option<&Path>) -> Result<()> {
    let (home, project) = (root.join("home"), root.join("acme-api"));
    fs::create_dir_all(&home)?;
    // No `claude` call to title the threads: the first prompt is the title.
    fs::write(home.join("config"), "auto_title=off\n")?;
    fs::create_dir_all(&project)?;
    write_project(&project)?;
    let exe = std::env::current_exe()?.display().to_string();
    let file = root.join("scenario.toml");
    fs::write(&file, text)?;
    // `grok` for the demo's ripd is the scripted agent: an orchestrate scenario starts its
    // coordinator and workers through ripd's own `grok`, and ripd tells them apart by their role.
    let bin = root.join("bin");
    fs::create_dir_all(&bin)?;
    let shim = bin.join("grok");
    fs::write(
        &shim,
        format!(
            "#!/bin/sh\nexec {} demo-agent {} @auto\n",
            rip_proto::shell_quote(&exe),
            rip_proto::shell_quote(&file.display().to_string())
        ),
    )?;
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o755))?;
    // SAFETY: still single-threaded here (`main` has started none), and ripd and the TUI read
    // these after.
    unsafe {
        std::env::set_var("RIPPERDOC_HOME", &home);
        // The scripted agents stay up for the whole recording, and the demo's threads are no
        // reason for a desktop notification.
        std::env::set_var("RIPPERDOC_IDLE_SECS", "86400");
        std::env::set_var("RIPPERDOC_NO_NOTIFY", "1");
        std::env::set_var(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        );
        match rx {
            // The agents' commands become panes of the Rex window this `rip` runs in.
            Some(rx) => std::env::set_var("RIPPERDOC_DEMO_RX", rx),
            // No window of the person's Rex for a demo that cannot use one.
            None => {
                std::env::remove_var("RIPPERDOC_DEMO_RX");
                std::env::remove_var("REX_BLOCK");
            }
        }
    }
    let cwd = project.canonicalize()?;
    // The TUI shows (and starts new threads in) the directory it runs in: the sample project, not
    // the repository the person typed `rip demo` in.
    std::env::set_current_dir(&cwd)?;
    let mut c = Conn::open()?;
    for seed in &sc.thread {
        let provider = Provider::Acp {
            command: vec![
                exe.clone(),
                "demo-agent".into(),
                file.display().to_string(),
                seed.agent.clone(),
            ],
        };
        let params = crate::conn::with_rex(
            json!({"provider": provider, "cwd": cwd, "prompt": seed.prompt}),
            false,
        );
        let t = c.call("thread.create", params)?;
        if seed.settle {
            let id = t["id"].as_str().unwrap_or_default();
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(30)
                && !c
                    .threads()?
                    .iter()
                    .any(|t| t.id == id && t.state == State::Idle)
            {
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
    Ok(())
}

/// Stop the ripd of the demo home (its pid is in the lock file it holds) and remove the home.
fn cleanup(root: &Path) {
    let pid = fs::read_to_string(root.join("home/ripd.lock"))
        .ok()
        .and_then(|s| s.trim().parse::<libc::pid_t>().ok())
        .filter(|p| *p > 1);
    if let Some(pid) = pid {
        // SAFETY: plain syscalls on the pid ripd wrote for itself in a home this process made.
        // ripd is a child of ours (the autostart), so waitpid is what tells it is gone.
        unsafe {
            let gone = || match libc::waitpid(pid, &mut 0, libc::WNOHANG) {
                0 => false,
                -1 => libc::kill(pid, 0) != 0,
                _ => true,
            };
            libc::kill(pid, libc::SIGTERM);
            for _ in 0..100 {
                if gone() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if !gone() {
                libc::kill(pid, libc::SIGKILL);
                libc::waitpid(pid, &mut 0, 0);
            }
        }
    }
    let _ = fs::remove_dir_all(root);
}

pub fn run(o: Opts) -> Result<()> {
    if o.name.is_none() && o.script.is_none() {
        println!(
            "rip demo NAME             play a scenario (review mode: an autopilot plays the person)\n\
             rip demo --script FILE    play a scenario file\n\
             rip demo NAME --headless --dump DIR [--size WxH]   no terminal: a frame per step into DIR\n\
             rip demo NAME --record    for screen recording: no caption bar, 1x, ends by itself\n\n{}\n\
             While it plays: space pause/resume, right = one step (paused), +/- speed, q quit.\n\
             Format: docs/review-mode.md\n\n\
             rip demo screens          the 18 screens of the Figma design, one at a time (no ripd, no agent)\n\
             \x20                         left/right (h/l, PgUp/PgDn) switch, q or Esc quit\n\
             rip demo screens --headless --dump DIR [--size WxH]   write each screen as text and ANSI",
            script::list()
        );
        return Ok(());
    }
    if o.name.as_deref() == Some("screens") && o.script.is_none() {
        anyhow::ensure!(
            !o.record,
            "--record plays a scenario, not the screens gallery"
        );
        return match (o.headless, o.dump) {
            (true, Some(dir)) => crate::tui::screens::dump(&dir, parse_size(&o.size)?),
            (true, None) => bail!("--headless needs --dump DIR"),
            (false, _) => crate::tui::screens::run(),
        };
    }
    let (text, sc) = script::load(o.name.as_deref(), o.script.as_deref())?;
    let size = parse_size(&o.size)?;
    let dump = match (o.headless, o.dump) {
        (true, None) => bail!("--headless needs --dump DIR"),
        (_, d) => d,
    };
    let fast = std::env::var_os("RIPPERDOC_DEMO_FAST").is_some();
    // Commands go through Rex panes only on a terminal inside Rex that has `rx`.
    let rx = (!o.headless && std::env::var("REX_BLOCK").is_ok_and(|b| b.starts_with("block:")))
        .then(crate::tui::find_rx)
        .flatten();
    // Short, because the home holds a unix socket (104 bytes at most on macOS).
    let root = PathBuf::from(format!("/tmp/rip-demo-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::DirBuilder::new().mode(0o700).create(&root)?;
    let exe = std::env::current_exe()?.display().to_string();
    let file = root.join("scenario.toml").display().to_string();
    let auto = crate::tui::auto::Auto::new(&sc, exe, file, fast, rx.is_some())
        .map(|a| a.recording(o.record));
    eprintln!("{}\n{}\npreparing the demo ...", sc.title, sc.about);
    // ponytail: a SIGTERM/SIGHUP on `rip` ends it inside `tui::run` (exit), so then ripd and
    // the directory stay; `rm -rf /tmp/rip-demo-*` and kill that ripd is the cleanup.
    let res = auto.and_then(|auto| {
        prepare(&root, &sc, &text, rx.as_deref())?;
        match dump {
            Some(dir) => crate::tui::auto::headless(auto, size, &dir, Duration::from_secs(300)),
            None => crate::tui::auto::play(auto),
        }
    });
    cleanup(&root);
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_columns_by_rows() {
        assert_eq!(parse_size("120x40").unwrap(), (120, 40));
        assert!(parse_size("120").is_err());
        assert!(parse_size("5x5").is_err());
    }
}
