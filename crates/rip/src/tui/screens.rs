//! The screens of the Figma design as fixtures, built in-process: no ripd, no agent. The unit tests
//! check them and write them as ANSI dumps; `rip demo screens` shows them one at a time in the
//! terminal (`run`) or writes them to a directory (`--headless --dump`). Every screen is an `App`
//! with fixture state whose connection is a socket nobody answers, and whose home is a temp dir.

use super::{
    image,
    lists::Rows,
    modal::List,
    model::Pick,
    orch::{Form, Orch, Snap, View},
    settings::{ROWS, Settings},
    theme as th,
    ui::unix_secs,
    *,
};
use ratatui::{
    Terminal,
    backend::TestBackend,
    buffer::Buffer,
    style::{Color, Modifier},
    text::{Line, Span},
    widgets::Paragraph,
};
use rip_proto::{
    Role, State,
    orch::{Gate, InboxPointer, InboxRow, Unit},
    usage::{Bucket, History, LimitSample, ModelSpend, Spend},
};
use std::{
    io::{BufRead, Write},
    os::unix::net::UnixListener,
    path::Path,
    sync::atomic::Ordering,
};

pub(super) const NOW: i64 = 1_795_000_000_000;
/// The thread of the design (03, the modals, the sidebar) and the one of the conversation screens.
pub(super) const DESIGN_ID: &str = "d0000000-1";
pub(super) const CONV_ID: &str = "e0000000-1";

// ---- the basics --------------------------------------------------------------------------------

