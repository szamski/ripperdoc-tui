mod activity;
mod claude;
mod conn;
mod demo;
mod doctor;
mod find;
mod gt;
mod hostcmd;
mod life;
mod mcp;
mod orch;
mod reload;
mod resume;
mod routine;
mod rules;
mod rxhook;
mod service;
mod setup;
mod term;
mod tui;
mod view;
mod watch;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand, ValueEnum};
use conn::Conn;
use rip_proto::{Decision, Event, EventKind, Provider, Role, T3Imported, T3Thread, Thread};
use serde_json::json;
use std::{io::Write, os::unix::process::CommandExt, path::PathBuf};

#[derive(Parser)]
#[command(
    version,
    about = "Client for the ripd agent orchestrator; without a command it opens the TUI"
)]
struct Args {
    /// Use a remote ripd over WebSocket (ws://host[:port] or wss://host[:port]) instead of the
    /// local socket; the daemon is never auto-started.
    #[arg(long, global = true, env = "RIPPERDOC_REMOTE")]
    remote: Option<String>,
    /// Use a saved host (`rip host add`) instead of the local socket; `local` is this machine.
    /// Routines, threads and everything else the command touches are on that host's ripd.
    #[arg(long, global = true, value_name = "NAME", conflicts_with = "remote")]
    host: Option<String>,
    /// Token of the remote ripd (`rip token` on its host). Prefer the env var: arguments are
    /// visible in the process list.
    #[arg(long, global = true, env = "RIPPERDOC_TOKEN", hide_env_values = true)]
    token: Option<String>,
    #[command(subcommand)]
    cmd: Option<Cli>,
}

