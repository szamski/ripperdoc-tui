# Rex

[Rex](https://www.superlogical.com/rex) is a terminal with a scripting API, program status and a mobile client. Ripperdoc works in any terminal; in Rex it does more.

## What Rex adds

- Status and notifications: what each thread is doing, and a system notification when one needs you, finishes or fails, also for threads you are not looking at.
- Resume after a Rex restart: the pane comes back on its thread.
- Long commands in a split (`rx`): servers and watchers run beside the TUI, not inside the agent's turn.
- Command cards and the drawer: a command's output on a card in the thread, its terminal in a split under the TUI.
- A key mode and actions to open, answer and approve threads from the keyboard.
- A session named after the project: a TUI alone in its Rex session names the session and its window after the folder it runs in (never when anything else is in the session, and not for `--host`).

## What the TUI tells Rex

| Escape | What it carries |
| --- | --- |
| OSC 2 | the window title: `project · thread title` |
| OSC 7501 (program status) | `app=` the agent, `title=` `project · thread title` (`host · project · thread title` for another machine), `msg=` what it is doing; state `working`, `blocked` (`kind=permission` or `kind=question`), `done`, `error`, or `idle`; `progress` only where it is known |
| OSC 7577 (program resume) | how to bring the pane back after Rex restarts: `rip [--remote URL] tui --thread ID` in the thread's directory |

Rex turns `blocked`, `done` and `error` into system notifications according to its own settings. That is why the TUI sends no notifications of its own inside Rex.

Who tells you is decided once, so nothing is announced twice. With `RIPPERDOC_NO_NOTIFY=1` (demos, tests, verification runs) nobody does: no status for Rex and no system notification. With a Rex server running, Rex does, on every client, by your notification settings in Rex: the open thread is the status of its TUI, and for all other threads ripd keeps one hidden `rip watch --all-hosts` as a **detached** Rex block, `rip · attention`: it runs but is in no window, so nobody sees it, and a detached block still reports its program status to Rex (checked: `com.superlogical.terminal.program_status` and the `program_status_changed` event carry its records). It hangs in the first session of the user (a session of its own would show in the sidebar; only when Rex has no session at all ripd makes an empty `rip-jobs` for it). A watch that an earlier ripd left in a window of `rip-jobs` is taken out of its window, not started again. It writes a status record per thread (OSC 7501 with an `id`, once per thread and state). The records say what Rex's "needs attention" view needs: an approval is `blocked` with `kind=permission` and `msg` `Approve Bash: cargo test`, an AskUserQuestion is `kind=question` with the question itself as `msg`, a finished turn is `done` with the first sentence of the agent's last answer and how long the turn took (`Fixed the build. · 1m19s`; `Turn finished · 1m19s` when there is no answer text), a failed one `error` with the first line of its error. The title of a record is `project · thread title`, `host · project · thread title` for a thread of another machine, so a notification says where it comes from. There is no `kind=auth`: ripperdoc has no login or token wait. `progress` is set only for the coordinator of an Orchestrate program, from its units (`3/5 units done`, `progress=60`); everywhere else the agent does not know how far it is, so there is none. A thread started by another (a spawned thread, an Orchestrate worker) is a record below its parent's, `<parent>/<child>`, so Rex shows it under the parent; a worker records only when it blocks or fails, and the coordinator carries the progress. When a parent's record goes while something below it still needs you, the parent is set `idle` instead of cleared, because Rex clears the records below a cleared one. A thread that a live TUI shows is skipped by the watch (the TUI leaves a mark in `$RIPPERDOC_HOME/open`), so it never has two records. ripd and the TUI send no `osascript` then; only without Rex do they (ripd for a thread nobody follows, the TUI for a window you are not looking at). A Rex that starts after ripd gets its hidden watch when a background thread first needs it, which is one missed notice. If the user kills the session it hangs in, the watch ends with it and the next background thread starts it again in another. On Home the terminal's own status counts the threads (`2 waiting for you · 1 working`) and is only `working` or `idle`.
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

## Actions (`rip.lua`)

`contrib/rex/rip.lua` adds three actions that work on the thread of the pane you are in (the one `rip tui --thread ID` reported to Rex, on its host): `rip_open` (pick a thread, open it in a split), `rip_send` (send the text you last copied in `rip`, else the end of the pane's screen, to the thread) and `rip_approve` (allow or deny the requests waiting in it, one by one). Add one more line to `init.lua`, then `rex config reload`, and bind keys with `rex.bind`:

```lua
dofile(os.getenv("HOME") .. "/code/ripperdoc-tui/contrib/rex/rip.lua")
rex.bind("cmd+shift+s", "rip_send")
```

It uses the same `RIP_BIN` as the key mode. `rex do rip_send thread=ID text=hello` works from a script.

## The `rx` wrapper

`contrib/rex/rx` is a shell wrapper that agents run their commands through: `rx 'cargo test'`. A short command (`git`, `rg`, `cargo test`, `ls`) runs in `rx` itself, with no Rex. A long one (a dev server, a watcher, `docker compose up`, `tail -f`, anything with `--watch`) or `rx --bg` runs in Rex, in a block created without taking focus: a **split on the right of the rip TUI**, in your own window, so it is part of the work you see (see [Splits](#splits)). Where there is no such TUI it runs in a window of its own in the session `rip-jobs`, never in the session you work in. `rx` prints the output and exits with the command's status. Nothing installs it, so put it on your `PATH` yourself:

```sh
install -m 755 contrib/rex/rx ~/.local/bin/rx   # from a checkout
# or without one:
curl -fsSL https://raw.githubusercontent.com/szamski/ripperdoc-tui/main/contrib/rex/rx -o ~/.local/bin/rx && chmod 755 ~/.local/bin/rx
```

ripd only makes its agents use `rx` when it is at `~/.agents/bin/rx` (see [below](#ripd-makes-agents-use-rx)), so link it there too:

```sh
mkdir -p ~/.agents/bin && ln -s ~/.local/bin/rx ~/.agents/bin/rx
```

The choice is made from the command text, before it starts: a process that has begun cannot move to Rex. A long command the patterns do not know runs locally, up to the agent's own time limit; `RX_REX=1` sends any command to Rex. It needs `rex` and `jq` for the Rex path. When Rex is not available, or no session, window, split or block can be made, it runs the command locally and says so on stderr. Every call to Rex is bounded; only the wait for the command itself can be long, and that is bounded too (`RX_MAX_WAIT`).

The command gets no pager (`GIT_PAGER`, `PAGER`, `MANPAGER`, `GH_PAGER`, `BAT_PAGER`, `AWS_PAGER`) and stdin `/dev/null`, because a Rex window is a terminal and nobody would answer `less` there.

| Variable | Meaning | Default |
| --- | --- | --- |
| `RX_SESSION` | Rex session of the jobs (label or id); never your own. Setting it turns the split off: the jobs go to a window there | `rip-jobs` |
| `RX_REX` / `RX_LOCAL` | `1` forces the command into a Rex window / into `rx` itself | by command |
| `RX_LOG_CAP` | bytes of output kept per job (the last ones) | 1048576 |
| `RX_LOG_DAYS` / `RX_LOG_MAX_KB` | logs older than this many days go; the oldest go while all are over this many KB | 7 / 204800 |
| `RX_APP` | the `app=` reported, i.e. which agent icon Rex shows | `claude-code` |
| `RX_CALL` | id of the agent's tool call, recorded with the job (`rip rx-hook` sets it) | none |
| `RX_MAX_WAIT` | seconds to wait for the command; then `rx` prints what the window shows, says it still runs there and exits 124 (0 = no limit) | 600 |

ripd sets `RIPPERDOC_RX_WINDOW_FILE` (its first line is the thread's title), `RIPPERDOC_RX_SESSION_FILE` and `RIPPERDOC_RX_APP` for its agents. `RIPPERDOC_RX_APP` takes priority over `RX_APP`. `RIPPERDOC_RX_SESSION_FILE` holds the `REX_BLOCK` of the rip client that last wrote to the thread (ripd keeps it per thread): that is the TUI block `rx` puts a split beside, and its id names the state file of that client. `RIPPERDOC_RX_SESSION` (the folder's name) places nothing.

The block is named `COMMAND · THREAD TITLE` (the id when the thread has no title), so Rex says what runs for whom. Its whole scrollback goes to `~/.cache/rx/out/<job>.log` (the last `RX_LOG_CAP` bytes) when the command ends; a command that is not a server then closes its block. A command run in `rx` itself writes the same file, so a card and `[open]` read one place whatever way the command ran. A command `rx` stopped waiting for (status 124, `RX_MAX_WAIT`) or started with `--bg` keeps running in its block and finishes its job by itself.

### Splits

`rx` finds the TUI's block in the first line of `$RIPPERDOC_RX_SESSION_FILE`, asks Rex about it (`rex block inspect`: its session, and that it is in a window; `size`: at least 100 columns, else a phone would be left with half a screen) and starts the job with `rex run -b TUIBLOCK --split right --ratio 40`. One split per thread: while the thread has a block open in its split, the next long command goes below the newest of them (`--split below`), so commands started together, or one after another, share one split. A second thread of the same TUI gets a split of its own. One `rx` at a time looks, makes and records (a lock directory), which is what keeps two parallel commands from making two splits.

- **A server** (what the pattern list calls long, and every `rx --bg`) keeps its block after its command ended too, so its last output can be read, until the agent stops it with `rx --stop LABEL|BLOCK`. `LABEL` is the `--bg` label or the command text; `BLOCK` is the id `--bg` printed. `--stop` closes only blocks that `rx` made for this client (it looks them up in the state file), so an agent cannot close one of your panes, and it says what it did (`rx: stopped web · Fix it (block:...)`). The messages of `rx --bg`, and of a command it stopped waiting for, name the command to stop it with. ripd also says so in the instruction of the MCP server `ripd` and in the note of ACP agents.
- **Any other command** that goes to Rex (`RX_REX=1`) closes its block when it ends, as the window did.
- Without a TUI block that Rex knows (headless, a remote client, ripd on another machine), a TUI narrower than 100 columns, or with `RX_SESSION` set, the job goes to a window of its own in `rip-jobs`, exactly as before, and closes when it ends. A `rip-jobs` that older versions made stays until you `rex kill rip-jobs`; nothing needs it for the split.

### Jobs

Every job is recorded in a state file, one tab-separated line per event, in `~/.cache/rx/jobs-<id of the rip client's block>` (standalone: one file per session):

```
S ID START PID SESSION BLOCK CALL THREAD CWD LABEL COMMAND   a job began
E ID END RC                                                  it ended with status RC
P ID                                                         its Rex block was closed
```

`rip` reads that file and shows each job as a command card in the conversation (see [tui.md](tui.md#command-cards-and-the-drawer)). After a restart `rip` finds its jobs again in that file, asks Rex (events from `rex events --json -s rip-jobs`, one process per TUI, started when a job has a window, with a plain fallback) what became of a job that was still running, and shows the file for one that ended; a window that is gone and has no file says so in one line, not as an error. A card is tied to its job by `CALL`, the id of the tool call that `rip rx-hook` puts in front of the command (`RX_CALL=<id> ~/.agents/bin/rx '...'`). An agent that is not hooked (ACP) runs `rx` itself, and then the command text, the thread and the time decide. The threads of the client, children under their parent, are listed by the thread sidebar inside `rip` (`Ctrl+b`, see [tui.md](tui.md#the-thread-sidebar)), not by a Rex pane.

`rx --bg LABEL 'COMMAND'` starts a long-running command (server, watcher) in a split (or a window of `rip-jobs`) and prints its block id; stop it with `rx --stop LABEL|BLOCK`. It is recorded in the state file like any job (its `E` comes when the command ends, its `P` when it is stopped), so `terminal_list` and `terminal_read` reach it, and it leaves `out/bg.*.log`.

### The drawer

A card of a running command that listens on a port also has `[open :PORT]`: it opens the address in the browser of the Rex client. The port is what Rex says the window listens on (`com.superlogical.terminal.ports` once, then the block's `ports_changed` event, no polling); only where Rex says nothing (no Rex, before its first scan) the address in the command's output is used. `[open]` on a card, or `Ctrl+Shift+t`, puts the job in the drawer: a pane under the TUI, about 35 % of the window. A job that ended shows its output file (`rip view file`); a running one in Rex shows a live view of its window (`rex capture` once a second, only while the drawer is open). A running job that has its split in the window of the TUI has no drawer, because the split already shows it live: `[open]` focuses the split. A job in `rip-jobs` stays there (a Rex block cannot move between sessions) and gets the live view below. There is at most one drawer: opening another job replaces it, and `[close]` / `Ctrl+Shift+t` puts it away. Pop-outs (`Ctrl+Shift+o` diff, `Ctrl+Shift+v` file, `Ctrl+Shift+p` thread, `Ctrl+Shift+l` log, or `/pop`) open in the same drawer, as a pane of their own, and are closed when replaced.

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
- Notifications come from Rex (OSC 7501 records on the server, so every client gets them), so set them up in Rex's settings.
- Approvals and questions are tappable rows.

## `rip watch`: notifications without the TUI

```sh
rip watch                 # threads of this machine (or of --host NAME)
rip watch --all-hosts     # this machine and every saved host
```

`rip watch` follows the thread lists and notifies you when a thread needs you, ends a turn or fails. In Rex it writes a status record per thread (OSC 7501), and Rex shows the notification; outside Rex, with a Rex server running, it stays quiet because the hidden watch does that. Anywhere else it uses a macOS notification (`osascript`). It follows the `notify*` settings, and `RIPPERDOC_NO_NOTIFY=1` silences system notifications.

Keep it in its own Rex tab. The key mode's `w` opens one. Each thread has its own status record there, so several threads can need you at once, and the pane's own status counts them. A turn that ended while a host was unreachable is not announced.

## The icon

Rex draws a window's icon from its built-in agent glyphs, so the status pane only reports `app=`. `docs/assets/glyph-r.svg` (and its `currentColor` variant) is a one-colour mark for multiplexers and anything else that needs one.
