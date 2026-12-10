# Ripperdoc documentation

| Guide | Read it when you want to |
| --- | --- |
| [Getting started](getting-started.md) | install, run `rip doctor`, start your first thread |
| [The TUI](tui.md) | learn the layout, keys, slash commands, approvals, phone use |
| [Agents and permissions](agents-and-permissions.md) | choose Claude, Grok or an ACP agent; pick a permission mode; manage always-allow rules |
| [Rex](rex.md) | use the Rex key mode, `rx` wrapper, status pane, Rex mobile, `rip watch` |
| [Several machines](hosts.md) | reach ripd on other machines, merge their threads, run ripd as a service |
| [Routines](routines.md) | run agents on a schedule or from a webhook; resume after a usage limit |
| [Worktrees and undo](worktrees-and-undo.md) | isolate threads in worktrees; diff, undo, fork, search |
| [Configuration](configuration.md) | look up every config key, theme and environment variable |
| [Migrating from T3 Code](migrating-from-t3.md) | bring over T3 threads and scheduled tasks |
| [Troubleshooting](troubleshooting.md) | fix a problem; find the logs |
| [Review mode](review-mode.md) | replay a scripted scenario of the real TUI (`rip demo`), live or as frames |
| [Architecture](architecture.md) | understand how ripd, rip and the protocol fit together |

Developer notes: [t3-import.md](t3-import.md) (T3 schema). Contributing: [../CONTRIBUTING.md](../CONTRIBUTING.md).

## Command reference

Every command documents itself:

```sh
rip --help
rip <command> --help          # e.g. rip routine add --help
```

| Command | Purpose |
| --- | --- |
| `rip` / `rip tui` | the TUI |
| `rip doctor [--json]` | check the install and print fixes |
| `rip demo [NAME]` | review mode: an autopilot plays a scripted scenario ([guide](review-mode.md)) |
| `rip setup`, `rip setup skill [--dir DIR] [--force]` | the setup steps; install the `ripperdoc-setup` Claude Code skill |
| `rip thread new`, `rip send`, `rip approve`, `rip tail`, `rip ls` | threads from the shell |
| `rip claude [THREAD] [--print]` | continue a thread in Claude Code (`claude --resume`) |
| `rip view` | a live pane: a thread's diff or a file (what the TUI pops out into Rex) |
| `rip share` | let a thread read this Rex terminal (typing into it asks first) |
| `rip archive`, `unarchive`, `rm` | hide, restore, delete threads |
| `rip search`, `fork`, `snapshots` | find, branch, undo |
| `rip rules` | always-allow rules |
| `rip routine` | schedules and webhooks |
| `rip host`, `token`, `service`, `watch` | several machines, service, notifications |
| `rip worktree ls` | worktrees ripd made (ripd sweeps merged and idle ones) |
| `ripd --help`, `ripd --version` | the daemon's flags (`--ws ADDR`) and version; neither starts it |
| `rip import t3` | T3 Code threads |
| `rip reload` | restart ripd (and rebuild, inside the repository) |
| `rip daemon` | run ripd in the foreground (same as `ripd`) |
| `rip orch` | Orchestrate bookkeeping |
| `rip mcp` | started for you by ripd |
