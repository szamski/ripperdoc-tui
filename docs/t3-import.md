# Importing T3 Code threads

Notes for whoever touches `crates/ripd/src/t3.rs`, `Hub::t3_*` in `hub.rs` or the clients of `t3.list` /
`t3.import`. Facts below were checked against a live T3 Code (Electron, `statev2.sqlite` of ~3.5 GB, WAL,
written by the running app) on 2026-12-04; T3 can change its schema at any release.

## Behaviour

* `t3.list {cwd}` lists the threads of every live T3 project whose `workspace_root` is `cwd` or contains it
  (both sides canonicalised). `t3.import {cwd, t3_thread_ids}` imports threads that `t3.list` returned for the
  same `cwd`. Both read the database on the host that runs ripd, so they work the same over the WebSocket.
* An import is a ripd thread whose event log is the T3 transcript (original timestamps) followed by one `info`
  event. `Thread.imported_from = {source: "t3", t3_thread_id, title}` (boxed in Rust); the title is the label.
* Idempotent: table `t3_imports (thread PRIMARY KEY, t3_thread_id UNIQUE, seed)` in `ripd.db`. A second import
  returns the first thread with `already_imported: true`. Nothing is written to T3.
* Continuation (`resumable: true`): `provider_session` is T3's own session id, so the next `thread.send`
  does `claude --resume <id>` (Claude) or `session/load` (ACP/Grok), and `cwd` is the session's directory.
* Not resumable (no session id, other provider, Claude's session file gone): the thread starts a new session,
  and the first message sent to the agent carries the earlier conversation (user and agent text, newest turns
  first up to 20 KB, each turn clipped to 4 KB, tool calls left out) plus an `info` event "T3 history (N turns)
  was added to this message as context". The `user_msg` event keeps the user's own text. `seed = 1` in
  `t3_imports` means "the agent does not remember the history yet"; `Hub::seeded` clears it when it builds the
  prefix, `Hub::clear_session` and `Hub::arm_seed` set it again when a resume or `session/load` later fails.
* Provider of the imported thread: T3 driver `grok` -> ACP `grok agent stdio`; anything else -> Claude (with the
  history as context when it cannot be resumed).
* Env: `RIPPERDOC_T3_DB` (default `~/.t3/userdata/statev2.sqlite`), `CLAUDE_CONFIG_DIR` (default `~/.claude`,
  where the Claude session files are looked for).

## T3 schema that is read (all `orchestration_v2_*` tables are projections of T3's event store)

| What | Where |
| --- | --- |
| Project | `projection_projects(project_id, title, workspace_root, deleted_at)`; skip `deleted_at IS NOT NULL`. Projects are real checkouts (`~/Work/...`, `~/.t3/projects/<name>`) or the pseudo-project "No project" with `workspace_root = ~/.t3/scratch`. |
| Thread | `orchestration_v2_projection_threads(thread_id, project_id, title, default_provider, active_provider_thread_id, updated_at, archived_at, deleted_at, payload_json)`. Ids are UUIDs or strings like `mcp:launch:<hex>`, `import:codex:<id>`, `import:claudeAgent:<uuid>`, `thread:subagent:<hex>`. `payload_json` is camelCase: `worktreePath`, `lineage.relationshipToParent`, `providerInstanceId`, ... |
| Skipped threads | `deleted_at IS NOT NULL` (deleted), `lineage.relationshipToParent = 'subagent'` (work a T3 agent delegated; also all the stage agents of this project), and threads without any `user_message`/`assistant_message` item. `archived_at` is reported as `archived`, not skipped. |
| Provider session | `active_provider_thread_id` -> `..._provider_threads(provider_thread_id, driver, provider_session_id, payload_json)`. `driver` is `claudeAgent` (155) or `grok` (6); legacy `import:codex:*` threads have none. The provider's own id is `payload_json -> $.nativeThreadRef.nativeId` (`strength` is always `strong`). T3's `thread_id` is NOT the Claude session id. One provider thread per thread in practice. |
| Session cwd | `provider_thread.provider_session_id` -> `..._provider_sessions.payload_json -> $.cwd`. Worktree threads carry the worktree path here (`~/.t3/worktrees/...`); `payload_json.worktreePath` of the thread is the fallback, then the project root. |
| Transcript | `orchestration_v2_projection_turn_items(thread_id, ordinal, type, status, payload_json)` ordered by `ordinal, turn_item_id`: one sequence holding messages and tools. `user_message` / `assistant_message` have `payload.text`; `command_execution` has `input` (the command, text), `output` (text), `exitCode`; `dynamic_tool` has `toolName`, `input` (object), `output` (object, array or text). Time: `payload.startedAt` / `completedAt` (ISO 8601 UTC, ms). Other types (`reasoning`, `checkpoint`, `file_change`, `web_search`, `file_search`, `subagent`, `notification`, `compaction`, ...) are not imported. |
| `orchestration_v2_projection_messages` | Has the same message texts plus `role` and `createdBy`, but also ~540 user-role messages that T3 never shows (agent/server generated) and no tools, so the transcript comes from the turn items. |

Mapping to ripd events: `user_message` -> `user_msg {text}`, `assistant_message` -> `agent_text {text}`,
`command_execution` -> `tool_call {id, name: "Bash", input: {command}}` + `tool_result {id, content, is_error}`,
`dynamic_tool` -> `tool_call {id, name: toolName, input}` + `tool_result`. `is_error` when the status is
`failed`/`cancelled`/`interrupted` or the exit code is not 0. A tool input or output longer than 16 KB is cut
and marked `[truncated, N bytes]`.

## Claude session files

`claude --resume <id>` finds the session only in `<config>/projects/<cwd with every non-alphanumeric character
replaced by '-'>/<id>.jsonl` of the directory it is started in (`/Users/a/.t3/x` -> `-Users-a--t3-x`). Checked on
147 live Claude threads: 91 had the file, 56 did not (old sessions Claude has cleaned up). The rule matched every
existing file, including paths with `.` in them. `resumable` for Claude is exactly "that file exists for the
thread's cwd". A resumed session appends to the same file (one test session grew by ~0.5 MB for two turns).

## Reading the database safely

Opened with `file:<percent-encoded path>?mode=ro` (`SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_URI`), `busy_timeout`
5 s, `PRAGMA query_only`. Nothing is copied or created next to it. Caveat: with T3 closed and no `-wal`/`-shm`
files, SQLite may have to create them even for a read-only connection of a WAL database. Reads run on tokio's
blocking pool. `t3.list` on the real database: 10-20 ms end to end (CLI, daemon, SQLite), 69 threads in the
biggest project, so no extra index or copy is needed (`orchestration_v2_projection_threads_project_updated_idx`,
`..._turn_items_thread_type_idx` cover it).

## Limits and risks

* A schema change shows up as an error from `t3.list` ("did its schema change?"), not as an empty list.
  A missing file is an empty list.
* Images and other attachments, reasoning, plans and subagent output are not imported; history in a
  non-resumable thread is text only.
* Threads that T3 is running right now (a live Claude process for the same session) can be listed and
  imported, but continuing the same session from two places is not guarded.
* `cwd` matching needs both paths to exist for canonicalisation (symlinks such as `/tmp`); a non-existent `cwd`
  is compared as written. Remote clients send their own local `cwd`, which must make sense on the host.
* Grok: `resumable` only says T3 knows a session id; whether `session/load` still finds it is up to the agent
  (a refusal falls back to a new session with the history as context).
