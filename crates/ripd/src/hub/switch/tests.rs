use super::*;
use rip_proto::CreateParams;

fn claude(mode: &str, model: Option<&str>) -> Provider {
    Provider::Claude {
        permission_mode: Some(mode.into()),
        model: model.map(Into::into),
        effort: None,
    }
}

fn sw(
    thread: &str,
    provider: ProviderChoice,
    model: Option<&str>,
    effort: Option<&str>,
) -> SwitchParams {
    SwitchParams {
        thread: thread.into(),
        provider,
        model: model.map(Into::into),
        effort: effort.map(Into::into),
        permission_mode: None,
    }
}

#[tokio::test]
async fn another_agent_gets_the_conversation_once_and_usage_follows_it() {
    let dir = std::env::temp_dir().join(format!("switch-unit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let hub = Hub::open(&dir.join("ripd.db")).unwrap();
    let t = hub
        .create(CreateParams {
            provider: claude(FULL_ACCESS, Some("opus")),
            cwd: dir.to_string_lossy().into(),
            prompt: None,
            worktree: None,
            parent: None,
        })
        .await
        .unwrap();
    let id = t.id.as_str();
    hub.emit(id, EventKind::UserMsg, json!({"text": "q1"}))
        .unwrap();
    hub.emit(id, EventKind::AgentText, json!({"text": "a1"}))
        .unwrap();
    hub.set_session(id, "claude-session").unwrap();
    let spent = Spent {
        model: "claude-opus-5-5".into(),
        input: 7,
        output: 3,
        cache_read: 0,
        cache_write: 0,
        cost_usd: 0.5,
    };
    hub.add_spent(id, &[spent], None).unwrap();

    // Not while a turn runs; not a model or effort the CLI would take as a flag.
    hub.set_state(id, State::Running).unwrap();
    assert!(
        hub.switch(sw(id, ProviderChoice::Grok, None, None))
            .await
            .is_err()
    );
    hub.set_state(id, State::Idle).unwrap();
    let flag = Some("--dangerously-skip-permissions");
    assert!(
        hub.switch(sw(id, ProviderChoice::Claude, flag, None))
            .await
            .is_err()
    );
    let bad = Some("ludicrous");
    assert!(
        hub.switch(sw(id, ProviderChoice::Claude, None, bad))
            .await
            .is_err()
    );
    assert!(
        hub.switch(sw(id, ProviderChoice::Grok, Some("x"), None))
            .await
            .is_err()
    );

    // The same agent keeps its session and its mode; only model and effort change.
    let t = hub
        .switch(sw(id, ProviderChoice::Claude, Some("sonnet"), Some("high")))
        .await
        .unwrap();
    assert_eq!(t.provider_session.as_deref(), Some("claude-session"));
    assert_eq!(
        t.provider,
        Provider::Claude {
            permission_mode: Some(FULL_ACCESS.into()),
            model: Some("sonnet".into()),
            effort: Some("high".into()),
        }
    );
    assert_eq!(hub.seeded(id, "q2".into()).unwrap(), "q2");

    // Another agent starts over, stays in full access, and is told what was said, once.
    let t = hub
        .switch(sw(id, ProviderChoice::Grok, None, None))
        .await
        .unwrap();
    assert_eq!(t.provider_session, None);
    assert!(t.provider.full_access());
    assert!(
        matches!(&t.provider, Provider::Acp { command } if command == &["grok", "agent", "--always-approve", "stdio"])
    );
    hub.emit(id, EventKind::UserMsg, json!({"text": "q2"}))
        .unwrap();
    let seeded = hub.seeded(id, "q2".into()).unwrap();
    assert!(
        seeded.contains("User: q1") && seeded.contains("Assistant: a1"),
        "{seeded}"
    );
    assert!(seeded.ends_with("q2"), "{seeded}");
    assert_eq!(hub.seeded(id, "q3".into()).unwrap(), "q3");

    // Usage: the totals stay, the agent that spends is the new one.
    let u = hub.usage_eph(id).unwrap().params["usage"].clone();
    assert_eq!(
        (&u["provider"], &u["input_tokens"], &u["model"]),
        (&json!("grok"), &json!(7), &json!(null))
    );
}

#[tokio::test]
async fn the_history_keeps_two_messages_apart_and_old_chunks_together() {
    let dir = std::env::temp_dir().join(format!("switch-unit-text-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let hub = Hub::open(&dir.join("ripd.db")).unwrap();
    let t = hub
        .create(CreateParams {
            provider: claude(FULL_ACCESS, None),
            cwd: dir.to_string_lossy().into(),
            prompt: None,
            worktree: None,
            parent: None,
        })
        .await
        .unwrap();
    let id = t.id.as_str();
    hub.emit(id, EventKind::UserMsg, json!({"text": "q"}))
        .unwrap();
    // Two turns with a steer in between: the second text is a message of its own.
    for text in ["slow one", "fake claude says"] {
        hub.emit(
            id,
            EventKind::AgentText,
            json!({"text": text, "whole": true}),
        )
        .unwrap();
    }
    hub.emit(id, EventKind::UserMsg, json!({"text": "q2"}))
        .unwrap();
    // A thread of an older ripd stored one event per chunk.
    for text in ["ans", "wer"] {
        hub.emit(id, EventKind::AgentText, json!({"text": text}))
            .unwrap();
    }
    hub.emit(id, EventKind::UserMsg, json!({"text": "now"}))
        .unwrap();
    let log = Hub::text_log(&hub.db.lock().unwrap(), id).unwrap();
    let (out, _) = t3::history("x", &log, "now");
    assert!(
        out.contains("Assistant: slow one\n\nfake claude says"),
        "{out}"
    );
    assert!(out.contains("Assistant: answer"), "{out}");
}
