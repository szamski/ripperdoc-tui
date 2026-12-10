# Agents and permissions

## Agents

| Agent | How ripd runs it | Notes |
| --- | --- | --- |
| `claude` | one long-lived `claude -p` per thread, stream-json, approvals over `--permission-prompt-tool stdio` | Model and effort can be chosen. `AskUserQuestion` is supported. |
| `grok` | `grok agent stdio` over the Agent Client Protocol (ACP) | Two modes only (see below). Uses its own default model. |
| `acp` | any ACP agent command you give | `rip thread new --provider acp "prompt" -- my-agent --stdio` |

ripd lists the agents it finds on its `PATH`. Only those can be picked in the TUI.

Agent processes that sit idle are stopped after an hour (`RIPPERDOC_IDLE_SECS`, default 3600, the life of the prompt cache). The next message resumes the session (Claude `--resume`, ACP `session/load`).

Pick the agent for new threads with `Ctrl+p` on Home (this session only) or the `agent` setting (saved). From the shell, use `--provider`:

```sh
rip thread new --provider claude --model opus --effort high "refactor the parser"
rip thread new --provider grok "summarise the open issues"
```

## Permission modes

`Shift+Tab` cycles through the modes; a click on the mode in the prompt (or `/mode`) lists them to pick one. On Home it sets the mode of the next thread, and the choice is saved as `permission_mode`. Until you save one, new threads use `auto`: those started from the TUI, `rip thread new` without `--permission-mode`, and the ones agents make (`thread_create`, orchestrate coordinators and workers). A thread an agent makes without a mode takes its creator's mode if that has one, else `auto`, never above the creator's. A Grok thread, which has no `auto`, asks about everything (`default`). Threads that already exist keep their mode, and a routine keeps its own `permission_mode` (none stored means the CLI's default).

In a thread, a switch counts for approvals at once: ripd answers every later request of the running turn with the new mode, and a request already waiting is answered if the new mode covers it. `full-access` allows everything except questions (`AskUserQuestion`, `ExitPlanMode`), and `acceptEdits` allows `Edit`, `Write`, `MultiEdit` and `NotebookEdit`. The agent process itself switches from the next turn.

| Mode | Claude | What it means |
| --- | --- | --- |
| `default` | `--permission-mode default` | asks before tools that change things |
| `acceptEdits` | `--permission-mode acceptEdits` | file edits are allowed, other tools ask |
| `auto` | `--permission-mode auto` | Claude Code's auto mode |
| `plan` | `--permission-mode plan` | plans without changing anything |
| `full-access` | `--permission-mode bypassPermissions` | never asks |

A Grok/ACP thread has two modes: `acp` (asks about everything) and `full-access` (ripd starts it with `--always-approve` and answers every permission request itself). In a Grok thread, `Shift+Tab` toggles between them.

### Full access: what you give up

`full-access` lets the agent run any command and edit any file in the thread's directory (and beyond it) without asking. It is shown in red. Use it only:

- in a directory you can afford to lose, or in a [worktree](worktrees-and-undo.md#worktrees);
- with snapshots on (`snapshots=on`, the default), so `/undo` can restore files. Snapshots don't cover anything outside the thread's directory, ignored files, or untracked files over 2 MB;
- when nobody else's credentials or production access are reachable from that shell.

Even in full access, Claude still routes `AskUserQuestion` to you (and, per Anthropic's documentation, some dangerous commands such as a recognised `rm`). The repository has not tested this against a live Claude; the fake `claude` in the tests behaves the same way.

Routines can run in full access too (`--permission-mode full-access`). An unattended run in any other mode stops and waits at the first approval.

## Always-allow rules

Answer `2` on an approval card to save a rule for the thread's project. The option names what it grants (`Always allow ssh macbook-air-ani … in this project`), the card shows the rule first, and `y` confirms. Rules use Claude Code's own syntax:

| Request | Saved rule |
| --- | --- |
| `ssh -o BatchMode=yes host "…"` | the host, whatever the options and the remote command: `Bash(ssh host:*)` |
| a tool with subcommands: `git`, `cargo`, `gh`, `npm`, `pnpm`, `yarn`, `brew`, `rex`, `docker`, `kubectl`, `swift`, `xcodebuild` | the tool and the subcommand: `Bash(git status:*)`, `Bash(cargo build:*)` |
| a read-only command (`ls`, `cat`, `grep`, …) | a prefix rule: `Bash(ls:*)` |
| any other shell command | the exact command: `Bash(npm run deploy)` |
| `WebFetch` of a URL | the domain: `WebFetch(domain:example.com)` |
| any other tool | the tool name: `Edit` |

Agents here run commands as `RX_CALL=<id> ~/.agents/bin/rx [--bg LABEL] 'command'`. ripd makes claude threads do so with a hook that wraps each Bash command (and tells ACP agents to), see [rex.md](rex.md#ripd-makes-agents-use-rx); the hook leaves the permission decision alone, so the rules below apply to the wrapped command as before. The rule is made from, and checked against, the command inside the wrapper, so `rx 'ssh host ls'` and a plain `ssh host ls` share a rule. Only `RX_CALL=…` and `RX_WINDOW=…` assignments and the `~/.agents/bin/rx` path are looked through; a `cd dir &&` in front is too.

A prefix rule covers the words it names and anything after them. These subcommands never get one and are covered by the exact command only, because they destroy, publish, install or run whatever follows: `push`, `reset`, `clean`, `checkout`, `restore`, `rebase`, `rm`, `stash`, `switch`, `branch`, `tag`, `config`, `remote`, `run`, `exec`, `send`, `send-key`, `delete`, `apply`, `edit`, `patch`, `replace`, `drain`, `install`, `uninstall`, `remove`, `rmi`, `kill`, `compose`, `publish`, `login`, `yank`, `owner`, `api`, `auth`, `repo`, `secret`, `release`, `workflow`, `dlx`. For `ssh`, only options that change nothing about where it goes or what runs on your machine are looked past (`-o BatchMode`, `ConnectTimeout`, `ServerAlive*`, `StrictHostKeyChecking`, `LogLevel`, `ConnectionAttempts`, `-p`, `-i` and plain flags such as `-T`); `-o ProxyCommand=…`, `-F`, `-J` and anything else make the command ask.

A command with `;`, `&`, `&&`, `|`, `||` or a newline is allowed only if every part is covered by some saved rule (`cd` aside). It asks when it has an expansion or substitution (`$`, a backtick, even inside double quotes), a redirection (`>`, `<`, `2>&1`), a subshell or a quote that never closes. A `;` inside quotes is just text. The exact command rule an older ripperdoc saved keeps working. A later request that matches a saved rule is allowed without asking. Always-allow exists for Claude threads only; ACP agents get Allow and Deny.

Manage rules from the shell:

```sh
rip rules                # same as `rip rules ls`; a prefix rule reads `ssh host …`
rip rules ls --json
rip rules rm 1a2b3c4d    # the id from `rip rules ls`, or a unique start of it
```

After `rm`, the next matching request asks again.

## Switching agent, model and effort mid-thread

In a thread, `Ctrl+p` (or `/model`, or a click on the agent/model in the prompt's caption) opens the agent layer. It has three rows:

- **Agent**: the agents ripd found.
- **Model**: `default`, then for each family (Opus, Sonnet, Haiku, Fable) its alias, shown as `Opus (latest)`, and the versions the CLI accepts as full ids (`Opus 5.5` is `claude-opus-5-5`, `Sonnet 5.5`, `Haiku 5.5`, `Fable 5.2`, and the generation before). The list is `CLAUDE_MODELS` in `crates/rip-proto/src/lib.rs`; a model a thread already has that is not in it stays in the row. The same row is in the `New threads` layer of Home (`Ctrl+p` there).
- **Effort**: `default`, `low`, `medium`, `high`, `xhigh`, `max`.

`←→` change a row, `↑↓` move between rows, `Enter` applies and `Esc` closes. Model and effort apply to Claude only. The thread must be idle, so stop a running turn first.

- **Same agent**: the session continues, and the next turn runs with the new `--model` / `--effort`.
- **Other agent**: the thread keeps its id and transcript. The new agent starts a new session, and its first message carries the conversation so far. Full access stays on across the switch.
- Usage follows the agent that spends. Token and cost totals stay with the thread.

## Continue in Claude Code

A Claude thread can be reopened in Claude Code itself: `rip claude [THREAD]` runs `claude --resume` in the thread's folder (without THREAD, the newest Claude thread of the current directory), and `/claude` in the TUI copies the same command, `cd '<folder>' && claude --resume <session>`, to the clipboard. `rip claude --print` only prints it. Claude threads that have not run yet have no session, and other agents are refused.

- Run it in the thread's folder and on its machine. For a thread of another host, `/claude` starts the status line with `on NAME:` and `rip claude --host NAME` prints the command; neither runs it for you.
- A thread that is working is not stopped or shared: Claude Code opens a copy of its session, and the two go different ways from there.
- What you do in Claude Code is not shown in rip: the thread keeps its own transcript.

## Questions from the agent (AskUserQuestion)

When Claude asks a question, a card replaces the approval bar. It shows one question at a time, with numbered options and an "Other" row where you type your own answer.

| Key | What it does |
| --- | --- |
| `1`-`9`, `↑↓` + `Enter` | choose |
| `Space` | toggle, in a multi-select question |
| typing | starts "Other" |
| `Shift+Tab` | back to the previous question |
| `Esc Esc` | skip (the agent hears that you skipped) |

All answers are sent together at the end. Questions work in every permission mode, `full-access` included. In Rex, the thread shows as blocked with `kind=question`. ACP agents have no such tool.

## Threads that start threads

Every thread except a worker gets an MCP server from ripd (`rip mcp`) with four tools: `thread_create`, `thread_send`, `thread_read` and `thread_list`. An agent can delegate to another thread and gets a message when that thread finishes a turn: a short excerpt (about 300 characters) of its last answer, with `thread_read` for the rest. Reports that arrive while the agent is busy wait in its queue as one message, so five children finishing are one turn, not five; a message of yours in the queue stays a message of its own, in its place. Limits: a thread can't message itself, can send at most 20 messages an hour to another thread, and agent-made threads nest at most 3 deep. With `host` the four tools work on another machine you linked with `rip host link`, and the same limits apply ([hosts.md](hosts.md#agents-delegating-to-another-machine)).
Inside the ripperdoc repository the server also offers `reload` (see [architecture.md](architecture.md#reload)).
