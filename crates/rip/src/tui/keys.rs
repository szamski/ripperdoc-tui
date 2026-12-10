//! The keys and commands in one place: the footer, `/help` and the slash popup all read these
//! tables, so what is shown is what the key handler does. `Bind` is a key (the long sentence is
//! for `/help`, the short one for the footer), `CMDS` the commands the TUI handles itself.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Where the prompt is, as far as the keys go; the footer shows the keys of one of these.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Ctx {
    Home,
    /// A thread that waits for a message.
    Idle,
    /// A thread in a turn.
    Busy,
    /// An approval waits: digits and arrows answer.
    Approval,
    /// A question card owns the keyboard.
    Ask,
    /// The completion list is open.
    Popup,
    /// The rule of "always allow" waits for a yes.
    Always,
    /// The prompt takes the reason of a deny.
    Reason,
    /// The thread picker layer.
    Picker,
    /// The T3 import layer.
    Import,
}

/// What decides the context: the same facts the key handler looks at, in the order it looks.
#[derive(Clone, Copy, Default)]
pub(super) struct Facts {
    pub home: bool,
    pub popup: bool,
    pub always: bool,
    pub reason: bool,
    pub asking: bool,
    pub pending: bool,
    pub busy: bool,
}

impl Facts {
    pub fn ctx(self) -> Ctx {
        match self {
            Facts { always: true, .. } => Ctx::Always,
            Facts { reason: true, .. } => Ctx::Reason,
            Facts { asking: true, .. } => Ctx::Ask,
            Facts { popup: true, .. } => Ctx::Popup,
            Facts { home: true, .. } => Ctx::Home,
            Facts { pending: true, .. } => Ctx::Approval,
            Facts { busy: true, .. } => Ctx::Busy,
            _ => Ctx::Idle,
        }
    }
}

/// Facts that change a word of the footer.
#[derive(Clone, Copy, Default)]
pub(super) struct Flags {
    pub claude: bool,
    /// The tool calls are open (Ctrl+t then folds them), else folded (it opens them).
    pub tools: bool,
    /// Enter steers a working thread instead of queueing (Settings).
    pub steer: bool,
    /// More than one request waits.
    pub many: bool,
    /// Esc from the prompt selects the last block (empty prompt, nothing selected), else it is Home.
    pub browse: bool,
}

/// `id`, key, footer word, `/help` sentence.
pub(super) struct Bind(
    pub &'static str,
    pub &'static str,
    pub &'static str,
    pub &'static str,
);

