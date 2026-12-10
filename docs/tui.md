# The TUI

`rip` (or `rip tui`) opens the terminal UI. It is a single column (plus an optional thread sidebar) and works from 40 columns × 20 rows, so it fits a phone terminal.

```sh
rip                         # Home, against this machine and every saved host
rip tui --thread 3f2a       # open a thread directly (an id or a unique prefix)
rip --host mini             # only the host "mini" (see hosts.md)
```

## Layout

- **Home**: the logo and the tagline, under them one card of two columns on one row grid: `START` (New thread, Resume, Orchestrate, Settings, Help & keys, Quit, each with its key) and `RECENT THREADS` (the newest threads, finished ones too, one line each: the state glyph, the title, a `◇ host` tag for a thread of another machine, and `project · idle 12m`, or `needs you` in the attention colour on a raised row; `Ctrl+r all ›` at the right of the header). Item N of one column is on the line of item N of the other. A click opens a thread; a narrow screen (under about 68 columns) stacks the columns, a short one shrinks the logo first, then drops it. Above the prompt one line, `new thread in`, holds the [where-chips](#where-the-next-thread-goes). With no thread yet the right column says how to start (`NO THREADS YET`, three steps) and lists the machines (`MACHINES`: this one, each saved host, online or not). Type a prompt and press Enter to start a thread where the chips say. On the very first run a one-line tip (`rip setup skill`, `rip doctor`) shows under the logo; `Esc`, a click, or quitting once hides it for good.
- **Thread view**: the transcript, a status row (`⠋ Waiting for approval · 14s` and, at the right, `↓ 3.2k tok   [esc] stop`) and the prompt; there is no row of key hints (`?` lists the keys, and a list or a message that needs it says its keys under the prompt). The first row of the prompt box is `❯ ` and the cursor, and at its right end `model · mode` (`claude-opus-5-5 · auto`, the effort when one was chosen). Click the mode to pick one from a list (`Shift+Tab` still steps to the next), or click the model to change the agent and model.
- **Thread sidebar** (`Ctrl+b`): a column of about 30 columns on the left of Home and the thread, like the thread list of a GUI app. See [The thread sidebar](#the-thread-sidebar).
- **Thread card** (`Ctrl+Shift+a`): on a terminal with 110 columns or more, a card floats at the right of the transcript; `×` on it, `Ctrl+Shift+a` or Settings (`Agent card`) hides it and the transcript gets its width back. See [The thread card](#the-thread-card).
- **Overlays**: full-screen layers on top, such as the thread picker, Settings, the diff view, tool output, `/queue`, `/search` and the T3 import.
- **Cards**: `/help`, `/usage`, the mode list and the agent layer are cards over the screen they were opened from. `/help` lists keys and commands by group; typing filters them, the picked row opens its whole text, `Esc` clears the filter and then closes. `/usage` shows this thread (context, tokens, cost, the energy estimate) and each limit window as bars of its use (`used`) and of the time gone by (`elapsed`), named as Claude Code names them: `Session (5h)`, `Weekly · all models`, `Weekly · Opus`, `Weekly · Sonnet`, `Weekly · Fable`, `Usage credit`; a window also has a `trend` line of its use over the period (from the samples ripd keeps); a window says something only when it is close to its limit, reached, or running on usage credit. Under `History` come a bar for each of the last 14 days (input plus output tokens, the cache read and written under them), a sparkline of the last 24 hours and a bar for each model; the history is asked from ripd when the card opens (`loading…` until it answers, `history starts today` while nothing is recorded). `↑↓` scroll, `y` copies it. Clicking the context or limit chips of the header opens it too.

The header of a thread is `▍RIPPERDOC · 4 threads · 1 needs you` on the left (`▍RIP` under 60 columns; the count of threads from 80 columns; `needs you` counts the threads that wait, the open one too, and a click on it lists the others), and nothing else on the left (the folder, branch and title are the sidebar's and the card's); under it a subtle rule, which joins the sidebar's. On the right `ctx ▰▰▰▱▱▱▱▱▱▱ 41%` (the context window: a 10-cell bar from 100 columns, 5 from 70, the percentage alone below that; warm from 75%), the one rate-limit window that is closest to its limit (`5h 18%`; no reset time, no other windows; warm from 80%; `credit` when running on usage credit) and, from 100 columns, the energy estimate of the thread as `eco 0.3 Wh` (`eco` in [configuration](configuration.md)). At 45 columns it keeps the context and the percentage. The sentence of the old header about each window is in `/usage`. `/usage` (or a click on those chips) shows the full picture, including the token counts and the cost.

Tool calls between two agent messages collapse into one line (`◈ Ran 3 commands, edited 2 files`). Click it, or press `Ctrl+t` (Settings has it as Tool call density), to unfold. Subagents get one line each (`⧉`).

### Edits

An `Edit`, `MultiEdit` or `Write` that went through shows its diff under the band, whether the tool group is folded or not: `Edit src/a.rs +3 -1`, then the changed lines the way `/diff` draws them (sign, tint, `⋯` where unchanged lines are skipped; `Write` and an edit that creates a file are all added). The line numbers are the ones the tool's result gives (Claude's `cat -n` snippet); when the result does not say where the edit is, the gutter has no numbers rather than wrong ones. A diff longer than ten rows is cut with `⋯ N more lines`; click its band, or jump to it with `[` / `]` and press `Enter`, to open the rest, and again to fold it back (`Ctrl+t` opens them all). A shorter one folds to its band. An edit that failed is the plain call and error line. ACP agents (Grok) give the same block from the same `old_string`/`new_string` input, or from a `diff` entry in the result.

### Command cards and the drawer

Each shell command of the agent is a card inside that band: a status mark (a spinner while it runs, `✓`, `✕`), the command, how long it took, and for a failure the exit code. While it runs, the last rows of its screen sit under it and update twice a second (only while the card is in view). A success is one line; a failure stays open with its last output. Click a card, or jump to it with `[` / `]` and press `Enter`, to open or close its output; `Ctrl+t` opens all of them.

In Rex, `[open]` on a card (or `Ctrl+Shift+t`, which takes the card you jumped to, else the newest command of the thread) puts the command in the **drawer**: one split under the TUI, about a third of the window, with its output file, or a live view of its window while a long command runs in another Rex session. A long command (a dev server, a watcher) has no drawer: `rx` starts it in a split on the right of the TUI, in your window, and `[open]` on its running card focuses that split. A server's split stays until the agent stops it (`rx --stop`). There is only ever one drawer: opening another replaces it, `[close]` or `Ctrl+Shift+t` puts it away. Pop-outs use the same drawer. A command that listens on a port also has `[open :PORT]`, which opens that address in the browser of the Rex client. Outside Rex the commands run plainly and a card shows the tool result when it arrives, with no button. How `rx` runs the jobs: [rex.md](rex.md#the-rx-wrapper).

## Keys

These tables list the keys of `crates/rip/src/tui/keys.rs`, by where they apply; `/help` groups the same list by what the keys do (Conversation, Navigation, Threads, Panes, Settings). `/help` and the hints of the pickers and menus come from that list, and this page follows it.

The letter shortcuts are `Ctrl+Shift+letter`, not `Alt+letter`: with Option (Alt) a Mac types special characters, so a terminal never passes them on. They need a terminal that reports the key (the kitty keyboard protocol: Rex, Ghostty, kitty, WezTerm); `Alt` stays on the arrows, `Enter` and `Backspace`.

### Prompt

| Key | What it does |
| --- | --- |
| `Enter` | send; in a turn it steers (the agent takes it after its current step), or queues: Settings |
| `Shift+Enter` | new line (also `Alt+Enter`, `Ctrl+j`) |
| `Ctrl+c` | clear the prompt (`Ctrl+z` brings it back); empty: stop a turn, twice quit |
| `Ctrl+z` | undo the last edit of the prompt |
| `Ctrl+y` | paste what `Ctrl+w`, `Ctrl+u` or `Ctrl+k` cut last |
| `Ctrl+Shift+h` | find one of your earlier messages and put it in the prompt (`/history`): typing filters, `↑↓` pick, `Enter` uses it, `Esc` closes |
| `Alt+←` `→` | a word at a time; `Ctrl+a` / `Ctrl+e`: line start / end |
| `Ctrl+w` `u` `k` | cut a word, to the line start, to the line end |
| `Ctrl+v` | an image or the text from the clipboard |
| `Ctrl+x` | remove the last chip, or take the last queued message back |
| `Ctrl+Shift+e` | write the prompt in `$VISUAL` / `$EDITOR` (`/edit`) |
| `?` | this list (on an empty prompt) |
| `Tab` | complete the word: `/` commands, `$` skills, `@` files |
| `↑↓` | move in the list |
| `Esc` | close the list |

### Thread

| Key | What it does |
| --- | --- |
| `Esc` | empty prompt, idle thread: give the keys to the conversation (the last block is selected, like `↑`); from the conversation, or with text in the prompt: back to Home (the draft is kept). A popup or layer closes first |
| `Esc Esc` | stop the turn (the second `Esc` within 0.8 s) |
| `Ctrl+s` | in a turn, the follow-up `Enter` does not do: queue it (or steer, when Settings make `Enter` queue) |
| `PgUp` `PgDn` | the transcript (also `Alt+↑` `↓` and the wheel) |
| `Ctrl+u` `d` | half a page up, down (empty prompt) |
| `Ctrl+e` | the end of the transcript |
| `↑` `↓` | walk the conversation block by block (a message, a thought, a tool group): with an empty prompt, or once a block is selected; with text on several rows they move in it. `↓` past the last block, a click on the prompt or typing gives the prompt the keys back (also `[` `]` and `Ctrl+↑` `↓`) |
| `Enter` | open or close the thought or tool group the jump landed on (empty prompt; a click on its band does the same) |
| `Ctrl+t` | expand or fold all tool calls and subagents |
| `F3` | what the thread changed, per turn: `←→` turns, `u` puts a turn back (`/diff`, `/undo`) |
| `F4` | the last image of the thread, full screen (`/image`) |
| `Ctrl+Shift+o` `Ctrl+Shift+v` `Ctrl+Shift+p` `Ctrl+Shift+l` | pop out into the drawer: the diff, the file of the last tool call, this thread, its log (`/pop`) |
| `Ctrl+Shift+t` | the terminal of a command card in the drawer, or put it away |
| click | a tool line opens the full output of its turn (`/output`); `[Copy]` copies a code block; `[esc] stop` stops the turn |
| `Shift+Tab` | the next permission mode; a click on it, or /mode, lists them all |
| `F2` | Settings: theme, colours, cleanup (`/settings`) |
| `Ctrl+o` | Orchestrate: start a program or watch one (`/orchestrate`) |
| `Ctrl+p` | agent, model and effort |
| `Ctrl+r` | pick a thread |
| `Ctrl+b` | the thread sidebar: show it (`↑↓` `Enter` open a thread, `Esc` back to the prompt) or hide it |
| `Ctrl+Shift+a` | the thread card at the right (wide terminals): `Ctrl+Shift+a` again gives it the arrows (`↑↓` choose an agent, `Enter` opens it, `Esc` back), once more hides it |
| `Ctrl+n` | a new thread |
| `Ctrl+Shift+n` | the next thread that needs you (`/next`) |
| `Ctrl+g` | wheel and touch scrolling on or off |
| `Ctrl+q` | leave at once (`Ctrl+c` twice does too) |

### Approval

| Key | What it does |
| --- | --- |
| `1`-`4` | allow once, always allow, deny, deny with a reason |
| `↑↓` `Enter` | move to an option and answer it |
| `[` `]` | another request, when several wait (also `←` `→`) |
| letter | typing starts the reason of a deny; a letter never answers |
| `y` | save the rule of "always allow" |
| `Esc` | back out of the rule or the reason |
| `Enter` | send the reason with the deny |

### Question

| Key | What it does |
| --- | --- |
| `↑↓` | between the options |
| `1`-`9` | an option |
| `Enter` | the next question, then send |
| `Esc Esc` | skip the question |

### Home

| Key | What it does |
| --- | --- |
| `↑↓` `Enter` | the menu above the prompt |
| `Tab` | empty prompt: the where-chips above it (machine, folder, branch): `←→` move, `Enter` or `↓` opens one, `Esc` back; with text in the prompt `Tab` completes as before |
| `Shift+Tab` | the permission mode of the next thread (a click lists them) |
| `Ctrl+p` | agent, model, folder (and host) of the next thread |
| `Ctrl+o` | Orchestrate: start a program or watch one (`/orchestrate`) |
| `Ctrl+b` | the thread sidebar (it lists the threads at work) |
| `Ctrl+Shift+i` | import T3 Code threads (`/import`; `Ctrl+t` is the tools key of a thread only) |
| `F2` | Settings: theme, colours, cleanup (`/settings`) |

### Where the next thread goes

The line above Home's prompt shows `new thread in` and three chips: `◇ This Mac ▾` (the machine), `▸ ~/code/app ▾` (the folder) and `⎇ main ▾` (the branch), and at the right `Tab  change where`. They show and edit the same thing as the folder and host of `Ctrl+p`. Focus them with `Tab` on an empty prompt (`←→` move, `Enter` or `↓` opens a popover, `Esc` back) or click one. A popover is a card above its chip; a click on a row picks it, a click outside closes it.

- **Machine**: this one, each saved host (`online · 2 running`, or `offline`), and `+ link a machine…`, which says to run `rip host link` in a terminal. Picking a machine goes on to its folders.
- **Folder**: the folders where threads ran on that machine, newest first, and `› type a path…` (a folder that exists here; an absolute path on a host).
- **Branch**: the local branches of the folder, newest first, the current one marked `current`, and `+ new branch from main…` (a name of letters, digits, `.` `_` `-`). `Enter` on another branch starts the next thread in a [git worktree](worktrees-and-undo.md) based on that branch, a new name in one on a new branch `rip/<name>` from the current one; the chip then says `⎇ feature · worktree`. `c` checks the branch out in the folder instead, only when `git status` shows nothing changed and no thread of this machine is running in that folder; otherwise a line says why and nothing happens. The branches of another machine are not listed: its branch chip says `⎇ default` and is not interactive.

In a thread, `/branch` (or a click on the branch row of the card, for a thread on this machine) opens the same popover for the thread's folder. There `c` also waits while the thread's own turn runs, and `Enter` starts a new thread in a worktree of the branch (the open one stays where it is).

### Thread picker

`Ctrl+r` opens it. Type to filter; the threads are one flat list, newest first, under muted `TODAY`, `YESTERDAY` and `EARLIER` rows (the cursor skips them), each row naming its project and, for a thread of another machine, a `◇ host` tag. The header reads `THREADS › filter` and, with a saved host, a `◇ all machines ▾` chip (a click or `Tab` goes on: all, this machine, each host). The card is as tall as its list (one line says so when there is none).

| Key | What it does |
| --- | --- |
| `Enter` | open the selected thread |
| `↑↓` | move in the list; typing filters it |
| `Esc` | close the list |
| `Tab` | filter by machine: all, this one, each saved host |
| `Ctrl+l` | show or hide archived threads |
| `Ctrl+a` | archive or unarchive the selected thread |
| `Ctrl+d` | delete the selected thread (asks `y` first) |

### T3 import

`Ctrl+Shift+i` on Home (or `/import`) opens the list.

| Key | What it does |
| --- | --- |
| `Enter` | import the marked threads and open the first |
| `Space` | mark or unmark the selected thread |
| `a` | mark every thread |
| `Esc` | close the list |

## The thread sidebar

`Ctrl+b` shows a column on the left, `Ctrl+b` again hides it (on `Home` and in a thread alike; a thread has no footer of hints, the key is in `?` help and in Home's footer). It has a muted `THREADS` label and under it every thread of this client as one flat list, the ones that work or wait for you first, then the rest, the newest first; a child is indented under its parent. A thread is a state glyph and two lines with two blank ones between rows: the title, and under it `agent · state time` in muted text: `claude · running 1m12s` (the spinner, yellow), `grok · needs you` (`◆` and the line in the attention colour, magenta in `ripperdoc`), `claude · done` (a turn that finished in the last ten minutes, `✓` green), `claude · idle 2h` (`○`), `waiting · 2 agents` (the spinner, yellow: the turn is over but its background subagents still run; `claude · waiting · 2 agents` where the column is wide enough, the same on Home's recent threads), `claude · on vps` (a quiet thread of another host, `⇄` cyan), `claude · failed` (`✕`).

The selected row is a card: a rounded box whose border and faint tint are the colour of its state (magenta when it needs you, yellow while it works, green when done, the strong line colour on the raised ground when quiet). The open thread is that card; while the sidebar has the keys the cursor is the card with a stronger tint (a full-colour border) instead; the row under the pointer has a faint raised ground and no border. The card's edges take the blank line next to its own row, so the list does not move when the selection does and one full blank line stays between the card and its neighbours (Home's recent threads and Orchestrate's rows follow the same spacing); the tint stays on the cells inside the frame, the frame itself is on the column's own ground. Under the open thread are its subagents (the Agent tool's, not threads), indented like a child thread: a glyph (the spinner, `✓`, `✕`), the task, and under it `running · 1m12s` or `done · 4s` in muted text; the running ones first, four of them, then a muted `+ N more` (the card at the right lists all). `↑↓` reach them, and a click or `Enter` opens the agent's view, as the card does. With nothing to list it says what goes there.

The list shows eight threads; the quiet ones after them fold under `+ N more` (a click or `Enter` lists them, `- show fewer` folds them again). What works, waits for you or is on the way to the open thread is never folded, and one quiet row is not worth a `more` row of its own.

- **Keys**: `Ctrl+b` gives the sidebar the arrows: `↑↓` `PgUp` `PgDn` `Home` `End` move, `Enter` opens the thread, `Esc` gives the keys back to the prompt (typing does too). A click on a row opens it, the wheel over the column scrolls it (not the transcript).
- **Programs**: a thread that leads an [Orchestrate](#orchestrate) program has the program above it (`slug  working/total`); a click on it opens its program view.
- **When it is there**: hidden with a single thread. It opens by itself when a child thread appears under the open thread, a subagent of it starts, or an Orchestrate program starts, on a terminal of 100 columns or more; on 60 to 99 columns only `Ctrl+b` shows it (a third of the width, 24 to 32 columns), and under 60 the key says so. After you hide it on a thread (or on Home) it does not open again by itself there; `Ctrl+b` brings it back.
- **Data**: the thread list the TUI already follows and the activity ripd sends for running threads. Nothing is polled. Threads of other hosts are listed too.

## The thread card

On a terminal of 110 columns or more (what the sidebar leaves of it) the thread has a card at the right of the transcript, on the raised surface with a rounded border in the subtle line colour. The transcript is narrowed to end before it; the header and the prompt keep the width. `Ctrl+Shift+a` shows it, gives it the keys (`↑↓` choose an agent, `Enter` opens it, `Esc` gives the keys back) and hides it. The `×` in its top row hides it too, and the card then gives its width back to the transcript. The choice is kept: Settings has it as `Agent card` (`shown` / `hidden`, the config key `agent_card`), and `Ctrl+Shift+a` brings it back (the key is in `/help`).

- **Machine**: the name of the machine the thread runs on (this one, the `--host` / `--remote` name, or the saved host) and, for a thread on this machine, `Open in editor`: the thread's directory in `$VISUAL` (unless it is a terminal editor such as `vim`), else `code`, else the system opener. These rows are quiet: aligned in one column, the glyph and the words muted.
- **Git**: the branch of the thread's directory and `Changes +N −M`, the lines added and removed since `HEAD` (staged, unstaged and new files). A click on it opens the diff view (`/diff`). ripd answers (`thread.git`), so it is right for threads on other hosts too. It is asked when a thread opens, when a turn ends and when an `Edit`, `Write` or `Bash` call returns; never on a timer.
- **Agents**: under a muted `AGENTS` label (with how many run), the subagents of the thread, a bounded list in the form of the sidebar's rows: a glyph column (the spinner, `✓`, `✕`) and the task, under it `state · time` in muted text (and, for a running one, its last tool call). The running ones come first, four of them, then `+N more` (a click or `Enter` lists them all, `show fewer` folds them again). The finished ones are a group of their own under `Finished N` (the same two lines, in the quiet colour); it is open by itself when three or fewer finished or nothing runs, folded otherwise, and a click or `Enter` on its header folds or opens it; it too lists four and `+N more`. The header and the `more` rows are rows of the list like the agents (`↑↓` `PgUp` `PgDn` `Home` `End` move over all of them). What does not fit the card (at most 16 lines of the list) scrolls: with the cursor, or with the wheel over the card; `↑ N` in the header and `↓ N more` below say so.
- **An agent's view**: `Enter` or a click on an agent opens everything it did, read-only, in a text layer (`Esc` closes it, `y` copies it as plain text), from the start (a running agent's view follows the end; `Home` goes back). It is laid out like the tools layer below: its task as a message block, its text as markdown, its thinking, and each tool call as a header with its input and its result. A foreground agent's view is its prompt (from its `Agent` call) and every event of the stream with its id as `parent` (claude does not forward its text, so these are its tool calls and results). A background agent's tool result names its transcript (`output_file`): while its view is open ripd (`agent.tail`) reads that file from its beginning (a file over 32 MB from its end), in pages of 512 kB that the view asks for one after the other, and then from the last offset once a second until the agent ends.

## Slash commands

Type `/` in the prompt to open the list. Commands marked "thread" only work inside a thread. The agent's own commands and skills (`$name`) appear in the same popup.

| Command | Thread only | What it does |
| --- | --- | --- |
| `/attach PATH` | | attach an image or a file |
| `/settings` | | open the settings: theme, colours, cleanup, … (`F2`) |
| `/help` | | keys and commands, grouped and filterable (also `?`) |
| `/new` | | a new thread (`Ctrl+n`) |
| `/resume` | | pick a thread (`Ctrl+r`) |
| `/home` | yes | back to Home (`Esc`) |
| `/next` | | the next thread that needs you (`Ctrl+Shift+n`) |
| `/branch` | | the branches of this thread's folder: start a thread in a worktree of one, or check one out |
| `/model` | | agent, model and effort (`Ctrl+p`) |
| `/mode` | | pick the permission mode (`Shift+Tab`: the next one) |
| `/tools` | yes | expand or fold the tool calls (`Ctrl+t`) |
| `/history` | | find an earlier message and reuse it (`Ctrl+Shift+h`) |
| `/output` | yes | the tools of the last turn in a text layer (also a click on a tool line): each call is a header (the tool and its description, command or path), its input under it (a command as a code block with its real lines, a JSON input as `key: value` with strings unescaped), its result in muted rows; what is long is cut with `⋯ N more lines`, a click on that row opens it, `e` opens or closes every fold, `y` copies the plain text |
| `/steer TEXT` | yes | send TEXT into the running turn (what `Enter` does in a turn by default) |
| `/queue [clear]` | yes | the queued messages; `clear` drops them |
| `/diff` | yes | what the thread changed, per turn (`F3`) |
| `/image` | yes | the last image of the thread, full screen (`F4`) |
| `/undo` | yes | the diff view on the last turn; `u` puts it back |
| `/pop [diff \| file PATH \| thread \| log]` | yes | show it in the drawer under the TUI (`Ctrl+Shift+o` `v` `p` `l`) |
| `/fork [TURN]` | yes | a new thread from this conversation |
| `/search TEXT` | | find a message in all threads |
| `/copy` | yes | copy the last reply to the clipboard |
| `/claude` | yes | copy the command that continues this thread in Claude Code ([details](agents-and-permissions.md#continue-in-claude-code)) |
| `/usage` | | what this thread used, and the limits |
| `/edit` | | write a prompt in `$VISUAL` / `$EDITOR` (`Ctrl+Shift+e`) |
| `/orchestrate` | | start or watch a program (`Ctrl+o`) |
| `/import` | | import T3 Code threads |
| `/mouse` | | wheel and touch scrolling on or off (`Ctrl+g`) |
| `/quit` | | leave (`Ctrl+q`) |

## Orchestrate

An Orchestrate **program** is one big task done by several agents. A **coordinator** thread reads your task, splits it into **units** (one piece each) and starts a **worker** thread for every unit. When a worker finishes, its report lands in the **inbox**; the coordinator reads the inbox, marks the unit done or failed and starts the next worker. When it needs an answer from you it parks a **gate**, a question with options. You decide the task; the agents do the splitting, the work and the bookkeeping, and everything is kept by ripd (`rip orch` is the same bookkeeping on the command line).

`Ctrl+o` (or `/orchestrate`, or Orchestrate on Home) opens it. With no program yet you get the form; otherwise the list of programs, with "New program" under it (`n`). Inside a coordinator's or a worker's thread, `Ctrl+o` opens the view of its program.

### The form

| Field | What it is | Default |
| --- | --- | --- |
| Name | A short name that tells programs apart, e.g. `login-redesign`. Letters, digits, `-`, `_` and `.`; one program per name. | none: required |
| Agent | The agent that runs the coordinator, which picks the agents of its workers. `←` `→` changes it. | your current agent |
| Task | What the whole program should get done, in plain words: "move every screen to the new design system, one PR per screen". | none: required |
| Folder | Where the agents work: the folder `rip` was started in. Shown, not editable. | |

The field with the focus has one line of help under it; the others are just their label and value. What is wrong is said under the field: nothing is complained about before you press `Enter`, a bad or taken name is told while you type. `Enter` starts the coordinator and shows the program; if ripd refuses, its reason is under the Start button. `Tab` / `↑` `↓` move between fields, `Ctrl+p` switches the agent anywhere, `Esc` goes back.

### The program view

```
 Orchestrate  login · 1 working · needs you: 1 gate, 1 approval
 Coordinator ─────────────────────────────
 ● coordinator                        waiting · 2m ago
     waiting for 1 worker
 Workers · 3 ─────────────────────────────
 ⠋ u1  Move the login screen …         working 1m02s
     Running cargo test
 ✓ u2  Rewrite the signup form        done · 2m ago
     feat/signup · PR #42
 ◆ u3                                  needs you 12s
     asks to run a tool: open its thread to allow or deny
 Inbox · 1 unread ────────────────────────
 ● u2 → coordinator                              done
     Signup form rewritten, tests pass.
 Gates · 2 ───────────────────────────────
 ◆ g1  Merge the login PR now?              needs you
     yes / no · default no
```

Every row has one state, shown as the same glyph and colour in every section:

| Glyph | Word | Meaning |
| --- | --- | --- |
| `⠋` | `working` | the thread is at its turn |
| `◆` | `needs you` | a gate or an approval waits for you |
| `✕` | `failed` | the turn or the unit failed |
| `✓` | `done`, `reported` | the unit is done; or the worker ended its turn and its report is in the inbox |
| `●` | `idle`, `waiting` | nothing is running: a worker whose turn ended without a report, a unit not started, or the coordinator waiting for workers or for you |

- **Coordinator**: its state, and what it waits for (`waiting for 2 workers`, `waiting for your answer at gate ship`, `all 3 units done`).
- **Workers**: one row per unit: the glyph of its state, the unit id, what the unit is for (the GOAL of its brief), the state in a word and how long. The line under it is what the worker does right now (`Running cargo test`), or, once it stopped, the unit's branch and PR.
- **Inbox**: reports the coordinator has not read yet, counted in the section title and nowhere else. Once it reads them (`inbox_drain`) they leave; the worker's thread keeps its whole answer.
- **Gates**: questions the coordinator parked for you, and every thread of the program that waits for an approval. A gate is answered here: `Enter` on it (or a click) opens its choices, `↑` `↓` and `Enter` or a digit answer, `Esc` leaves it unanswered (`rip orch gate resolve ID ANSWER` does the same on the command line). An approval is answered in its thread.

`↑` `↓` select a row, `Enter` or a click opens its thread (an inbox row opens the worker that wrote it), `Esc` goes back to the list. The view reads ripd every two seconds and is live for the threads; only answering a gate changes ripd's data. Without ripd's bookkeeping (`ripd gave no program data` in the header) the coordinator and the workers are still listed from the thread list.

In a coordinator's or a worker's thread, what ripd wrote there (`inbox: 1 new`, a thread's report, the brief the agent started with) is a muted line or a band that opens on a click, never a message with the bar of your own.

A child thread's report to its creator (`[ripd] thread ID (TITLE) finished:` and its answer) is one row in the parent's conversation, `› ✓ Check the config notes · finished  [open]` (`✕ … failed` for one that did not make it): `✓`/`✕` is how it ended, a click (or `Enter` on the selected row) shows the text behind it, `[open]` goes to that thread. One with no text is `↳ ✓ …`. While the parent is busy the reports wait in its queue as `↳ ✓ … · queued` rows (a click opens the queue); more than three in a row are one `› N threads reported` row that opens into them. They never show the `queued · click to steer` line. Reports that arrived while the parent was busy come in one message, and are one row each as well.

## Completion

The last word of the prompt opens a popup (at most 8 rows, fuzzy match):

- `/` lists commands: the TUI's own and the agent's.
- `$` lists the agent's skills and inserts `/name `.
- `@` (at the start or after a space) picks a file in the thread's directory (`git ls-files`, or a directory walk outside git), plus the agent's MCP servers.

`Tab` or `Enter` accepts. While the popup is open, `↑↓` (or `Ctrl+p` / `Ctrl+n`) move in it. `Esc` closes it until the text changes.

## Approvals

When an agent wants to run a tool, a card with a rounded border appears above the prompt (the attention colour, on its tint in `ripperdoc`): `◆ Bash wants to run  cargo test -p ripd acp::map` and, on one row under it, the options: `1 Yes   2 Always in this project   3 No   4 Tell it what to do` (the numbers in the marker colour, the words muted; on a narrow screen the row wraps to a second line, whole options only). The status row under it says `Waiting for approval · 14s` (or `Waiting for your answer` for a question) and for how long the oldest request has waited.

| Key | Option |
| --- | --- |
| `1` | Yes: allow once |
| `2` | Always in this project: shows the rule it would save (e.g. `Bash(cargo test:*)`); `y` saves it |
| `3` | No: deny |
| `4` | Tell it what to do: deny with a reason, type it, then `Enter` |

Each option is a click target of its own, or walk them with `←` `→` (`↑` `↓` too) and answer the lifted one with `Enter`. Typing a letter starts the reason of a deny, so a stray key never approves anything. `Esc` does not dismiss a card. If several requests wait, `[` `]` switch between them.
Grok and other ACP agents only offer Yes and No. Rules are covered in [agents-and-permissions.md](agents-and-permissions.md#always-allow-rules).

## Esc and Ctrl+C

In a thread:

| | Agent idle | Agent working | Approval waiting |
| --- | --- | --- | --- |
| `Esc` | empty prompt: select the last block; then (or with text in the prompt) back to Home, the draft is kept | the first press arms; a second within 0.8 s stops the turn | does nothing |
| `Ctrl+c` | clears the prompt if it has text (`Ctrl+z` restores it); on an empty prompt, press twice to quit | clears the prompt if it has text, otherwise stops the turn | same as agent working |

`Ctrl+q` always quits at once. Quitting never stops the agents: they keep running in `ripd`.
On Home, `Esc` clears the prompt and its chips (`Ctrl+z` brings the text back). While the completion popup is open, `Esc` only closes the popup.

## Drafts and history

- Home and every thread keep their own unsent draft.
- `Ctrl+Shift+h` (or `/history`) opens a finder over earlier messages: this thread's first, then those from all threads (the last 100). Typing filters them as you go, `Enter` puts the picked one in the prompt, where you can edit it. `↑↓` are the conversation's, not the history's.
- `Ctrl+z` undoes prompt edits. `Ctrl+y` yanks the last cut.

## Working with a running agent

- **Queue**: `Ctrl+s` while the agent works queues the message (`Enter` queues instead, if `follow_up=queue`). The queue shows above the prompt. `Ctrl+x` takes the last message back, and `/queue` lists them all (`x` removes, `e` edits, `Enter` steers with that entry).
- **Steer**: `Enter` (`Ctrl+s` with `follow_up=queue`) or `/steer TEXT` sends the message into the running turn: Claude takes it after the tool calls it is running, and its background subagents keep going (a turn stuck on an approval, with no subagents running, is cut short and the message starts the next one; ACP agents have the turn cancelled first; `Esc Esc` still stops the turn).
- **Stop**: `Esc Esc`, or `Ctrl+c` on an empty prompt. After a stop the queue is paused; press `Enter` on the empty prompt to resume it.

## Diff, undo, fork, search, copy

- **Diff** (`F3`, `/diff`): shows what the thread changed, all turns first. Each file is a header strip (status, path, `+N -M`) over its lines: the line number (the new file's; the old one on a removed line), the sign, the text, a changed line tinted from the sign to the edge (in the `terminal` theme, which keeps your background, in the colour of its sign instead), and `⋯ N unchanged lines` where the diff skips some (with the function git names). The pop-out (`rip view diff`) draws the same rows. `←` `→` (or `[` `]`) walk the turns. `Tab`/`n` and `Shift+Tab`/`p` move between files, and `Enter`/`Space` folds a file. `u` restores the files to before the turn shown, which also undoes every later turn. It asks `y/N` first and warns about files edited outside the agent. `Esc`/`q` closes the view.
- **Undo** (`/undo`): the diff view on the newest turn.
- **Pop out** (`/pop`, `Ctrl+Shift+o` diff, `Ctrl+Shift+v` file, `Ctrl+Shift+p` thread, `Ctrl+Shift+l` log): the same thing in the drawer under the TUI (see [rex.md](rex.md#the-drawer)). The diff and the file (`/pop file PATH[:LINE]`, default: the file of the last tool call) update live; `q` closes the pane. Outside Rex, on a phone-sized terminal, with an ad-hoc `--remote` or for a file of another host, nothing opens: the TUI shows the diff, the file (a text layer) or the output of the last turn itself, and says why in one line.
- **Fork** (`/fork [TURN]`): a new thread with the conversation up to that turn.
- **Search** (`/search TEXT`): every word must match, and the last word matches as a prefix.
- **Copy** (`/copy`, or `y` in a text layer): copies through OSC 52, which works over ssh if the terminal allows it (up to about 70 kB), and, when not in an ssh session, also through `pbcopy`, `wl-copy` or `xclip` (set `RIPPERDOC_NO_CLIPBOARD=1` to skip the tool). **Drag** over the transcript selects text and copies it on release (`copied N lines`); the gutter and rails are left out, and `Esc`, a click or any key lets go.

Details: [worktrees-and-undo.md](worktrees-and-undo.md).

## Attachments

Click an image in the transcript, or press `F4` / `/image` for the last one of the thread: it opens as large as the window allows (a small one is enlarged), centred, with `Esc:close` centred right under it; any key closes it. Paste or type an image path into the prompt and it becomes a chip (`[img: name]`). You can also use `/attach PATH`, or `Ctrl+v` to attach the clipboard image (macOS). `Ctrl+x` removes the last chip.
From the shell: `rip send <thread> "look at this" --attach shot.png`.

## Mouse

The prompt and the conversation take turns having the keys. With the keys the prompt is bright and has a cursor and no placeholder; while you browse (a block selected, or the view scrolled away with an empty prompt) its frame and text are dim, `message` shows and there is no cursor. When the view is off the end of the thread a small pill, `↓ bottom` (or `↓ 3 new` while rows arrive), sits above the prompt: click it, or press `Ctrl+e`. The selected block is framed in the margins beside it (`┌┐` above, `│` down both sides, `└┘` below); a band that is open is one block with the rows it opened. When no empty row sits above or below it (blocks of one kind sit together) the corners go on its own first and last row instead, and a block of one row is bracketed `[ ]`, so the frame is always whole.

Mouse capture is on by default: the wheel scrolls, and you can click menu rows, picker rows, tool lines, each approval option, the model and the mode in the prompt and `[esc] stop` (it does what its key does). Drag over the transcript to select and copy text. What a click would hit is lifted under the pointer. To use the terminal's own selection instead, hold Shift (Option on macOS), or turn capture off in Settings (Capture mouse) or with `Ctrl+g` (saved as `mouse=off`); the footer does not list it.

## Links and terminal features

A `path:line` of a file that exists (relative paths are of the thread's folder), a URL and the id of another thread are links in the transcript, the diff and the text layers. A click opens a path in VS Code (`vscode://file/…`) and a URL in the browser, on this machine; a thread id opens that thread. They are also OSC 8 hyperlinks, so a terminal's own modifier-click works, over ssh too. Paths of a thread on another machine are not linked. Only `http(s)` and `vscode://file/` are ever opened.

Besides OSC 8, the TUI sends these only to terminals that understand them (it looks at `TERM` and `TERM_PROGRAM`; nothing at all for `TERM=dumb`):

| Sequence | What | Sent to |
| --- | --- | --- |
| DEC 2026 | every frame is drawn at once, no flicker while text streams | everything but dumb terminals |
| OSC 22 | pointer shape: a hand over what a click does, the text cursor over the prompt and the transcript | Rex, Ghostty, kitty, foot |
| OSC 9;4 | the tab's progress: running (indeterminate), waiting for you (warning), failed (error) | Rex, Ghostty, Windows Terminal |
| OSC 777 | a desktop notification when a thread needs you or finishes while the window is unfocused, on a host without `osascript` (Linux); a thread that is open is announced by the status above instead | not Rex |

Everything is put back on exit. On macOS the notification is `osascript`'s, in Rex the status (OSC 7501).

## On a phone (about 45 columns)

The TUI is built and tested at 45 columns. Some tips:

- Keep the theme at `terminal`: it uses your terminal's own colours, so light and dark mobile themes both stay readable. Paddings shrink from 2 to 1 column below 60 columns.
- Tap instead of typing: approval options, question options, picker rows, the model and the mode are all tappable.
- `Ctrl+Shift+n` (or `/next`) jumps to the next thread that needs you.
- A finger drag scrolls where the terminal turns it into wheel events.
- At narrow widths the header drops whole items (it never cuts one in half), and there is no row of key hints in a thread. `?` lists the keys.
- The logo (up to 116 columns, 2×3 sextants in Rex and Ghostty, 2×2 quadrants elsewhere) switches to a 44×4 version at 45 columns or less, and to a single line below that.
- Rex mobile has no file picker for terminals. Copy files with `rex cp FILE :dir/` from a computer, then attach the host path.

See [rex.md](rex.md#rex-mobile) for the Rex side.

## Reduced motion and colour

The Home logo animates, and while an approval or a question card waits for you its frame pulses (the colour fades halfway to the ground and back, the tint a little brighter at the peak, two seconds a cycle, like the landing page; the clock ticks only while such a card is shown, and not in the `terminal` theme). Both stay still with `anim=off`, `RIPPERDOC_NO_ANIM=1`, `RIPPERDOC_REDUCED_MOTION=1`, `NO_COLOR`, `TERM=dumb`, or no TTY. See [configuration.md](configuration.md).

## Theme & layout

For anyone building a screen. Colours and spacing are a small system; use it, do not style by hand. Both parts come from [Grok Build](https://github.com/xai-org/grok-build) (Apache-2.0): the palette and the roles from `xai-grok-pager-render/src/theme/`, the rows, blocks and spinner from `xai-grok-pager/src/views/{modal_list,turn_status}.rs`, `views/welcome/menu.rs`, `scrollback/blocks/{user,thinking}.rs` and `xai-grok-pager-render/src/glyphs.rs`.

### Colours: `tui/theme.rs`

Every colour is a `Role` (`use super::theme as th`); a theme is a palette of them (`th::NAMES`, setting `theme`). Never write `Color::`, `Rgb(`, `Modifier::REVERSED` or a hex value outside `theme.rs`: a test (`tests_design.rs`) fails on it. The one exception is `logo.rs`, which turns its inks into role colours.

| Role | Use |
| --- | --- |
| `BG`, `RAISED`, `BAND`, `HILITE`, `HOVER` | surfaces: ground, a block or popup, a summary line, the selected row, the row under the pointer (always subtler than `HILITE`) |
| `TEXT`, `SECONDARY`, `MUTED`, `DIM`, `FAINT` | text from strong to hardly seen; `DIM` is for decoration (rules, separators), `FAINT` for text |
| `ACCENT` | the one accent: markers, keys, focus. `LINK` is `ACCENT` (underline it). Colour is otherwise for state and code |
| `OK`, `WARNING`, `ERROR`, `RUNNING` | state, and the dots that show it |
| `BORDER`, `BORDER_FOCUS`, `BAR` | frames, and the `┃` of a block (decoration, never text) |
| `CODE`, `PATH` | inline code, paths |
| `BRAND` | the logo and nothing else |
| `ATTENTION`, `TINT` | what needs you: the border and title of an approval, the thread that waits (`ATTENTION`; magenta in `ripperdoc`, the warning colour elsewhere), and the ground of its card (`TINT`: a tint of it in `ripperdoc`, the band elsewhere, none in `terminal`; `TINT.recede(t)` is a quieter one) |
| `MARK` | the bar of your message, the keys of an option, the permission mode in the caption (yellow in `ripperdoc`, the accent elsewhere) |
| `RUNNING`, `OK` | work in progress (yellow in `ripperdoc`), done and the energy estimate (green) |

`role.fg()` is a foreground style, `role.on(surface)` a foreground on a surface, `role.bg_style()` a fill, `role.recede(t)` / `role.blend(other, t)` a mix. `th::lift(line)` makes a line the selected row, `th::hover(line)` the hovered one: spans keep their own colours (a green dot stays green on the highlight, never inverted). Selected text of the transcript is `th::select_cells`.

The default theme is `ripperdoc` (the design of the TUI window: header on a raised row, a card for what needs you). The theme `terminal` has no surfaces: `BG`, `RAISED`, `BAND`, `HILITE` and `HOVER` are the terminal's own ground, so a fill shows nothing there. The primitives below make up for it (a `┃` in front of a raised block, bold and a `❯` on the selected row, the accent under the pointer); build with them and a screen needs no per-theme code. A test draws every main screen in every theme and requires the same text.

### Spacing: `tui/layout.rs`

`PAD_X` = 2 columns left and right, `PAD_Y` = 1 row above and below a block. `pad_x(width)` is 1 below 60 columns (`NARROW`), so a 40-45 column phone keeps its margins and its text. Content never touches the screen edge: inset by `pad_x`.

| Primitive | What it is |
| --- | --- |
| `selectable(left, right, w, pad, state)` | one row of a list or menu, full width: padding, `❯` when selected, the left spans, the right ones flush right (a key hint, a value, an age). `RowState::{Rest, Hover, Selected}` |
| `section_title(title, w)` | `Title ────` |
| `raised_block(lines, w, pad, meta)` | a message: full-width raised surface, a blank row above and below, padding, `meta` (a time) flush right on the first row |
| `left_bar_block(lines, bar, w)` | a dim `┃`, a blank, the content: live thinking, quotes |
| `band_line(spans, w, pad, expanded)` | a summary line on the band with `›` (collapsed) or `⌄` (expanded) |
| `card(f, layer, title, close)` | a popup: cleared, raised, framed, padded; returns the frame and the padded inside |
| `spinner_span(tick)` | the one spinner (`icons::spinner`, Grok's braille frames), in the `RUNNING` colour |

**The grid.** The header sits on the page margin (`pad_x`), its chips on the same margin at the right. The conversation of a thread sits 3 columns in from the sidebar's rule (`margin`, narrower on a phone) and has one left edge: the `▍` of a message, the chevron of a band, the answer and the prompt box; the right rail is the prompt box's edge. Text inside a surface keeps `PAD_RIGHT` = 1 before its edge. Home's card is as wide as the prompt below it. A folder is written by `ui::short_path` only (`~` for home, the middle as `…`, the last folders whole). `tests_grid.rs` holds the main screens to this.

**Key hints** read one way everywhere: the bold key (`Ctrl+a`, `Shift+Tab`, `↑↓`, `Esc`), a colon, the lowercase action, ` │ ` between pairs: `Enter:open │ Esc:close │ ↑↓:select`. Home's footer, the pickers, the menus, the open lists and the cards go through `ui::hints` / `ui::foot_hints` (a thread has no footer of hints: the design has none); the keys are in `keys.rs`, and a chord (`Ctrl+`, `Alt+`, `Shift+`, F-key) means one action on every screen.

**Under the pointer** the look depends on what the target is, not one block everywhere (Grok Build does the same): a row of a list is lifted across its width (`th::hover(line)`, `th::hover_row`); a text button or a link (`[Copy]`, `[open]`, the hints of Home's footer, the mode and model in the prompt, `[×]`) is underlined and its quiet grey turns to the text colour (`th::hover_text`); a chip of the header (the context and limit chips, `N needs you`) gets a pill, the `HOVER` surface a space wider than the chip on each side (`th::hover_pill`; the header keeps a space at its right edge for it); `[esc] stop` turns red by itself. Which a hit area gets is one table, `feel::hover_look`; a new `Hit` must be put in it. Without surfaces (`terminal`) the row and the pill fall back to the accent and an underline.

A row, a block and a card are lines of an exact width, so a selection fills edge to edge and a hit rect can be the whole row. Lists inside a card draw their rows over the card's frame, not its padded inside.
