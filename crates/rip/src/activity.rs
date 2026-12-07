//! What the terminal is told about a thread (the TUI's open one, or the one `rip watch` reports): its title (OSC 2) and its Rex program status
//! (OSC 7501, <https://www.superlogical.com/rex/docs/build/program-status>): `idle`, `working`,
//! `blocked` (with `kind=permission`, or `question` for an AskUserQuestion), `done` (survives the process, until the user looks) and
//! `error`. `title` and `msg` are base64 of UTF-8 without control characters.

/// The last status told to Rex. `Done` is what an ended turn leaves until the user does something.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Phase {
    #[default]
    Idle,
    Working,
    Blocked,
    /// Blocked on a question the user must answer (`kind=question`).
    Asking,
    Done,
    Error,
}

impl Phase {
    fn word(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Blocked | Self::Asking => "blocked",
            Self::Done => "done",
            Self::Error => "error",
        }
    }
}

/// Standard base64 with padding (the alphabet the status protocol asks for).
fn b64(s: &str) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in s.as_bytes().chunks(3) {
        let n = c
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= c.len() {
                A[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// Text for `title` / `msg`: one line, no control characters, at most `max` bytes.
fn clean(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.split_whitespace().collect::<Vec<_>>().join(" ").chars() {
        if c.is_control() || out.len() + c.len_utf8() > max {
            break;
        }
        out.push(c);
    }
    out
}

/// `OSC 2` (window title) and `OSC 7501` (status). `app` is a Rex app id (empty: none), `msg` the
/// one-line detail. Rex limits: title 192 bytes, msg 2048.
pub fn osc(phase: Phase, app: &str, title: &str, msg: &str) -> String {
    let title = clean(title, 190);
    // The app id is a field of the sequence: `;` or `:` in an agent's name would add fields.
    let app: String = app
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    let mut s = format!("\x1b]2;{title}\x07\x1b]7501;state={}", phase.word());
    match phase {
        Phase::Blocked => s.push_str(":kind=permission"),
        Phase::Asking => s.push_str(":kind=question"),
        _ => {}
    }
    if !app.is_empty() {
        s.push_str(&format!(":app={app}"));
    }
    if !title.is_empty() {
        s.push_str(&format!(":title={}", b64(&title)));
    }
    let msg = clean(msg, 300);
    if !msg.is_empty() {
        s.push_str(&format!(":msg={}", b64(&msg)));
    }
    s.push_str("\x1b\\");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_is_standard_with_padding() {
        // From the status protocol's examples.
        for (plain, enc) in [
            ("Upgraded 12 packages", "VXBncmFkZWQgMTIgcGFja2FnZXM="),
            ("US East", "VVMgRWFzdA=="),
            ("Installing updates", "SW5zdGFsbGluZyB1cGRhdGVz"),
            ("", ""),
            ("é", "w6k="),
        ] {
            assert_eq!(b64(plain), enc, "{plain}");
        }
    }

    #[test]
    fn the_sequence_carries_state_kind_app_title_and_msg() {
        assert_eq!(
            osc(Phase::Working, "claude-code", "fix\nit", "Bash: ls"),
            "\x1b]2;fix it\x07\x1b]7501;state=working:app=claude-code:title=Zml4IGl0:msg=QmFzaDogbHM=\x1b\\"
        );
        assert_eq!(
            osc(Phase::Blocked, "grok", "t", "Bash rm x"),
            "\x1b]2;t\x07\x1b]7501;state=blocked:kind=permission:app=grok:title=dA==:msg=QmFzaCBybSB4\x1b\\"
        );
        assert_eq!(
            osc(Phase::Asking, "claude-code", "t", "Which format?"),
            "\x1b]2;t\x07\x1b]7501;state=blocked:kind=question:app=claude-code:title=dA==:msg=V2hpY2ggZm9ybWF0Pw==\x1b\\"
        );
        assert_eq!(
            osc(Phase::Idle, "", "", ""),
            "\x1b]2;\x07\x1b]7501;state=idle\x1b\\"
        );
    }

    #[test]
    fn an_agent_name_cannot_add_fields_to_the_sequence() {
        let s = osc(Phase::Idle, "a:state=error;\x1b", "", "");
        assert_eq!(s, "\x1b]2;\x07\x1b]7501;state=idle:app=astateerror\x1b\\");
    }
}
