# Architecture

```
  rip (TUI / CLI)  ──unix socket──┐
  rip on another machine ──wss──► tailscale serve ──► ripd --ws (loopback)
                                  │
                                  ▼
                                ripd ──► claude -p (stream-json)   one process per thread
                                  │  ──► grok agent stdio (ACP)
                                  │  ──► any ACP agent
                                  ├── ripd.db (SQLite)   threads, events, queue, routines, rules
                                  ├── search.db          FTS5 cache of the event log
                                  └── snapshots/         hidden git repos for undo
```

## Crates

| Crate | Binary | Role |
| --- | --- | --- |
| `crates/ripd` | `ripd` | the daemon: event store, agent supervisor, scheduler, WebSocket and webhook listener |
| `crates/rip` | `rip` | client: TUI (ratatui), CLI, `rip mcp`, `rip rx-home`, `rip watch`, `rip service` |
| `crates/rip-proto` | (library) | JSON-RPC types shared by both, paths, config, rules, hosts, notifications |

## ripd

- **One per home.** It holds an exclusive lock on `ripd.lock` for its lifetime. `rip` starts a missing daemon detached, logging to `ripd.log`.
- **SQLite is the source of truth.** Every agent event is stored with a sequence number. Clients subscribe (`threads.subscribe`, `events.subscribe`), replay from the last `seq` they have, then follow live. Streaming text deltas and "what it's doing now" activity are sent live but never stored.
- **Adapters.** Claude runs as one long-lived `claude -p` per thread, using stream-json both ways and approvals over the SDK control protocol (`--permission-prompt-tool stdio`). Grok and other agents speak ACP over stdio. Each agent leads its own process group, so its tools and MCP servers die with it. Idle agent processes are stopped and resumed on demand.
- **Queue.** Messages sent during a turn go into a per-thread SQLite queue that survives restarts.
- **Snapshots.** Before and after each turn, the thread's directory goes into a hidden git repo (`--git-dir` under the home, `--work-tree` the project). Only `add -A` and `write-tree` ever write there.
- **Scheduler.** One clock serves routines and resume-after-limit. All state lives in tables, so nothing fires twice after a restart.
- **Transport.** A unix socket (access controlled by the home's 0700 permissions) and an optional WebSocket on loopback, protected by a bearer token checked before the upgrade. `POST /hook/<id>` on the same listener uses a separate token.

## MCP server for agents

ripd injects `rip mcp --thread <id>` into every thread's agent, next to the user's own MCP servers. It provides:

- thread tools: `thread_create`, `thread_send`, `thread_read`, `thread_list`; with `host` they work on a linked machine's ripd, and this ripd follows the remote thread to report back ([hosts.md](hosts.md#agents-delegating-to-another-machine));
- `reload`, when the thread works inside the ripperdoc repository (or `RIPPERDOC_REPO` is set);
- the Orchestrate coordinator tools, for coordinator threads only (`--plain` leaves them out).

## Reload

`rip reload` (inside the repository) runs `cargo install --locked --path crates/ripd` and `--path crates/rip` over the running binaries, then asks ripd to restart. ripd drains: it stops starting turns, lets running turns and approvals finish, then `exec`s the new binary with the same pid and arguments. Idle threads resume on their next message. The TUI notices when the `rip` binary on disk changes, saves its state and execs itself.
This lets an agent improve ripperdoc from inside ripperdoc: brief it in the TUI, let it call the `reload` tool, and carry on in the same screen.

## TUI

A pure ripd client: a single column, drawn from 40×20 up. Keys, the footer, `/help` and the slash popup all come from one table (`crates/rip/src/tui/keys.rs`). Colours go through roles in `theme.rs`. The `terminal` theme never emits RGB outside Home and the logo, which a test enforces. With several hosts, the TUI keys each thread as `host/id` and routes every call to that thread's machine.

## Orchestrate

`rip orch` is a drop-in for the `orch` CLI of the Orchestrate playbook, with its bookkeeping stored in ripd's SQLite. `Ctrl+o` in the TUI opens the Orchestrate form (a coordinator thread starts from it) and the view of a running program: coordinator, workers, inbox, gates (see [tui.md](tui.md#orchestrate)).

## Further reading

- [t3-import.md](t3-import.md): T3 Code schema notes for the importer.
- The module docs (`//!`) at the top of each source file.
