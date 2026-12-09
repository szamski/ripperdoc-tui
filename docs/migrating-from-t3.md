# Migrating from T3 Code

ripd reads T3 Code's database **read-only** (`~/.t3/userdata/statev2.sqlite`, override with `RIPPERDOC_T3_DB`) and never writes to it. You can keep using T3 while you try ripperdoc.

## Threads

```sh
cd ~/code/app
rip import t3                       # list the T3 threads of this project (same as --list)
rip import t3 2 5                   # import by number from the list
rip import t3 9f3c                  # or by a unique prefix of the T3 thread id
rip import t3 --all                 # every thread of this project not imported yet
rip import t3 --all-projects --all  # every project, plus threads with no project
```

In the TUI, use `Ctrl+Shift+i` on Home or `/import`. There, `Space` marks a thread, `a` marks all, and `Enter` imports and opens the first one.

Each T3 thread is imported **once**. Importing it again returns the existing ripd thread. The ripd thread is labelled with the T3 title.

### Continuing a conversation

- If T3's agent session still exists, the next message continues it: Claude via `--resume`, Grok via `session/load`, in the session's original directory.
- Otherwise a new session starts, and its first message carries the earlier conversation as context (user and agent text, newest turns first, up to about 20 KB).

### What maps

| T3 | ripd |
| --- | --- |
| user / assistant messages | user and agent messages, with original timestamps |
| command executions | `Bash` tool call + result |
| dynamic tools | tool call + result |
| driver `grok` | a Grok (ACP) thread |
| any other driver | a Claude thread |
| worktree threads | the session's worktree directory as `cwd` |
| archived threads | importable; the import list marks them archived |

### What doesn't

- Images and other attachments, reasoning, plans, file-change records and subagent output are not imported.
- Subagent threads (work delegated by a T3 agent), deleted threads and threads with no messages are skipped.
- Tool input or output over 16 KB is cut and marked `[truncated, N bytes]`.
- If T3 is still running the same session, nothing stops both apps from continuing it at once, so avoid doing that.
- Imported threads are never auto-archived by ripd.

Implementation notes and the T3 schema that is read: [t3-import.md](t3-import.md).

## Scheduled tasks (routines)

```sh
rip routine import-t3 ~/.t3/userdata/statev2.sqlite --tz Europe/Warsaw
rip routine ls
rip routine enable <id>
```

Imported routines start **switched off**, so nothing runs twice while T3 still runs them. Enable each one after you stop it in T3.
Pass `--tz` with the time zone of the machine T3 ran on, because T3 doesn't store one. Without it the routines use `routine_tz` from ripd's config, else the local time of the ripd host.

| T3 | ripd routine |
| --- | --- |
| `full-access` runtime | `--permission-mode full-access` |
| `approval-required` | default mode (unattended runs wait for approvals) |
| `coalesceWindowSeconds` | dedupe window |
| reasoning effort | kept for Claude runs |
| worktree strategy (`baseRef`, `startFromOrigin`) | `--worktree=BASE_REF [--from-origin]`: each run in a new worktree |
| unreadable webhook filter | replaced by a filter that matches nothing; fix it with `rip routine edit <id> --webhook --filter ...` |

Details: [routines.md](routines.md#importing-t3-code-scheduled-tasks).