#[derive(Subcommand)]
enum Cli {
    /// Interactive terminal UI (the default).
    Tui {
        /// Open this thread (an id or a unique prefix) instead of the home screen.
        #[arg(long)]
        thread: Option<String>,
    },
    /// Review mode: the TUI played by an autopilot on a scripted scenario, for looking at the
    /// app's behaviour (typing, the chat, the sidebar ...) the same way every time. It has its own
    /// throwaway ripd and home and scripted agents; nothing of yours shows, nothing is left
    /// behind. Without a name the scenarios are listed.
    Demo {
        /// The scenario to play (embedded; `rip demo` lists them), or `screens`: reference
        /// screens of the TUI, one at a time, with no ripd and no agent.
        name: Option<String>,
        /// Play this TOML file instead (see docs/review-mode.md).
        #[arg(long, value_name = "FILE")]
        script: Option<String>,
        /// No terminal: draw into a buffer and write a frame per step (needs --dump).
        #[arg(long)]
        headless: bool,
        /// Where `--headless` writes its frames (text and ANSI per step, `final.*`, `index.txt`).
        #[arg(long, value_name = "DIR", requires = "headless")]
        dump: Option<std::path::PathBuf>,
        /// The size of the headless screen.
        #[arg(
            long,
            value_name = "WxH",
            default_value = "120x40",
            requires = "headless"
        )]
        size: String,
        /// For screen recording: no caption bar and no controls (the whole terminal is the app),
        /// played at 1x from the first moment; the last frame is held 3 s, then it exits.
        #[arg(long)]
        record: bool,
    },
    /// The scripted agent of `rip demo` (ACP on stdio); started by ripd, not by hand.
    #[command(hide = true)]
    DemoAgent { scenario: String, agent: String },
    /// PreToolUse hook that ripd gives claude threads: reads the hook JSON on stdin and wraps a
    /// Bash command in `rx` (see `rxhook`).
    #[command(hide = true)]
    RxHook,
    /// Run the daemon in the foreground (same as the `ripd` binary); arguments go to ripd,
    /// e.g. `rip daemon --ws 127.0.0.1:7878`.
    Daemon {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Print the token that remote clients need (read from this host's ripperdoc home); `--hook`
    /// prints the one for webhook senders (`POST /hook/<routine id>`), which opens nothing else.
    Token {
        #[arg(long)]
        hook: bool,
    },
    /// Git worktrees ripd created for threads.
    #[command(subcommand)]
    Worktree(WorktreeCmd),
    /// Bring in conversations from another tool.
    #[command(subcommand)]
    Import(ImportCmd),
    /// The other machines whose ripd you use: add, list, remove.
    #[command(subcommand)]
    Host(hostcmd::HostCmd),
    /// Run ripd in the background at login: a launchd agent (macOS) or a systemd user unit.
    #[command(subcommand)]
    Service(service::ServiceCmd),
    /// Check this install (versions, ripd, claude, terminal, Rex, hosts, service): ✓ / ! / ✗ with
    /// a one-line fix each. Read-only: starts no ripd and no agent. Exit 1 when something fails.
    Doctor {
        /// Print the checks as JSON: {ok, checks: [{id, level, message, fix}]}.
        #[arg(long)]
        json: bool,
    },
    /// First-run help: without arguments a checklist; `rip setup skill` installs the guided-setup
    /// skill into Claude Code.
    Setup {
        #[command(subcommand)]
        cmd: Option<setup::SetupCmd>,
    },
    /// Notify about threads that need you or finished, without a TUI open: sets the Rex block
    /// status (OSC 7501) when run in Rex, else a macOS notification. Runs until stopped.
    Watch {
        /// This machine and every saved host (default: only the selected one).
        #[arg(long, conflicts_with = "host")]
        all_hosts: bool,
    },
    /// Manage threads.
    #[command(subcommand)]
    Thread(ThreadCmd),
    /// Agent tasks that ripd starts on a schedule or from a webhook.
    #[command(subcommand)]
    Routine(routine::RoutineCmd),
    /// The "always allow" rules ripd saved: list them, or forget one.
    Rules {
        #[command(subcommand)]
        cmd: Option<rules::RulesCmd>,
    },
    /// Send a message to an idle thread.
    Send {
        thread: String,
        text: String,
        /// Attach a file (an image is shown to the agent); repeatable. Paths are read by ripd.
        #[arg(long)]
        attach: Vec<PathBuf>,
    },
    /// Restart ripd on the binaries on disk without losing a turn: builds and installs ripperdoc
    /// first when run inside its repository, then ripd waits for the running turns, queues new
    /// messages and execs the new binary. Agent processes are restarted (and resumed) afterwards.
    Reload {
        /// Build and install first; fails outside the ripperdoc repository (or RIPPERDOC_REPO).
        #[arg(long, conflicts_with = "no_build")]
        build: bool,
        /// Only restart ripd.
        #[arg(long)]
        no_build: bool,
        /// Give up draining after this many seconds and report it (default: wait for ever).
        #[arg(long, value_name = "SECS")]
        timeout: Option<u64>,
        /// After the timeout restart anyway; the turns still running fail.
        #[arg(long, requires = "timeout")]
        force: bool,
    },
    /// List threads (archived ones only with --archived).
    Ls {
        /// Print a JSON array, newest first: [{id,title,cwd,state,agent,updated_at,archived}]
        /// (updated_at in unix milliseconds). Read by contrib/rex/ripperdoc.lua.
        #[arg(long)]
        json: bool,
        /// Include archived threads.
        #[arg(long)]
        archived: bool,
        /// This machine and every saved host as one list, with a host column (an offline host is
        /// shown as offline); with --json each row gets a "host" field.
        #[arg(long, conflicts_with = "host")]
        all_hosts: bool,
    },
    /// Continue a thread in Claude Code: runs `claude --resume` in the thread's folder. With
    /// --host (or --remote), or --print, it only prints the command, to run on that machine.
    /// A thread that is working is not touched: Claude Code opens a copy of its session.
    Claude {
        /// An id or a unique prefix; default: the newest Claude thread of the current directory.
        thread: Option<String>,
        /// Print the command instead of running it.
        #[arg(long)]
        print: bool,
    },
    /// Hide a thread from the lists; `rip unarchive`, or a message sent to it, brings it back.
    /// ripd also archives threads that have been idle and finished for `auto_archive_days`.
    Archive { thread: String },
    /// Bring an archived thread back to the lists.
    Unarchive { thread: String },
    /// Delete a thread with its history, and the git worktree ripd made for it (refused while that
    /// has uncommitted changes). Asks first, unless --yes. --force also deletes git-ignored files
    /// of that worktree (target/, node_modules/ ...).
    Rm {
        thread: String,
        #[arg(long, short)]
        yes: bool,
        #[arg(long)]
        force: bool,
    },
    /// Search the messages of all threads (every word, the last one as a prefix); best first.
    Search {
        query: String,
        /// Only threads working in this directory or below it.
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
        /// Print ripd's answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Fork a thread: a new thread with its conversation, up to the end of --turn (default: all).
    /// Prints the new thread's id.
    Fork {
        thread: String,
        #[arg(long)]
        turn: Option<u64>,
        /// Give the fork a git worktree of its own.
        #[arg(long)]
        worktree: bool,
    },
    /// Snapshots of a thread's working tree around its turns, and undo.
    #[command(subcommand)]
    Snapshots(find::SnapshotCmd),
    /// Replay a thread's events from --from (inclusive), then follow live. Ctrl-C to stop.
    Tail {
        thread: String,
        #[arg(long, default_value_t = 0)]
        from: u64,
        /// Print raw event JSON, one per line.
        #[arg(long)]
        json: bool,
    },
    /// A pane-sized live view: a thread's diff or a file (what the TUI pops out into Rex).
    #[command(subcommand)]
    View(view::ViewCmd),
    /// The orchestrator bookkeeping of the Orchestrate playbook (drop-in for the `orch` CLI).
    Orch(orch::OrchArgs),
    /// MCP server (stdio) bound to a thread: the thread tools, `reload` in the ripperdoc repository
    /// and, unless --plain, the coordinator tools; ripd injects it into the threads' agents.
    Mcp {
        #[arg(long)]
        thread: String,
        #[arg(long)]
        socket: Option<PathBuf>,
        /// A plain thread: no coordinator tools (what ripd gives every thread but coordinators).
        #[arg(long, alias = "reload-only")]
        plain: bool,
    },
    /// Share this Rex terminal with an agent thread (the latest one, or --thread): it may read
    /// the screen, and typing into it asks you first.
    Share {
        #[arg(long)]
        thread: Option<String>,
        /// Stop sharing this terminal with every thread.
        #[arg(long)]
        stop: bool,
    },
    /// Answer a pending approval request.
    Approve {
        thread: String,
        request_id: String,
        decision: Dec,
    },
}

#[derive(Subcommand)]
enum ThreadCmd {
    /// Create a thread; the optional prompt starts the first turn.
    New {
        #[arg(long)]
        provider: Prov,
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// claude only: passed to `claude --permission-mode`.
        #[arg(long, alias = "mode")]
        permission_mode: Option<String>,
        /// claude only: the model of the first turn on (`claude --model`).
        #[arg(long)]
        model: Option<String>,
        /// claude only: the effort of the first turn on (`claude --effort`).
        #[arg(long)]
        effort: Option<String>,
        prompt: Option<String>,
        /// Work in a new git worktree on branch rip/<name> (default: a short thread id); the
        /// name needs the `=` form: --worktree=NAME. cwd must be inside a git repository.
        #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "")]
        worktree: Option<String>,
        /// acp only: the agent command, after `--`.
        #[arg(last = true)]
        command: Vec<String>,
    },
}

#[derive(Subcommand)]
enum ImportCmd {
    /// T3 Code threads of the project in the current directory. Without arguments (or with
    /// --list) it lists them; each is imported once, and sending to it continues its agent session
    /// when T3's still exists.
    T3 {
        /// Import every thread that is not imported yet.
        #[arg(long, conflicts_with_all = ["list", "ids"])]
        all: bool,
        /// Only list them.
        #[arg(long, conflicts_with = "ids")]
        list: bool,
        /// Every T3 project and the threads without one ("No project"), not just the project of
        /// the current directory (`--all-projects --all` brings in the whole history).
        #[arg(long)]
        all_projects: bool,
        /// Numbers from the list, or unique prefixes of T3 thread ids.
        ids: Vec<String>,
    },
}

#[derive(Subcommand)]
enum WorktreeCmd {
    /// List them with their thread. ripd also sweeps them hourly: a worktree goes when its branch is
    /// merged or its thread has been idle for `worktree_ttl_days` (default 8, 0 = never); one with
    /// uncommitted work is never removed.
    Ls,
}

#[derive(Clone, ValueEnum)]
enum Prov {
    Claude,
    Grok,
    Acp,
}

#[derive(Clone, ValueEnum)]
enum Dec {
    Allow,
    Deny,
}

/// The subcommand name, skipping the global `--remote`/`--host`/`--token` options (and their values).
fn subcommand() -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--remote" | "--host" | "--token" => {
                args.next();
            }
            _ if a.starts_with('-') => {}
            _ => return Some(a),
        }
    }
    None
}

