# Review mode

`rip demo` plays the real TUI on a scripted scenario. An autopilot plays the person: it types
character by character, presses keys, clicks named targets, steers and queues. The agents are
scripted too (no LLM), so the same run looks the same every time. Use it to review how the app
behaves: a prompt, the conversation, the thread sidebar, approvals, Orchestrate.

It never touches your threads or your ripd: the demo starts a ripd of its own in a throwaway
home under `/tmp/rip-demo-<pid>`, on a small sample project, and removes both when it ends.

```sh
rip demo                           # list the scenarios
rip demo tour                      # play one
rip demo --script my.toml          # play a scenario file
rip demo tour --headless --dump DIR [--size 120x40]   # no terminal: a frame per step
rip demo showreel --record         # for screen recording: see "Recording a video"
```

## Controls

| Key | Does |
| --- | --- |
| `Space` | pause / resume |
| `Right` | one step (while paused) |
| `+` / `-` | speed (0.5x to 8x) |
| `q` or `Ctrl+c` | quit |

Other keys and the mouse are ignored, so a stray key cannot throw the script off. While paused
the mouse wheel scrolls. The bar on the last row reads `step 4/12: <caption>`.

## Recording a video

`rip demo showreel --record` is the one to film: a single story of about 70 seconds (a prompt, a
streamed diagnosis with tool calls, a steer, a queued message, an edit with its diff, an approval,
a child thread, `/usage`, an Orchestrate program). `--record` works with any scenario.

- No caption bar and no controls: the whole terminal is the app. It starts at once at 1x. Only `q`
  and `Ctrl+c` act (they quit); `Space`, `+`, `-` and the mouse do nothing, so a stray touch cannot
  show in the video.
- After the last step the final frame stays 3 seconds, then `rip` exits cleanly (the throwaway ripd
  and home are removed as always).
- Start recording first, then run the command, and trim the typed line in the editor. The demo
  prints its title for a moment while ripd starts, then the screen is the app.
- Size: 160x45 or more. The thread sidebar opens from 100 columns; the card at the right
  (machine, branch, changes) shows at 160x45 and not at 120x40. Keep the size fixed during the take.
- Font: a monospace with the block and box-drawing glyphs (the frames and bars use them), 16 to 18
  pt, so the text stays readable after a downscale to 1080p. The `ripperdoc` theme is the default.
- Run it inside Rex (or Ghostty, kitty) when the scenario shows images (`media`); the showreel has
  none. Commands of `run` steps become Rex panes only in Rex; the showreel has none either.
- `--record` can be combined with `--headless --dump DIR` to see the frames without the bar
  (nothing is held at the end there).

## Real and simulated

- Real: the TUI, ripd, the threads, their events, approvals, steering and queueing, child threads,
  the Orchestrate program (units, inbox, gate), edits to the sample project, and the commands of
  `run` steps.
- In Rex (the window `rip demo` runs in): the commands of `run` steps go through `rx`, so their cards
  show a live tail and `[open]` puts one in the drawer (a long one runs in a split beside the demo). Outside Rex, or headless, they run plainly and the caption says so.
- Simulated: the agent. It plays the script and no model is called. Token counts come from the
  script. `/usage` shows thread usage only; limit windows come from Claude events.
- Images need kitty graphics (Rex, Ghostty, kitty), so headless frames show none. A mermaid
  diagram needs `mmdc`.

## Headless

`--headless --dump DIR` plays without a terminal (a ratatui `TestBackend`, default 120x40) and
never touches Rex. It writes `NN-<caption>.txt` (the screen as text) and `.ansi` (with colors)
per step, `index.txt` (one line per step), and `final.txt` / `final.ansi`. A target that is not on
screen or a text that never comes fails the run with the screen printed.

