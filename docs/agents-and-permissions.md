# Agents and permissions

## Agents

| Agent | How ripd runs it | Notes |
| --- | --- | --- |
| `claude` | one long-lived `claude -p` per thread, stream-json, approvals over `--permission-prompt-tool stdio` | Model and effort can be chosen. `AskUserQuestion` is supported. |
| `grok` | `grok agent stdio` over the Agent Client Protocol (ACP) | Two modes only (see below). Uses its own default model. |
| `acp` | any ACP agent command you give | `rip thread new --provider acp "prompt" -- my-agent --stdio` |

ripd lists the agents it finds on its `PATH`. Only those can be picked in the TUI.

Agent processes that sit idle are stopped after 10 minutes (`RIPPERDOC_IDLE_SECS`, default 600). The next message resumes the session (Claude `--resume`, ACP `session/load`).

Pick the agent for new threads with `Ctrl+p` on Home (this session only) or the `agent` setting (saved). From the shell, use `--provider`:

```sh
rip thread new --provider claude --model opus --effort high "refactor the parser"
rip thread new --provider grok "summarise the open issues"
```

## Permission modes

`Shift+Tab` cycles through the modes. On Home it sets the mode of the next thread, and the choice is saved as `permission_mode`. In a thread, the change applies from the next turn.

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

Answer `2` on an approval card to save a rule for the thread's project. The card shows the rule first, and `y` confirms. Rules use Claude Code's own syntax:

| Request | Saved rule |
| --- | --- |
| a read-only command (`cargo test`, `ls`, `git status`, …) | a prefix rule: `Bash(cargo test:*)` |
| any other shell command | the exact command: `Bash(npm run deploy)` |
| `WebFetch` of a URL | the domain: `WebFetch(domain:example.com)` |
| any other tool | the tool name: `Edit` |

Prefix rules are only accepted for a fixed list of read-only programs. A compound command (`a && b`, pipes and so on) always gets an exact-match rule. A later request that matches a saved rule is allowed without asking. Always-allow exists for Claude threads only; ACP agents get Allow and Deny.

Manage rules from the shell:

```sh
rip rules                # same as `rip rules ls`
rip rules ls --json
rip rules rm 1a2b3c4d    # the id from `rip rules ls`, or a unique start of it
```

After `rm`, the next matching request asks again.

## Switching agent, model and effort mid-thread

In a thread, `Ctrl+p` (or `/model`, or a click on the agent/model in the prompt's caption) opens the agent layer. It has three rows:

- **Agent**: the agents ripd found.
- **Model**: `default`, `opus`, `sonnet`, `haiku`, `fable`.
- **Effort**: `default`, `low`, `medium`, `high`, `xhigh`, `max`.

`←→` change a row, `↑↓` move between rows, `Enter` applies and `Esc` closes. Model and effort apply to Claude only. The thread must be idle, so stop a running turn first.

- **Same agent**: the session continues, and the next turn runs with the new `--model` / `--effort`.
- **Other agent**: the thread keeps its id and transcript. The new agent starts a new session, and its first message carries the conversation so far. Full access stays on across the switch.
- Usage follows the agent that spends. Token and cost totals stay with the thread.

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

Every thread except a worker gets an MCP server from ripd (`rip mcp`) with four tools: `thread_create`, `thread_send`, `thread_read` and `thread_list`. An agent can delegate to another thread and gets a message when that thread finishes a turn. Limits: a thread can't message itself, can send at most 20 messages an hour to another thread, and agent-made threads nest at most 3 deep.
Inside the ripperdoc repository the server also offers `reload` (see [architecture.md](architecture.md#reload)).