pub(super) const SECTIONS: &[(&str, &[Bind])] = &[
    (
        "Conversation",
        &[
            Bind(
                "send",
                "Enter",
                "send",
                "send; in a turn it steers (the agent takes it after its current step), or queues: Settings",
            ),
            Bind(
                "newline",
                "Shift+Enter",
                "newline",
                "new line (also Alt+Enter, Ctrl+j)",
            ),
            Bind(
                "clear",
                "Ctrl+c",
                "clear",
                "clear the prompt (Ctrl+z brings it back); empty: stop a turn, twice quit",
            ),
            Bind("undo", "Ctrl+z", "undo", "undo the last edit of the prompt"),
            Bind(
                "yank",
                "Ctrl+y",
                "yank",
                "paste what Ctrl+w, Ctrl+u or Ctrl+k cut last",
            ),
            Bind(
                "history",
                "Ctrl+Shift+h",
                "history",
                "find one of your earlier messages and put it in the prompt (/history)",
            ),
            Bind(
                "move",
                "Alt+← →",
                "word",
                "a word at a time; Ctrl+a / Ctrl+e: line start / end",
            ),
            Bind(
                "cut",
                "Ctrl+w u k",
                "cut",
                "cut a word, to the line start, to the line end",
            ),
            Bind(
                "paste",
                "Ctrl+v",
                "paste",
                "an image or the text from the clipboard",
            ),
            Bind(
                "unqueue",
                "Ctrl+x",
                "unqueue",
                "remove the last chip, or take the last queued message back",
            ),
            Bind(
                "edit",
                "Ctrl+Shift+e",
                "edit",
                "write the prompt in $VISUAL / $EDITOR (/edit)",
            ),
            Bind(
                "steer",
                "Ctrl+s",
                "steer",
                "in a turn, the follow-up Enter does not do: queue it (or steer, when Settings make Enter queue)",
            ),
            Bind(
                "stop",
                "Esc Esc",
                "stop",
                "stop the turn (the second Esc within 0.8 s)",
            ),
            Bind(
                "output",
                "click",
                "output",
                "a tool line opens the full output of its turn (/output); [Copy] copies a code block; [esc] stop stops the turn",
            ),
            Bind(
                "select",
                "drag",
                "copy",
                "select text and copy it (Esc or a click lets go; Ctrl+g off: the terminal selects)",
            ),
        ],
    ),
    (
        "Completion",
        &[
            Bind(
                "popup_accept",
                "Tab",
                "accept",
                "complete the word: / commands, $ skills, @ files",
            ),
            Bind("popup_move", "↑↓", "pick", "move in the list"),
            Bind("popup_close", "Esc", "close", "close the list"),
        ],
    ),
    (
        "Navigation",
        &[
            Bind(
                "home",
                "Esc",
                "home",
                "back to Home (from the conversation, or with text in the prompt)",
            ),
            Bind(
                "esc_browse",
                "Esc",
                "browse",
                "empty prompt: give the keys to the conversation (the last block, like ↑); Esc again is Home",
            ),
            Bind(
                "scroll",
                "PgUp PgDn",
                "scroll",
                "the transcript (also Alt+↑ ↓ and the wheel)",
            ),
            Bind(
                "half",
                "Ctrl+u d",
                "half",
                "half a page up, down (empty prompt)",
            ),
            Bind("bottom", "Ctrl+e", "bottom", "the end of the transcript"),
            Bind(
                "blocks",
                "↑↓",
                "browse",
                "the previous, next block of the conversation: a message, a thought, a tool group (empty prompt, or a block selected; also [ ] and Ctrl+↑ ↓). Down past the last one, a click on the prompt or typing is back in the prompt; with text on several rows ↑↓ move in it",
            ),
            Bind(
                "fold",
                "Enter",
                "fold",
                "open or close the selected block: a thought, a tool group, a command card (empty prompt). A click selects a block and frames it, a double click opens it",
            ),
            Bind(
                "tools",
                "Ctrl+t",
                "tools",
                "expand or fold all tool calls and subagents (Settings: Tool call density)",
            ),
        ],
    ),
    (
        "Threads",
        &[
            Bind("threads", "Ctrl+r", "threads", "pick a thread"),
            Bind("new", "Ctrl+n", "new", "a new thread"),
            Bind(
                "next",
                "Ctrl+Shift+n",
                "next",
                "the next thread that needs you (/next)",
            ),
            Bind(
                "orch",
                "Ctrl+o",
                "orchestrate",
                "Orchestrate: start a program or watch one (/orchestrate)",
            ),
            Bind(
                "sidebar",
                "Ctrl+b",
                "sidebar",
                "the thread sidebar: show it (↑↓ Enter open a thread, Esc back to the prompt) or hide it",
            ),
            Bind(
                "panel",
                "Ctrl+Shift+a",
                "agents",
                "the card at the right of a thread (wide terminals): host, branch, changes, agents; Ctrl+Shift+a again moves the keys to it (↑↓ Enter opens an agent live, Esc back), once more hides it (× on the card too; Settings has it as Agent card)",
            ),
        ],
    ),
    (
        "Panes",
        &[
            Bind(
                "diff",
                "F3",
                "diff",
                "what the thread changed, per turn: ←→ turns, u puts a turn back (/diff, /undo)",
            ),
            Bind(
                "pop_diff",
                "Ctrl+Shift+o",
                "pop out",
                "the diff, live, in the drawer under this TUI (/pop diff)",
            ),
            Bind(
                "pop_file",
                "Ctrl+Shift+v",
                "view file",
                "the file of the last tool call, live, in the drawer (/pop file PATH[:LINE])",
            ),
            Bind(
                "pop_thread",
                "Ctrl+Shift+p",
                "pop thread",
                "this thread in the drawer (/pop thread)",
            ),
            Bind(
                "pop_log",
                "Ctrl+Shift+l",
                "pop log",
                "rip tail of this thread in the drawer (/pop log)",
            ),
            Bind(
                "drawer",
                "Ctrl+Shift+t",
                "drawer",
                "the terminal of a command card in the drawer, or put it away (the card's [open]); a card of a server also has [open :PORT]: its address in the browser",
            ),
        ],
    ),
    (
        "Settings",
        &[
            Bind(
                "mode",
                "Shift+Tab",
                "mode",
                "the next permission mode; a click on it, or /mode, lists them all",
            ),
            Bind("agent", "Ctrl+p", "agent", "agent, model and effort"),
            Bind(
                "settings",
                "F2",
                "settings",
                "Settings: theme, colours, cleanup (/settings)",
            ),
            Bind(
                "mouse",
                "Ctrl+g",
                "mouse",
                "wheel and touch scrolling on or off (also in Settings: Capture mouse)",
            ),
            Bind("help", "?", "help", "this list (on an empty prompt)"),
            Bind(
                "quit",
                "Ctrl+q",
                "quit",
                "leave at once (Ctrl+c twice does too)",
            ),
        ],
    ),
    (
        "Approval",
        &[
            Bind(
                "appr_answer",
                "1-4",
                "answer",
                "Claude: allow once, always allow, deny, deny with a reason",
            ),
            Bind(
                "appr_answer2",
                "1-2",
                "answer",
                "other agents: allow once, deny",
            ),
            Bind(
                "appr_move",
                "↑↓ ←→ Enter",
                "choose",
                "move to an option and answer it",
            ),
            Bind(
                "appr_pick",
                "[ ]",
                "pick",
                "another request, when several wait",
            ),
            Bind(
                "appr_why",
                "letter",
                "reason",
                "typing starts the reason of a deny; a letter never answers",
            ),
            Bind(
                "always_yes",
                "y",
                "save",
                "save the rule of \"always allow\"",
            ),
            Bind(
                "cancel",
                "Esc",
                "cancel",
                "back out of the rule or the reason",
            ),
            Bind(
                "reason_send",
                "Enter",
                "send",
                "send the reason with the deny",
            ),
        ],
    ),
    (
        "Question",
        &[
            Bind("ask_move", "↑↓", "move", "between the options"),
            Bind("ask_pick", "1-9", "pick", "an option"),
            Bind("ask_next", "Enter", "next", "the next question, then send"),
            Bind("ask_skip", "Esc Esc", "skip", "skip the question"),
        ],
    ),
    (
        "Home",
        &[
            Bind("menu", "↑↓ Enter", "menu", "the menu above the prompt"),
            Bind(
                "home_mode",
                "Shift+Tab",
                "mode",
                "the permission mode of the next thread (a click lists them)",
            ),
            Bind(
                "home_agent",
                "Ctrl+p",
                "agent",
                "agent, model, folder (and host) of the next thread",
            ),
            Bind(
                "home_chips",
                "Tab",
                "where",
                "empty prompt: the chips above it, where the next thread goes (machine, folder, branch): ←→ move, Enter or ↓ opens one, Esc back; a click works too. In a popover: Enter picks, c on a branch checks it out (clean tree only)",
            ),
            Bind(
                "home_orch",
                "Ctrl+o",
                "orchestrate",
                "Orchestrate: start a program or watch one (/orchestrate)",
            ),
            Bind(
                "home_import",
                "Ctrl+Shift+i",
                "import",
                "import T3 Code threads (/import)",
            ),
            Bind(
                "home_settings",
                "F2",
                "settings",
                "Settings: theme, colours, cleanup (/settings)",
            ),
        ],
    ),
    (
        "Thread picker",
        &[
            Bind("pick_open", "Enter", "open", "open the selected thread"),
            Bind(
                "pick_move",
                "↑↓",
                "select",
                "move in the list; typing filters it",
            ),
            Bind("pick_close", "Esc", "close", "close the list"),
            Bind(
                "pick_machines",
                "Tab",
                "machines",
                "filter by machine: all, this one, each saved host (a click on the chip does too)",
            ),
            Bind(
                "pick_archived",
                "Ctrl+l",
                "archived",
                "show or hide archived threads",
            ),
            Bind(
                "pick_archive",
                "Ctrl+a",
                "archive",
                "archive or unarchive the selected thread",
            ),
            Bind(
                "pick_delete",
                "Ctrl+d",
                "delete",
                "delete the selected thread (asks y first)",
            ),
        ],
    ),
    (
        "T3 import",
        &[
            Bind(
                "imp_go",
                "Enter",
                "import",
                "import the marked threads and open the first",
            ),
            Bind(
                "imp_mark",
                "Space",
                "mark",
                "mark or unmark the selected thread",
            ),
            Bind("imp_all", "a", "all", "mark every thread"),
            Bind("imp_close", "Esc", "close", "close the list"),
        ],
    ),
];

