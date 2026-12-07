# Demo scenarios

Scenarios for `rip demo` (review mode): `rip demo` lists them, `rip demo NAME` plays one,
`rip demo --script FILE.toml` plays a file. They are embedded in the binary
(`crates/rip/src/demo/script.rs`), so a new file here needs a line in `BUILTIN` there.

Format, controls and what is real or simulated: [docs/review-mode.md](../../docs/review-mode.md).

| File | Shows |
| --- | --- |
| `tour.toml` | the basic life of a thread (also played headless by `crates/rip/tests/review.rs`) |
| `lineage.toml` | rx command panes, child threads, a pop-out (needs Rex for the panes) |
| `steer.toml` | steering, queueing, an approval allowed and denied |
| `orchestrate.toml` | the `/orchestrate` form and a running program |
| `media.toml` | an image, a mermaid diagram, `/usage` |
| `ratelimit.toml`, `billing.toml`, `review.toml` | older recordings |

Check one without a terminal: `rip demo tour --headless --dump /tmp/frames`.
