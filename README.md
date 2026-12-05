<img src="assets/icon.svg" width="64" height="64" alt="">

# Ripperdoc_TUI

Created in [T3 Code](https://t3.codes).

## One daemon per home

ripd holds an exclusive lock on `$RIPPERDOC_HOME/ripd.lock` for its whole life; a second `ripd` on the same home exits with
an error before it touches the socket. `rip` starts a missing daemon detached (own session, output in `ripd.log`), so clients
that start together end up on one ripd. The TUI (see below) follows the thread list (`threads.subscribe`) and the open
thread's transcript over streams; after a ripd restart it shows "disconnected", reconnects with backoff (never starting a daemon itself) and
resumes from the last event it has. Several approvals can wait in one thread: pick one with `[` / `]` or the arrows, answer
with `a` / `d`. A coordinator thread's first message is a preamble from ripd (its tools, the bookkeeping duties and the
program's standing orders); a Failed coordinator is woken by new inbox entries like an idle one.

## TUI

`rip` without arguments opens a one-column TUI that works from 40 columns x 20 rows (phone terminals): **Home** (animated
logo, menu, prompt), a full-screen **thread view** and full-screen overlays. A prompt typed on Home + Enter starts a thread
in the current directory with the current provider (`ctrl+p` switches claude/grok) and opens it. The prompt takes several
lines (`shift+enter` where the terminal supports the kitty keyboard protocol, which the TUI switches on, else `alt+enter`;
`ctrl+j` always; Enter sends; it grows to 6 rows) and bracketed paste, so a
pasted block stays one message. The picker (`ctrl+r`) shows every thread with its title (the first prompt, or the T3 title of
an import) and how long ago it last did anything.

| Where | Keys |
| --- | --- |
| everywhere | `ctrl+n` new thread, `ctrl+r` resume picker, `ctrl+o` Orchestrate form, `ctrl+t` import from T3 Code (in a thread: tools open/collapsed, see below), `ctrl+q` quit (agents keep running; `ctrl+c` quits too, except while the agent works, see below), `ctrl+g` mouse capture on/off, `F2` (or `/settings` + Enter in the prompt) Settings |
| Home | arrows + Enter pick a menu entry, `ctrl+p` provider, `shift+tab` permission mode, `esc` clears the prompt and chips |
| prompt | `shift+tab` permission mode, `/attach PATH`, `ctrl+v` paste a clipboard image (macOS), `ctrl+x` remove the last chip |
| prompt, completion popup | `/` command, `$` skill, `@` file: `↑↓` or `ctrl+p`/`ctrl+n` move (the popup owns them while it is open), Tab or Enter accepts, `esc` closes it (and is not the first half of `esc` `esc`) |
| thread | `ctrl+p` agent, model and effort of the thread, `esc` Home, `[` `]` or arrows pick a pending approval, `a` allow, `d` deny (only while the prompt is empty) |
| thread, scroll | arrows scroll 3 lines while the prompt is empty (`alt+↑/↓` always), PgUp/PgDn a page, `ctrl+u`/`ctrl+d` half a page, `End` or `ctrl+e` back to the tail; the wheel (and a finger drag, where the terminal turns it into the wheel) scrolls 3 lines per notch, in the overlays too |
| thread, agent working | Enter queues the message, `ctrl+s` steers, `esc` `esc` or `ctrl+c` stops the turn, `ctrl+x` on an empty prompt takes the last queued message back, `/queue clear` all of them |
| picker | type to filter, arrows, Enter opens |
| import | space marks, `a` marks all, Enter imports the marked threads (or the one under the cursor) and opens the first |

The logo is one data table (`GLYPHS` in `crates/rip/src/tui/logo.rs`, a 4-row face with cut corners and a circuit trace under
it) in four sizes: `RIPPERDOC` on one line (76 columns, 18 rows or more), `RIPPER` over `DOC` (39 columns, 22 rows), a spaced one-line
title (23 columns) and plain text. Swapping the font means replacing the table.

Clicks (with mouse capture on): a home menu row, a row of the picker or the import list (import: marks it, or opens one
already imported), a tool-group (`◈`), opened tool-call (`⏺`) or subagent (`⧉`) line (folds or opens all of them, like `ctrl+t`),
the `claude · model · mode` caption in the prompt's border (the mode: next permission mode; the rest: the agent layer, in a thread), the `✓ allow` / `✕ deny` buttons and a row of
the approval list, the prompt (in a thread: back to the tail), and in Settings the `[×]` (closes) and a row (selects it). The areas
are recorded while drawing (`App::hits`), so a click always means what the last frame showed.

Scrolling: the view stays where it is while news arrives (the offset follows the tail), and a row above the prompt says how
much came in: `↓ 12 new · ctrl+e`. Mouse capture is on by default; the price is that selecting text needs shift (option on macOS),
so `ctrl+g` turns it off (the footer shows `mouse:on|off`) and keeps the choice as `mouse=off` in `$RIPPERDOC_HOME/config`. The
prompt has no cursor, so with text in it plain arrows do nothing; `alt+↑/↓` scroll anyway.

`RIPPERDOC_NO_ANIM=1` freezes the logo (static gradient, no glitch). The logo is drawn in 24-bit colour when `COLORTERM` says
`truecolor`/`24bit`, else with the 256-colour palette. Home animates (~20 fps); the thread view, the picker and Home spin
(~10 fps) only while a thread runs, and every screen is redrawn on events only when nothing runs.

### Live activity and markdown

Enter shows the message and a `⠋ Thinking… 12s   [stop]` line above the prompt at once, before the call is made; the line follows
what ripd reports (`Thinking…`, `Writing…`, `Running cargo test…`, `Waiting for approval…`); the Rex status `msg` (below) says the same
words (`App::doing_now`). Streamed text is drawn at the bottom
of the transcript and replaced by the stored message when it arrives. Agent text is rendered as markdown (headings,
emphasis, code, highlighted fenced code with a `↩` wrap marker, nested lists, quotes, links, tables as aligned columns or
`header: value` records when they do not fit); user messages sit behind a `▌` bar, tool calls are one dim line with the
result cut to its first line (`(+N lines)`).

ripd carries this on two ephemeral notifications that are never stored in SQLite: `delta` `{thread, kind: text|thinking|tool_input,
text}` (no `seq`; a subscriber connected mid-turn sees deltas only from then on) and `activity` `{thread, activity: {status,
detail, since, now} | null}` (sent after the replay by `events.subscribe` and in `threads.subscribe`, for running threads).
Claude runs with `--include-partial-messages`; ACP chunks become deltas and ripd stores one `agent_text` when the block ends.

### Queue, steer and interrupt

`thread.send {thread, text, attachments, mode}` takes `mode`: `auto` (default: queue when the thread is in a turn, else start one),
`queue` (always behind the thread's queue) or `steer`; it answers `{queued: bool}`. The queue is a SQLite table per thread (the one a
reload drains into), so it survives a restart of ripd; messages and their attachments go out one per turn, each when the previous
turn went idle. `queue.list {thread}`, `queue.remove {thread, id? | all?}` (neither: the last one) and `queue.resume {thread}` answer
`{items: [{id, text, attachments}], paused}`; `events.subscribe` starts with a `queue` notification `{thread, queue}` and sends
another on every change. In the TUI the queue shows above the prompt: `⏳ queued (2): first words… · ctrl+x`.

`thread.interrupt {thread}` stops the turn in flight: Claude gets a `control_request` `interrupt` (the process lives on and the
next message uses it), ACP gets `session/cancel` (pending permission requests are answered `cancelled`). The thread goes Idle
with an `info` event `interrupted` (no error), and its queue is **held**: the TUI says `queue paused — Enter to resume` (Enter on
the empty prompt calls `queue.resume`; any message the user sends starts again too). A failed turn holds the queue the same way.

Steer cuts the turn short and sends the message at once, stored as a `user_msg` with `steer: true` (drawn with `↪`). Claude's
stream-json does not steer: a user message written during a turn is queued by the CLI and run as a separate turn after it
(verified live with claude 2.1.x), so steer is an interrupt followed by the message, with the thread staying `running`. ACP steer
is `session/cancel` and a new `session/prompt`.

## Permission mode, agent, model and effort

`shift+tab` walks `default` -> `acceptEdits` -> `auto` -> `plan` -> `full-access`. `full-access` is the mode where nothing is
asked (the one T3 Code calls full access): Claude gets `--permission-mode bypassPermissions`, a grok (ACP) thread gets
`--always-approve` (`grok agent --always-approve stdio`) and ripd also answers every `session/request_permission` itself.
It is shown in the error colour, and it is the last thing to give way when the caption does not fit. A grok thread has two modes only (`acp`, meaning "asks", and
`full-access`): `shift+tab` toggles them, and `thread.configure` refuses the others.

The caption in the bottom border of the prompt box shows the agent, the model, the effort when one was chosen, and the mode
(`claude · opus-4.7 · high · plan`; the model is the one the agent reported, else the one picked, on Home the `model` of
`~/.claude/settings.json`, read only). Click the mode to cycle it, or the agent/model part to open the agent layer; `ctrl+p` in a
thread opens it too (on Home `ctrl+p` still toggles claude/grok for the next thread).

On Home the mode is the mode of the next new thread and is remembered in `$RIPPERDOC_HOME/config` (`permission_mode=...`, also a
row of Settings, where `full-access` makes every new thread start in full access; a `rip routine` takes it too); in a thread it is sent with
`thread.configure {thread, permission_mode}` and takes effect from the next turn: ripd restarts the agent process quietly with
`--resume` when that turn begins (the turn in flight keeps its old mode).

**Full access and questions.** Claude's `bypassPermissions` auto-approves tools, but not the ones that need a person:
`AskUserQuestion` still goes to the permission prompt tool (`--permission-prompt-tool stdio`, which ripd uses), as does a
recognised dangerous `rm`. That is Anthropic's documented behaviour ([Agent SDK permissions](https://code.claude.com/docs/en/agent-sdk/permissions):
"tools that require user interaction ... fall through to the callback, even in `bypassPermissions`"), so `full-access` is
passed to Claude as `bypassPermissions` and ripd needs no auto-allow of its own: a question in a full-access thread reaches the
question card below. Not tested against a live Claude in this repository (the fake `claude` of the tests asks it the same way);
if a CLI version stopped routing it, ripd would have to auto-allow everything but `AskUserQuestion` itself, with the permission
mode `default`.