/// An `App` whose connection nobody answers, with a home of its own in the temp dir (never the
/// person's config).
pub(super) fn app() -> (App, UnixListener) {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("rk{}-{n}.sock", std::process::id()));
    let l = UnixListener::bind(&path).unwrap();
    let conn = Conn::open_at(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let mut a = App::new(conn);
    a.anim = false;
    a.branch = Some("main".into());
    a.cwd = "/p/proj".into();
    // Never the developer's own config.
    a.home = std::env::temp_dir().join(format!("rk-home-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&a.home).unwrap();
    (a, l)
}

pub(super) fn thread(id: &str, state: State, title: &str, updated_at: i64) -> Thread {
    Thread {
        id: id.into(),
        project: "/p".into(),
        provider: Provider::Claude {
            permission_mode: None,
            model: None,
            effort: None,
        },
        cwd: "/p/proj".into(),
        state,
        provider_session: None,
        role: Role::Plain,
        worktree: None,
        imported_from: None,
        title: Some(title.into()),
        model: None,
        updated_at,
        archived_at: None,
        created_by: None,
        agents_running: 0,
    }
}

pub(super) fn ev(thread: &str, seq: u64, kind: EventKind, payload: Value) -> Event {
    Event {
        thread: thread.into(),
        seq,
        ts: 0,
        kind,
        payload,
    }
}

/// A thread titled `thread ID`, as the orchestrate screens list them.
pub(super) fn titled(id: &str, state: State) -> Thread {
    thread(id, state, &format!("thread {id}"), 0)
}

pub(super) fn open(a: &mut App, id: &str, state: State) {
    a.upsert(thread(id, state, "fix the build", 0));
    a.screen = Screen::Thread;
    a.current = Some(id.into());
}

pub(super) fn limit(window: &str, pct: f64, status: &str) -> rip_proto::Limit {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    rip_proto::Limit {
        provider: "claude".into(),
        window: window.into(),
        used_pct: pct,
        resets_at: now + 4350,
        status: status.into(),
        overage: false,
    }
}

/// `app` drawn once at `w` x `h`, in the theme the caller scoped.
pub(super) fn draw(a: &mut App, w: u16, h: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("a test backend cannot fail");
    term.draw(|f| a.draw(f))
        .expect("a test backend cannot fail");
    term.backend().buffer().clone()
}

// ---- 01 Home, 02 the idle conversation, 04 command cards, 16 reports, 17 narrow --------------------

pub(super) fn at(seq: u64, ts: i64, kind: EventKind, p: Value) -> Event {
    Event {
        ts,
        ..ev(CONV_ID, seq, kind, p)
    }
}

pub(super) fn tool(seq: u64, name: &str, input: Value, ts: i64) -> Event {
    at(
        seq,
        ts,
        EventKind::ToolCall,
        json!({"id": format!("t{seq}"), "name": name, "input": input}),
    )
}

pub(super) fn result(seq: u64, of: u64, content: &str, err: bool, ts: i64) -> Event {
    at(
        seq,
        ts,
        EventKind::ToolResult,
        json!({"id": format!("t{of}"), "content": content, "is_error": err}),
    )
}

pub(super) fn idle(seq: u64, ts: i64) -> Event {
    at(seq, ts, EventKind::StateChanged, json!({"state": "idle"}))
}

/// The thread the sidebar of the design lists first, with its model and mode.
pub(super) fn conv_base(state: State) -> (App, UnixListener) {
    let (mut a, l) = app();
    a.now_ms = Some(NOW + 3_600_000);
    let mut t = thread(CONV_ID, state, "events query is slow", NOW);
    t.provider = Provider::Claude {
        permission_mode: Some("auto".into()),
        model: Some("claude-opus-5-5".into()),
        effort: None,
    };
    a.upsert(t);
    a.screen = Screen::Thread;
    a.current = Some(CONV_ID.into());
    a.usage.insert(
        CONV_ID.into(),
        rip_proto::Usage {
            provider: "claude".into(),
            model: Some("claude-opus-5-5".into()),
            context_used: 105_000,
            context_window: Some(256_000),
            eco: Some(rip_proto::Eco {
                wh_min: 0.3,
                wh_max: 0.3,
                gco2_min: 0.1,
                gco2_max: 0.1,
                ml_min: 0.1,
                ml_max: 0.1,
            }),
            ..Default::default()
        },
    );
    a.limits = vec![limit("five_hour", 18.0, "allowed")];
    (a, l)
}

const SQL: &str = "The table has an index on `id` only, so **every read of a thread walks all events.**\nA migration that adds the missing index fixes it:\n\n```sql\n-- migrations/0007.sql\nCREATE INDEX IF NOT EXISTS idx_events_thread_seq ON events (thread, seq);\n```";

/// 02: the idle conversation.
pub(super) fn idle_conversation(w: u16) -> (App, UnixListener) {
    let (mut a, l) = conv_base(State::Idle);
    let t = NOW;
    let msg = if w < 100 {
        "A thread's events load slowly on a big database. Fix it."
    } else {
        "A thread's events load slowly on a big database. Find out why and fix it."
    };
    let user = at(1, t, EventKind::UserMsg, json!({"text": msg}));
    let evs = vec![
        user.clone(),
        tool(2, "Read", json!({"file_path": "crates/ripd/src/db.rs"}), t),
        result(3, 2, "ok", false, t),
        tool(4, "Read", json!({"file_path": "migrations/0006.sql"}), t),
        result(5, 4, "ok", false, t),
        tool(6, "Grep", json!({"pattern": "events"}), t),
        result(7, 6, "ok", false, t),
        at(8, t + 5_000, EventKind::AgentText, json!({"text": SQL})),
        tool(
            9,
            "Bash",
            json!({"command": "cargo test -p ripd db::"}),
            t + 6_000,
        ),
        result(10, 9, "ok", false, t + 7_000),
        tool(
            11,
            "Edit",
            json!({"file_path": "migrations/0007.sql", "old_string": "", "new_string": "x"}),
            t + 8_000,
        ),
        result(12, 11, "ok", false, t + 9_000),
        at(
            13,
            t + 10_000,
            EventKind::AgentText,
            json!({"text": "Done. The index is in migrations/0007.sql and the six db:: tests pass. Reading a thread now seeks instead of scanning."}),
        ),
        idle(14, t + 79_000),
    ];
    // The thinking before the first read: 4 seconds, seen live while the message was all there was.
    a.events.insert(CONV_ID.into(), vec![user]);
    let live = a.live.entry(CONV_ID.into()).or_default();
    live.push("thinking", "the table has no index on thread");
    live.spent = Duration::from_secs(4);
    live.push("text", "x");
    draw(&mut a, w, 30);
    a.live.remove(CONV_ID);
    a.events.insert(CONV_ID.into(), evs);
    // `Thought for 4s` is recorded by the cache at the first draw; the rest is stored.
    a.tally.stats.entry(CONV_ID.into()).or_default().insert(
        1,
        super::status::TurnStat {
            tokens: Some(51_000),
            model: Some("claude-opus-5-5".into()),
        },
    );
    (a, l)
}

/// 04: a turn with a failed and a running command and an edit.
pub(super) fn commands() -> (App, UnixListener) {
    let (mut a, l) = conv_base(State::Running);
    let t = a.now_ms.unwrap() - 41_000;
    let users = at(
        1,
        t,
        EventKind::UserMsg,
        json!({"text": "Check the build, the docs and the examples before the release."}),
    );
    let new = "users.post(\"/\", (req, res) => {\n  const { email, name } = req.body;\n  if (!email) return res.status(400).json({ error: \"email is required\" });\n  const id = String(db.size + 1);\n  db.set(id, { id, email, name });";
    let old = "users.post(\"/\", (req, res) => {\n  const id = String(db.size + 1);\n  db.set(id, { id, ...req.body });";
    let evs = vec![
        users,
        tool(2, "Bash", json!({"command": "cargo check"}), t),
        result(3, 2, "ok", false, t + 3_000),
        tool(
            4,
            "Edit",
            json!({"file_path": "src/routes/users.js", "old_string": old, "new_string": new}),
            t + 4_000,
        ),
        result(
            5,
            4,
            "The file src/routes/users.js has been updated. Here's the result of running `cat -n`:\n     6\tusers.post(\"/\", (req, res) => {\n     7\t  const { email, name } = req.body;",
            false,
            t + 5_000,
        ),
        tool(
            6,
            "Bash",
            json!({"command": "cargo test --workspace"}),
            t + 6_000,
        ),
        result(
            7,
            6,
            "Exit code 101\ntest result: FAILED. 40 passed; 1 failed; 0 ignored\nfailures:  parser::empty_input",
            true,
            t + 18_000,
        ),
        tool(
            8,
            "Bash",
            json!({"command": "cargo clippy --all-targets"}),
            t + 30_000,
        ),
    ];
    a.events.insert(CONV_ID.into(), evs);
    a.act.insert(
        CONV_ID.into(),
        chat::Act {
            status: "tool".into(),
            detail: Some("Bash: cargo clippy --all-targets".into()),
            start: Instant::now() - Duration::from_secs(4),
        },
    );
    a.turn_base.insert(CONV_ID.into(), Some(103_600));
    // The job behind the running card, with what it has printed.
    a.jobs.list.push(super::jobs::Job {
        id: "j1".into(),
        call: "t8".into(),
        thread: CONV_ID.into(),
        cmd: "cargo clippy --all-targets".into(),
        start: a.now_ms.unwrap() / 1000 - 4,
        pid: std::process::id(),
        block: "block:j1".into(),
        ..Default::default()
    });
    a.jobs.tails.insert(
        "block:j1".into(),
        vec![
            "    Checking ripd v0.1.0 (crates/ripd)".into(),
            "    Checking rip v0.1.0 (crates/rip)".into(),
        ],
    );
    (a, l)
}

/// 16: the parent of two threads that reported, the view a few rows off the end.
pub(super) fn reports() -> (App, UnixListener) {
    let (mut a, l) = conv_base(State::Running);
    let t = NOW;
    let rep = |seq: u64, title: &str, body: &str| {
        at(
            seq,
            t + 20_000,
            EventKind::UserMsg,
            json!({"text": format!("[ripd] thread a40dada1-32fb-4cdf-90b6-e09a99e8958c ({title}) finished:\n{body}")}),
        )
    };
    let text = |seq: u64, s: &str| at(seq, t + 21_000, EventKind::AgentText, json!({"text": s}));
    let evs = vec![
        at(
            1,
            t,
            EventKind::UserMsg,
            json!({"text": "Check the build, the docs and the examples before the release."}),
        ),
        tool(2, "Bash", json!({"command": "cargo check"}), t),
        result(3, 2, "ok", false, t + 1_000),
        tool(4, "Bash", json!({"command": "cargo clippy"}), t + 1_000),
        result(5, 4, "ok", false, t + 2_000),
        tool(6, "Bash", json!({"command": "cargo test"}), t + 2_000),
        result(7, 6, "1 test failed", false, t + 8_000),
        tool(8, "Read", json!({"file_path": "src/a.rs"}), t + 8_500),
        result(9, 8, "ok", false, t + 8_900),
        text(
            10,
            "Build and lint are fine, one test fails (parser::empty_input); waiting for the two children.",
        ),
        idle(11, t + 9_000),
        rep(
            12,
            "Check the docs for broken links",
            "DOCS: no broken links in 34 pages; two anchors point at renamed headings (guide/setup.md#install, api.md#threads). Fixed both.",
        ),
        text(
            13,
            "DOCS: no broken links in 34 pages; two anchors point at renamed headings\n(guide/setup.md#install, api.md#threads). Fixed both.",
        ),
        rep(
            14,
            "Run the examples and report what fails",
            "EXAMPLES: all three run; the CLI one takes 41s because it builds in debug.",
        ),
        text(
            15,
            "EXAMPLES: all three run; the CLI one takes 41s because it builds in debug.\n\nBoth children are done. Docs are fixed, the examples pass; one test still fails.",
        ),
    ];
    // The view is read a few rows up while the last two blocks come in: `2 new`.
    let n = evs.len() - 2;
    a.events.insert(CONV_ID.into(), evs[..n].to_vec());
    draw(&mut a, 140, 16);
    a.key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE));
    draw(&mut a, 140, 16);
    a.events.insert(CONV_ID.into(), evs);
    (a, l)
}