fn main() -> Result<()> {
    resume::init();
    // orch exits 1 on a usage error (clap says 2, which orch reserves for "not found").
    let args = Args::try_parse().unwrap_or_else(|e| {
        if e.use_stderr() && subcommand().as_deref() == Some("orch") {
            let _ = e.print();
            std::process::exit(1);
        }
        e.exit()
    });
    if let Some(Cli::RxHook) = &args.cmd {
        rxhook::run(); // a hook of claude: no ripd connection, never fails
        return Ok(());
    }
    if let Some(Cli::DemoAgent { scenario, agent }) = &args.cmd {
        return demo::agent::run(scenario, agent); // an ACP agent: no ripd connection of its own
    }
    // These work on this machine's ripperdoc home (or, `watch`, choose their own targets).
    let local_only = matches!(
        args.cmd,
        Some(
            Cli::Token { .. }
                | Cli::Daemon { .. }
                | Cli::Demo { .. }
                | Cli::Host(_)
                | Cli::Service(_)
                | Cli::Doctor { .. }
                | Cli::Setup { .. }
        )
    );
    if local_only && (args.remote.is_some() || args.host.is_some()) {
        bail!("this command works on the local ripperdoc home, not with --remote / --host");
    }
    if let Some(name) = &args.host {
        conn::select_host(name)?;
    }
    if let Some(url) = &args.remote {
        let token = args.token.as_deref().filter(|t| !t.is_empty()).ok_or_else(|| {
            anyhow!("--remote needs a token: pass --token or set RIPPERDOC_TOKEN (`rip token` on the remote host prints it)")
        })?;
        conn::set_remote(url, token)?;
    }
    match args.cmd.unwrap_or(Cli::Tui { thread: None }) {
        Cli::Token { hook } => {
            let path = if hook {
                rip_proto::hook_token_path()
            } else {
                rip_proto::token_path()
            };
            let t = std::fs::read_to_string(&path).with_context(|| {
                format!("reading {} (start ripd with --ws first)", path.display())
            })?;
            println!("{}", t.trim());
            Ok(())
        }
        Cli::Demo {
            name,
            script,
            headless,
            dump,
            size,
            record,
        } => demo::run(demo::Opts {
            name,
            script,
            headless,
            dump,
            size,
            record,
        }),
        Cli::DemoAgent { .. } | Cli::RxHook => unreachable!("handled above"),
        Cli::Host(cmd) => hostcmd::run(cmd, args.token.as_deref()),
        Cli::Service(cmd) => service::run(cmd),
        Cli::Doctor { json } => std::process::exit(doctor::run(json)?),
        Cli::Setup { cmd } => setup::run(cmd),
        Cli::Watch { all_hosts } => watch::run(all_hosts),
        Cli::Worktree(WorktreeCmd::Ls) => {
            for t in Conn::open()?.threads()? {
                if let Some(w) = t.worktree {
                    println!(
                        "{}  {:<17} {}  {}  (repo {})",
                        &t.id[..8],
                        serde_json::to_value(t.state)?.as_str().unwrap_or("?"),
                        w.branch,
                        w.path,
                        w.repo
                    );
                }
            }
            Ok(())
        }
        Cli::Import(ImportCmd::T3 {
            all,
            list,
            all_projects,
            ids,
        }) => import_t3(all, list, all_projects, ids),
        Cli::Routine(cmd) => routine::run(cmd),
        Cli::Rules { cmd } => rules::run(cmd),
        Cli::Orch(a) => std::process::exit(orch::exit_code(a)),
        Cli::Mcp {
            thread,
            socket,
            plain,
        } => mcp::run(&thread, socket.as_deref(), plain),
        Cli::Share { thread, stop } => term::share_cmd(thread, stop),
        Cli::Reload {
            build,
            no_build,
            timeout,
            force,
        } => reload_cmd(
            (build || no_build).then_some(build),
            args.remote.is_some(),
            timeout,
            force,
        ),
        Cli::Tui { thread } => tui::run(thread),
        Cli::Daemon { args } => {
            let ripd = std::env::current_exe()?.with_file_name("ripd");
            Err(anyhow!(std::process::Command::new(&ripd).args(args).exec()))
                .with_context(|| format!("exec {}", ripd.display()))
        }
        Cli::Thread(ThreadCmd::New {
            provider,
            cwd,
            permission_mode,
            model,
            effort,
            prompt,
            worktree,
            command,
        }) => {
            let provider = match provider {
                Prov::Claude => Provider::Claude {
                    permission_mode,
                    model,
                    effort,
                },
                Prov::Grok | Prov::Acp if model.is_some() || effort.is_some() => {
                    bail!("--model and --effort are for claude only")
                }
                Prov::Grok => conn::grok(),
                Prov::Acp => Provider::Acp { command },
            };
            let cwd = conn::host_path(&cwd.map_or_else(std::env::current_dir, Ok)?)?;
            let params = json!({"provider": provider, "cwd": cwd, "prompt": prompt,
                "worktree": worktree.map(|n| json!({"name": (!n.is_empty()).then_some(n)}))});
            let t = Conn::open()?.call(
                "thread.create",
                conn::with_rex(params, conn::current().is_remote()),
            )?;
            println!("{}", t["id"].as_str().unwrap_or_default());
            Ok(())
        }
        Cli::Send {
            thread,
            text,
            attach,
        } => {
            let mut c = Conn::open()?;
            let id = c.resolve(&thread)?;
            let files: Vec<_> = attach
                .iter()
                .map(|p| p.canonicalize().map(|p| json!({"path": p})))
                .collect::<Result<_, _>>()
                .context("--attach")?;
            let params = json!({"thread": id, "text": text, "attachments": files});
            c.call(
                "thread.send",
                conn::with_rex(params, conn::current().is_remote()),
            )?;
            Ok(())
        }
        Cli::Claude { thread, print } => claude::run(thread.as_deref(), print),
        Cli::Archive { thread } => life::archive(&thread, true),
        Cli::Unarchive { thread } => life::archive(&thread, false),
        Cli::Rm { thread, yes, force } => life::rm(&thread, yes, force),
        Cli::Ls {
            json,
            archived,
            all_hosts: true,
        } => hostcmd::ls_all(json, archived),
        Cli::Ls { json, archived, .. } => {
            let mut threads: Vec<Thread> =
                serde_json::from_value(Conn::open()?.call("thread.list", json!({}))?)?;
            threads.retain(|t| archived || t.archived_at.is_none());
            if json {
                threads.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
                let rows: Vec<_> = threads.iter().map(ls_json_row).collect();
                println!("{}", serde_json::to_string(&rows)?);
                return Ok(());
            }
            for t in threads {
                println!("{}", ls_line(&t)?);
            }
            Ok(())
        }
        Cli::Search {
            query,
            cwd,
            limit,
            json,
        } => find::search(&query, cwd, limit, json),
        Cli::Fork {
            thread,
            turn,
            worktree,
        } => find::fork(&thread, turn, worktree),
        Cli::Snapshots(cmd) => find::snapshots(cmd),
        Cli::View(cmd) => view::run(cmd),
        Cli::Tail { thread, from, json } => {
            let mut c = Conn::open()?;
            let id = c.resolve(&thread)?;
            c.call("events.subscribe", json!({"thread": id, "from_seq": from}))?;
            while let Some(m) = c.read()? {
                if m.method.as_deref() == Some("event") {
                    let params = m.params.unwrap_or_default();
                    if json {
                        emit(&format!("{params}\n"));
                    } else {
                        emit(&render(&serde_json::from_value(params)?));
                    }
                }
            }
            Ok(())
        }
        Cli::Approve {
            thread,
            request_id,
            decision,
        } => {
            let mut c = Conn::open()?;
            let id = c.resolve(&thread)?;
            let decision = match decision {
                Dec::Allow => Decision::Allow,
                Dec::Deny => Decision::Deny,
            };
            c.call(
                "approval.respond",
                json!({"thread": id, "request_id": request_id, "decision": decision}),
            )?;
            Ok(())
        }
    }
}

