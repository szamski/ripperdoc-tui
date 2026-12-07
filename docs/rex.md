# Rex

[Rex](https://www.superlogical.com/rex) is a terminal with a scripting API, program status and a mobile client. Ripperdoc works in any terminal; in Rex it does more.

## What the TUI tells Rex

| Escape | What it carries |
| --- | --- |
| OSC 2 | the window title: the open thread's title |
| OSC 7501 (program status) | `app=` the agent, `title=` the thread, `msg=` what it is doing; state `working`, `blocked` (`kind=permission` or `kind=question`), `done`, `error`, or `idle` |
| OSC 7577 (program resume) | how to bring the pane back after Rex restarts: `rip [--remote URL] tui --thread ID` in the thread's directory |

Rex turns `blocked`, `done` and `error` into system notifications according to its own settings. That is why the TUI sends no notifications of its own inside Rex.
OSC 7577 is only used when Rex passes `OSC7577_TOKEN` to the pane. `rip` removes the token from its environment at startup, and ripd strips it from the agents it starts.

## Key mode

`contrib/rex/ripperdoc.lua` adds a key mode for opening threads from the keyboard. Load it from Rex's `init.lua`, adjusting the path to wherever you cloned the repository:

```lua
dofile(os.getenv("HOME") .. "/code/ripperdoc-tui/contrib/rex/ripperdoc.lua")
```

Then run:

```sh
rex config reload
```

Press `cmd+shift+r` (change `ENTER_KEY` at the top of the file), then one key. The mode ends after that key.

| Key | Action |
| --- | --- |
| `n` / `shift+n` | new thread (`rip`) in a split to the right / in a new tab, in the current pane's directory |
| `t` / `shift+t` | pick a thread (newest first) and open it (`rip tui --thread ID`) in a split / a new tab |
| `w` | `rip watch --all-hosts` in a new tab |
| `esc` | leave the mode |

The script runs `~/.local/bin/rip`, because `rex.exec` has no login `PATH`. Either link `rip` there (wherever your install put it: Homebrew, `~/.cargo/bin`) or set `RIP_BIN` in Rex's environment:

```sh
ln -s "$(command -v rip)" ~/.local/bin/rip
```

The picker reads `rip ls --json`.

## The `rx` wrapper

`contrib/rex/rx` is a shell wrapper that agents run their commands through: `rx 'cargo test'`. The command runs in a pane under the window's status pane. `rx` prints the output and exits with the command's status. Nothing installs it, so put it on your `PATH` yourself:

```sh
install -m 755 contrib/rex/rx ~/.local/bin/rx   # from a checkout
# or without one:
curl -fsSL https://raw.githubusercontent.com/szamski/ripperdoc-tui/main/contrib/rex/rx -o ~/.local/bin/rx && chmod 755 ~/.local/bin/rx
```

It needs `rex` and `jq`. When Rex is not available it runs the command locally and says so on stderr.

| Variable | Meaning | Default |
| --- | --- | --- |
| `RX_SESSION` | Rex session | `ripperdoc` |
| `RX_WINDOW` | window name (wins over ripd's) | the thread title from ripd, else `agent` |
| `RX_APP` | the `app=` reported, i.e. which agent icon Rex shows | `claude-code` |
| `RX_OWNER` | pid whose exit closes the window | the first non-shell parent |

ripd sets `RIPPERDOC_RX_SESSION`, `RIPPERDOC_RX_WINDOW`, `RIPPERDOC_RX_WINDOW_FILE`, `RIPPERDOC_RX_SESSION_FILE` and `RIPPERDOC_RX_APP` for its agents. These take priority over `RX_SESSION` and `RX_APP`, while `RX_WINDOW` beats `RIPPERDOC_RX_WINDOW`.

Agent windows open in the Rex session where your `rip` runs. When `rip` (TUI or CLI) runs in Rex and talks to the ripd on the same machine, `thread.create` and `thread.send` carry the pane's `REX_BLOCK` as `rex`. ripd keeps the last one per thread in `$RIPPERDOC_HOME/rx/<thread>.session`, and `rx` reads that file on every command, so a running agent follows you without a restart. A thread you resume or write to from another pane moves with you. It is never sent to a remote host. Without a client session, or when that pane is gone (you closed `rip`), `rx` uses `RIPPERDOC_RX_SESSION`: the name of the thread's folder.

When the client's pane is known (and `RX_WINDOW` is not set), `rx` opens no windows of its own. The commands of all threads of that client, delegated children included, become panes of the client's window: `rip` stays on the left at full height; on the right a Lineage pane (`rip rx-home --client BLOCK`) sits on top, with the commands stacked below it. At most 3 command panes are open: when a new one needs room, the oldest finished one closes (a running one never does, so with 3 still running the 4th opens anyway). The Lineage pane groups the commands by thread, shows children under their parent with each thread's state, elapsed time and last command, and lasts as long as the client's pane (or `q`), not as long as one agent; `rx_close_idle_mins` does not apply to it. Without ripd it groups by the log alone. `rx --bg` panes stack there too and are never closed by `rx`.

For long-running commands (servers, watchers), `rx --bg LABEL 'COMMAND'` starts the command in a labelled pane and prints its block id.

### Pop-outs

From the TUI (`Alt+o` diff, `Alt+v` file, `Alt+p` thread, `Alt+l` log, or `/pop`) a view opens as a pane of the same right column, below the others. Several transcripts, a diff and a log can be on screen at once. The TUI runs `rx --pop LABEL 'COMMAND'` with its own `$REX_BLOCK` in `RX_CLIENT`, so `rx` keeps the layout, the lock and the state in one place. A pop-out is not one of the 3 command panes, `rx` never closes it, and it goes away when its command exits. `rx --pop` exits 2 without a usable `RX_CLIENT` or without Rex.

| Pane | Command |
| --- | --- |
| diff | `rip view diff --thread ID [--turn N]`: all turns, `←→` walk them, read again when the next turn lands (every 5 s while the newest turn is open); `q` closes |
| file | `rip view file PATH[:LINE]`: markdown rendered, other files numbered; read again when the file changes |
| thread | `rip tui --thread ID`, with the pane's agent commands staying in this client's column |
| log | `rip tail ID` |

The TUI finds the `rx` that knows `--pop` among `$RIPPERDOC_RX`, `~/.agents/bin/rx`, `~/.local/bin/rx` and the `PATH` (the script carries the marker `rx-pop-v1`). Without Rex, with an older `rx`, below 60 columns, with an ad-hoc `--remote` (the pane would have no token) or for a file of another host, it shows the diff, the file or the output of the last turn inside the TUI and says why. A thread of a saved host pops out with `--host NAME`. `RIPPERDOC_HOME` is passed on to the pane. The Lineage pane does not list pop-outs; they are not commands and not counted.

## ripd makes agents use `rx`

Agents do not have to be told to use `rx`: ripd makes them, when `~/.agents/bin/rx` exists and `rx_wrap` is not `off` (Settings → "Run commands in Rex"). The setting is read when an agent process starts; a running agent keeps what it started with.

- **Claude threads:** ripd starts `claude` with `--settings`, an inline JSON that adds a `PreToolUse` hook on `Bash`: the hidden `rip rx-hook`. It reads the call on stdin and returns it with the command replaced by `~/.agents/bin/rx '<command>'`, without a `permissionDecision`, so the normal permission check runs on the wrapped command and always-allow rules still match (see [agents-and-permissions.md](agents-and-permissions.md)). Claude merges `--settings` hooks with your own. Left as they are: a command already going through `rx`, a lone `cd` (it would change a pane's directory, not the agent's), a `run_in_background` command (`rx --bg` returns at once with a block id, so Claude would see no output and no end), and everything when `rx` is missing or the hook cannot read its input. Only one `PreToolUse` hook's rewrite of a call wins: a hook of your own that also rewrites Bash commands competes with this one. A side effect of the pane: a plain `cd` or `export` in a wrapped command does not stay for the next command.
- **ACP agents (grok):** every message that is not a slash command starts with a short instruction to run commands through `rx`. Grok has hooks that can rewrite a command, but they are read from your own `~/.grok`, `~/.claude/settings.json` or the project, not from a per-process setting, so ripd does not use them.

## The status pane (`rip rx-home`)

Each `rx` window has a home pane, `rip rx-home`, which `rx` starts for you. It shows:

- a state chip: `● RUNNING`, `✕ LAST CMD FAILED`, `○ IDLE` or `■ DONE`;
- what is running now, with its directory and elapsed time;
- for a failed command, its exit code and last output line;
- the command history, newest first, with human-readable labels.

The pane closes its window:

- `rx_close_idle_mins` minutes after the last command (Settings → "Close agent windows after": 0, 5, 10, 15, 30 or 60; default 10; 0 = never). Open panes pick up changes, because the setting is read on every tick;
- 15 seconds after the owner process exits;
- immediately when you press `q`.

Colours follow the terminal's palette, or the brand colours with `theme=cyberpunk`.

## Rex mobile

The TUI is designed for a phone at about 45 columns. See [tui.md](tui.md#on-a-phone-about-45-columns) for tips. Rex-specific points:

- Rex mobile has no file picker for terminals. Use `rex cp FILE :dir/` from a computer with the Rex CLI, then attach the host path with `/attach`. `rex open FILE` goes the other way.
- Notifications come from Rex (OSC 7501), so set them up in Rex's settings.
- Approvals and questions are tappable rows.

## `rip watch`: notifications without the TUI

```sh
rip watch                 # threads of this machine (or of --host NAME)
rip watch --all-hosts     # this machine and every saved host
```

`rip watch` follows the thread lists and notifies you when a thread needs you, ends a turn or fails. In Rex it sets its own pane's status (OSC 7501), and Rex shows the notification. Anywhere else it uses a macOS notification (`osascript`). It follows the `notify*` settings, and `RIPPERDOC_NO_NOTIFY=1` silences system notifications.

Keep it in its own Rex tab. The key mode's `w` opens one. A pane has only one status, so if several threads need you at once, only the last one shows. A turn that ended while a host was unreachable is not announced.

## The icon

Rex draws a window's icon from its built-in agent glyphs, so the status pane only reports `app=`. `docs/assets/glyph-r.svg` (and its `currentColor` variant) is a one-colour mark for multiplexers and anything else that needs one.