/// A saved host that is not really there (`up` says whether it answers).
pub(super) fn peer(a: &mut App, name: &str, up: bool) -> usize {
    let dial: hosts::Dial = std::sync::Arc::new(|| anyhow::bail!("a fixture has no ripd to dial"));
    let mut p = hosts::Peer::new(name, dial);
    p.up = up;
    a.peers.push(p);
    a.peers.len() - 1
}

/// 01: Home.
pub(super) fn home() -> (App, UnixListener) {
    let (mut a, l) = app();
    a.now_ms = Some(NOW + 2 * 3_600_000);
    a.branch = Some("main".into());
    a.cwd = "/Users/me/Work/acme-api".into();
    let mut t = thread(
        "e1000000-1",
        State::AwaitingApproval,
        "refactor acp map_update",
        NOW + 2 * 3_600_000 - 5_000,
    );
    t.provider = Provider::Acp {
        command: vec!["grok".into(), "agent".into(), "stdio".into()],
    };
    a.upsert(t);
    a.upsert(thread(
        "e1000000-2",
        State::Idle,
        "docs: routines page",
        NOW + 2 * 3_600_000 - 720_000,
    ));
    a.upsert(thread(
        "e1000000-3",
        State::Idle,
        "bump ratatui to 0.30",
        NOW,
    ));
    // A thread of another machine carries its tag.
    peer(&mut a, "mikrus", true);
    let mut far = thread(
        "mikrus/e1000000-4",
        State::Running,
        "migrate the sessions table",
        NOW + 2 * 3_600_000 - 900_000,
    );
    far.project = "/srv/api".into();
    a.upsert(far);
    a.screen = Screen::Home;
    a.current = None;
    (a, l)
}

/// 18: Home before the first thread: how to start, and the machines.
pub(super) fn home_empty() -> (App, UnixListener) {
    let (mut a, l) = app();
    a.cwd = "/Users/me/Work/acme-api".into();
    a.t3 = vec![];
    peer(&mut a, "mikrus", true);
    peer(&mut a, "lab", false);
    a.screen = Screen::Home;
    a.current = None;
    (a, l)
}

/// 19: Home with the branch popover over its chip.
pub(super) fn home_branch() -> (App, UnixListener) {
    let (mut a, l) = home();
    a.chips.focus = Some(chips::Chip::Branch);
    a.chips.pop = Some(chips::Pop::Branch {
        thread: None,
        dir: "/Users/me/Work/acme-api".into(),
        current: Some("main".into()),
        list: [
            "main",
            "fix/login-redirect",
            "feat/routines",
            "docs/landing",
        ]
        .map(String::from)
        .to_vec(),
        sel: 1,
        typing: None,
    });
    (a, l)
}

/// 20: the resume list: days, the tag of another machine, the machine filter.
pub(super) fn picker_screen() -> (App, UnixListener) {
    let (mut a, l) = home();
    let day = 86_400_000;
    a.upsert(thread(
        "e1000000-5",
        State::Idle,
        "add the usage chart",
        NOW + 2 * 3_600_000 - day - 3_600_000,
    ));
    a.upsert(thread(
        "e1000000-6",
        State::Idle,
        "fix the flaky eco test",
        NOW + 2 * 3_600_000 - 5 * day,
    ));
    a.open_picker();
    (a, l)
}

pub(super) fn narrow() -> (App, UnixListener) {
    idle_conversation(80)
}

// ---- 03 the approval of the design ---------------------------------------------------------------

pub(super) fn child(id: &str, of: &str, state: State, title: &str) -> Thread {
    Thread {
        created_by: Some(of.into()),
        ..thread(id, state, title, NOW)
    }
}

pub(super) fn act(a: &mut App, id: &str, detail: &str) {
    a.act.insert(
        id.into(),
        chat::Act {
            status: "tool".into(),
            detail: Some(detail.into()),
            start: Instant::now() - Duration::from_secs(95),
        },
    );
}

/// The thread of the design: it waits for an approval of `cargo test -p ripd acp::map`, has four
/// others around it, a user message, two bands and an answer; 41% of the context, 18% of the
/// 5-hour window, 0.3 Wh.
pub(super) fn design() -> (App, UnixListener) {
    let (mut a, l) = app();
    a.now_ms = Some(NOW + 2 * 3_600_000);
    let id = DESIGN_ID;
    let mut t = thread(id, State::AwaitingApproval, "refactor acp map_update", NOW);
    t.provider = Provider::Claude {
        permission_mode: Some("auto".into()),
        model: Some("claude-opus-5-5".into()),
        effort: None,
    };
    a.upsert(t);
    a.upsert(child(
        "d0000000-2",
        id,
        State::Running,
        "fix flaky snapshot test",
    ));
    a.upsert(Thread {
        updated_at: NOW + 2 * 3_600_000 - 120_000,
        ..child("d0000000-3", id, State::Idle, "docs: routines page")
    });
    a.upsert(child("d0000000-4", id, State::Idle, "bump ratatui to 0.30"));
    let dial: hosts::Dial = Arc::new(|| anyhow::bail!("not dialled here"));
    a.peers.push(hosts::Peer::new("vps", dial));
    a.upsert(child("vps/d0000000-5", id, State::Idle, "deploy smoke"));
    a.screen = Screen::Thread;
    a.current = Some(id.into());
    act(&mut a, "d0000000-2", "Bash: cargo test");
    let at = |seq: u64, kind, p| ev(id, seq, kind, p);
    let call = |seq: u64, name: &str, input| {
        at(
            seq,
            EventKind::ToolCall,
            json!({"id": format!("t{seq}"), "name": name, "input": input}),
        )
    };
    let mut evs = vec![at(
        1,
        EventKind::UserMsg,
        json!({"text": "map_update drops rawOutput line numbers for Grok edits. Fix it and add a test."}),
    )];
    for (i, n) in [
        "Read", "Read", "Read", "Read", "Read", "Grep", "Grep", "Bash", "Bash", "Bash",
    ]
    .iter()
    .enumerate()
    {
        evs.push(call(
            2 + i as u64,
            n,
            json!({"command": "cargo check", "file_path": "src/map.rs", "pattern": "map_update"}),
        ));
        evs.push(at(
            100 + i as u64,
            EventKind::ToolResult,
            json!({"id": format!("t{}", 2 + i), "content": "ok", "is_error": false}),
        ));
    }
    evs.push(at(
        20,
        EventKind::AgentText,
        json!({"text": "Found it: the ACP diff mapper rebuilds hunks without the original line offsets. I patched `crates/ripd/src/acp/map.rs` and added a regression test."}),
    ));
    evs.push(at(
        21,
        EventKind::ApprovalRequest,
        json!({"request_id": "r21", "options": [],
            "tool_call": {"toolCallId": "tu21", "title": "Bash",
                "rawInput": {"command": "cargo test -p ripd acp::map"}}}),
    ));
    // The request is 14 seconds old.
    for e in evs
        .iter_mut()
        .filter(|e| e.kind == EventKind::ApprovalRequest)
    {
        e.ts = ui::unix_secs() * 1000 - 14_000;
    }
    a.events.insert(id.into(), evs);
    a.focus = true;
    a.live
        .entry(id.into())
        .or_default()
        .push("thinking", "the hunks lose their offsets");
    th::scoped(th::Theme::Ripperdoc, || draw(&mut a, 140, 28));
    a.live.remove(id);
    a.usage.insert(
        id.into(),
        rip_proto::Usage {
            provider: "claude".into(),
            model: Some("claude-opus-5-5".into()),
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cost_usd: 0.0,
            context_used: 105_000,
            context_window: Some(256_000),
            eco: Some(rip_proto::Eco {
                wh_min: 0.3,
                wh_max: 0.3,
                gco2_min: 0.1,
                gco2_max: 0.1,
                ml_min: 0.1,
                ml_max: 0.1,
            }),
        },
    );
    a.turn_base.insert(id.into(), Some(101_800));
    a.limits = vec![limit("five_hour", 18.0, "allowed")];
    a.side.shown = true;
    a.side.manual = true;
    (a, l)
}

