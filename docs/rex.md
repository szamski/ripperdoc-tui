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

`contrib/rex/rx` is a shell wrapper that agents run their commands through: `rx 'cargo test'`. The command runs as a background job: a Rex window of its own (created without taking focus), in the Rex session of your `rip` or, standalone, in the session `rip-jobs`. Nothing opens next to the TUI you look at. `rx` prints the output and exits with the command's status. Nothing installs it, so put it on your `PATH` yourself:

```sh
install -m 755 contrib/rex/rx ~/.local/bin/rx   # from a checkout
# or without one:
curl -fsSL https://raw.githubusercontent.com/szamski/ripperdoc-tui/main/contrib/rex/rx -o ~/.local/bin/rx && chmod 755 ~/.local/bin/rx
```

It needs `rex` and `jq`. When Rex is not available, or no session, window or block can be made, it runs the command locally and says so on stderr. Every call to Rex is bounded; only the wait for the command itself can be long, and that is bounded too (`RX_MAX_WAIT`).

The command gets no pager (`GIT_PAGER`, `PAGER`, `MANPAGER`, `GH_PAGER`, `BAT_PAGER`, `AWS_PAGER`) and stdin `/dev/null`, because a Rex window is a terminal and nobody would answer `less` there.

| Variable | Meaning | Default |
| --- | --- | --- |
| `RX_SESSION` | Rex session of the jobs (label or id) | `rip-jobs` |
| `RX_APP` | the `app=` reported, i.e. which agent icon Rex shows | `claude-code` |
| `RX_CALL` | id of the agent's tool call, recorded with the job (`rip rx-hook` sets it) | none |
| `RX_MAX_WAIT` | seconds to wait for the command; then `rx` prints what the window shows, says it still runs there and exits 124 (0 = no limit) | 600 |

ripd sets `RIPPERDOC_RX_SESSION`, `RIPPERDOC_RX_WINDOW_FILE`, `RIPPERDOC_RX_SESSION_FILE` and `RIPPERDOC_RX_APP` for its agents. These take priority over `RX_SESSION` and `RX_APP`.

Jobs run in the Rex session where your `rip` runs. When `rip` (TUI or CLI) runs in Rex and talks to the ripd on the same machine, `thread.create` and `thread.send` carry the pane's `REX_BLOCK` as `rex`. ripd keeps the last one per thread in `$RIPPERDOC_HOME/rx/<thread>.session`, and `rx` reads that file on every command, so a running agent follows you without a restart. It is never sent to a remote host. Without a client session, or when that pane is gone (you closed `rip`), `rx` uses `RIPPERDOC_RX_SESSION`, else `rip-jobs`.

The session also has a quiet window `rip-jobs`, where a job goes back to when the drawer is done with it (a Rex block can only move inside its session). Finished jobs stay as windows for ten minutes; the next job closes older ones, except the one the drawer shows and a job `rx` stopped waiting for (status 124).

### Jobs

Every job is recorded in a state file, one tab-separated line per event, in `~/.cache/rx/jobs-<id of the rip client's block>` (standalone: one file per session):

```
S ID START PID SESSION BLOCK CALL THREAD CWD LABEL COMMAND   a job began
E ID END RC                                                  it ended with status RC
P ID                                                         its Rex block was closed
```

`rip` reads that file and shows each job as a command card in the conversation (see [tui.md](tui.md#command-cards-and-the-drawer)). A card is tied to its job by `CALL`, the id of the tool call that `rip rx-hook` puts in front of the command (`RX_CALL=<id> ~/.agents/bin/rx '...'`). An agent that is not hooked (ACP) runs `rx` itself, and then the command text, the thread and the time decide. The threads of the client, children under their parent, are listed by the thread sidebar inside `rip` (`Ctrl+b`, see [tui.md](tui.md#the-thread-sidebar)), not by a Rex pane.

`rx --bg LABEL 'COMMAND'` starts a long-running command (server, watcher) in its own window labelled LABEL and prints its block id; stop it with `rex block close -s SESSION BLOCK`. It is not a job: it is not recorded and `rx` never closes it.

### The drawer

`[open]` on a card, or `Alt+t`, puts the job's terminal in the drawer: its Rex block is moved (`rex move`) under the TUI, about 35 % of the window, a real interactive terminal. There is at most one drawer: opening another job replaces it (the first goes back to `rip-jobs`), and `[close]` / `Alt+t` puts it away. Pop-outs (`Alt+o` diff, `Alt+v` file, `Alt+p` thread, `Alt+l` log, or `/pop`) open in the same drawer, as a pane of their own, and are closed when replaced.

| Pop-out | Command |
| --- | --- |
| diff | `rip view diff --thread ID [--turn N]`: all turns, `←→` walk them, read again when the next turn lands (every 5 s while the newest turn is open); `q` closes |
| file | `rip view file PATH[:LINE]`: markdown rendered, other files numbered; read again when the file changes |
| thread | `rip tui --thread ID`, with the pane's agent commands staying in this client's session |
| log | `rip tail ID` |

Without Rex, below 60 columns, with an ad-hoc `--remote` (the pane would have no token) or for a file of another host, nothing opens: the TUI shows the diff, the file or the output of the last turn itself and says why. Outside Rex a card has no `[open]` and shows the tool result when it arrives.

## ripd makes agents use `rx`

Agents do not have to be told to use `rx`: ripd makes them, when `~/.agents/bin/rx` exists and `rx_wrap` is not `off` (Settings → "Run commands in Rex"). The setting is read when an agent process starts; a running agent keeps what it started with.

- **Claude threads:** ripd starts `claude` with `--settings`, an inline JSON that adds a `PreToolUse` hook on `Bash`: the hidden `rip rx-hook`. It reads the call on stdin and returns it with the command replaced by `RX_CALL=<tool call id> ~/.agents/bin/rx '<command>'`, without a `permissionDecision`, so the normal permission check runs on the wrapped command and always-allow rules still match (see [agents-and-permissions.md](agents-and-permissions.md)). Claude merges `--settings` hooks with your own. Left as they are: a command already going through `rx`, a lone `cd` (it would change a pane's directory, not the agent's), a `run_in_background` command (`rx --bg` returns at once with a block id, so Claude would see no output and no end), and everything when `rx` is missing or the hook cannot read its input. Only one `PreToolUse` hook's rewrite of a call wins: a hook of your own that also rewrites Bash commands competes with this one. A side effect of the job window: a plain `cd` or `export` in a wrapped command does not stay for the next command.
- **ACP agents (grok):** every message that is not a slash command starts with a short instruction to run commands through `rx`. Grok has hooks that can rewrite a command, but they are read from your own `~/.grok`, `~/.claude/settings.json` or the project, not from a per-process setting, so ripd does not use them.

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
