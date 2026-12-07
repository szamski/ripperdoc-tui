//! `rip rx-hook`: the Claude Code `PreToolUse` hook (`matcher: Bash`) that ripd registers for its
//! claude threads with `--settings`, so shell commands run through `~/.agents/bin/rx` (Rex panes)
//! without the agent being told to. It reads the hook JSON on stdin and prints the same call with
//! `command` replaced by `~/.agents/bin/rx '<command>'`, as `hookSpecificOutput.updatedInput`. The
//! call's own id (`tool_use_id`, the `id` of the `ToolCall` event) goes in front as
//! `RX_CALL=<id>`: `rx` records it with the job it starts, so the TUI ties the command card to
//! its Rex job exactly (without it, by command text and thread).
//! No `permissionDecision`: Claude's normal permission evaluation (and ripd's rules, which look
//! through the wrapper) still apply, now to the wrapped command.
//!
//! Left alone (no output, exit 0): other tools, a command already going through `rx`, a lone
//! `cd` (its point is the shell's working directory, which a pane would not carry back), a
//! background command, `rx` missing, anything unparsable. A background command is not wrapped
//! because `rx --bg` returns at once with a block id: Claude would take the task as finished and
//! never see its output or its end.
//!
//! Only one `PreToolUse` hook's `updatedInput` can win when several rewrite the same call: a user
//! hook of their own that rewrites Bash commands competes with this one.

use serde_json::{Value, json};
use std::io::Read;

/// What the hook prints for `input` (the hook's stdin), if it rewrites the call.
pub fn rewrite(input: &str, rx_installed: bool) -> Option<String> {
    if !rx_installed {
        return None;
    }
    let call: Value = serde_json::from_str(input).ok()?;
    let mut tool = call["tool_input"].clone();
    if call["tool_name"] != "Bash" || tool["run_in_background"] == true {
        return None;
    }
    let cmd = tool["command"].as_str()?.trim();
    let shell_op = |c: char| matches!(c, '&' | ';' | '|' | '\n' | '<' | '>' | '$' | '`' | '(');
    let lone_cd = cmd.starts_with("cd ") && !cmd.contains(shell_op);
    // ponytail: substring test, a command that merely mentions the path is left unwrapped; the
    // other mistake would nest an `rx` pane in an `rx` pane.
    if cmd.is_empty()
        || lone_cd
        || cmd.starts_with("RX_WINDOW=")
        || cmd.starts_with("RX_CALL=")
        || cmd.starts_with("rx ")
        || cmd.contains(".agents/bin/rx")
    {
        return None;
    }
    // Only ids that are one safe word (Claude's are `toolu_01...`): `rx` also checks.
    let call = call["tool_use_id"]
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_-".contains(c))
        })
        .map_or(String::new(), |id| format!("RX_CALL={id} "));
    tool["command"] = format!("{call}~/.agents/bin/rx {}", rip_proto::shell_quote(cmd)).into();
    Some(
        json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "updatedInput": tool}})
            .to_string(),
    )
}