// ---- 09 usage, 10 defaults, 11 settings, 12 help, 13 history, 14 image ---------------------------

/// The thread of the design: a user message, bands, an answer, the sidebar beside it.
pub(super) fn modal_base() -> (App, UnixListener) {
    let (mut a, l) = app();
    a.now_ms = Some(NOW + 2 * 3_600_000);
    open(&mut a, DESIGN_ID, State::AwaitingApproval);
    a.upsert(thread(
        DESIGN_ID,
        State::AwaitingApproval,
        "refactor acp map_update",
        NOW,
    ));
    let at = a.now_ms.unwrap();
    a.upsert(Thread {
        updated_at: at - 1_000,
        ..thread("d0000000-2", State::Running, "fix flaky snapshot test", NOW)
    });
    a.upsert(Thread {
        updated_at: at - 120_000,
        ..thread("d0000000-3", State::Idle, "docs: routines page", NOW)
    });
    a.upsert(thread(
        "d0000000-4",
        State::Idle,
        "bump ratatui to 0.30",
        NOW,
    ));
    let evs = vec![
        ev(
            DESIGN_ID,
            1,
            EventKind::UserMsg,
            json!({"text": "A thread's events load slowly on a big database. Find out why and fix it."}),
        ),
        ev(
            DESIGN_ID,
            2,
            EventKind::AgentText,
            json!({"text": "The table has an index on id only, so every read of a thread walks all events.\nA migration that adds the missing index fixes it."}),
        ),
    ];
    a.events.insert(DESIGN_ID.into(), evs);
    a.side.shown = true;
    a.side.manual = true;
    (a, l)
}

pub(super) fn spend(input: u64, output: u64) -> Spend {
    Spend {
        input,
        output,
        turns: 1,
        ..Default::default()
    }
}

/// A history that ends now: a week of days, the hours of today and three models.
pub(super) fn usage_history() -> History {
    let now = unix_secs();
    let day = |ago: i64, s: Spend| Bucket {
        start: (now / 86400 - ago) * 86400,
        spend: s,
    };
    let hour = |ago: i64, s: Spend| Bucket {
        start: (now / 3600 - ago) * 3600,
        spend: s,
    };
    let model = |m: &str, s: Spend| ModelSpend {
        provider: "claude".into(),
        model: m.into(),
        spend: s,
    };
    History {
        now,
        days: [
            (13, 3),
            (12, 5),
            (10, 9),
            (9, 14),
            (8, 8),
            (7, 4),
            (6, 2),
            (4, 10),
            (3, 16),
            (2, 12),
            (1, 7),
            (0, 6),
        ]
        .iter()
        .map(|(ago, k)| day(*ago, spend(1000 * k, 400 * k)))
        .collect(),
        hours: (0..20)
            .map(|ago| {
                hour(
                    ago,
                    spend(300 * (1 + ago % 7) as u64, 100 * (1 + ago % 5) as u64),
                )
            })
            .collect(),
        models: vec![
            model("claude-opus-5-5", spend(60_000, 30_000)),
            model("claude-sonnet-5-5", spend(18_000, 8_000)),
            model("fable", spend(5_000, 2_000)),
        ],
        limits: vec![LimitSample {
            provider: "claude".into(),
            window: "five_hour".into(),
            ts: now - 3600,
            used_pct: 12.0,
            resets_at: now + 3 * 3600,
        }],
    }
}

pub(super) fn usage_screen() -> (App, UnixListener) {
    let (mut a, l) = modal_base();
    let now = unix_secs();
    let lim = |w: &str, pct: f64, ends: i64| rip_proto::Limit {
        provider: "claude".into(),
        window: w.into(),
        used_pct: pct,
        resets_at: now + ends,
        status: "allowed".into(),
        overage: false,
    };
    a.limits = vec![
        lim("five_hour", 18.0, 3 * 3600),
        lim("seven_day_overage_included", 44.0, 3 * 86400),
    ];
    a.usage.insert(
        DESIGN_ID.into(),
        rip_proto::Usage {
            provider: "claude".into(),
            model: Some("claude-opus-5-5".into()),
            input_tokens: 18_000,
            output_tokens: 1_200,
            cache_read_tokens: 43_000,
            cache_write_tokens: 0,
            cost_usd: 0.07,
            context_used: 61_000,
            context_window: Some(200_000),
            eco: None,
        },
    );
    a.open_usage();
    if let Some(Overlay::Usage(u)) = &mut a.overlay {
        u.set_history(Some(usage_history()), 0);
    }
    (a, l)
}

pub(super) fn defaults_screen(open_list: bool) -> (App, UnixListener) {
    let (mut a, l) = modal_base();
    let mut p = Pick::for_new(
        (true, true),
        true,
        Some("claude-opus-5-5"),
        Some("high"),
        ("auto", false),
        vec![],
        "/p/proj",
    );
    p.set(1, 2);
    if open_list {
        p.key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
    }
    a.overlay = Some(Overlay::Model(p));
    (a, l)
}

