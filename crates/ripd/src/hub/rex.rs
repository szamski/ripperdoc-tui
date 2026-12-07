//! The Rex session of a thread's agent. `rx` (the wrapper agents run their commands through)
//! opens its windows in the session of the client the user works in, not in one named after the
//! thread's folder: the client sends its `REX_BLOCK` with `thread.create` and `thread.send`, and
//! ripd keeps it per thread in `<home>/rx/<id>.session`, which `rx` reads on every command.

use super::*;

impl Hub {
    pub(super) fn rex_file(&self, id: &str) -> PathBuf {
        self.home.join("rx").join(format!("{id}.session"))
    }

    /// The block a thread's `rx` is pointed at, if any.
    pub(super) fn rex_of(&self, id: &str) -> Option<String> {
        std::fs::read_to_string(self.rex_file(id)).ok()
    }

    /// The Rex pane (`block:<id>`) of the client that just created thread `id` or wrote to it.
    /// The last client wins and the file survives a restart; `rx` falls back to the
    /// folder-named session when it is missing or that block is gone. Anything but a block id is
    /// ignored, because `rx` hands it to `rex` as an argument.
    pub fn set_rex(&self, id: &str, rex: Option<&str>) {
        let Some(block) = rex.filter(|b| {
            b.strip_prefix("block:").is_some_and(|i| {
                (1..=64).contains(&i.len())
                    && i.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            })
        }) else {
            return;
        };
        // `id` comes from a client and becomes a file name: only a thread that exists.
        if self.thread(id).is_err() {
            return;
        }
        let file = self.rex_file(id);
        let tmp = file.with_extension("tmp");
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::write(&tmp, block).is_ok() {
            let _ = std::fs::rename(&tmp, &file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rip_proto::CreateParams;

    fn env(hub: &Hub, t: &Thread, key: &str) -> Option<String> {
        hub.agent_command(t, "true")
            .as_std()
            .get_envs()
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
    }

    #[tokio::test]
    async fn rx_wrap_gives_claude_a_hook_and_acp_a_note_unless_off_or_rx_is_missing() {
        let dir = std::env::temp_dir().join(format!("rxwrap-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let hub = Hub::open(&dir.join("ripd.db")).unwrap();
        // On by default; but only where `rx` is installed (this machine may not have it).
        let installed = rip_proto::rx_installed();
        assert_eq!(hub.claude_rx_settings().is_some(), installed);
        assert_eq!(hub.acp_rx_note().is_some(), installed);
        std::fs::write(dir.join("config"), "mouse=off\nrx_wrap=off\n").unwrap();
        assert_eq!(hub.claude_rx_settings(), None);
        assert_eq!(hub.acp_rx_note(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_settings_are_a_bash_pre_tool_use_command_hook() {
        // The shape `claude --settings '<json>'` takes (see the Claude Code hooks reference); the
        // command is a shell word list, so a path with a space or a quote must be quoted.
        let v: Value =
            serde_json::from_str(&rx_hook_settings(Path::new("/opt/my rip/it's/rip"))).unwrap();
        let hook = &v["hooks"]["PreToolUse"][0];
        assert_eq!(hook["matcher"], "Bash");
        assert_eq!(hook["hooks"][0]["type"], "command");
        assert_eq!(
            hook["hooks"][0]["command"],
            r"'/opt/my rip/it'\''s/rip' rx-hook"
        );
        assert!(v.as_object().unwrap().len() == 1, "only hooks: {v}");
        assert!(RX_NOTE.contains("~/.agents/bin/rx 'COMMAND'") && RX_NOTE.contains("--bg"));
    }

    #[tokio::test]
    async fn the_agents_rx_follows_the_client_that_last_wrote() {
        let dir = std::env::temp_dir().join(format!("rex-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let hub = Hub::open(&dir.join("ripd.db")).unwrap();
        let new = |hub: &Arc<Hub>, rex: Option<&'static str>| {
            let hub = hub.clone();
            let cwd = dir.to_string_lossy().into_owned();
            async move {
                hub.create_at(
                    CreateParams {
                        provider: Provider::Claude {
                            permission_mode: None,
                            model: None,
                            effort: None,
                        },
                        cwd,
                        prompt: None,
                        worktree: None,
                        parent: None,
                    },
                    rex,
                )
                .await
                .unwrap()
            }
        };

        // No client session: the folder-named session, and no session file for `rx`.
        let plain = new(&hub, None).await;
        let file = env(&hub, &plain, "RIPPERDOC_RX_SESSION_FILE").unwrap();
        assert_eq!(file, hub.rex_file(&plain.id).to_string_lossy());
        assert_eq!(
            env(&hub, &plain, "RIPPERDOC_RX_SESSION").unwrap(),
            dir.file_name().unwrap().to_string_lossy()
        );
        assert!(!Path::new(&file).exists());

        // A thread created from a Rex pane has it; the next client to write replaces it.
        let t = new(&hub, Some("block:01a2-b3")).await;
        let file = hub.rex_file(&t.id);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "block:01a2-b3");
        hub.set_rex(&t.id, Some("block:ffff"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "block:ffff");

        // Not a block id, no client session, an unknown thread: nothing changes, nothing is made.
        for bad in [
            Some("--help"),
            Some("block:"),
            Some("block:a b"),
            Some("block:../x"),
            None,
        ] {
            hub.set_rex(&t.id, bad);
        }
        hub.set_rex("../escape", Some("block:ok"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "block:ffff");
        assert!(!dir.join("rx/../escape.session").exists());

        // The agent is not in the pane ripd was started from: `REX_BLOCK` is removed from its env.
        let cmd = hub.agent_command(&t, "true");
        assert!(
            cmd.as_std()
                .get_envs()
                .any(|(k, v)| k == "REX_BLOCK" && v.is_none())
        );

        // A thread the agent makes starts in the creator's session unless a client names one.
        let child = |rex| {
            hub.create_at(
                CreateParams {
                    provider: t.provider.clone(),
                    cwd: dir.to_string_lossy().into_owned(),
                    prompt: None,
                    worktree: None,
                    parent: Some(t.id.clone()),
                },
                rex,
            )
        };
        let kid = child(None).await.unwrap();
        assert_eq!(hub.rex_of(&kid.id).as_deref(), Some("block:ffff"));
        let kid2 = child(Some("block:cafe")).await.unwrap();
        assert_eq!(hub.rex_of(&kid2.id).as_deref(), Some("block:cafe"));

        // Deleting the thread takes the file along.
        hub.delete(&t.id, false).await.unwrap();
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