/// `rip reload`: build (when asked or in the repo), then drain and restart ripd, and wait for it.
fn reload_cmd(build: Option<bool>, remote: bool, timeout: Option<u64>, force: bool) -> Result<()> {
    // A remote ripd runs binaries this machine's build knows nothing about.
    if remote && build == Some(true) {
        bail!("--build installs on this machine; it does not apply to --remote");
    }
    let repo = if remote {
        None
    } else {
        reload::plan(build, &std::env::current_dir()?)?
    };
    if let Some(repo) = &repo {
        eprintln!("building ripperdoc in {}", repo.display());
        reload::build(repo, false)?;
    }
    let (st, boot) = reload::request(&mut Conn::open()?, timeout, force)?;
    eprintln!(
        "ripd is draining: {} turn(s) to finish; messages sent meanwhile are queued",
        st.active_turns
    );
    reload::wait(boot, |n| eprintln!("  waiting for {n} turn(s)"))?;
    eprintln!("ripd reloaded");
    Ok(())
}

/// `rip import t3`. `all` imports everything not imported yet; with no ids and not `all` it lists.
fn import_t3(all: bool, list: bool, all_projects: bool, ids: Vec<String>) -> Result<()> {
    let mut c = Conn::open()?;
    let cwd = std::env::current_dir()?;
    let found: Vec<T3Thread> = serde_json::from_value(
        c.call("t3.list", json!({"cwd": cwd, "all_projects": all_projects}))?,
    )?;
    let pick: Vec<&T3Thread> = if all {
        found
            .iter()
            .filter(|t| t.imported_thread.is_none())
            .collect()
    } else if list || ids.is_empty() {
        for (i, t) in found.iter().enumerate() {
            let mut title: String = t.title.chars().take(44).collect();
            if t.title.chars().count() > 44 {
                title.push('…');
            }
            println!(
                "{:>3}  {:<45} {:<11} {}  {:>4} msgs  {}{}{}  {}",
                i + 1,
                title,
                t.provider,
                t.updated_at
                    .get(..16)
                    .unwrap_or(&t.updated_at)
                    .replace('T', " "),
                t.message_count,
                if t.resumable {
                    "resumable"
                } else {
                    "history-only"
                },
                if t.archived { "  archived" } else { "" },
                t.imported_thread
                    .as_ref()
                    .map_or(String::new(), |i| format!(
                        "  imported:{}",
                        &i[..8.min(i.len())]
                    )),
                t.t3_thread_id,
            );
        }
        if found.is_empty() {
            eprintln!("no T3 Code threads for {}", cwd.display());
        }
        return Ok(());
    } else {
        ids.iter()
            .map(|a| match a.parse::<usize>() {
                Ok(n) if (1..=found.len()).contains(&n) => Ok(&found[n - 1]),
                _ => {
                    let mut hits = found
                        .iter()
                        .filter(|t| t.t3_thread_id.starts_with(a.as_str()));
                    match (hits.next(), hits.next()) {
                        (Some(t), None) => Ok(t),
                        (None, _) => bail!("no T3 thread matches '{a}' (see `rip import t3`)"),
                        _ => bail!("'{a}' matches several T3 threads"),
                    }
                }
            })
            .collect::<Result<_>>()?
    };
    if pick.is_empty() {
        eprintln!("nothing to import");
        return Ok(());
    }
    let done: Vec<T3Imported> = serde_json::from_value(c.call(
        "t3.import",
        json!({"cwd": cwd, "all_projects": all_projects, "t3_thread_ids": pick.iter().map(|t| &t.t3_thread_id).collect::<Vec<_>>()}),
    )?)?;
    for (d, t) in done.iter().zip(&pick) {
        println!(
            "{}  {}  {}",
            d.thread_id,
            if d.already_imported {
                "already imported"
            } else if d.resumable {
                "imported, resumable"
            } else {
                "imported, history-only (new session with the history as context)"
            },
            t.title
        );
    }
    Ok(())
}