/// The letter of a Ctrl+Shift+letter key, lowercase. Alt+letter is the Polish letters on a Mac
/// (Option), so the letter shortcuts are Ctrl+Shift. With the kitty flag rip pushes the terminal
/// sends `CSI 104;6u` and crossterm gives `Char('h')` + CONTROL|SHIFT; the other forms (an
/// uppercase char, the shift bit already folded into it) are taken too. The plain Ctrl handlers
/// (`Ctrl+n`, `Ctrl+p` ...) must not see this key, so it is looked at before them.
pub(super) fn ctrl_shift(k: KeyEvent) -> Option<char> {
    let KeyCode::Char(c) = k.code else {
        return None;
    };
    let m = k.modifiers;
    (c.is_ascii_alphabetic()
        && m.contains(KeyModifiers::CONTROL)
        && !m.contains(KeyModifiers::ALT)
        && (m.contains(KeyModifiers::SHIFT) || c.is_ascii_uppercase()))
    .then(|| c.to_ascii_lowercase())
}

/// The key of `id`, as the footer, `/help` and the menus write it.
pub(super) fn key(id: &str) -> &'static str {
    find(id).1
}

fn find(id: &str) -> &'static Bind {
    SECTIONS
        .iter()
        .flat_map(|(_, b)| b.iter())
        .find(|b| b.0 == id)
        .unwrap_or_else(|| panic!("no key {id}"))
}

