# Config keys

Generated from `crates/rip/src/tui/settings.rs` (`ROWS`) and `rip_proto::CONFIG_KEYS`; a test keeps this table in step with the code.
The file is `$RIPPERDOC_HOME/config` (default `~/.local/share/ripperdoc/config`, or under `$XDG_DATA_HOME`): one `key=value` per line, other lines are kept.
The same keys are rows of the TUI Settings (`F2`, or `/settings`), which is the easier way to change one; a value outside the allowed set is ignored (the default applies).
Keys marked *ripd* are read by the daemon (`config.get` / `config.set`); the others are read by this machine's TUI, `rip watch` and `rx`.

| Key | Values | Default | Where | What it does |
|---|---|---|---|---|
| `tools` | collapsed, open | `collapsed` | TUI | Tool call density: Tool calls and subagents: one line each, or in full. Also Ctrl+t in a thread. |
| `anim` | on, off | `on` | TUI | Animated logo: The glitch of the Home logo. RIPPERDOC_NO_ANIM=1 overrides. |
| `color` | auto, truecolor, 256, 16 | `auto` | TUI | Color mode: Fixed themes: auto reads COLORTERM; 256 or 16 if colours are off. |
| `theme` | ripperdoc, terminal, groknight, tokyo-night, gruvbox-dark, catppuccin-mocha, catppuccin-latte, nord, dracula, rose-pine, solarized-dark, solarized-light, one-dark, kanagawa, everforest, cyberpunk | `ripperdoc` | TUI | Theme: Default ripperdoc; terminal uses your terminal's colours. |
| `icons` | unicode, nerd, ascii | `unicode` | TUI | Icons: nerd needs a Nerd Font; ascii for plain terminals. RIP_ICONS overrides. |
| `agent_card` | shown, hidden | `shown` | TUI | Agent card: Card with the agents at the right of a thread. Ctrl+Shift+a, or × on it. |
| `mouse` | on, off | `on` | TUI | Capture mouse: Wheel scrolls the transcript. Off lets you select text freely. Also Ctrl+g. |
| `scroll_lines` | 1-10 | `3` | TUI | Scroll lines: Lines per wheel notch and per arrow press in a thread. |
| `follow_up` | steer, queue | `steer` | TUI | Follow-up while working: Enter while working: steer (into the running turn), or queue. Ctrl+s does the other. |
| `permission_mode` | default, acceptEdits, auto, plan, full-access | `auto` | TUI | Permission mode (new): Mode of new threads (grok: default or full-access); full-access never asks. Shift+Tab on Home too. |
| `agent` | claude, grok | `claude` | TUI | Agent (new threads): Who answers in a new thread. Ctrl+p on Home picks one for this session only. |
| `auto_title` | on, off | `on` | ripd | Auto title: ripd titles a new thread from its first message (a short claude call). |
| `auto_resume` | on, off | `on` | ripd | Resume after limit: A turn that a usage limit stopped is continued by ripd when the limit resets. |
| `snapshots` | on, off | `on` | ripd | Snapshots: ripd snapshots the working tree around each turn, so a turn can be undone. |
| `auto_archive_days` | 0, 1, 3, 7, 14, 30, 90 | `7` | ripd | Auto-archive (days): Finished threads idle this many days leave the resume list (0 = never). |
| `worktree_ttl_days` | 0, 3, 8, 14, 30 | `8` | ripd | Worktree cleanup (days): Worktrees go once merged or idle this long; dirty ones stay (0 = never). |
| `rx_wrap` | on, off | `on` | ripd | Run commands in Rex: Agents run shell commands in Rex panes, via rx. Applies to agents started later. |
| `rx_close_idle_mins` | 0, 5, 10, 15, 30, 60 | `10` | TUI | Close agent windows after: Idle minutes before an agent's Rex window closes (0 = never). |
| `notify` | on, off | `on` | TUI | Notifications: Notify when a thread needs you or ends a turn and the window is unfocused. |
| `notify_sound` | on, off | `on` | TUI | Sound: The Glass sound. Not in Rex: it notifies itself. |
| `notify_needs` | on, off | `on` | TUI | When it needs you: An approval or a question is waiting for an answer. |
| `notify_done` | on, off | `on` | TUI | When a turn ends: The agent finished its turn. |
| `notify_error` | on, off | `on` | TUI | When it fails: The turn ended with an error. |
| `eco` | on, off | `on` | TUI | Eco estimate: Energy estimate (~3 Wh) in the header, where the model is known. |
| `eco_mix` | auto, USA, WOR, POL | `auto` | ripd | Electricity mix: Grid the estimate assumes: the provider's own, USA, world average or Poland. |
| `routine_tz` | an IANA name, e.g. `Europe/Warsaw` | the host's local time | ripd | Time zone of `rip routine add --at` when `--tz` is not given. |

Notes:
- `permission_mode` here is the mode of *new* threads (`full-access` never asks: the agent runs anything). It is `auto` until you save one; a saved `default` keeps asking. Existing threads keep their mode.
- `notify*` keys: Rex already shows its own notifications for `blocked`/`idle`/`error`, so `notify_sound` has no effect there.
- `RIPPERDOC_NO_ANIM=1` and `RIP_ICONS` (environment) override `anim` and `icons`.
- The first line with a key wins when the file is read, so never append a second one. Set a key by hand by replacing its line:
  `f="${RIPPERDOC_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/ripperdoc}/config"; { grep -v '^ *theme *=' "$f" 2>/dev/null; echo theme=cyberpunk; } > "$f.tmp" && mv "$f.tmp" "$f"`
- When it takes effect: ripd's keys (but `rx_wrap`, read when an agent process starts) and `rx_close_idle_mins` are read live; the TUI reads the rest on start (the Settings layer applies them at once).
