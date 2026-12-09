//! The scheduler on a fake clock (`tick(now)`), the webhook rules, the resume of limited threads
//! and the T3 import. No agent is started: a routine's `cwd` that is not a directory makes its run
//! fail at once (which still counts as a run), and the resumed threads use the ACP program `true`.

use super::*;
use rip_proto::Provider;
use std::{path::PathBuf, time::Instant};

fn home(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("routines-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    // A thread's first message would be titled by a real `claude` call.
    std::fs::write(d.join("config"), "auto_title=off\nsnapshots=off\n").unwrap();
    d
}

fn routine(id: &str, schedule: Schedule, next: Option<i64>) -> Routine {
    Routine {
        id: id.into(),
        title: format!("routine {id}"),
        prompt: "do it".into(),
        cwd: "/nonexistent/for/routine/tests".into(),
        provider: ProviderChoice::Claude,
        model: None,
        permission_mode: None,
        schedule,
        thread_mode: ThreadMode::FreshSession,
        worktree: None,
        thread: None,
        enabled: true,
        next_run_at: next,
        last_run_at: None,
        last_status: None,
        run_count: 0,
        effort: None,
        tz: None,
        next_in_tz: None,
    }
}

fn every(seconds: u64) -> Schedule {
    Schedule::Interval { seconds }
}

fn hook(filters: Vec<Filter>, dedupe: Option<&str>) -> Schedule {
    Schedule::Webhook {
        filters,
        dedupe: dedupe.map(Into::into),
        dedupe_ttl: None,
    }
}

fn x_filter() -> Filter {
    Filter {
        path: "body.request_id".into(),
        op: FilterOp::StartsWith,
        value: json!("x-"),
    }
}

fn runs(hub: &Hub, id: &str) -> (u64, Option<i64>) {
    let r = find(&hub.db.lock().unwrap(), id).unwrap();
    (r.run_count, r.next_run_at)
}

#[test]
fn webhook_filters_all_must_match_and_the_dedupe_key_comes_from_the_request() {
    let s = hook(vec![x_filter()], Some("{{body.request_id}}"));
    let ctx = |id: Value| json!({"body": {"request_id": id}, "headers": {"x-event": "push"}, "query": {}});
    assert_eq!(
        plan(&s, &ctx(json!("x-17"))),
        Ok(Plan::Run(Some("x-17".into())))
    );
    assert_eq!(plan(&s, &ctx(json!("y-17"))), Ok(Plan::Ignore));
    assert_eq!(
        plan(&s, &json!({"body": {}, "headers": {}, "query": {}})),
        Ok(Plan::Ignore)
    );
    // Numbers compare as text; equals, notEquals, in, exists on headers and the query.
    let f = |path: &str, op, value: Value| Filter {
        path: path.into(),
        op,
        value,
    };
    let s = hook(
        vec![
            f("body.n", FilterOp::Equals, json!("7")),
            f("headers.x-event", FilterOp::In, json!(["push", "tag"])),
            f("query.dry", FilterOp::Exists, Value::Null),
            f("body.branch", FilterOp::NotEquals, json!("wip")),
        ],
        None,
    );
    let ok = json!({"body": {"n": 7, "branch": "main"}, "headers": {"x-event": "tag"}, "query": {"dry": "1"}});
    assert_eq!(plan(&s, &ok), Ok(Plan::Run(None)));
    let wip = json!({"body": {"n": 7, "branch": "wip"}, "headers": {"x-event": "tag"}, "query": {"dry": "1"}});
    assert_eq!(plan(&s, &wip), Ok(Plan::Ignore));
    // A dedupe key the request does not have is an error, not an empty key.
    let s = hook(vec![], Some("{{body.id}}"));
    assert!(plan(&s, &json!({"body": {}})).is_err());
    assert!(plan(&every(60), &ok).is_err());
}

#[test]
fn templates_fill_the_request_in() {
    let ctx = json!({"body": {"a": {"b": "deep"}, "list": [10, 20]}, "headers": {"x-k": "v"}, "query": {"q": "1"}});
    let r = |t: &str| render(t, &ctx, false).unwrap();
    assert_eq!(
        r("{{body.a.b}}/{{ headers.x-k }}/{{query.q}}/{{body.list.1}}"),
        "deep/v/1/20"
    );
    assert_eq!(r("[{{body.nope}}]"), "[]");
    assert_eq!(r("{{body.a}}"), r#"{"b":"deep"}"#);
    assert!(r("{{request}}").contains("\"headers\""));
    assert!(render("{{body.nope}}", &ctx, true).is_err());
    assert!(render("{{ open", &ctx, false).is_err());
}

#[tokio::test]
async fn a_due_routine_runs_once_however_often_the_clock_ticks_and_moves_on() {
    let hub = Hub::open(&home("once").join("ripd.db")).unwrap();
    let due = secs() - 120;
    store(
        &hub.db.lock().unwrap(),
        &routine("a", every(600), Some(due)),
    )
    .unwrap();
    hub.tick(due + 30).await;
    hub.tick(due + 30).await;
    hub.tick(due + 31).await;
    let (count, next) = runs(&hub, "a");
    assert_eq!((count, next), (1, Some(due + 600)));
    // The run is keyed by its due time, so even a routine put back to that time does not rerun.
    hub.db
        .lock()
        .unwrap()
        .execute("UPDATE routines SET next_run_at = ?1 WHERE id = 'a'", [due])
        .unwrap();
    hub.tick(due + 40).await;
    assert_eq!(runs(&hub, "a").0, 1);
    let status = find(&hub.db.lock().unwrap(), "a")
        .unwrap()
        .last_status
        .unwrap();
    assert!(
        status.starts_with("error: cwd is not a directory"),
        "{status}"
    );
}

#[tokio::test]
async fn after_downtime_a_run_under_an_hour_late_runs_once_and_an_older_one_is_skipped() {
    let hub = Hub::open(&home("late").join("ripd.db")).unwrap();
    let due = 1_000_000_000;
    {
        let db = hub.db.lock().unwrap();
        store(&db, &routine("recent", every(600), Some(due))).unwrap();
        // Down for almost three hours: more than an hour late.
        store(&db, &routine("old", every(600), Some(due - 7200))).unwrap();
    }
    // `recent` was down for 50 minutes: five runs were missed, one is made up for.
    hub.tick(due + 3000).await;
    assert_eq!(runs(&hub, "recent"), (1, Some(due + 3600)));
    // 2 h 50 min late: no run, but it is scheduled again.
    let (count, next) = runs(&hub, "old");
    assert_eq!(count, 0);
    assert!(next.unwrap() > due + 3000);
}

#[tokio::test]
async fn once_runs_then_disables_itself_and_a_disabled_routine_never_runs() {
    let hub = Hub::open(&home("disabled").join("ripd.db")).unwrap();
    let at = secs() - 5;
    let mut r = routine(
        "o",
        Schedule::Once {
            at: "2026-01-01T00:00:00Z".into(),
        },
        Some(at),
    );
    store(&hub.db.lock().unwrap(), &r).unwrap();
    r.id = "d".into();
    r.enabled = false;
    r.schedule = every(60);
    store(&hub.db.lock().unwrap(), &r).unwrap();
    hub.tick(at + 5).await;
    let o = find(&hub.db.lock().unwrap(), "o").unwrap();
    assert_eq!((o.run_count, o.enabled, o.next_run_at), (1, false, None));
    assert_eq!(runs(&hub, "d").0, 0);
}

#[tokio::test]
async fn adding_enabling_and_editing_keep_the_next_run_right() {
    let dir = home("crud");
    let hub = Hub::open(&dir.join("ripd.db")).unwrap();
    let add = |schedule: Schedule| RoutineAdd {
        title: "morning".into(),
        prompt: "p".into(),
        cwd: dir.display().to_string(),
        provider: ProviderChoice::Claude,
        model: None,
        permission_mode: None,
        schedule,
        thread_mode: ThreadMode::FreshSession,
        worktree: None,
        thread: None,
        enabled: true,
    };
    let at = Schedule::FixedTime {
        time_of_day: "07:30".into(),
        weekdays: Some(vec![1, 2, 3, 4, 5]),
        tz: None,
    };
    let r = hub.routine_add(add(at)).unwrap();
    let next = r.next_run_at.unwrap();
    assert!(next > secs() && next <= secs() + 8 * 86_400);
    assert!(hub.routine_add(add(every(59))).is_err());
    assert!(
        hub.routine_add(RoutineAdd {
            cwd: "/nonexistent/x".into(),
            ..add(every(60))
        })
        .is_err()
    );
    assert_eq!(hub.routine_enable(&r.id, false).unwrap().next_run_at, None);
    assert!(
        hub.routine_enable(&r.id, true)
            .unwrap()
            .next_run_at
            .is_some()
    );
    let edited = hub
        .routine_edit(RoutineEdit {
            id: r.id.clone(),
            schedule: Some(every(3600)),
            prompt: Some("q".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        (edited.prompt.as_str(), edited.schedule.clone()),
        ("q", every(3600))
    );
    assert!(edited.next_run_at.unwrap() - secs() >= 3599);
    assert_eq!(hub.routine_list().unwrap().len(), 1);
    hub.routine_remove(&r.id).unwrap();
    assert!(hub.routine_remove(&r.id).is_err());
}

async fn failed_thread(hub: &Arc<Hub>, cwd: &std::path::Path) -> String {
    let t = hub
        .create(CreateParams {
            provider: Provider::Acp {
                command: vec!["true".into()],
            },
            cwd: cwd.display().to_string(),
            prompt: None,
            worktree: None,
            parent: None,
        })
        .await
        .unwrap();
    hub.set_state(&t.id, State::Failed).unwrap();
    t.id
}

fn continues(hub: &Hub, id: &str) -> usize {
    hub.events_from(id, 1, 1000)
        .unwrap()
        .iter()
        .filter(|e| e.kind == EventKind::UserMsg && e.payload["text"] == RESUME_TEXT)
        .count()
}

#[tokio::test]
async fn a_limited_thread_is_continued_once_at_the_reset_and_not_before() {
    let dir = home("resume");
    let hub = Hub::open(&dir.join("ripd.db")).unwrap();
    let reset = secs() + 1000;
    let id = failed_thread(&hub, &dir).await;
    hub.limit_hit(&id, reset).unwrap();
    assert_eq!(
        hub.resume_eph_for(&id).unwrap().params["reset_at"],
        json!(reset)
    );
    hub.tick(reset - 1).await;
    assert_eq!(continues(&hub, &id), 0);
    hub.tick(reset).await;
    hub.tick(reset + 5).await;
    assert_eq!(continues(&hub, &id), 1);
    assert!(hub.resume_eph_for(&id).is_none());
    // The same reset reported again (a stale event) does not arm it a second time.
    hub.limit_hit(&id, reset).unwrap();
    hub.tick(reset + 10).await;
    assert_eq!(continues(&hub, &id), 1);
    // A reset that has passed is not waited for.
    hub.limit_hit(&id, secs() - 1).unwrap();
    assert!(hub.resume_eph_for(&id).is_none());
}

#[tokio::test]
async fn a_resume_is_dropped_when_the_user_moved_on_or_the_reset_is_a_day_old() {
    let dir = home("skip");
    let hub = Hub::open(&dir.join("ripd.db")).unwrap();
    let reset = secs() + 1000;
    // The user already continued: the thread is no longer failed.
    let moved = failed_thread(&hub, &dir).await;
    hub.limit_hit(&moved, reset).unwrap();
    hub.set_state(&moved, State::Idle).unwrap();
    // Waiting for an answer.
    let asking = failed_thread(&hub, &dir).await;
    hub.limit_hit(&asking, reset).unwrap();
    hub.set_state(&asking, State::AwaitingApproval).unwrap();
    // The daemon was down for more than 24 hours past the reset.
    let stale = failed_thread(&hub, &dir).await;
    hub.limit_hit(&stale, reset).unwrap();
    // Archived: a resume would bring it back to the list.
    let archived = failed_thread(&hub, &dir).await;
    hub.limit_hit(&archived, reset).unwrap();
    hub.archive(&archived).unwrap();
    hub.tick(reset + 24 * 3600 + 1).await;
    for id in [&moved, &asking, &stale, &archived] {
        assert_eq!(continues(&hub, id), 0);
        assert!(
            hub.resume_eph_for(id).is_none(),
            "claimed, so not pending any more"
        );
    }
}

#[test]
fn a_routine_runs_with_its_model_and_full_access_as_its_agent_takes_it() {
    let mut r = routine("p", every(60), None);
    r.model = Some("opus".into());
    r.permission_mode = Some("full-access".into());
    assert_eq!(
        run_provider(&r),
        Provider::Claude {
            permission_mode: Some("full-access".into()),
            model: Some("opus".into()),
            effort: None
        }
    );
    r.provider = ProviderChoice::Grok;
    let Provider::Acp { command } = run_provider(&r) else {
        panic!("grok is an ACP agent")
    };
    assert_eq!(command, ["grok", "agent", "--always-approve", "stdio"]);
    r.permission_mode = None;
    let Provider::Acp { command } = run_provider(&r) else {
        panic!()
    };
    assert_eq!(command, ["grok", "agent", "stdio"]);
    assert!(mode_ok(&Some("full-access".into())).is_ok());
    assert!(model_ok(&Some("--bad".into())).is_err());
}

#[tokio::test]
async fn auto_resume_off_holds_the_resume_until_it_is_on_again() {
    let dir = home("off");
    let hub = Hub::open(&dir.join("ripd.db")).unwrap();
    let reset = secs() + 1000;
    let id = failed_thread(&hub, &dir).await;
    hub.limit_hit(&id, reset).unwrap();
    rip_proto::write_config(&dir, "auto_resume", "off").unwrap();
    assert_eq!(
        hub.resume_eph_for(&id).unwrap().params["auto"],
        json!(false)
    );
    hub.tick(reset + 1).await;
    assert_eq!(continues(&hub, &id), 0);
    rip_proto::write_config(&dir, "auto_resume", "on").unwrap();
    hub.tick(reset + 2).await;
    assert_eq!(continues(&hub, &id), 1);
}

#[tokio::test]
async fn a_rejected_window_is_the_reset_of_a_failure_that_names_none() {
    let hub = Hub::open(&home("rejected").join("ripd.db")).unwrap();
    assert_eq!(hub.rejected_reset("claude"), None);
    let soon = secs() + 500;
    let limit = |window: &str, status: &str, resets_at: i64| rip_proto::Limit {
        provider: "claude".into(),
        window: window.into(),
        used_pct: 100.0,
        resets_at,
        status: status.into(),
        overage: false,
    };
    hub.set_limits(&[
        limit("five_hour", "rejected", soon),
        limit("seven_day", "allowed", soon + 9),
    ])
    .unwrap();
    assert_eq!(hub.rejected_reset("claude"), Some(soon));
}

#[tokio::test]
async fn t3_scheduled_tasks_come_in_disabled_once_with_their_project_path_and_schedule() {
    let dir = home("t3");
    let hub = Hub::open(&dir.join("ripd.db")).unwrap();
    let fixture = dir.join("statev2.sqlite");
    let t3 = Connection::open(&fixture).unwrap();
    t3.execute_batch(
        "CREATE TABLE projection_projects (project_id TEXT PRIMARY KEY, title TEXT, workspace_root TEXT NOT NULL);
         INSERT INTO projection_projects VALUES ('p1', 'blog', '/srv/blog');
         CREATE TABLE scheduled_tasks (task_id TEXT PRIMARY KEY, title TEXT NOT NULL, prompt TEXT NOT NULL, enabled INTEGER NOT NULL,
            schedule_json TEXT NOT NULL, project_id TEXT NOT NULL, thread_id TEXT, model_selection_json TEXT NOT NULL,
            runtime_mode TEXT NOT NULL, next_run_at TEXT, last_run_at TEXT, last_run_status TEXT NOT NULL, run_count INTEGER NOT NULL,
            thread_mode TEXT NOT NULL DEFAULT 'new_thread');
         INSERT INTO scheduled_tasks VALUES ('t-1', 'Sentry brief', 'Summarise errors', 1,
            '{\"type\":\"fixed_time\",\"timeOfDay\":\"07:45\",\"weekdays\":[1,2,3,4,5]}', 'p1', NULL,
            '{\"instanceId\":\"claudeAgent\",\"model\":\"claude-opus-5\",\"options\":[{\"id\":\"effort\",\"value\":\"high\"}]}', 'full-access', '2026-12-07T06:45:00.000Z',
            '2026-12-05T06:45:03.120Z', 'succeeded', 41, 'fresh_session');
         INSERT INTO scheduled_tasks VALUES ('t-2', 'Intake', 'Handle {{body.request_id}}', 1,
            '{\"type\":\"webhook\",\"signature\":null,\"filters\":[{\"path\":\"body.request_id\",\"op\":\"startsWith\",\"value\":\"x-\"}],\"dedupe\":{\"replayKey\":\"{{body.request_id}}\",\"coalesceWindowSeconds\":120}}',
            'p1', NULL, '{\"instanceId\":\"grok\",\"model\":\"grok-build\"}', 'approval-required', NULL, NULL, 'never', 0, 'fresh_session');
         INSERT INTO scheduled_tasks VALUES ('t-3', 'Every hour', 'Ping', 1, '{\"type\":\"interval\",\"everyMs\":3600000}',
            'gone', 'thr-9', '{\"model\":\"m\"}', 'auto', NULL, NULL, 'failed', 3, 'continue');
         INSERT INTO scheduled_tasks VALUES ('t-4', 'Odd', 'x', 1, '{\"type\":\"lunar\"}', 'p1', NULL, '{}', 'auto', NULL, NULL, 'never', 0, 'new_thread');",
    )
    .unwrap();
    drop(t3);
    let out = hub
        .routine_import_t3(&fixture.display().to_string(), Some("Europe/Warsaw"))
        .unwrap();
    assert_eq!(
        (out["imported"].as_array().unwrap().len(), &out["skipped"]),
        (3, &json!(1))
    );
    let all = hub.routine_list().unwrap();
    let get = |id: &str| all.iter().find(|r| r.id == id).unwrap();
    assert!(all.iter().all(|r| !r.enabled && r.next_run_at.is_none()));
    let a = get("t3-t-1");
    assert_eq!(
        (
            a.cwd.as_str(),
            a.provider,
            a.model.as_deref(),
            a.permission_mode.as_deref(),
            a.run_count,
            a.last_status.as_deref()
        ),
        (
            "/srv/blog",
            ProviderChoice::Claude,
            Some("claude-opus-5"),
            Some("full-access"),
            41,
            Some("succeeded")
        )
    );
    assert_eq!(
        a.schedule,
        Schedule::FixedTime {
            time_of_day: "07:45".into(),
            weekdays: Some(vec![1, 2, 3, 4, 5]),
            tz: Some("Europe/Warsaw".into())
        }
    );
    assert_eq!(a.last_run_at, parse_iso("2026-12-05T06:45:03.120Z"));
    // This T3 has no workspace_strategy_json column: no worktree.
    assert_eq!(a.worktree, None);
    // T3's effort is the routine's, and its thread runs with it.
    assert_eq!(a.effort.as_deref(), Some("high"));
    assert!(matches!(run_provider(a), Provider::Claude { effort: Some(e), .. } if e == "high"));
    let b = get("t3-t-2");
    assert_eq!(b.provider, ProviderChoice::Grok);
    // T3's coalesce window (120 s) is the dedupe window; "approval-required" is the default mode.
    assert_eq!(
        b.schedule,
        Schedule::Webhook {
            filters: vec![x_filter()],
            dedupe: Some("{{body.request_id}}".into()),
            dedupe_ttl: Some(120)
        }
    );
    assert_eq!(b.permission_mode.as_deref(), Some("default"));
    assert!(out["notes"].as_array().unwrap().iter().any(|n| {
        n.as_str()
            .unwrap()
            .contains("Intake: T3 asked for approval")
    }));
    let c = get("t3-t-3");
    assert_eq!(
        (c.schedule.clone(), c.thread_mode, c.cwd.as_str()),
        (every(3600), ThreadMode::Continue, "")
    );
    assert!(
        out["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n.as_str().unwrap().contains("project gone not found"))
    );
    // Its project path does not exist here: enabling says so, until a directory is given.
    let e = hub.routine_enable("t3-t-1", true).unwrap_err().to_string();
    assert!(e.contains("cwd is not a directory: /srv/blog"), "{e}");
    assert!(
        hub.routine_enable("t3-t-3", true)
            .unwrap_err()
            .to_string()
            .contains("no cwd")
    );
    hub.routine_edit(RoutineEdit {
        id: "t3-t-1".into(),
        cwd: Some(dir.display().to_string()),
        ..Default::default()
    })
    .unwrap();
    let on = hub.routine_enable("t3-t-1", true).unwrap();
    // 07:45 read in Warsaw, whatever zone this host is in.
    assert_eq!(on.tz.as_deref(), Some("Europe/Warsaw"));
    assert!(on.next_in_tz.unwrap().contains(" 07:45 +0"));
    // Again: nothing new, and what was edited since stays.
    let again = hub
        .routine_import_t3(&fixture.display().to_string(), None)
        .unwrap();
    assert_eq!(again["imported"].as_array().unwrap().len(), 0);
    assert!(
        hub.routine_list()
            .unwrap()
            .iter()
            .find(|r| r.id == "t3-t-1")
            .unwrap()
            .enabled
    );
    // Not a T3 database.
    let other = dir.join("other.sqlite");
    Connection::open(&other)
        .unwrap()
        .execute_batch("CREATE TABLE x (y)")
        .unwrap();
    assert!(
        hub.routine_import_t3(&other.display().to_string(), None)
            .is_err()
    );
    // An unknown zone stops the import before it writes anything.
    assert!(
        hub.routine_import_t3(&fixture.display().to_string(), Some("Mars/Olympus"))
            .is_err()
    );
}

#[tokio::test]
async fn t3_workspace_strategy_becomes_the_worktree_of_the_routine() {
    let dir = home("t3-worktree");
    let hub = Hub::open(&dir.join("ripd.db")).unwrap();
    let fixture = dir.join("statev2.sqlite");
    let t3 = Connection::open(&fixture).unwrap();
    t3.execute_batch(
        "CREATE TABLE scheduled_tasks (task_id TEXT PRIMARY KEY, title TEXT NOT NULL, prompt TEXT NOT NULL,
            schedule_json TEXT NOT NULL, project_id TEXT NOT NULL, workspace_strategy_json TEXT);
         INSERT INTO scheduled_tasks VALUES ('a', 'a', 'p', '{\"type\":\"interval\",\"everyMs\":3600000}', 'p1',
            '{\"type\":\"worktree\",\"baseRef\":\"main\",\"startFromOrigin\":true}');
         INSERT INTO scheduled_tasks VALUES ('b', 'b', 'p', '{\"type\":\"interval\",\"everyMs\":3600000}', 'p1',
            '{\"type\":\"worktree\",\"baseRef\":\"origin/main\",\"startFromOrigin\":true}');
         INSERT INTO scheduled_tasks VALUES ('c', 'c', 'p', '{\"type\":\"interval\",\"everyMs\":3600000}', 'p1',
            '{\"type\":\"local\"}');
         INSERT INTO scheduled_tasks VALUES ('d', 'd', 'p', '{\"type\":\"interval\",\"everyMs\":3600000}', 'p1', NULL);
         INSERT INTO scheduled_tasks VALUES ('e', 'e', 'p', '{\"type\":\"interval\",\"everyMs\":3600000}', 'p1',
            '{\"type\":\"worktree\",\"baseRef\":\"--upload-pack=x\"}');",
    )
    .unwrap();
    drop(t3);
    hub.routine_import_t3(&fixture.display().to_string(), None)
        .unwrap();
    let all = hub.routine_list().unwrap();
    let wt = |id: &str| all.iter().find(|r| r.id == id).unwrap().worktree.clone();
    let tree = |base: &str, from_origin| {
        Some(RoutineWorktree {
            base: base.into(),
            from_origin,
        })
    };
    assert_eq!(wt("t3-a"), tree("main", true));
    assert_eq!(wt("t3-b"), tree("origin/main", true));
    // Not a worktree type, no strategy, or a base that git would read as an option: the cwd itself.
    assert_eq!((wt("t3-c"), wt("t3-d"), wt("t3-e")), (None, None, None));
}

/// A T3 database with one webhook task whose `filters` is the JSON given.
fn t3_with_filters(dir: &std::path::Path, filters: &str) -> String {
    let path = dir.join(format!("f{}.sqlite", filters.len()));
    let t3 = Connection::open(&path).unwrap();
    t3.execute_batch(&format!(
        "CREATE TABLE scheduled_tasks (task_id TEXT PRIMARY KEY, title TEXT NOT NULL, prompt TEXT NOT NULL, enabled INTEGER NOT NULL,
            schedule_json TEXT NOT NULL, project_id TEXT NOT NULL, model_selection_json TEXT NOT NULL,
            runtime_mode TEXT NOT NULL, last_run_status TEXT NOT NULL, run_count INTEGER NOT NULL);
         INSERT INTO scheduled_tasks VALUES ('w', 'Hook', 'p', 1,
            '{{\"type\":\"webhook\",\"filters\":{filters}}}', 'p1', '{{}}', 'auto', 'never', 0);"
    ))
    .unwrap();
    path.display().to_string()
}

/// R2-1: one filter that cannot be read used to empty the whole list (`unwrap_or_default`), and
/// the routine fired on every authenticated POST.
#[tokio::test]
async fn a_t3_webhook_with_a_filter_we_cannot_read_never_fires_without_it() {
    let dir = home("lost-filter");
    let hub = Hub::open(&dir.join("ripd.db")).unwrap();
    let good = r#"{"path":"body.request_id","op":"startsWith","value":"x-"}"#;
    let odd = r#"{"path":"body.a","op":"contains","value":"x"}"#;
    let out = hub
        .routine_import_t3(&t3_with_filters(&dir, &format!("[{good},{odd}]")), None)
        .unwrap();
    assert_eq!(out["imported"].as_array().unwrap().len(), 1);
    assert!(
        out["notes"]
            .to_string()
            .contains("webhook filter not understood")
    );
    let r = hub.routine_list().unwrap().remove(0);
    let Schedule::Webhook { filters, .. } = &r.schedule else {
        panic!()
    };
    assert!(!r.enabled && filters.len() == 2 && filters[0] == x_filter());
    // The lost filter is one that matches nothing, so even a matching request is ignored...
    let ctx = json!({"body": {"request_id": "x-1"}, "headers": {}, "query": {}});
    assert_eq!(plan(&r.schedule, &ctx), Ok(Plan::Ignore));
    // ...and it cannot be switched on until the filters are set again.
    let e = hub.routine_enable(&r.id, true).unwrap_err().to_string();
    assert!(
        e.contains("filter of the T3 import was not understood"),
        "{e}"
    );
    // Every filter unreadable, or `filters` not even a list: the same, never an empty list.
    for (i, f) in [r#"[{"nope":1}]"#, r#""x""#].into_iter().enumerate() {
        let hub = Hub::open(&dir.join(format!("ripd{i}.db"))).unwrap();
        hub.routine_import_t3(&t3_with_filters(&dir, f), None)
            .unwrap();
        let r = hub.routine_list().unwrap().remove(0);
        assert_eq!(plan(&r.schedule, &ctx), Ok(Plan::Ignore), "{f}");
        assert!(hub.routine_enable(&r.id, true).is_err(), "{f}");
    }
    // Setting the filters again is the way out.
    hub.routine_edit(RoutineEdit {
        id: r.id.clone(),
        cwd: Some(dir.display().to_string()),
        schedule: Some(hook(vec![x_filter()], None)),
        ..Default::default()
    })
    .unwrap();
    assert!(hub.routine_enable(&r.id, true).unwrap().enabled);
    // Plain T3 webhooks without any filter stay as they were.
    let hub = Hub::open(&dir.join("ripd-none.db")).unwrap();
    hub.routine_import_t3(&t3_with_filters(&dir, "[]"), None)
        .unwrap();
    let r = hub.routine_list().unwrap().remove(0);
    assert_eq!(r.schedule, hook(vec![], None));
}

/// R2-2: the dedupe key of a request whose run could not be created is given back, so the
/// sender's retry runs instead of being told `duplicate`.
#[tokio::test]
async fn a_webhook_whose_run_failed_does_not_burn_its_dedupe_key() {
    let hub = Hub::open(&home("burnt").join("ripd.db")).unwrap();
    store(
        &hub.db.lock().unwrap(),
        &routine("w", hook(vec![], Some("{{body.id}}")), None),
    )
    .unwrap();
    let ctx = json!({"body": {"id": "k1"}, "headers": {}, "query": {}});
    // The routine's cwd does not exist: creating the run fails.
    let first = hub.webhook("w", ctx.clone()).await;
    assert!(matches!(first, Err((500, _))));
    let second = hub.webhook("w", ctx).await;
    assert!(matches!(second, Err((500, _))), "retried, not `duplicate`");
}

/// R2-5: a key older than T3's coalesce window no longer blocks; within it, it still does.
#[tokio::test]
async fn a_dedupe_key_blocks_only_for_its_window() {
    let hub = Hub::open(&home("ttl").join("ripd.db")).unwrap();
    let schedule = Schedule::Webhook {
        filters: vec![],
        dedupe: Some("{{body.id}}".into()),
        dedupe_ttl: Some(120),
    };
    store(&hub.db.lock().unwrap(), &routine("w", schedule, None)).unwrap();
    let seen = |ts: i64| {
        hub.db
            .lock()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO routine_runs (run_id, routine, ts) VALUES ('w#k', 'w', ?1)",
                [ts],
            )
            .unwrap();
    };
    let ctx = json!({"body": {"id": "k"}, "headers": {}, "query": {}});
    seen(secs() - 10);
    assert!(matches!(
        hub.webhook("w", ctx.clone()).await,
        Ok(Hook::Duplicate)
    ));
    seen(secs() - 121);
    // Past the window the request runs again (and here fails on the missing directory).
    assert!(matches!(hub.webhook("w", ctx).await, Err((500, _))));
}

/// R2-3, R2-10: enabling needs a directory and a zone that exist; a model or mode can be cleared.
#[tokio::test]
async fn enabling_needs_a_cwd_and_edit_can_clear_what_it_set() {
    let dir = home("enable");
    let hub = Hub::open(&dir.join("ripd.db")).unwrap();
    let add = |cwd: &std::path::Path| RoutineAdd {
        title: "t".into(),
        prompt: "p".into(),
        cwd: cwd.display().to_string(),
        provider: ProviderChoice::Claude,
        model: Some("opus".into()),
        permission_mode: Some("acceptEdits".into()),
        schedule: every(60),
        thread_mode: ThreadMode::Continue,
        worktree: None,
        thread: None,
        enabled: false,
    };
    let r = hub.routine_add(add(&dir)).unwrap();
    // The directory goes away after the routine was added.
    let gone = dir.join("gone");
    std::fs::create_dir(&gone).unwrap();
    let r2 = hub.routine_add(add(&gone)).unwrap();
    std::fs::remove_dir(&gone).unwrap();
    let e = hub.routine_enable(&r2.id, true).unwrap_err().to_string();
    assert!(e.contains("cwd is not a directory"), "{e}");
    assert!(!hub.routine_list().unwrap().iter().any(|r| r.enabled));
    // An unknown zone is refused when the routine is added, even switched off.
    let at = |tz: &str| Schedule::FixedTime {
        time_of_day: "08:00".into(),
        weekdays: None,
        tz: Some(tz.into()),
    };
    let bad = RoutineAdd {
        schedule: at("Mars/Olympus"),
        ..add(&dir)
    };
    assert!(
        hub.routine_add(bad)
            .unwrap_err()
            .to_string()
            .contains("time zone")
    );
    // Cleared by an empty value; left alone by none; a fresh thread mode forgets the thread.
    hub.db
        .lock()
        .unwrap()
        .execute(
            "UPDATE routines SET thread = 't-old' WHERE id = ?1",
            [&r.id],
        )
        .unwrap();
    let kept = hub
        .routine_edit(RoutineEdit {
            id: r.id.clone(),
            prompt: Some("q".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        (kept.model.as_deref(), kept.permission_mode.as_deref()),
        (Some("opus"), Some("acceptEdits"))
    );
    let cleared = hub
        .routine_edit(RoutineEdit {
            id: r.id.clone(),
            model: Some(String::new()),
            permission_mode: Some(String::new()),
            thread_mode: Some(ThreadMode::FreshSession),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        (cleared.model, cleared.permission_mode, cleared.thread),
        (None, None, None)
    );
    // The agent of a routine has to be on the PATH of ripd.
    let installed = json!({"claude": true, "grok": false});
    assert!(agent_missing(ProviderChoice::Claude, &installed).is_ok());
    assert!(
        agent_missing(ProviderChoice::Grok, &installed)
            .unwrap_err()
            .to_string()
            .contains("grok is not installed")
    );
}

/// R2-4: the config's `routine_tz` is the zone of a fixed time that names none; its own wins.
#[tokio::test]
async fn a_fixed_time_is_read_in_its_zone_then_the_configs_then_the_hosts() {
    let dir = home("tz");
    let hub = Hub::open(&dir.join("ripd.db")).unwrap();
    let at = |tz: Option<&str>| Schedule::FixedTime {
        time_of_day: "08:00".into(),
        weekdays: None,
        tz: tz.map(Into::into),
    };
    assert_eq!(hub.tz_name(&at(None)), None);
    rip_proto::write_config(&dir, "routine_tz", "Europe/Warsaw").unwrap();
    assert_eq!(hub.tz_name(&at(None)).as_deref(), Some("Europe/Warsaw"));
    assert_eq!(hub.tz_name(&at(Some("UTC"))).as_deref(), Some("UTC"));
    // Listing shows the zone and the next run in it.
    let r = hub
        .routine_add(RoutineAdd {
            title: "t".into(),
            prompt: "p".into(),
            cwd: dir.display().to_string(),
            provider: ProviderChoice::Claude,
            model: None,
            permission_mode: None,
            schedule: at(Some("UTC")),
            thread_mode: ThreadMode::FreshSession,
            worktree: None,
            thread: None,
            enabled: true,
        })
        .unwrap();
    assert_eq!(r.tz.as_deref(), Some("UTC"));
    assert!(r.next_in_tz.unwrap().ends_with(" 08:00 +00:00"));
}

/// Guards of agent-reachable paths: a delegate's or coordinator's permission mode is argv for
/// `claude`, and one agent may not have more than `MAX_LIVE_CHILDREN` children at work.
#[tokio::test]
async fn delegated_modes_are_checked_and_an_agent_cannot_fan_out_without_end() {
    assert!(Hub::provider(ProviderChoice::Claude, Some("--dangerously".into())).is_err());
    assert!(Hub::provider(ProviderChoice::Claude, Some("plan".into())).is_ok());
    assert!(Hub::provider(ProviderChoice::Grok, Some("--x".into())).is_err());
    let dir = home("fanout");
    let hub = Hub::open(&dir.join("ripd.db")).unwrap();
    let make = |parent: Option<String>| {
        let hub = hub.clone();
        let cwd = dir.display().to_string();
        async move {
            hub.create(CreateParams {
                provider: Provider::Acp {
                    command: vec!["true".into()],
                },
                cwd,
                prompt: None,
                worktree: None,
                parent,
            })
            .await
        }
    };
    let parent = make(None).await.unwrap().id;
    for _ in 0..crate::hub::MAX_LIVE_CHILDREN {
        let c = make(Some(parent.clone())).await.unwrap();
        hub.set_state(&c.id, State::Running).unwrap();
    }
    let e = make(Some(parent.clone())).await.unwrap_err().to_string();
    assert!(e.contains("children at work"), "{e}");
    // One of them finishing makes room; another parent (or a person) is not limited.
    let first = hub
        .threads()
        .unwrap()
        .into_iter()
        .find(|t| t.created_by.as_deref() == Some(&parent))
        .unwrap();
    hub.set_state(&first.id, State::Idle).unwrap();
    assert!(make(Some(parent.clone())).await.is_ok());
    assert!(make(None).await.is_ok());
}

/// R2-2: a request that gives up (its timeout, a hung-up sender) used to cancel the run it was in
/// the middle of, after the dedupe key was taken. The run is its own task now: here the request
/// is dropped while the run is stuck on the database, and the run still happens.
/// No timer may be involved: a task stuck on the database blocks its worker thread (std mutex),
/// and when that worker is the one driving tokio's timers (a parked worker does not take the
/// driver over) no timer fires until the lock is let go, whatever its duration. So the request
/// is given up by dropping it, not by a wait that runs out. (The 202 `accepted` answer of a wait
/// that runs out is the one line of `dispatch` this does not run.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_that_gives_up_does_not_cancel_its_run() {
    let dir = home("detach");
    let hub = Hub::open(&dir.join("ripd.db")).unwrap();
    store(
        &hub.db.lock().unwrap(),
        &routine("w", hook(vec![], Some("{{body.id}}")), None),
    )
    .unwrap();
    let (held, locked) = std::sync::mpsc::channel();
    let (given_up, release) = std::sync::mpsc::channel::<()>();
    let holder = {
        let hub = hub.clone();
        std::thread::spawn(move || {
            let _db = hub.db.lock().unwrap();
            held.send(()).unwrap();
            // Until the request is dropped (a cap only so a broken test cannot hang).
            let _ = release.recv_timeout(Duration::from_secs(30));
        })
    };
    locked.recv().unwrap();
    let ctx = json!({"body": {"id": "k"}, "headers": {}, "query": {}});
    let mut request = Box::pin(crate::hook::dispatch(
        &hub,
        "w".into(),
        ctx,
        Duration::from_secs(60),
    ));
    // One poll starts the run's task; the answer cannot come while the database is locked.
    std::future::poll_fn(|cx| {
        assert!(request.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    drop(request);
    given_up.send(()).unwrap();
    holder.join().unwrap();
    // The run happened (and failed on the missing directory, which still counts as a run).
    let until = Instant::now() + Duration::from_secs(30);
    while runs(&hub, "w").0 == 0 && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(runs(&hub, "w").0, 1);
}

#[test]
fn t3_effort_is_read_from_its_model_selection_when_claude_takes_it() {
    let e = |v: Value| t3_effort(&v);
    assert_eq!(
        e(json!({"options": [{"id": "effort", "value": "xhigh"}]})),
        Some("xhigh".into())
    );
    assert_eq!(
        e(json!({"options": {"reasoningEffort": "low"}})),
        Some("low".into())
    );
    assert_eq!(e(json!({"reasoningEffort": "max"})), Some("max".into()));
    assert_eq!(
        e(json!({"options": [{"id": "effort", "value": "minimal"}]})),
        None
    );
    assert_eq!(e(json!({"model": "m"})), None);
}

#[tokio::test]
async fn a_scheduler_pass_starts_each_fire_as_its_own_task() {
    let hub = Hub::open(&home("spawn").join("ripd.db")).unwrap();
    let due = secs() - 60;
    store(
        &hub.db.lock().unwrap(),
        &routine("a", every(600), Some(due)),
    )
    .unwrap();
    store(
        &hub.db.lock().unwrap(),
        &routine("b", every(600), Some(due)),
    )
    .unwrap();
    let jobs = hub.tick_spawn(due + 1);
    // Nothing ran inside the pass itself: a slow fire cannot hold the pass (and the next
    // routine, or a limit resume) up.
    assert_eq!(
        (jobs.len(), runs(&hub, "a").0, runs(&hub, "b").0),
        (2, 0, 0)
    );
    for j in jobs {
        j.await.unwrap();
    }
    assert_eq!((runs(&hub, "a").0, runs(&hub, "b").0), (1, 1));
}

#[tokio::test]
async fn old_run_records_are_pruned_but_a_lasting_dedupe_key_stays() {
    let hub = Hub::open(&home("prune").join("ripd.db")).unwrap();
    let now = 10 * RUN_KEEP;
    {
        let db = hub.db.lock().unwrap();
        store(
            &db,
            &routine("lasting", hook(vec![], Some("{{body.id}}")), None),
        )
        .unwrap();
        store(&db, &routine("plain", hook(vec![], None), None)).unwrap();
        for (run, routine, ts) in [
            ("lasting#k", "lasting", 1),
            ("plain#u", "plain", 1),
            ("plain@1", "plain", 1),
            ("plain@new", "plain", now - 10),
        ] {
            db.execute(
                "INSERT INTO routine_runs (run_id, routine, ts) VALUES (?1, ?2, ?3)",
                params![run, routine, ts],
            )
            .unwrap();
        }
    }
    hub.prune_runs(now);
    let left: Vec<String> = {
        let db = hub.db.lock().unwrap();
        db.prepare("SELECT run_id FROM routine_runs ORDER BY run_id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    assert_eq!(left, ["lasting#k", "plain@new"]);
}

#[tokio::test]
async fn a_once_in_the_past_is_refused_instead_of_stored_enabled_with_no_next_run() {
    let dir = home("past");
    let hub = Hub::open(&dir.join("ripd.db")).unwrap();
    let once = |at: &str| Schedule::Once { at: at.into() };
    let add = |enabled: bool, schedule: Schedule| RoutineAdd {
        title: "t".into(),
        prompt: "p".into(),
        cwd: dir.display().to_string(),
        provider: ProviderChoice::Claude,
        model: None,
        permission_mode: None,
        schedule,
        thread_mode: ThreadMode::FreshSession,
        worktree: None,
        thread: None,
        enabled,
    };
    let past = "2020-01-01T00:00:00Z";
    let e = hub
        .routine_add(add(true, once(past)))
        .unwrap_err()
        .to_string();
    assert!(e.contains("in the past"), "{e}");
    assert!(hub.routine_list().unwrap().is_empty());
    // Switched off it is kept, and enabling it says the same.
    let r = hub.routine_add(add(false, once(past))).unwrap();
    assert!(
        hub.routine_enable(&r.id, true)
            .unwrap_err()
            .to_string()
            .contains("in the past")
    );
    // An enabled routine moved to a past time is refused, and keeps its schedule.
    let ok = hub.routine_add(add(true, every(60))).unwrap();
    let e = hub
        .routine_edit(RoutineEdit {
            id: ok.id.clone(),
            schedule: Some(once(past)),
            ..Default::default()
        })
        .unwrap_err()
        .to_string();
    assert!(e.contains("in the past"), "{e}");
    assert_eq!(
        hub.routine_list()
            .unwrap()
            .iter()
            .find(|x| x.id == ok.id)
            .unwrap()
            .schedule,
        every(60)
    );
}

#[test]
fn a_routines_table_from_before_effort_and_worktree_gets_the_columns() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE routines (id TEXT PRIMARY KEY, title TEXT NOT NULL, prompt TEXT NOT NULL, cwd TEXT NOT NULL,
            provider TEXT NOT NULL, model TEXT, permission_mode TEXT, schedule TEXT NOT NULL, thread_mode TEXT NOT NULL,
            thread TEXT, enabled INTEGER NOT NULL, next_run_at INTEGER, last_run_at INTEGER, last_status TEXT,
            run_count INTEGER NOT NULL DEFAULT 0);",
    )
    .unwrap();
    init(&db).unwrap();
    init(&db).unwrap();
    db.execute(
        "INSERT INTO routines (id, title, prompt, cwd, provider, schedule, thread_mode, enabled) VALUES ('old', 't', 'p', '/', 'claude', '{\"type\":\"interval\",\"seconds\":60}', 'fresh_session', 0)",
        [],
    )
    .unwrap();
    init(&db).unwrap();
    assert_eq!(find(&db, "old").unwrap().worktree, None);
    let mut r = routine("a", every(60), None);
    r.worktree = Some(RoutineWorktree {
        base: "main".into(),
        from_origin: true,
    });
    store(&db, &r).unwrap();
    let a = find(&db, "a").unwrap();
    assert_eq!((a.effort, a.worktree), (None, r.worktree));
}