pub(super) fn settings_screen() -> (App, UnixListener) {
    let (mut a, l) = modal_base();
    let values = ROWS.iter().map(|r| r.default.into()).collect();
    let mut s = Settings::new(values);
    s.sel = ROWS
        .iter()
        .position(|r| r.key == "permission_mode")
        .unwrap();
    a.overlay = Some(Overlay::Settings(s));
    (a, l)
}

pub(super) fn help_screen() -> (App, UnixListener) {
    let (mut a, l) = modal_base();
    a.overlay = Some(Overlay::List(List::help()));
    (a, l)
}

pub(super) fn history_screen() -> (App, UnixListener) {
    let (mut a, l) = modal_base();
    a.events.get_mut(DESIGN_ID).unwrap().push(ev(
        DESIGN_ID,
        3,
        EventKind::UserMsg,
        json!({"text": "Make the config loader validate what it reads"}),
    ));
    let mut r = Rows::finder(vec![
        (
            "Make the missing config file give the defaults, not an error".into(),
            "this thread · 10:39".into(),
        ),
        (
            "Make the config loader validate what it reads".into(),
            "this thread · 10:31".into(),
        ),
        (
            "Read the config from $XDG_CONFIG_HOME before ~/.config".into(),
            String::new(),
        ),
        (
            "Explain how the config reload handler works".into(),
            String::new(),
        ),
        ("Fix the flaky snapshot test".into(), String::new()),
        ("Bump ratatui to 0.30".into(), String::new()),
    ]);
    r.query = "config".into();
    r.refilter();
    a.overlay = Some(Overlay::Rows(r));
    (a, l)
}

pub(super) fn image_screen() -> (App, UnixListener, PathBuf) {
    let (mut a, l) = modal_base();
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("tm-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let f = d.join("architecture.png");
    ::image::RgbaImage::from_pixel(1280, 720, ::image::Rgba([40, 30, 80, 255]))
        .save(&f)
        .unwrap();
    a.imgview = Some(f);
    (a, l, d)
}

// ---- 15 Orchestrate ------------------------------------------------------------------------------

pub(super) const COORD: &str = "c0000000-1";

pub(super) fn coordinator(program: &str, state: State) -> Thread {
    Thread {
        role: Role::Coordinator {
            program: program.into(),
        },
        updated_at: 1_795_000_000_000,
        ..titled(COORD, state)
    }
}

pub(super) fn worker(id: &str, program: &str, unit: &str, state: State) -> Thread {
    Thread {
        role: Role::Worker {
            program: program.into(),
            parent: COORD.into(),
            unit: unit.into(),
        },
        updated_at: 1_795_000_000_000,
        ..titled(id, state)
    }
}

pub(super) fn unit(id: &str, state: &str, branch: &str, pr: &str) -> Unit {
    Unit {
        id: id.into(),
        track: "main".into(),
        state: state.into(),
        branch: branch.into(),
        pr: pr.into(),
        sha: String::new(),
        brief: String::new(),
    }
}

/// The Figma frame 15a: the form with a name, grok, a task being typed and a folder.
pub(super) fn figma_form() -> (App, UnixListener) {
    let (mut a, l) = app();
    a.cwd = format!(
        "{}/Work/acme-api",
        std::env::var("HOME").unwrap_or_default()
    );
    let mut f = Form::new(false);
    f.slug = "release-checks".into();
    f.prompt = "Check the docs, the examples and the changelog before the release".into();
    f.field = 2;
    a.overlay = Some(Overlay::Orch(Orch::Form(f)));
    (a, l)
}

/// The Figma frame 15b: a grok coordinator waiting at the gate `ship`, three workers that reported,
/// their three reports unread, the gate selected.
pub(super) fn figma_program() -> (App, UnixListener) {
    let (mut a, l) = app();
    let now = 1_795_000_000_000 + 600_000;
    a.now_ms = Some(now);
    let grok = Provider::Acp {
        command: vec!["grok".into()],
    };
    a.upsert(Thread {
        provider: grok,
        updated_at: now - 60_000,
        ..coordinator("release-checks", State::Idle)
    });
    let mut v = View::new("release-checks");
    let mut units = vec![];
    let mut inbox = vec![];
    for (i, (name, goal, report, ago)) in [
        (
            "docs",
            "Check every link in the docs",
            "DOCS: no broken links in 34 pages",
            120_000,
        ),
        (
            "examples",
            "Run every example and report what fails",
            "EXAMPLES: all three run; the CLI one is slow (41s)",
            60_000,
        ),
        (
            "changelog",
            "Check that the changelog names every change",
            "CHANGELOG: one change is missing (#212 health checks)",
            0,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("w0000000-{}", i + 1);
        a.upsert(Thread {
            updated_at: now - ago,
            ..worker(&id, "release-checks", name, State::Idle)
        });
        v.goals.insert(name.into(), goal.into());
        units.push(unit(name, "in-flight", "", ""));
        inbox.push(InboxRow {
            pointer: InboxPointer {
                ts: "2026-12-07T10:00:00.000Z".into(),
                agent: id,
                unit: name.into(),
                status: "done".into(),
                report: format!("/r/{name}.md"),
            },
            text: Some(report.into()),
        });
    }
    v.snap = Snap {
        units,
        inbox,
        gates: vec![Gate::Open {
            id: "ship".into(),
            question: "All checks are in. Ship the release?".into(),
            options: "yes|no".into(),
            default_answer: "no".into(),
        }],
        ok: true,
    };
    v.sel = 7;
    a.overlay = Some(Overlay::Orch(Orch::Program(v)));
    (a, l)
}

// ---- 08 the diff -----------------------------------------------------------------------------------

fn snapshot_diff(turn: u64, diff: String) -> Value {
    json!({"turn": turn, "files": [], "diff": diff, "truncated": false})
}

/// A ripd that answers `snapshots.*`; `restore` answers the n-th restore. The receiver sees every
/// (method, params).
pub(super) fn ripd(
    l: UnixListener,
    diff: impl Fn(u64) -> String + Send + 'static,
    restore: Vec<Value>,
) -> mpsc::Receiver<(String, Value)> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (s, _) = l.accept().expect("the app connects first");
        let mut w = s.try_clone().unwrap();
        let mut restores = restore.into_iter();
        for line in std::io::BufReader::new(s).lines().map_while(|l| l.ok()) {
            let m: Value = serde_json::from_str(&line).unwrap();
            let method = m["method"].as_str().unwrap().to_string();
            let result = match method.as_str() {
                "snapshots.list" => json!([
                    {"id": 1, "kind": "turn", "turn": 1, "before": "a", "after": "b", "ts": 1},
                    {"id": 2, "kind": "turn", "turn": 2, "before": "b", "after": "c", "ts": 2},
                ]),
                "snapshots.diff" => {
                    let t = m["params"]["turn"].as_u64().unwrap();
                    snapshot_diff(t, diff(t))
                }
                "snapshots.restore" => restores.next().unwrap(),
                _ => Value::Null,
            };
            let _ = tx.send((method, m["params"].clone()));
            // A restore answer `{"__error": text}` is ripd refusing.
            let reply = match result["__error"].as_str() {
                Some(e) => {
                    json!({"jsonrpc": "2.0", "id": m["id"], "error": {"code": -32000, "message": e}})
                }
                None => json!({"jsonrpc": "2.0", "id": m["id"], "result": result}),
            };
            let _ = writeln!(w, "{reply}");
        }
    });
    rx
}