/// Never fails the tool call: whatever goes wrong, the command runs as the agent wrote it.
pub fn run() {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_ok()
        && let Some(out) = rewrite(&input, rip_proto::rx_installed())
    {
        println!("{out}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(tool: &str, input: Value) -> String {
        json!({"hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": input}).to_string()
    }

    fn rewritten(out: Option<String>) -> Value {
        let v: Value = serde_json::from_str(&out.expect("rewritten")).unwrap();
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        // No decision: the normal permission flow still decides.
        assert!(v["hookSpecificOutput"].get("permissionDecision").is_none());
        v["hookSpecificOutput"]["updatedInput"].clone()
    }

    #[test]
    fn wraps_a_command_keeping_the_other_fields() {
        let input = json!({"command": "git status", "description": "d", "timeout": 5000});
        let out = rewritten(rewrite(&call("Bash", input), true));
        assert_eq!(
            out,
            json!({"command": "~/.agents/bin/rx 'git status'", "description": "d", "timeout": 5000})
        );
    }

    #[test]
    fn the_call_id_goes_in_front_when_it_is_a_safe_word() {
        let with = |id: Value| {
            let c = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": id,
                "tool_input": {"command": "git status"}});
            rewritten(rewrite(&c.to_string(), true))["command"].clone()
        };
        assert_eq!(
            with(json!("toolu_01AbC-9")),
            "RX_CALL=toolu_01AbC-9 ~/.agents/bin/rx 'git status'"
        );
        // Anything that could be more than one word is left out, the command still runs.
        for bad in [
            json!("a b"),
            json!("x;rm"),
            json!("$(x)"),
            json!(""),
            json!(7),
            Value::Null,
        ] {
            assert_eq!(with(bad), "~/.agents/bin/rx 'git status'");
        }
        // And what rules make of the line is what they make of the plain command.
        let id = json!({"command": "RX_CALL=toolu_01 ~/.agents/bin/rx 'git status'"});
        assert_eq!(
            rip_proto::rules::rule_for("Bash", &id),
            rip_proto::rules::rule_for("Bash", &json!({"command": "git status"}))
        );
    }

    #[test]
    fn quotes_survive_and_rules_still_see_the_command() {
        for cmd in [
            "echo 'it'\\''s' \"$HOME\" `date`",
            "printf '%s\\n' a\nls\n  echo done",
            "grep -rn 'a b' . | head; echo $?",
            "git commit -m \"it's\"",
            // The commands that once hung in a pane (the cause was rx, not the quoting).
            "cd /w && git commit -q -F - <<'EOF'\nfix 'x'\nEOF\ngit log --oneline -3 && cd /r && git merge -q b",
            "sleep 5; cd /r && git log --oneline -1 main; git status --short | head -3",
        ] {
            let out = rewritten(rewrite(&call("Bash", json!({"command": cmd})), true));
            let wrapped = out["command"].as_str().unwrap();
            // What `sh` makes of the word after rx is the original command, byte for byte.
            let word = wrapped.strip_prefix("~/.agents/bin/rx ").unwrap();
            let got = std::process::Command::new("sh")
                .args(["-c", &format!("printf %s {word}")])
                .output()
                .unwrap();
            assert_eq!(String::from_utf8(got.stdout).unwrap(), cmd.trim());
            // And an always-allow rule made from the wrapped command is the one of the plain one.
            assert_eq!(
                rip_proto::rules::rule_for("Bash", &json!({"command": wrapped})),
                rip_proto::rules::rule_for("Bash", &json!({"command": cmd})),
                "{wrapped}"
            );
        }
    }

    #[test]
    fn leaves_alone_what_it_should() {
        let bash = |c: Value| call("Bash", c);
        for input in [
            call("Read", json!({"command": "ls"})),
            bash(json!({"command": "ls", "run_in_background": true})),
            bash(json!({"command": "~/.agents/bin/rx 'ls'"})),
            bash(json!({"command": "RX_WINDOW='a b' ~/.agents/bin/rx 'ls'"})),
            bash(json!({"command": "RX_CALL=toolu_1 ~/.agents/bin/rx 'ls'"})),
            bash(json!({"command": "rx --bg srv 'npm start'"})),
            bash(json!({"command": "rx --pop diff 'rip view diff --thread t'"})),
            bash(json!({"command": "~/.agents/bin/rx --pop log 'rip tail t'"})),
            bash(json!({"command": "cd /tmp"})),
            bash(json!({"command": "  "})),
            bash(json!({"description": "no command"})),
            "not json".into(),
        ] {
            assert_eq!(rewrite(&input, true), None, "{input}");
        }
        // `cd` with something after it is a command like any other.
        assert!(rewrite(&bash(json!({"command": "cd /tmp && ls"})), true).is_some());
        // The foreground command of a call that says it is not a background one.
        let fg = bash(json!({"command": "ls", "run_in_background": false}));
        assert!(rewrite(&fg, true).is_some());
    }

    #[test]
    fn without_rx_nothing_changes() {
        assert_eq!(
            rewrite(&call("Bash", json!({"command": "ls"})), false),
            None
        );
    }
}
