# Demo scenarios

Scenarios for `rip demo` (review mode): `rip demo` lists them, `rip demo NAME` plays one,
`rip demo --script FILE.toml` plays a file. They are embedded in the binary
(`crates/rip/src/demo/script.rs`), so a new file here needs a line in `BUILTIN` there.

Format, controls and what is real or simulated: [docs/review-mode.md](../../docs/review-mode.md).

| File | Shows |
| --- | --- |
| `showreel.toml` | one story of about 70 s for a promo video: prompt, steer, queue, edit, approval, child thread, `/usage`, Orchestrate (play it with `--record`: no caption bar, ends by itself) |
| `tour.toml` | the basic life of a thread, with a subagent in the card at the right and its live view (also played headless by `crates/rip/tests/review.rs`) |
| `commands.toml` | rx background jobs as command cards (one fails), child threads in the sidebar, a pop-out in the drawer (needs Rex for the jobs) |
| `panels.toml` | many threads in the sidebar (the quiet ones fold under `N more`), many agents in the card (a group of finished ones), an agent's view and the tools layer (`/output`) with its folds (140 columns or more) |
| `steer.toml` | steering, queueing, an approval allowed and denied |
| `keys.toml` | Up and Down through the conversation, the prompt's two focus states, the Ctrl+Shift+h history finder, the bottom pill |
| `orchestrate.toml` | the `/orchestrate` form and a running program |
| `media.toml` | an image, a mermaid diagram, `/usage` |
| `ratelimit.toml`, `billing.toml`, `review.toml` | older recordings |
| *(none: `rip demo screens`)* | not a scenario: the 18 screens of the Figma design as static fixtures, one at a time (no ripd, no agent; `crates/rip/src/tui/screens.rs`, [docs](../../docs/review-mode.md#the-screens-gallery)) |

Check one without a terminal: `rip demo tour --headless --dump /tmp/frames`.