/// 08: the diff view of a thread that added a file and changed another.
pub(super) fn diff() -> (App, UnixListener) {
    let health = [
        "const express = require(\"express\");",
        "const router = express.Router();",
        "",
        "// Liveness: the process is up. Readiness: the index answers.",
        "router.get(\"/healthz\", (_req, res) => res.json({ ok: true }));",
    ]
    .iter()
    .map(|l| format!("+{l}\n"))
    .chain((6..=16).map(|i| format!("+router.use(\"/check{i}\");\n")))
    .collect::<String>();
    let diff = format!(
        "diff --git a/src/routes/health.js b/src/routes/health.js\nnew file mode 100644\n--- /dev/null\n+++ b/src/routes/health.js\n@@ -0,0 +1,16 @@\n{health}\
diff --git a/src/routes/users.js b/src/routes/users.js\n--- a/src/routes/users.js\n+++ b/src/routes/users.js\n@@ -4,7 +4,9 @@ export const users = Router();\n const db = new Map();\n \n users.post(\"/\", (req, res) => {{\n+  const {{ email, name }} = req.body;\n+  if (!email) return res.status(400).json({{ error: \"email is required\" }});\n   const id = String(db.size + 1);\n-  db.set(id, {{ id, ...req.body }});\n+  db.set(id, {{ id, email, name }});\n   res.status(201).json(db.get(id));\n }});\n"
    );
    let (mut a, l) = app();
    open(&mut a, "tttt1234-1", State::Idle);
    // The server thread answers on its own copy of the socket; `l` stays with the app.
    let _calls = ripd(
        l.try_clone().expect("a socket can be duplicated"),
        move |_| diff.clone(),
        vec![],
    );
    a.open_diff();
    (a, l)
}

// ---- 05 the card, 06 an agent, 07 the tools of a turn ----------------------------------------------

const AUDIT_ID: &str = "a0000000-1";
const AUDIT_NOW: i64 = 95_000;
/// The agent of the agent view (06).
const AGENT: &str = "w1";

