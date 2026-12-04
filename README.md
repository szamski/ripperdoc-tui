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
in the current directory with the current provider (`ctrl+p` switches claude/grok; Claude threads use
`permission_mode: default`) and opens it.

| Where | Keys |
| --- | --- |
| everywhere | `ctrl+n` new thread, `ctrl+r` resume picker, `ctrl+o` Orchestrate form, `ctrl+t` import from T3 Code, `ctrl+q` / `ctrl+c` quit (agents keep running) |
| Home | arrows + Enter pick a menu entry, `ctrl+p` provider, `esc` clears the prompt |
| thread | `esc` Home, PgUp/PgDn/`ctrl+u`/`ctrl+d` scroll (it follows the tail again at the bottom), `[` `]` or arrows pick a pending approval, `a` allow, `d` deny (only while the prompt is empty) |
| picker | type to filter, arrows, Enter opens |
| import | space marks, `a` marks all, Enter imports the marked threads (or the one under the cursor) and opens the first |

`RIPPERDOC_NO_ANIM=1` freezes the logo (static gradient, no glitch). The logo is drawn in 24-bit colour when `COLORTERM` says
`truecolor`/`24bit`, else with the 256-colour palette. Only Home animates (~20 fps); every other screen redraws on events
only.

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
`rip import t3 2 <t3-id-prefix>` or `--all` imports them. Each T3 thread is imported once as a ripd thread with its
transcript as history, labelled with its T3 title in `rip ls`. The next `rip send` continues the agent's own
session when it still exists (Claude `--resume`, ACP `session/load`); otherwise it starts a new session whose first
message carries the earlier conversation. ripd reads `~/.t3/userdata/statev2.sqlite` (override: `RIPPERDOC_T3_DB`)
read-only, also for remote clients. Details: [docs/t3-import.md](docs/t3-import.md).
