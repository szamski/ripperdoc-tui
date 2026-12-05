//! The scheduler on a fake clock (`tick(now)`), the webhook rules, the resume of limited threads
//! and the T3 import. No agent is started: a routine's `cwd` that is not a directory makes its run
//! fail at once (which still counts as a run), and the resumed threads use the ACP program `true`.

use super::*;
use rip_proto::Provider;
use std::path::PathBuf;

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
        thread: None,
        enabled: true,
        next_run_at: next,
        last_run_at: None,
        last_status: None,
        run_count: 0,
    }
}

fn every(seconds: u64) -> Schedule {
    Schedule::Interval { seconds }
}

fn hook(filters: Vec<Filter>, dedupe: Option<&str>) -> Schedule {
    Schedule::Webhook {
        filters,
        dedupe: dedupe.map(Into::into),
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
        thread: None,
        enabled: true,
    };
    let at = Schedule::FixedTime {
        time_of_day: "07:30".into(),
        weekdays: Some(vec![1, 2, 3, 4, 5]),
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
    assert_eq!(hub.rejected_reset(), None);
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
    assert_eq!(hub.rejected_reset(), Some(soon));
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
            '{\"instanceId\":\"claudeAgent\",\"model\":\"claude-opus-5\"}', 'full-access', '2026-12-07T06:45:00.000Z',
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
        .routine_import_t3(&fixture.display().to_string())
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
            weekdays: Some(vec![1, 2, 3, 4, 5])
        }
    );
    assert_eq!(a.last_run_at, parse_iso("2026-12-05T06:45:03.120Z"));
    let b = get("t3-t-2");
    assert_eq!(b.provider, ProviderChoice::Grok);
    assert_eq!(
        b.schedule,
        hook(vec![x_filter()], Some("{{body.request_id}}"))
    );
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
    // Again: nothing new, and what was edited since stays.
    hub.routine_enable("t3-t-1", true).unwrap();
    let again = hub
        .routine_import_t3(&fixture.display().to_string())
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
    assert!(hub.routine_import_t3(&other.display().to_string()).is_err());
}