### Switching agent, model and effort in a thread

The agent layer (`ctrl+p` in a thread, or a click on the agent and model of the caption) has three rows: Agent (claude, grok:
those installed, as ripd's `agents.installed` says), Model (`default`, `opus`, `sonnet`, `haiku`, `fable`) and Effort (`default`,
`low`, `medium`, `high`, `xhigh`, `max`); `←→` change a row, `↑↓` move, Enter or `[ Switch ]` applies, Esc closes. The model
and the effort are Claude's: grok runs with its own default model (`grok agent` has `--model`, not offered yet). It only works
while the thread is idle: with a turn running the layer says so and sends nothing, so stop it first.

`thread.switch {thread, provider: "claude"|"grok", model?, effort?, permission_mode?}` answers the changed `Thread`, stores
the choice (`Provider::Claude {permission_mode, model, effort}`; a grok thread keeps its flags in its command) and writes an
`info` event, `→ switched to claude · opus · high (from the next turn)`. Then:

- Same agent: the session goes on. The next turn starts `claude ... --permission-mode M --model X --effort Y --resume <session>`.
- Another agent: the thread keeps its id and its transcript, the new agent starts a new session (the old session id is
  dropped), and its first message carries the conversation so far (user and agent text, the way a fork's or an imported T3
  thread's history travels; stored in the `reseed` table until sent). Full access stays on across the switch; coming back to
  Claude from grok otherwise gets the TUI's mode of new threads.
- The `usage` of the thread follows the agent that spends (`provider` changes, the model and the context start over); the
  token and cost totals stay the thread's, and the rate-limit windows are per provider anyway.

`model` is an alias or a full model name (letters, digits and `._-[]`, never starting with `-`), `effort` one of claude's
`--effort` levels (`low`, `medium`, `high`, `xhigh`, `max`).

## Tools, subagents and titles

Between two messages of the agent, tool calls and results collapse to one sentence: `◈ Ran 3 commands, edited 2 files, wrote 1 file   ctrl+t` (`◆ Thought for 12s` is
its own line),
with `· 1 failed` in red when a tool failed and `now: Bash cargo test` while the group is still being written. `ctrl+t` in a
thread opens or collapses all of them; the choice is kept as `tools=open|collapsed` in `$RIPPERDOC_HOME/config`. Approvals are
never collapsed.

A subagent is one line pinned to its call, `⧉ list files · running · 3 tools · 9s` (then `done` or `failed`), with its own tool
calls in it when open; `⧉ N agents running` sits above the prompt while any runs. ripd stores `task` events (`{id, status,
description, background, duration_ms?}`) and tags a subagent's tool calls/results with `parent`; its chatter is dropped. Claude:
`parent_tool_use_id` and `system/task_*`; ACP: the child session's updates and grok's `_x.ai/session_notification`
(`subagent_spawned|finished`). Background agents are followed until their notification; ones left when the agent process ends are
marked `stopped`.

After the first message ripd asks `claude -p --model haiku --no-session-persistence --output-format text` for a title of 2-5
words (background, from `$RIPPERDOC_HOME/title`, the message on stdin) and keeps the prompt-derived one on any failure;
`auto_title=off` in the config disables it. The agent process gets `RIPPERDOC_RX_SESSION` (folder), `RIPPERDOC_RX_WINDOW` (title),
`RIPPERDOC_RX_APP`, `RIPPERDOC_RX_WINDOW_FILE` (`$RIPPERDOC_HOME/rx/<thread>`, kept current) and `RX_OWNER` (its pid). While a thread
is open the TUI sets the terminal title (OSC 2) and reports its Rex program status (OSC 7501, `app=` the agent, `title=` the thread
title, `msg=` what it does): `working` while the turn runs, `blocked` (`kind=permission`) on a pending approval, `done` when a turn
ended (until the next key or click), `error` for a failed thread, `idle` otherwise and on Home (`ripperdoc`); a turn the user
stopped ends `idle`. Exit sends `state=clear`.

In a Rex pane (the terminal offers `OSC7577_TOKEN`) the TUI also reports how to bring it back after Rex restarts (OSC 7577, program
resume): `rip [--remote URL] tui --thread ID` with the open thread's directory, re-sent when the thread changes and cleared when the
user quits (not on SIGHUP/SIGTERM or a lost terminal, which is when the record is needed). `rip tui --thread ID` opens that thread
(an id or a unique prefix; an unknown one stays on Home with the error in the status line). The token is taken out of the environment at start, so no child of `rip` inherits it;
only the exec of a hot reload passes it on, and ripd strips every `OSC7577*` variable from the agents and the title helper it
starts (ripd may have been started from a Rex pane). A hot reload pops the keyboard flags before it execs, like a quit does.

`rip rx-home APP WINDOW OWNER LOG` is the status pane of the `rx` wrapper (the home pane of a Rex window): it lists the last
commands from the append-only `S`/`E` log, running ones with a spinner and live time, finished ones with a tick or cross and the
duration, and exits when the OWNER pid is gone (or on `q`).

Settings (`F2` or `/settings`) is a layer over the current screen with the keys of `$RIPPERDOC_HOME/config` that the TUI acts on:
`tools` (collapsed|open), `anim` (on|off; `RIPPERDOC_NO_ANIM` still wins), `color` (auto|truecolor|256), `mouse` (on|off),
`scroll_lines` (1-10, default 3), `follow_up` (queue|steer: what Enter does while the agent works), `permission_mode` and `agent`
(claude|grok) for new threads, `auto_title` and `snapshots` (on|off). `↑↓`/`jk` move, `Space`/`Enter`/`→` change a row (`←` back), `d` resets it,
`/` filters, `Esc` closes. A change takes effect at once and is saved; an invalid value in the file counts as the default. Only
`auto_title` and `snapshots` are read by ripd, so they go through `config.get` (all keys of ripd's whitelist with their values) and
`config.set {key, value}` (refused unless the key is whitelisted and the value allowed), also for a `--remote` client; the other
keys stay in the config of the machine the TUI runs on.

## Search, undo and fork (ripd methods, `rip search|snapshots|fork`)

`search {query, cwd?, limit?}` answers `[{thread_id, title, cwd, snippet, ts, score, seq, role}]`: one hit per thread (its best
message, `role` user|agent, `seq` its event), best thread first, at most `limit` (default 20, max 200). Every word has to match (whole
words, case and accents ignored, the last one as a prefix); `snippet` wraps the match in `«»`; `score` is higher for a better BM25
match; `cwd` keeps threads whose cwd or project is that directory or inside it. Only `user_msg` and `agent_text` events are indexed
(an ACP agent's chunks one by one). The index is an FTS5 table in `$RIPPERDOC_HOME/search.db`, a cache of the event log: it is updated
with every event, and a missing, damaged or other-version file is deleted and built again from the log at the next start (or search).

Before every turn (and when a steer starts one) and after it ends ripd snapshots the thread's cwd into a hidden git repository,
`$RIPPERDOC_HOME/snapshots/<dir name>-<hash of the cwd>` (`--git-dir` with the cwd as `--work-tree`; only `add -A` and `write-tree`
write to it, never the project's own `.git`, index, branches or stash; `.gitignore` decides what is in; untracked files over 2 MB
and the ripd home itself are left out; a cwd that is `/`, `$HOME` or has over 50000 files is skipped). A snapshot is a git tree id,
kept in the `snapshots` table of `ripd.db` (not as events, so older clients never see a new kind). A *turn* is the number (from 1)
of a `user_msg` of the thread. `snapshots.list {thread}` answers `[{id, kind: "turn"|"restore", turn, before, after, ts}]`
(`after` is null until the turn ends); `snapshots.diff {thread, turn}` answers `{turn, files: [{path, status: A|M|D}], diff,
truncated}` (unified diff, 1 MiB at most; a running turn is compared with the work tree as it is); `snapshots.restore {thread,
turn | tree, force?}` puts back the files the agent changed since before `turn` (or since `tree`) and leaves the user's edits to other
files alone. It first snapshots the current state (`safety`); files edited outside the agent after its last turn that it would overwrite
come back as `conflicts` with `restored: false` and nothing touched, unless `force`. Answer: `{restored, conflicts, files, safety}`;
`restore {thread, tree: safety}` undoes it. A busy thread is refused. The agent is not told about a restore. `config` key `snapshots`
(on|off, default on) switches it all off; nothing prunes the hidden repositories.

`thread.fork {thread, turn?, worktree?}` answers the new `Thread`: the conversation up to the end of `turn` (default: all of it; its
`user_msg`, `agent_text`, `tool_call` and `tool_result` events are copied into the new thread's own log), the same provider, cwd
and project, title `<title> (fork)`. No agent can continue its old session at an earlier point, so the new agent starts a new session
and its first message carries the history as context, the way an imported T3 thread's does (and again if its session cannot be
resumed later). `worktree: true` adds a git worktree on `rip/<id8>` made from the HEAD of the source cwd's repository; uncommitted
files of the source are not carried over.

## Completion

The last word of the prompt opens a popup above it (at most 8 rows, fuzzy match, works at 45 columns). `/` lists commands:
the TUI's own (`/attach`, `/settings`, `/queue`) and the agent's. `$` lists the agent's skills and replaces the `$word` with `/name `, the
slash form both Claude and Grok take for a skill. `@` (at the start or after whitespace) is a fuzzy file picker over the thread's cwd
(`git ls-files`, a directory walk outside git, 5000 entries, cached 30 s) plus the agent's MCP servers; a path with spaces
is quoted. Esc closes the popup until the text changes.

The agent's list reaches the TUI as the notification `commands {thread, commands: [{name, description?, hint?, skill}], mcp: [..]}`.
ripd keeps the last one per thread in the `commands` table and replays it on `events.subscribe`, like the queue.
Claude's comes from the stream-json `system/init` (`slash_commands`, `skills`, connected `mcp_servers`) and `commands_changed`
when Claude sends it; it is not always sent, so a command without a description gets one from the skill/command files under
`.claude` on the TUI's machine. Grok's comes from the ACP `available_commands_update` (sent before the `session/new` answer);
skills are the entries whose `_meta.path` ends in `SKILL.md`. For an ACP agent each `@path` in the text that is a file inside the
cwd also goes to the agent as a `resource_link` block; Claude reads `@path` from the text itself.

## Attachments

Images and files travel with `thread.send {thread, text, attachments: [{path, mime}]}` (`rip send --attach PATH`, repeatable).
In the TUI an image path typed or pasted into the prompt (a terminal pastes a dragged file as a path, spaces escaped) becomes a chip
`[img: name]` above the prompt and leaves the text; `/attach PATH` does the same (a non-image file is added to the text as
its path), `ctrl+x` takes the last chip back, and `ctrl+v` saves the macOS clipboard's image (`osascript`) and attaches it.
ripd copies each file to `$RIPPERDOC_HOME/attachments/<thread>/` (regular files only, symlinks refused, at most 20 MB) and
decides the type from the first bytes, not the name. Claude gets images as base64 `image` blocks and other files as a path
in the text; an ACP agent gets an image only if its `initialize` answer has `promptCapabilities.image`, otherwise ripd adds the
path to the text and notes it in the thread (`this agent does not take images`).

A phone cannot upload through the TUI: Rex mobile has no file picker for a terminal. `rex cp FILE :dir/` copies from a computer
with the Rex CLI to the host (then attach the host path), and `rex open FILE` goes the other way (host to client).

## Questions from the agent

When Claude asks through `AskUserQuestion`, the approval bar is replaced by a card: one question at a time (header, text,
numbered options with their descriptions, then an "Other" row that is a text field), all answers sent together at the end.
`1`-`9` or `↑↓` + Enter choose (Space toggles in a multi-select, Enter goes on), typing starts "Other", `shift+tab` goes back,
`esc` `esc` skips (the agent hears that the question was skipped). `approval.answer {thread, request_id, answers}` is the RPC
behind it, so another client can answer too; Rex shows such a thread as blocked with `kind=question`. It works in every
permission mode, `full-access` included (see above). ACP agents have no such tool.

## Notifications

A thread that needs you (an approval or a question), ends a turn or fails notifies you when the TUI window is not the one you
are looking at. Settings has rows `notify`, `notify_sound`, `notify_needs`, `notify_done` and `notify_error`. Outside Rex it is
a macOS notification (`osascript`, the Glass sound). Inside Rex the TUI sends none of its own: Rex already makes system
notifications of the `blocked`, `idle` and `error` states the TUI reports (OSC 7501), so an OSC 777 on top would show each twice
(and the sound is Rex's setting). ripd notifies the same way for a thread that nobody is subscribed to (a routine's run, a
thread an agent made), always with `osascript`.

## Resume after a usage limit

A turn that failed on a usage limit is continued by ripd at the reset: it sends "Continue where you left off." once, when the
reset time named by the CLI (or by the rejected rate-limit window) has passed. The thread shows `⏸ limit — resumes at 14:40`.
Only a thread still where the limit left it is continued: not one you went on with, one waiting for an answer, an archived one
(a message would bring it back) or one more than a day past the reset (ripd was down). The Settings row `auto_resume=off`
keeps the waits and resumes nothing; switching it on again continues what is still worth it.

## Routines

Agent tasks on a schedule or from a webhook, kept by ripd in its database (`routine.*` methods, `rip routine ...`):

```
rip routine add --title "Daily review" --cwd ~/code/app --at 07:30 --days mon,tue,wed,thu,fri \
  --model opus --permission-mode full-access "Review yesterday's commits"
rip routine add --title "Once" --once 2026-12-24T09:00:00+01:00 "..."      # also --every 6h
rip routine add --title "CI failed" --webhook --filter 'body.status equals failed' --dedupe '{{body.run_id}}' "..."
rip routine ls | run-now ID | enable ID | disable ID | edit ID ... | rm ID | import-t3 PATH
```

Every run is a new thread titled `<title> · <date>` (`--continue THREAD` sends every run to one thread instead). The thread runs
with the routine's agent (`--provider claude|grok`), `--model` (Claude only) and `--permission-mode`; `full-access` is
`bypassPermissions` for Claude and `--always-approve` for grok. Schedules: `--at HH:MM` (optionally `--days`; the time zone is
`--tz Europe/Warsaw`, else `routine_tz=...` in ripd's config file, else the local time of the host of ripd, which on a server is
usually UTC; zones come from the host's `/usr/share/zoneinfo`, DST included), `--every 90s|30m|6h|1d` (at least 60 s), `--once ISO`
(with an offset), `--webhook`. `rip routine ls` shows each next run in the routine's zone and in yours. `edit --model ""` (or
`--permission-mode ""`) clears the setting. A routine is switched on only when its `cwd` exists and its agent is on ripd's `PATH`.

A webhook is `POST /hook/<routine id>` on ripd's `--ws` listener (a `Content-Length` or `chunked` body up to 1 MiB, 32 requests
at a time, the answer comes once the run is created and the run survives a hung-up sender). Auth is the webhook token, a
file of its own (`$RIPPERDOC_HOME/hook_token`, made with `ripd --ws`, printed by `rip token --hook`; `rip routine ls` points to it), as
`Authorization: Bearer <token>`, or `?token=` for senders that cannot set headers (T3's cannot). It opens `/hook/*` only: the
master token (`rip token`) is refused there, and the webhook token is refused by the WebSocket, so a CI secret never opens the whole
RPC. ripd never logs a URL, but a reverse proxy or `tailscale serve` in front of it may, so use the header where you can. Delete
`hook_token` to rotate it (restart ripd). The token never reaches the agent, and the routine's
prompt can quote the request with `{{request}}`, `{{body.x}}` and `{{headers.x}}`. Filters (`equals`, `notEquals`, `startsWith`,
`in a|b|c`, `exists`; all must match) and a dedupe key keep unwanted and repeated deliveries out (a request whose run could not be
started does not use up its key).

`rip routine import-t3 PATH [--tz Europe/Warsaw]` reads the scheduled tasks of a T3 Code `statev2.sqlite` (a path on the host of
ripd) and adds them switched off, so nothing runs twice while T3 still runs them. T3's `full-access` runtime becomes `full-access`;
`approval-required` becomes the default mode (an unattended run then waits for an answer: change it with `edit
--permission-mode`); `coalesceWindowSeconds` becomes the dedupe window. A fixed time gets `--tz` (T3 does not store its zone; its
server's clock decided). A webhook filter that cannot be read is replaced by one that matches nothing, with a note, and the
routine cannot be enabled until `rip routine edit ID --webhook --filter ...` sets its filters again. A reasoning effort in T3's model
selection (`effort` / `reasoningEffort` that `claude --effort` takes) is kept and used for Claude runs; T3's worktree setting is not
imported (the importer sees no such field), so a routine's thread runs in its `cwd`. A `once` schedule in the past is refused when
adding, enabling or editing, and run records older than 30 days are pruned.

## Archive and delete

`rip archive|unarchive THREAD` and, in the resume list (`ctrl+r`), `ctrl+a` hide or bring back the selected thread, `Tab` shows
the archived ones, `ctrl+d` then `y` deletes it (`rip rm THREAD [--yes]`). The list groups threads by project. An archived thread
only disappears from the lists: the next turn on it (a message, a queued message, a wake) brings it back. A delete removes the
thread's history and, for a worktree ripd made, the worktree (refused while it has uncommitted changes; the branch stays when it
has unmerged commits). ripd archives finished (idle or failed, nothing queued) threads that had no activity for
`auto_archive_days` (Settings, default 7, `0` = never), checked hourly; imported T3 threads are left alone.

## Thread tools over MCP

Every thread but a worker gets four tools from `rip mcp` (injected by ripd; coordinators have their orchestrator tools besides):

- `thread_create {prompt, cwd?, provider?, model?, effort?, worktree?}` starts another thread (Claude by default; `model` and
  `effort` are Claude's and are checked like `thread.switch` checks them). When it finishes a turn the creator gets a
  `[ripd] thread <id> ... finished` message with the last answer.
- `thread_send {thread, text}` writes to a thread (the text arrives headed with the sender's id, so it can answer; a busy thread
  takes it after its turn). Guards: not to itself, and at most 20 messages an hour from one thread to another (a ping-pong of two
  agents would otherwise spend the limits), with an error that says so.
- `thread_read {thread}` shows the state and the last answer; `thread_list {state?, archived?}` lists threads.

Threads made by agents nest at most 3 deep. All of them see all threads of the daemon (one user, one trust domain).

## Reload: change ripperdoc with ripperdoc

`rip reload` (in the repository, or with `RIPPERDOC_REPO` set) runs `cargo install --locked --path crates/ripd` and
`crates/rip` with `--root` the directory above the `bin/` of the running `rip`, so the binaries in use are replaced; a build error
stops there and nothing restarts. Then it sends `daemon.reload`: ripd stops starting turns (a `thread.send` meanwhile is stored
in SQLite and delivered after the restart; the TUI footer shows `reloading after N turns...`), lets running turns and pending
approvals finish, shuts the agents down quietly and `exec`s the new `ripd` with the same arguments and environment (same pid,
the lock and sockets are released and taken again). Idle threads stay idle, and the next send resumes their sessions like after any
restart. `--no-build` only restarts, `--build` insists on building, `--timeout SECS` gives up when turns do not end (nothing is
restarted, the error is shown), `--force` restarts at the deadline anyway (the turns in flight are lost). `rip reload --remote`
only restarts.

Agents can do it themselves: every thread but a worker gets the `rip mcp --thread <id>` server (added next to the user's own MCP
servers, which still load) with the thread tools below, and `reload` besides when the thread works inside the ripperdoc
repository (or `RIPPERDOC_REPO` is set). `--reload-only` is the old name of `--plain` (no coordinator tools) and still works.
The tool builds in the thread's directory and returns the compiler output as an error if the build fails; on success it
returns at once and ripd restarts after the calling turn has ended, so call it last.

The TUI reloads itself when the `rip` file on disk is replaced (checked every 3 seconds and after a reconnect): it saves the open thread, the unsent
text and the chips in `$RIPPERDOC_HOME/tui-state-<pid>.json`, restores the terminal and execs the new binary.

The loop on one machine: `cargo install --path crates/ripd && cargo install --path crates/rip` once, `rip` in a terminal, brief
the agent in the TUI to change ripperdoc, let it call `reload`, carry on in the same screen. Not covered: handing running agent processes from one ripd
to the next (they end quietly and resume).

## Worktree per thread

```sh
rip thread new --provider claude --worktree "fix the flaky test"      # branch rip/<short id>
rip thread new --provider claude --worktree=login-fix "..."           # branch rip/login-fix
rip worktree ls
```

With `--worktree` the thread runs in `git worktree add -b rip/<name> $RIPPERDOC_HOME/worktrees/<repo>-<hash>/<name>`
created from the repo's `HEAD` (the subdirectory of `--cwd` is kept). `--cwd` must be inside a git repository; an existing
branch or path with that name is an error. The MCP `delegate` tool takes `worktree: true` (branch `rip/<program>-<unit>`).
ripd never removes a worktree: it holds the thread's work. Clean up with `git worktree remove` / `git branch -d`.

## Remote access (WebSocket)

`ripd --ws 127.0.0.1:7878` (or `RIPPERDOC_WS`) adds a WebSocket listener next to the unix socket. It speaks the same JSON-RPC,
one message per text frame, and only binds loopback. Access needs the bearer token in `$RIPPERDOC_HOME/token`
(256 random bits, chmod 600, created on first start with `--ws`); a wrong or missing `Authorization: Bearer` header is
refused with 401 before the upgrade. **The token is full control of the host**: it starts agents with any `cwd`.

Over a tailnet, let Tailscale terminate TLS instead of binding the tailnet interface:

```sh
# on the host
ripd --ws 127.0.0.1:7878 &                                  # or: rip daemon --ws 127.0.0.1:7878
tailscale serve --bg --https=8443 http://127.0.0.1:7878     # add your own entry only
rip token                                                    # copy it to the client

# on the client
export RIPPERDOC_TOKEN=<token>
rip --remote wss://<host>.<tailnet>.ts.net:8443 ls          # also: thread new, tail, orch, and the TUI (no args)

# stop sharing, removing just that entry (not `tailscale serve reset`)
tailscale serve --https=8443 off
```

`--remote` / `--token` can also come from `RIPPERDOC_REMOTE` / `RIPPERDOC_TOKEN` (prefer the env var: arguments show up in
`ps`). A remote client never auto-starts a daemon. Without Tailscale: `ssh -L 7878:127.0.0.1:7878 host` and
`rip --remote ws://127.0.0.1:7878`.

## Import from T3 Code

`rip import t3` lists the T3 Code threads of the project in the current directory (`--list` or no arguments);
`rip import t3 2 <t3-id-prefix>` or `--all` imports them; `--all-projects` takes every T3 project and the threads without
a project ("No project") instead of one (`rip import t3 --all-projects --all` brings in the whole history; a thread already
imported is not imported again). Each T3 thread is imported once as a ripd thread with its
transcript as history, labelled with its T3 title in `rip ls`. The next `rip send` continues the agent's own
session when it still exists (Claude `--resume`, ACP `session/load`); otherwise it starts a new session whose first
message carries the earlier conversation. ripd reads `~/.t3/userdata/statev2.sqlite` (override: `RIPPERDOC_T3_DB`)
read-only, also for remote clients. Details: [docs/t3-import.md](docs/t3-import.md).

## Rex key mode

[Rex](https://www.superlogical.com/rex) users get a key mode that opens ripperdoc threads from the keyboard. Add one line to
Rex's `init.lua` (adjust the path to this repository), then run `rex config reload`:

```lua
dofile(os.getenv("HOME") .. "/.t3/projects/ripperdoc-tui/contrib/rex/ripperdoc.lua")
```

Press `cmd+shift+r` (change `ENTER_KEY` at the top of [contrib/rex/ripperdoc.lua](contrib/rex/ripperdoc.lua)), then one key;
the mode ends after it:

| key | |
| --- | --- |
| `n` / `shift+n` | new thread (`rip`) in a split to the right / in a new tab, in the current pane's directory |
| `t` / `shift+t` | pick a thread (newest first; title, folder, state and agent shown) and open it (`rip tui --thread ID`) in a split / a new tab |
| `esc` | leave the mode |

The picker reads `rip ls --json` (`[{id,title,cwd,state,agent,updated_at}]`, newest first, `updated_at` in unix
milliseconds). The script runs `~/.local/bin/rip`; set `RIP_BIN` in Rex's environment to use another binary. There is no key
for Orchestrate: its form exists only inside the TUI (`ctrl+o`).