/// One line of `rip ls`.
fn ls_line(t: &Thread) -> Result<String> {
    let provider = match &t.provider {
        Provider::Claude { .. } => "claude".to_string(),
        Provider::Acp { command } => format!("acp:{}", command.join(" ")),
    };
    Ok(format!(
        "{}  {:<17} {}  {}{}{}{}",
        &t.id[..8],
        serde_json::to_value(t.state)?.as_str().unwrap_or("?"),
        t.cwd,
        provider,
        t.worktree
            .as_ref()
            .map_or(String::new(), |w| format!("  worktree:{}", w.branch)),
        if t.archived_at.is_some() {
            "  archived"
        } else {
            ""
        },
        t.imported_from
            .as_ref()
            .map_or(String::new(), |i| format!("  {}:\"{}\"", i.source, i.title))
    ))
}

/// What a thread is called in a list or a notification, minus the first-prompt fallback (that
/// needs the events; ripd sets `title` from it anyway), on one line.
fn thread_title(t: &Thread) -> String {
    let title = match (&t.title, &t.imported_from, &t.role) {
        (Some(title), ..) => title.clone(),
        (_, Some(i), _) => i.title.clone(),
        (.., Role::Coordinator { program }) => format!("orchestrate {program}"),
        (.., Role::Worker { unit, .. }) => format!("worker {unit}"),
        _ => t.worktree.as_ref().map_or_else(
            || t.cwd.rsplit('/').next().unwrap_or(&t.cwd).to_string(),
            |w| w.branch.clone(),
        ),
    };
    title.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One element of `rip ls --json`.
fn ls_json_row(t: &Thread) -> serde_json::Value {
    json!({
        "id": t.id,
        "title": thread_title(t),
        "cwd": t.cwd,
        "state": t.state,
        "agent": match &t.provider {
            Provider::Claude { .. } => "claude",
            Provider::Acp { .. } => "acp",
        },
        "updated_at": t.updated_at,
        "archived": t.archived_at.is_some(),
    })
}

/// Write and flush; a closed pipe (`rip tail | head`) ends the process quietly.
fn emit(s: &str) {
    let mut o = std::io::stdout().lock();
    if o.write_all(s.as_bytes()).and_then(|_| o.flush()).is_err() {
        std::process::exit(0);
    }
}

fn render(ev: &Event) -> String {
    let p = &ev.payload;
    let s = |k: &str| p[k].as_str().map_or_else(|| p[k].to_string(), String::from);
    let cut = |s: String| {
        if s.chars().count() > 300 {
            format!("{}…", s.chars().take(300).collect::<String>())
        } else {
            s
        }
    };
    match ev.kind {
        EventKind::UserMsg => format!("\n> {}\n", s("text")),
        EventKind::AgentText => s("text"),
        EventKind::ToolCall => format!("\n[tool {}] {}\n", s("name"), cut(p["input"].to_string())),
        EventKind::ToolResult => format!(
            "[{}] {}\n",
            if p["is_error"] == true {
                "tool error"
            } else {
                "tool result"
            },
            cut(p["content"].to_string())
        ),
        EventKind::ApprovalRequest => format!(
            "\n[approval needed, request_id={}] {}\n",
            s("request_id"),
            cut(p["tool_call"].to_string())
        ),
        EventKind::StateChanged => format!("\n[state: {}]\n", s("state")),
        EventKind::Info => format!("\n[info] {}\n", s("message")),
        EventKind::Error => format!("\n[error] {}\n", s("message")),
        EventKind::Task => format!("\n[subagent {}] {}\n", s("status"), s("description")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_flags_report_the_rip_crate_version() {
        for flag in ["--version", "-V"] {
            let version = Args::try_parse_from(["rip", flag])
                .err()
                .expect("version output");
            assert_eq!(version.kind(), clap::error::ErrorKind::DisplayVersion);
            assert_eq!(
                version.to_string().trim_end(),
                format!("rip {}", env!("CARGO_PKG_VERSION"))
            );
        }
    }

    #[test]
    fn a_new_claude_thread_takes_its_model_effort_and_mode_on_the_command_line() {
        let args = Args::try_parse_from([
            "rip",
            "thread",
            "new",
            "--provider",
            "claude",
            "--model",
            "sonnet",
            "--effort",
            "high",
            "--mode",
            "full-access",
            "go",
        ])
        .unwrap();
        let Some(Cli::Thread(ThreadCmd::New {
            model,
            effort,
            permission_mode,
            ..
        })) = args.cmd
        else {
            panic!("not thread new")
        };
        assert_eq!(
            (
                model.as_deref(),
                effort.as_deref(),
                permission_mode.as_deref()
            ),
            (Some("sonnet"), Some("high"), Some("full-access"))
        );
    }

    #[test]
    fn import_t3_has_no_built_in_zone_and_worktree_help_names_the_sweep() {
        let args = Args::try_parse_from(["rip", "routine", "import-t3", "x.sqlite"]).unwrap();
        let Some(Cli::Routine(crate::routine::RoutineCmd::ImportT3 { tz, .. })) = args.cmd else {
            panic!("not routine import-t3")
        };
        assert_eq!(tz, None);
        let help = Args::try_parse_from(["rip", "worktree", "ls", "--help"])
            .err()
            .unwrap()
            .to_string();
        assert!(help.contains("worktree_ttl_days") && !help.contains("Nothing removes"));
    }
}