/// The ids of the footer of `ctx`, most important first (the caller cuts what does not fit).
pub(super) fn footer_ids(ctx: Ctx, f: Flags) -> &'static [&'static str] {
    match ctx {
        Ctx::Picker => &[
            "pick_open",
            "pick_close",
            "pick_move",
            "pick_machines",
            "pick_archived",
            "pick_archive",
            "pick_delete",
        ],
        Ctx::Import => &["imp_go", "imp_close", "imp_mark", "imp_all"],
        Ctx::Popup => &["popup_accept", "popup_move", "popup_close"],
        Ctx::Always => &["always_yes", "cancel"],
        Ctx::Reason => &["reason_send", "cancel"],
        Ctx::Ask => &["ask_move", "ask_pick", "ask_next", "ask_skip"],
        // Claude offers four answers, the other agents two: the digits say how many.
        Ctx::Approval if f.many && f.claude => &["appr_answer", "appr_move", "appr_pick", "quit"],
        Ctx::Approval if f.many => &["appr_answer2", "appr_move", "appr_pick", "quit"],
        Ctx::Approval if f.claude => &["appr_answer", "appr_move", "quit"],
        Ctx::Approval => &["appr_answer2", "appr_move", "quit"],
        // Enter first, then Ctrl+s: the other follow-up.
        // The sidebar's hint is last, so a narrow footer drops it before the others.
        Ctx::Busy if f.claude => &[
            "stop", "send", "steer", "tools", "mode", "help", "quit", "sidebar", "panel", "drawer",
        ],
        Ctx::Busy => &[
            "stop", "send", "steer", "tools", "help", "quit", "sidebar", "panel", "drawer",
        ],
        Ctx::Idle if f.claude && f.browse => &[
            "esc_browse",
            "help",
            "blocks",
            "tools",
            "mode",
            "threads",
            "history",
            "quit",
            "sidebar",
            "panel",
            "drawer",
        ],
        Ctx::Idle if f.browse => &[
            "esc_browse",
            "help",
            "blocks",
            "tools",
            "threads",
            "history",
            "quit",
            "sidebar",
            "panel",
            "drawer",
        ],
        Ctx::Idle if f.claude => &[
            "home", "help", "blocks", "tools", "mode", "threads", "history", "quit", "sidebar",
            "panel", "drawer",
        ],
        Ctx::Idle => &[
            "home", "help", "blocks", "tools", "threads", "history", "quit", "sidebar", "panel",
            "drawer",
        ],
        Ctx::Home if f.claude => &[
            "home_mode",
            "home_chips",
            "home_agent",
            "help",
            "home_import",
            "home_orch",
            "quit",
            "sidebar",
        ],
        Ctx::Home => &[
            "home_chips",
            "home_agent",
            "help",
            "home_import",
            "home_orch",
            "quit",
            "sidebar",
        ],
    }
}

/// The footer of `ctx`: key and word of each id of `footer_ids`.
pub(super) fn footer(ctx: Ctx, f: Flags) -> Vec<(&'static str, &'static str)> {
    footer_ids(ctx, f)
        .iter()
        .map(|id| {
            let b = find(id);
            let word = match *id {
                "send" if f.steer && ctx == Ctx::Busy => "steer",
                "send" if ctx == Ctx::Busy => "queue",
                // Ctrl+s does what Enter does not.
                "steer" if f.steer => "queue",
                // The word says what the key does now, not what it is.
                "tools" if f.tools => "fold tools",
                "tools" => "expand tools",
                _ => b.2,
            };
            (b.1, word)
        })
        .collect()
}

