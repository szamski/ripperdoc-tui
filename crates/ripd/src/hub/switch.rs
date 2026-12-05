//! `thread.switch`: the idle thread goes on with another agent, model or effort. The same provider
//! keeps its session (`claude --resume <session> --model X --effort Y`); another one starts a new
//! session, and because it has heard none of the conversation, its first message carries it (see
//! `Hub::seeded`), the way a fork's does.

use super::*;
use rip_proto::{CLAUDE_EFFORTS, FULL_ACCESS, SwitchParams, orch::ProviderChoice};
use std::os::unix::fs::PermissionsExt;

/// A model name is argv for `claude --model`: an alias or a full name (`opus[1m]`), never a flag.
pub(super) fn valid_model(m: &str) -> bool {
    !m.is_empty()
        && m.len() <= 64
        && !m.starts_with('-')
        && m.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-[]".contains(c))
}

/// A permission mode is argv for `claude --permission-mode`: a word, never a flag.
pub(super) fn valid_mode(m: &str) -> bool {
    !m.is_empty()
        && m.len() <= 32
        && !m.starts_with('-')
        && m.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Which of the agents `thread.switch` can start are on ripd's `PATH`: `{claude, grok}`.
pub fn agents_installed() -> Value {
    let on_path = |program: &str| {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|d| {
            std::fs::metadata(d.join(program))
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    };
    json!({"claude": on_path("claude"), "grok": on_path("grok")})
}

impl Hub {
    pub async fn switch(self: &Arc<Self>, p: SwitchParams) -> Result<Thread> {
        if p.model.as_deref().is_some_and(|m| !valid_model(m)) {
            bail!("invalid model");
        }
        if p.effort
            .as_deref()
            .is_some_and(|e| !CLAUDE_EFFORTS.contains(&e))
        {
            bail!("effort must be one of {}", CLAUDE_EFFORTS.join(", "));
        }
        if p.permission_mode.as_deref().is_some_and(|m| !valid_mode(m)) {
            bail!("invalid permission mode");
        }
        let id = p.thread.as_str();
        let (t, new) = {
            // The locks `send` takes, in its order: no turn starts between the check and the change.
            let mut agents = self.agents.lock().unwrap();
            let db = self.db.lock().unwrap();
            let mut t = load(&db, id)?;
            if matches!(t.state, State::Running | State::AwaitingApproval) {
                bail!("thread is busy ({:?}): stop the turn first", t.state);
            }
            let from = usage::provider_label(&t.provider);
            let full = t.provider.full_access();
            let provider = match (p.provider, &t.provider) {
                (
                    ProviderChoice::Claude,
                    Provider::Claude {
                        permission_mode, ..
                    },
                ) => Provider::Claude {
                    permission_mode: permission_mode.clone(),
                    model: p.model,
                    effort: p.effort,
                },
                (ProviderChoice::Claude, _) => Provider::Claude {
                    // Full access is a property of the thread, not of the agent.
                    permission_mode: full.then(|| FULL_ACCESS.to_string()).or(p.permission_mode),
                    model: p.model,
                    effort: p.effort,
                },
                (ProviderChoice::Grok, Provider::Acp { .. })
                    if p.model.is_none() && p.effort.is_none() =>
                {
                    t.provider.clone()
                }
                (ProviderChoice::Grok, _) if p.model.is_some() || p.effort.is_some() => {
                    bail!("grok has no model or effort to choose here")
                }
                (ProviderChoice::Grok, _) => {
                    let mut command = ["grok", "agent", "stdio"].map(String::from).to_vec();
                    if full {
                        command.insert(2, "--always-approve".into());
                    }
                    Provider::Acp { command }
                }
            };
            if provider == t.provider {
                return Ok(t);
            }
            let other_agent =
                std::mem::discriminant(&provider) != std::mem::discriminant(&t.provider);
            if other_agent {
                t.provider_session = None;
                db.execute(
                    "INSERT OR REPLACE INTO reseed (thread, from_agent) VALUES (?1, ?2)",
                    params![id, from],
                )?;
            }
            // The model the agent reports comes with its next start.
            t.model = None;
            t.provider = provider.clone();
            save(&db, &t)?;
            // The idle process still runs the old setup; the next send starts the new one.
            agents.remove(id);
            let what = match &provider {
                Provider::Claude { model, effort, .. } => format!(
                    "claude · {}{}",
                    model.as_deref().unwrap_or("default model"),
                    effort
                        .as_deref()
                        .map(|e| format!(" · {e}"))
                        .unwrap_or_default()
                ),
                Provider::Acp { .. } => {
                    format!("{} · default model", usage::provider_label(&provider))
                }
            };
            let ev = self.append(
                &db,
                id,
                EventKind::Info,
                json!({"message": format!("→ switched to {what} (from the next turn)")}),
            )?;
            t.updated_at = ev.ts;
            (t, other_agent)
        };
        if new {
            // The totals stay the thread's; what is current (agent, model, context) starts over.
            let label = usage::provider_label(&t.provider);
            self.update_usage(id, |u| {
                u.provider = label;
                (u.model, u.context_used, u.context_window) = (None, 0, None);
            })?;
        }
        let _ = self.changes.send(t.clone());
        Ok(t)
    }
}

#[cfg(test)]
mod tests;