`RIPPERDOC_DEMO_FAST=1` shortens every pause of the agent to a fifth: the whole scenario plays in
a few seconds, and the thought band, the spinner and the per-turn summary still have time to show.
Steps marked `live = true` (what they wait for or click is only there at the agent's own pace)
still wait for it in a fast run, but only a few seconds, and a text or target that never shows does
not fail the run. The agent reports the usage of every finished turn (`turn_completed`: tokens
from what it said, the context from its `used` steps), so the summary line under an answer and
`/usage` show numbers. `crates/rip/tests/review.rs` plays `tour` this way.

## The screens gallery

`rip demo screens` shows the 18 screens of the Figma design (01 Home ... 17 narrow terminal) one
at a time in the real app, in the `ripperdoc` theme, at the size of your terminal. There is no
ripd and no agent: every screen is an `App` built in-process with fixture state (the same fixtures
the screen tests use, `crates/rip/src/tui/screens.rs`), in a scratch directory that is gone at the
end, so nothing of yours is read or written. The keys go to the gallery, not to the screen:
`←` `→` (also `h` `l`, `PgUp` `PgDn`) switch, `q` or `Esc` quit; the last row says `N/18 · name`.
Resizing redraws. 16 (reports, a short terminal) and 17 (narrow) keep to 16 rows and 80 columns.
14 (the image) needs kitty graphics (Rex, Ghostty, kitty).

`rip demo screens --headless --dump DIR [--size WxH]` (default 120x40) writes `NAME.txt` and
`NAME.ansi.txt` for each screen without a terminal; run it with `COLORTERM=truecolor` for colors.

## Scenarios

The built-in ones are in `contrib/demo/*.toml` (embedded in the binary):

| Name | Shows |
| --- | --- |
| `showreel` | one bug start to finish, for `--record`: a prompt, diagnosis, steer, queue, an edit with its diff, an approval, a child thread, `/usage`, Orchestrate with workers, inbox and a gate (about 70 s at 1x) |
| `tour` | Home, a typed prompt, the thinking band, grouped tool calls, a code block with `[Copy]`, the answer, the per-turn summary |
| `commands` | four commands through `rx` (command cards, one fails and stays open), two child threads in the thread sidebar, a pop-out in the drawer |
| `panels` | many threads in the sidebar and many agents in the card at the right (more than they have room for), an agent's view |
| `steer` | a long turn steered mid-way, a queued message, an approval allowed once and denied once |
| `keys` | Up and Down through the conversation, the prompt's focus states, the Ctrl+Shift+h history finder, the pill that goes back to the bottom |
| `orchestrate` | the `/orchestrate` form, a program with workers, inbox and gate |
| `media` | an image, a mermaid diagram, the diff of each edit under it (a long one cut, a click opens it), `/usage`, `/diff`, `/image` (the zoom; headless frames show its place and hint, not the picture) |
| `ratelimit`, `billing`, `review` | the older recordings: a long edit turn, an approval, a finished thread to open |

## Scenario format

A scenario is a TOML file with agents (what the scripted agents do) and `person` steps (what the
autopilot does).

```toml
title = "One line for the list"
about = "What it shows."
agent = "main"            # the agent of threads the person starts (default "main")

[[thread]]                # optional: a thread that exists when the TUI opens
prompt = "Review the code"
agent = "main"
settle = true             # wait for its first turn to end

[agents.main]             # an agent: one scene per prompt it receives, in order
[[agents.main.scene]]
[[agents.main.scene.step]]
think = "Streamed as the thinking."
[[agents.main.scene.step]]
tool = "Grep"
arg = "TODO"
out = "src/lib.rs:3: TODO"
[[agents.main.scene.step]]
say = "Streamed as the answer. Markdown works.\n"

[[person]]                # the autopilot, in order
caption = "The person types a prompt"
type = "why is the build slow?"
[[person]]
caption = "Enter sends it"
key = "enter"
until = "Worked for"      # then wait for this text
```

Agent steps (exactly one key each):

| Key | Does |
| --- | --- |
| `think`, `say` | stream text as the thinking or the answer |
| `wait` | pause, in ms |
| `used` | tokens in the context (the context bar) |
| `tool` + `arg` + `out` | a tool call (`Read`, `Grep`, `Bash` ...) with a fake output |
| `edit` + `from` + `to` | really edits a file of the sample project (`from` empty: creates it) |
| `ask` + `arg`, with `[[...allowed]]` and `[[...denied]]` step lists | waits for the person's decision, then plays that branch |
| `run` | a command that really runs (through `rx` in Rex) |
| `subagent` + `[[...steps]]` | a subagent of this thread (its description, its own tool steps): the card at the right of the thread lists it while it runs |
| `child` + `prompt` | a child thread of this one, played by another agent |
| `delegate` + `goal` | a worker of the program this thread coordinates |
| `orch` + `args` | any other orchestrate op of ripd (`gate_park`, `inbox_drain` ...) |
| `code` + `text` | a fenced code block in the answer |
| `mermaid` | a mermaid diagram |
| `image` | a generated PNG as a tool result |

An agent that runs out of scenes closes with a short summary. Orchestrate scenarios define
`coordinator`, `worker-<unit>` and `worker` agents; ripd's own `grok` is the demo's shim, so the
role decides the script.

Person steps run in order. Each one: `when` (wait for this text on screen), then at most one of
`type`, `key`, `click` or `agent` (new threads start with that agent), then `until` (wait for
this text), then `wait` (hold, ms). `within` is the seconds `when` and `until` may take (60).
`live` and `rex` as described above and below.

- `key`: `enter`, `esc`, `tab`, `shift+tab`, `space`, `backspace`, arrows, `pgup`, `f2`, a
  character, with `ctrl+`, `alt+` or `shift+` (`ctrl+s`, `ctrl+shift+o`).
- `click`: a named target of the screen. `allow`, `deny`, `stop`, `copy`, `fold`, `menu`, `tool`,
  `queued`, `row`, `orch`, `side`, `side-section` (the `+ N more` row of the sidebar), `panel`, `key:ID` ... (see `target_name` in `crates/rip/src/tui/auto.rs`).
  `fold:1` is the second one from the top. The click is a real mouse event at a cell the hit
  test confirms; on a `fold` or `tool` it is a double click (the first selects the block, the
  second opens it).
- `rex = true`: the step needs Rex panes; without Rex the caption says the commands run plainly.

A mistake in a file names the step (`step 2: ...`) when it is loaded, before anything starts.