/// A command of the TUI itself, typed as `/name`: arguments, what it does, thread only.
pub(super) struct Cmd(
    pub &'static str,
    pub &'static str,
    pub &'static str,
    pub bool,
);

pub(super) const CMDS: &[Cmd] = &[
    Cmd("attach", "PATH", "attach an image or a file", false),
    Cmd(
        "settings",
        "",
        "open the settings: theme, colours, cleanup, … (F2)",
        false,
    ),
    Cmd("help", "", "keys and commands (also ?)", false),
    Cmd("new", "", "a new thread (Ctrl+n)", false),
    Cmd("resume", "", "pick a thread (Ctrl+r)", false),
    Cmd("home", "", "back to Home (Esc)", true),
    Cmd(
        "next",
        "",
        "the next thread that needs you (Ctrl+Shift+n)",
        false,
    ),
    Cmd("model", "", "agent, model and effort (Ctrl+p)", false),
    Cmd(
        "branch",
        "",
        "switch the branch of this folder, or start a thread in a worktree of one",
        false,
    ),
    Cmd(
        "mode",
        "",
        "pick the permission mode (Shift+Tab: the next one)",
        false,
    ),
    Cmd("tools", "", "expand or fold the tool calls (Ctrl+t)", true),
    Cmd(
        "history",
        "",
        "find an earlier message and reuse it (Ctrl+Shift+h)",
        false,
    ),
    Cmd(
        "output",
        "",
        "the full output of the tools of the last turn",
        true,
    ),
    Cmd(
        "steer",
        "TEXT",
        "send TEXT now, cutting the turn short",
        true,
    ),
    Cmd(
        "queue",
        "clear",
        "the queued messages; clear drops them",
        true,
    ),
    Cmd("diff", "", "what the thread changed, per turn (F3)", true),
    Cmd(
        "image",
        "",
        "the last image of the thread, full screen (F4)",
        true,
    ),
    Cmd(
        "undo",
        "",
        "the diff view on the last turn; u puts it back",
        true,
    ),
    Cmd(
        "pop",
        "diff | file PATH | thread | log",
        "show it in the drawer under the TUI (Ctrl+Shift+o v p l)",
        true,
    ),
    Cmd("fork", "TURN", "a new thread from this conversation", true),
    Cmd("search", "TEXT", "find a message in all threads", false),
    Cmd("copy", "", "copy the last reply to the clipboard", true),
    Cmd(
        "claude",
        "",
        "copy the command that continues this thread in Claude Code",
        true,
    ),
    Cmd("usage", "", "what this thread used, and the limits", false),
    Cmd(
        "edit",
        "",
        "write a prompt in $VISUAL / $EDITOR (Ctrl+Shift+e)",
        false,
    ),
    Cmd(
        "orchestrate",
        "",
        "start or watch a program (Ctrl+o)",
        false,
    ),
    Cmd("import", "", "import T3 Code threads", false),
    Cmd(
        "mouse",
        "",
        "wheel and touch scrolling on or off (Ctrl+g)",
        false,
    ),
    Cmd("quit", "", "leave (Ctrl+q)", false),
];

pub(super) fn command(name: &str) -> Option<&'static Cmd> {
    CMDS.iter().find(|c| c.0 == name)
}

/// What `/help` lists: (group, key, what), every key of the table by section, then the commands.
/// The footer reads the same table, so the two cannot disagree.
pub(super) fn help_rows() -> Vec<(&'static str, String, String)> {
    let mut out = vec![];
    for (title, binds) in SECTIONS {
        for Bind(_, key, _, what) in *binds {
            out.push((*title, key.to_string(), what.to_string()));
        }
    }
    for Cmd(name, arg, what, thread) in CMDS {
        let head = if arg.is_empty() {
            format!("/{name}")
        } else {
            format!("/{name} {arg}")
        };
        let only = if *thread { " (in a thread)" } else { "" };
        out.push(("Commands", head, format!("{what}{only}")));
    }
    out
}

/// `help_rows` as plain text (the tests read it).
#[cfg(test)]
pub(super) fn help_text() -> String {
    let mut out = String::new();
    for (group, key, what) in help_rows() {
        out.push_str(&format!("{group}  {key}  {what}\n"));
    }
    out
}