fn lines(n: usize) -> String {
    (1..=n)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn audit_ev(seq: u64, ts: i64, kind: EventKind, p: Value) -> Event {
    Event {
        thread: AUDIT_ID.into(),
        seq,
        ts,
        kind,
        payload: p,
    }
}

/// 05: a running thread with the card of its agents beside the transcript.
pub(super) fn card() -> (App, UnixListener) {
    let (mut a, l) = app();
    a.now_ms = Some(AUDIT_NOW);
    open(&mut a, AUDIT_ID, State::Running);
    a.panel.hidden = false;
    a.panel.git.insert(
        AUDIT_ID.into(),
        rip_proto::panel::GitInfo {
            branch: Some("main".into()),
            added: 12,
            removed: 3,
        },
    );
    let mut evs = vec![
        ev(
            AUDIT_ID,
            1,
            EventKind::UserMsg,
            json!({"text": "Audit the modules of the compiler."}),
        ),
        ev(
            AUDIT_ID,
            2,
            EventKind::AgentText,
            json!({"text": "Splitting the audit: a thread per module, and subagents for what they share."}),
        ),
    ];
    for (i, d) in [
        "Map the query paths",
        "Find the callers of events_of",
        "Check the error enums",
    ]
    .iter()
    .enumerate()
    {
        evs.push(ev(
            AUDIT_ID,
            10 + 2 * i as u64,
            EventKind::Task,
            json!({"id": format!("d{i}"), "status": "running", "description": d}),
        ));
        evs.push(ev(
            AUDIT_ID,
            11 + 2 * i as u64,
            EventKind::Task,
            json!({"id": format!("d{i}"), "status": "completed", "duration_ms": 4_000}),
        ));
    }
    // The agent at work: its prompt, what it read and ran.
    let agent = AGENT;
    evs.push(audit_ev(
        30,
        1_000,
        EventKind::ToolCall,
        json!({"id": agent, "name": "Agent", "input": {
            "description": "Write up the audit while the threads finish",
            "prompt": "Write up the audit in docs/AUDIT.md while the module threads finish: one section per module, link each thread's report, list the open questions at the end."}}),
    ));
    let child = |seq: u64, ts: i64, id: &str, name: &str, input| {
        audit_ev(
            seq,
            ts,
            EventKind::ToolCall,
            json!({"id": id, "name": name, "input": input, "parent": agent}),
        )
    };
    let res = |seq: u64, ts: i64, id: &str, content: &str| {
        audit_ev(
            seq,
            ts,
            EventKind::ToolResult,
            json!({"id": id, "content": content, "is_error": false, "parent": agent}),
        )
    };
    evs.push(audit_ev(31, 1_100, EventKind::AgentText, json!({"text": "I'll read the current notes first, then collect what the threads found.", "parent": agent})));
    evs.push(child(
        32,
        1_200,
        "c1",
        "Read",
        json!({"file_path": "docs/AUDIT.md"}),
    ));
    evs.push(res(33, 1_300, "c1", &lines(40)));
    evs.push(child(
        34,
        1_400,
        "c2",
        "Grep",
        json!({"pattern": "TODO", "path": "src/"}),
    ));
    evs.push(res(
        35,
        1_500,
        "c2",
        "src/lib.rs:3: // TODO: split the resolver pass",
    ));
    evs.push(child(
        36,
        1_600,
        "c3",
        "Bash",
        json!({"command": "cd ~/work/compiler && cargo test --lib 2>&1 | tail -n 40"}),
    ));
    evs.push(res(
        37,
        4_000,
        "c3",
        &format!(
            "running 41 tests\ntest lexer::empty_input ... ok\ntest parser::precedence ... ok\n{}",
            lines(39)
        ),
    ));
    evs.push(audit_ev(38, 4_100, EventKind::AgentText, json!({"text": "All 41 tests pass. The audit has 11 sections and 3 open questions.", "parent": agent})));
    a.events.insert(AUDIT_ID.into(), evs);

    a.side.shown = true;
    a.side.manual = true;
    (a, l)
}

/// 06: the view of one agent, opened from its row on the card.
pub(super) fn agent() -> (App, UnixListener) {
    let (mut a, l) = card();
    // The rows of the card are known after a draw.
    th::scoped(th::Theme::Ripperdoc, || draw(&mut a, 150, 32));
    a.open_agent_row(AGENT);
    (a, l)
}

/// 07: the tools of a turn, in one view.
pub(super) fn tools() -> (App, UnixListener) {
    let (mut a, l) = card();
    let mut evs = vec![audit_ev(1, 0, EventKind::UserMsg, json!({"text": "go"}))];
    let tcall = |seq: u64, ts: i64, id: &str, name: &str, input| {
        audit_ev(
            seq,
            ts,
            EventKind::ToolCall,
            json!({"id": id, "name": name, "input": input}),
        )
    };
    let tres = |seq: u64, ts: i64, id: &str, content: &str| {
        audit_ev(
            seq,
            ts,
            EventKind::ToolResult,
            json!({"id": id, "content": content, "is_error": false}),
        )
    };
    evs.push(tcall(2, 1_000, "b1", "Bash", json!({"command": "cd ~/work/compiler && python3 - <<'EOF'\nimport json, pathlib\nmods = sorted(p.name for p in pathlib.Path('src').iterdir() if p.is_dir())\nprint(json.dumps({\"modules\": mods}))\nEOF"})));
    evs.push(tres(
        3,
        1_400,
        "b1",
        &format!(
            "{{\"modules\": [\"cli\", \"codegen\", \"config\", \"errors\", \"lexer\", …]}}\n{}",
            lines(11)
        ),
    ));
    evs.push(tcall(4, 2_000, "t1", "thread_create", json!({"prompt": "Audit the parser module: error recovery, precedence, tests.", "cwd": "~/work/compiler", "worktree": true, "agent": "claude"})));
    evs.push(tres(5, 2_100, "t1", "thread f2e53b3e"));
    evs.push(tcall(
        6,
        3_000,
        "r1",
        "Read",
        json!({"file_path": "src/parser/mod.rs"}),
    ));
    evs.push(tres(7, 3_100, "r1", &lines(312)));
    evs.push(tcall(
        8,
        4_000,
        "g1",
        "Grep",
        json!({"pattern": "fn parse_"}),
    ));
    evs.push(tres(9, 4_100, "g1", &lines(18)));
    a.events.insert(AUDIT_ID.into(), evs);
    a.open_output(None);

    (a, l)
}

// ---- evidence ----------------------------------------------------------------------------------

fn sgr(c: Color, bg: bool) -> String {
    let base = if bg { 40 } else { 30 };
    match c {
        Color::Reset => format!("{}", base + 9),
        Color::Rgb(r, g, b) => format!("{};2;{r};{g};{b}", base + 8),
        Color::Indexed(i) => format!("{};5;{i}", base + 8),
        Color::Black => format!("{base}"),
        Color::Red => format!("{}", base + 1),
        Color::Green => format!("{}", base + 2),
        Color::Yellow => format!("{}", base + 3),
        Color::Blue => format!("{}", base + 4),
        Color::Magenta => format!("{}", base + 5),
        Color::Cyan => format!("{}", base + 6),
        Color::Gray => format!("{}", base + 7),
        Color::DarkGray => format!("{}", base + 60),
        Color::LightRed => format!("{}", base + 61),
        Color::LightGreen => format!("{}", base + 62),
        Color::LightYellow => format!("{}", base + 63),
        Color::LightBlue => format!("{}", base + 64),
        Color::LightMagenta => format!("{}", base + 65),
        Color::LightCyan => format!("{}", base + 66),
        Color::White => format!("{}", base + 67),
    }
}

/// `buf` as text with ANSI colours (`cat` it in a terminal).
pub(super) fn ansi(buf: &Buffer) -> String {
    let a = buf.area;
    let mut out = String::new();
    for y in 0..a.height {
        for x in 0..a.width {
            let c = &buf[(x, y)];
            let m = c.modifier;
            let mut codes = vec!["0".to_string(), sgr(c.fg, false), sgr(c.bg, true)];
            for (f, code) in [
                (Modifier::BOLD, "1"),
                (Modifier::DIM, "2"),
                (Modifier::ITALIC, "3"),
                (Modifier::UNDERLINED, "4"),
                (Modifier::REVERSED, "7"),
            ] {
                if m.contains(f) {
                    codes.push(code.into());
                }
            }
            out.push_str(&format!("\x1b[{}m{}", codes.join(";"), c.symbol()));
        }
        out.push_str("\x1b[0m\n");
    }
    out
}

// ---- the gallery -------------------------------------------------------------------------------

/// A screen with the thread sidebar open (the design shows it so).
pub(super) fn with_side((mut a, l): (App, UnixListener)) -> (App, UnixListener) {
    a.side.shown = true;
    a.side.manual = true;
    (a, l)
}

type Build = fn() -> (App, UnixListener);

/// One screen of the gallery: its name, how it is built, and the most it is drawn in (17 is a
/// narrow terminal and 16 a short one: on a bigger one they would show something else).
struct Shot {
    name: &'static str,
    build: Build,
    max: (u16, u16),
}

const ANY: (u16, u16) = (u16::MAX, u16::MAX);

const fn shot(name: &'static str, build: Build) -> Shot {
    Shot {
        name,
        build,
        max: ANY,
    }
}

/// The screens of the Figma file, in its order (01-17 are the first design, 18-20 Home with the
/// where-chips and the resume list).
const SHOTS: [Shot; 21] = [
    shot("01-home", home),
    shot("02-thread", || {
        let (mut a, l) = with_side(idle_conversation(140));
        // A thread whose background subagents still run: waiting, not done.
        a.upsert(Thread {
            agents_running: 2,
            ..thread(
                "e0000000-2",
                State::Idle,
                "check the docs for dead links",
                NOW + 3_600_000 - 90_000,
            )
        });
        (a, l)
    }),
    shot("03-approval", design),
    shot("04-cards", || with_side(commands())),
    shot("05-card", card),
    shot("06-agent", agent),
    shot("07-tools", tools),
    shot("08-diff", diff),
    shot("09-usage", usage_screen),
    shot("10-defaults", || defaults_screen(true)),
    shot("11-settings", settings_screen),
    shot("12-help", help_screen),
    shot("13-history", history_screen),
    shot("14-image", || {
        let (a, l, _dir) = image_screen();
        (a, l)
    }),
    shot("15a-orch-form", figma_form),
    shot("15b-orch-program", figma_program),
    Shot {
        max: (u16::MAX, 16),
        ..shot("16-reports", || with_side(reports()))
    },
    Shot {
        max: (80, u16::MAX),
        ..shot("17-narrow", narrow)
    },
    shot("18-home-empty", home_empty),
    shot("19-home-branch", home_branch),
    shot("20-picker", picker_screen),
];

/// `s` built in the theme of the design (what a fixture draws to prime its caches is in it too).
fn build(s: &Shot) -> (App, UnixListener) {
    th::scoped(th::Theme::Ripperdoc, s.build)
}

/// `s` drawn in a `w` x `h` terminal (at most its own `max`), in the theme of the design.
fn render(a: &mut App, s: &Shot, w: u16, h: u16) -> Buffer {
    let (w, h) = (w.min(s.max.0), h.min(s.max.1));
    th::scoped(th::Theme::Ripperdoc, || {
        let buf = draw(a, w, h);
        // A picture is decoded by a worker; the second draw has it.
        if image::busy() {
            while image::busy() {
                image::poll();
                std::thread::sleep(Duration::from_millis(10));
            }
            return draw(a, w, h);
        }
        buf
    })
}

/// The scratch directory of a run: the temp dir (the fixtures' sockets, homes and pictures) and
/// the ripperdoc home are in it, so nothing of the person's is read or written, and it is gone at
/// the end. Short, because the sockets are in it.
fn sandbox() -> Result<std::path::PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let root = std::path::PathBuf::from(format!("/tmp/rip-gallery-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::DirBuilder::new().mode(0o700).create(&root)?;
    std::fs::create_dir(root.join("home"))?;
    // SAFETY: still single-threaded here (nothing started a thread yet); read after by `app`
    // (temp dir) and the places that ask for the ripperdoc home.
    unsafe {
        std::env::set_var("TMPDIR", &root);
        std::env::set_var("RIPPERDOC_HOME", root.join("home"));
    }
    Ok(root)
}

/// `rip demo screens --headless --dump DIR`: every screen at `size`, as `NAME.txt` and
/// `NAME.ansi.txt`.
pub fn dump(dir: &Path, size: (u16, u16)) -> Result<()> {
    let root = sandbox()?;
    let res = write_all(dir, size);
    let _ = std::fs::remove_dir_all(root);
    res
}

fn write_all(dir: &Path, size: (u16, u16)) -> Result<()> {
    image::disable();
    std::fs::create_dir_all(dir)?;
    for s in &SHOTS {
        let (mut a, _l) = build(s);
        let buf = render(&mut a, s, size.0, size.1);
        std::fs::write(dir.join(format!("{}.txt", s.name)), super::auto::text(&buf))?;
        std::fs::write(dir.join(format!("{}.ansi.txt", s.name)), ansi(&buf))?;
    }
    Ok(())
}

/// `rip demo screens`: the screens one at a time in this terminal; the keys are the gallery's, the
/// screen is not interactive.
pub fn run() -> Result<()> {
    let root = sandbox()?;
    super::catch_signals();
    let mut term = super::init(false);
    let res = show(&mut term);
    super::restore();
    let _ = std::fs::remove_dir_all(root);
    res?;
    match super::SIGNAL.load(Ordering::Relaxed) {
        0 => Ok(()),
        sig => std::process::exit(128 + sig),
    }
}

fn show(term: &mut ratatui::DefaultTerminal) -> Result<()> {
    use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
    let (mut i, mut cur, mut dirty) = (0, None::<(App, UnixListener)>, true);
    while super::SIGNAL.load(Ordering::Relaxed) == 0 {
        if dirty {
            let s = &SHOTS[i];
            let (a, _) = cur.get_or_insert_with(|| build(s));
            term.draw(|f| {
                let area = f.area();
                let (w, h) = (area.width, area.height.saturating_sub(1));
                let buf = render(a, s, w, h);
                // Centred when the screen is capped (17 is 80 columns wide).
                let x0 = (w - buf.area.width) / 2;
                for y in 0..buf.area.height {
                    for x in 0..buf.area.width {
                        f.buffer_mut()[(x0 + x, y)] = buf[(x, y)].clone();
                    }
                }
                f.render_widget(
                    Paragraph::new(caption(i, s.name, w)),
                    ratatui::layout::Rect::new(0, h, w, 1),
                );
            })?;
            dirty = false;
        }
        if !event::poll(Duration::from_millis(100))? {
            continue;
        }
        match event::read()? {
            Event::Resize(..) => dirty = true,
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                let step = match k.code {
                    KeyCode::Right | KeyCode::Char('l') | KeyCode::PageDown => 1,
                    KeyCode::Left | KeyCode::Char('h') | KeyCode::PageUp => -1,
                    KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                    KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                        return Ok(());
                    }
                    _ => 0,
                };
                let to = (i as isize + step).clamp(0, SHOTS.len() as isize - 1) as usize;
                if to != i {
                    (i, cur, dirty) = (to, None, true);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The last row: where we are, and the keys.
fn caption(i: usize, name: &str, width: u16) -> Line<'static> {
    let head = format!(" {}/{} · {name}", i + 1, SHOTS.len());
    let keys = "← → h l PgUp PgDn  ·  q Esc quit ";
    let pad = (width as usize).saturating_sub(head.chars().count() + keys.chars().count());
    let keys = if pad == 0 { "q quit " } else { keys };
    let pad = (width as usize).saturating_sub(head.chars().count() + keys.chars().count());
    Line::from(vec![
        Span::raw(head),
        Span::raw(" ".repeat(pad)),
        Span::raw(keys),
    ])
    .style(th::BG.on(th::ACCENT).add_modifier(Modifier::BOLD))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All 21 screens build and draw at a laptop's size and a small one, none is empty and no two
    /// are alike.
    #[test]
    fn the_21_screens_build_draw_and_differ() {
        assert_eq!(SHOTS.len(), 21);
        for size in [(120, 40), (80, 30)] {
            let dir = std::env::temp_dir().join(format!(
                "rip-screens-{}-{}x{}",
                std::process::id(),
                size.0,
                size.1
            ));
            write_all(&dir, size).unwrap();
            let mut seen = std::collections::HashMap::new();
            for s in &SHOTS {
                let text = std::fs::read_to_string(dir.join(format!("{}.txt", s.name))).unwrap();
                assert!(!text.trim().is_empty(), "{} is empty at {size:?}", s.name);
                let ansi = std::fs::read_to_string(dir.join(format!("{}.ansi.txt", s.name)));
                assert!(
                    ansi.is_ok_and(|a| a.contains('\x1b')),
                    "{} has no colours",
                    s.name
                );
                if let Some(first) = seen.insert(text, s.name) {
                    panic!("{} is the same as {first} at {size:?}", s.name);
                }
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
