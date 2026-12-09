//! The scenarios of `rip demo`, as TOML (`contrib/demo/*.toml`, embedded here; `--script FILE`
//! plays one from disk). Format reference: `docs/review-mode.md`.
//!
//! A scenario has three parts: `[[thread]]` (threads that exist before the TUI opens),
//! `[agents.NAME]` (what a scripted agent does: scenes of steps, one scene per prompt it gets) and
//! `[[person]]` (what the autopilot does at the keyboard). The file holds data only; the agent
//! plays its steps in `agent.rs`, the autopilot its person steps in `tui/auto.rs`.

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// The scenarios shipped in the binary.
pub const BUILTIN: [(&str, &str); 11] = [
    ("tour", include_str!("../../../../contrib/demo/tour.toml")),
    (
        "showreel",
        include_str!("../../../../contrib/demo/showreel.toml"),
    ),
    (
        "commands",
        include_str!("../../../../contrib/demo/commands.toml"),
    ),
    (
        "panels",
        include_str!("../../../../contrib/demo/panels.toml"),
    ),
    ("steer", include_str!("../../../../contrib/demo/steer.toml")),
    ("keys", include_str!("../../../../contrib/demo/keys.toml")),
    (
        "orchestrate",
        include_str!("../../../../contrib/demo/orchestrate.toml"),
    ),
    ("media", include_str!("../../../../contrib/demo/media.toml")),
    (
        "ratelimit",
        include_str!("../../../../contrib/demo/ratelimit.toml"),
    ),
    (
        "billing",
        include_str!("../../../../contrib/demo/billing.toml"),
    ),
    (
        "review",
        include_str!("../../../../contrib/demo/review.toml"),
    ),
];

pub fn builtin(name: &str) -> Option<&'static str> {
    BUILTIN.iter().find(|(n, _)| *n == name).map(|(_, t)| *t)
}

// ---- the file ---------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub title: String,
    #[serde(default)]
    pub about: String,
    /// The agent of a thread the person starts (default `main`).
    #[serde(default = "main_agent")]
    pub agent: String,
    #[serde(default)]
    pub thread: Vec<Seed>,
    #[serde(default)]
    pub agents: BTreeMap<String, Agent>,
    #[serde(default)]
    pub person: Vec<Person>,
}

fn main_agent() -> String {
    "main".into()
}

/// A thread that exists when the TUI opens.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seed {
    /// The first message (and, as `auto_title` is off, the title).
    pub prompt: String,
    #[serde(default = "main_agent")]
    pub agent: String,
    /// Wait until its first turn is over before the next thread starts.
    #[serde(default)]
    pub settle: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub scene: Vec<Scene>,
}

/// What an agent does for one prompt.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    pub step: Vec<AStep>,
}

/// One step as written: exactly one of the action keys is set (see `into_step`).
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AStep {
    pub think: Option<String>,
    pub say: Option<String>,
    /// Milliseconds.
    pub wait: Option<u64>,
    /// Tokens in the context.
    pub used: Option<u64>,
    /// A tool call: the tool, `arg` next to it and `out` as its output.
    pub tool: Option<String>,
    pub arg: Option<String>,
    pub out: Option<String>,
    /// A file edit: the path, `from` replaced by `to` (`from` empty: the file is created).
    pub edit: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    /// A tool call that waits for the person's decision (`arg` as for `tool`).
    pub ask: Option<String>,
    #[serde(default)]
    pub allowed: Vec<AStep>,
    #[serde(default)]
    pub denied: Vec<AStep>,
    /// A command that really runs (through `rx` into a Rex pane when there is one).
    pub run: Option<String>,
    /// A subagent of this thread (Grok's `subagent_spawned`): its description, and the `steps` it
    /// plays (its tool calls) while the thread's card lists it as running.
    pub subagent: Option<String>,
    #[serde(default)]
    pub steps: Vec<AStep>,
    /// A child thread of this one: its agent and first message (`prompt`).
    pub child: Option<String>,
    pub prompt: Option<String>,
    /// A worker of the program this thread coordinates: the unit and its goal.
    pub delegate: Option<String>,
    pub goal: Option<String>,
    /// Any other `orch` op of ripd with its arguments (`unit_set`, `gate_park` ...).
    pub orch: Option<String>,
    pub args: Option<toml::Table>,
    /// A fenced block in the answer: its language, `text` its content; `mermaid` is the diagram.
    pub code: Option<String>,
    pub text: Option<String>,
    pub mermaid: Option<String>,
    /// A picture as a tool result (a generated PNG with this name).
    pub image: Option<String>,
}

/// What an agent step does, validated.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Streamed word by word, as the agent's thinking or its answer.
    Think(String),
    Say(String),
    Wait(u64),
    Used(u64),
    Tool {
        name: String,
        arg: String,
        out: String,
    },
    Edit {
        path: String,
        from: String,
        to: String,
    },
    Ask {
        name: String,
        arg: String,
        allowed: Vec<Step>,
        denied: Vec<Step>,
    },
    Run(String),
    Sub {
        desc: String,
        steps: Vec<Step>,
    },
    Child {
        agent: String,
        prompt: String,
    },
    Delegate {
        unit: String,
        goal: String,
    },
    Orch {
        op: String,
        args: Value,
    },
    Image(String),
}

impl AStep {
    fn into_step(self) -> Result<Step> {
        let set = [
            self.think.is_some(),
            self.say.is_some(),
            self.wait.is_some(),
            self.used.is_some(),
            self.tool.is_some(),
            self.edit.is_some(),
            self.ask.is_some(),
            self.run.is_some(),
            self.subagent.is_some(),
            self.child.is_some(),
            self.delegate.is_some(),
            self.orch.is_some(),
            self.code.is_some(),
            self.mermaid.is_some(),
            self.image.is_some(),
        ];
        ensure!(
            set.iter().filter(|b| **b).count() == 1,
            "a step needs exactly one of think, say, wait, used, tool, edit, ask, run, subagent, child, delegate, orch, code, mermaid, image"
        );
        let text = |v: Option<String>, key: &str| v.with_context(|| format!("`{key}` is missing"));
        let steps = |v: Vec<AStep>| v.into_iter().map(AStep::into_step).collect::<Result<_>>();
        Ok(if let Some(t) = self.think {
            Step::Think(t)
        } else if let Some(t) = self.say {
            Step::Say(t)
        } else if let Some(ms) = self.wait {
            Step::Wait(ms)
        } else if let Some(n) = self.used {
            Step::Used(n)
        } else if let Some(name) = self.tool {
            Step::Tool {
                name,
                arg: text(self.arg, "arg")?,
                out: self.out.unwrap_or_default(),
            }
        } else if let Some(path) = self.edit {
            Step::Edit {
                path,
                from: self.from.unwrap_or_default(),
                to: text(self.to, "to")?,
            }
        } else if let Some(name) = self.ask {
            Step::Ask {
                name,
                arg: text(self.arg, "arg")?,
                allowed: steps(self.allowed)?,
                denied: steps(self.denied)?,
            }
        } else if let Some(c) = self.run {
            Step::Run(c)
        } else if let Some(desc) = self.subagent {
            Step::Sub {
                desc,
                steps: steps(self.steps)?,
            }
        } else if let Some(agent) = self.child {
            Step::Child {
                agent,
                prompt: text(self.prompt, "prompt")?,
            }
        } else if let Some(unit) = self.delegate {
            Step::Delegate {
                unit,
                goal: text(self.goal, "goal")?,
            }
        } else if let Some(op) = self.orch {
            Step::Orch {
                op,
                args: serde_json::to_value(self.args.unwrap_or_default())?,
            }
        } else if let Some(lang) = self.code {
            Step::Say(format!(
                "```{lang}\n{}\n```\n\n",
                text(self.text, "text")?.trim_end()
            ))
        } else if let Some(m) = self.mermaid {
            Step::Say(format!("```mermaid\n{}\n```\n\n", m.trim_end()))
        } else {
            Step::Image(self.image.unwrap_or_default())
        })
    }
}

/// What the autopilot does at the keyboard: `when` (wait for this text on screen), then at most one
/// of `type`, `key`, `click`, `agent`, then `until` (wait for this text), then `wait` (hold); a step
/// with none of them only holds.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Person {
    /// What the caption bar says while this step plays.
    #[serde(default)]
    pub caption: String,
    /// Typed character by character.
    #[serde(rename = "type")]
    pub typed: Option<String>,
    /// One key: `enter`, `esc`, `tab`, `ctrl+s`, `ctrl+shift+o`, `pgup`, `a` ...
    pub key: Option<String>,
    /// A named target of the screen: `allow`, `deny`, `stop`, `copy`, `fold`, `menu:1` ...
    pub click: Option<String>,
    /// From now on new threads start with this agent.
    pub agent: Option<String>,
    /// Before acting: wait until the screen shows this text.
    pub when: Option<String>,
    /// After acting: wait until the screen shows this text.
    pub until: Option<String>,
    /// Seconds `when` and `until` may take (default 60).
    pub within: Option<u64>,
    /// What this step waits for or clicks is only on screen at the agent's own pace (a spinner,
    /// a thought band, a hover): `RIPPERDOC_DEMO_FAST` (pauses a fifth as long) may miss it, so a
    /// fast run waits for it only a few seconds and a text or target that never shows does not
    /// fail the run (the caption says so).
    #[serde(default)]
    pub live: bool,
    /// Hold, in milliseconds.
    pub wait: Option<u64>,
    /// The step needs Rex panes; without Rex its caption says so.
    #[serde(default)]
    pub rex: bool,
}

// ---- reading ----------------------------------------------------------------------------------

impl Scenario {
    pub fn parse(text: &str) -> Result<Self> {
        let s: Scenario = toml::from_str(text).context("reading the scenario")?;
        for (i, p) in s.person.iter().enumerate() {
            let actions = [&p.typed, &p.key, &p.click, &p.agent]
                .iter()
                .filter(|a| a.is_some())
                .count();
            ensure!(
                actions <= 1,
                "person step {}: only one of type, key, click, agent",
                i + 1
            );
            if let Some(a) = &p.agent {
                s.agent_exists(a, &format!("person step {}", i + 1))?;
            }
        }
        for seed in &s.thread {
            s.agent_exists(&seed.agent, "[[thread]]")?;
        }
        s.agent_exists(&s.agent, "`agent`")?;
        for name in s.agents.keys() {
            s.scenes(name)?; // every step valid, every child agent there
        }
        Ok(s)
    }

    fn agent_exists(&self, name: &str, who: &str) -> Result<()> {
        ensure!(
            self.agents.contains_key(name),
            "{who}: there is no [agents.{name}]"
        );
        Ok(())
    }

    /// The scenes of an agent, validated.
    pub fn scenes(&self, name: &str) -> Result<Vec<Vec<Step>>> {
        let a = self
            .agents
            .get(name)
            .with_context(|| format!("there is no [agents.{name}]"))?;
        ensure!(!a.scene.is_empty(), "[agents.{name}] has no scene");
        let mut out = vec![];
        for (i, sc) in a.scene.iter().enumerate() {
            let mut steps = vec![];
            for s in &sc.step {
                let s = s
                    .clone()
                    .into_step()
                    .with_context(|| format!("[agents.{name}] scene {}", i + 1))?;
                if let Step::Child { agent, .. } = &s {
                    self.agent_exists(agent, &format!("[agents.{name}] child"))?;
                }
                steps.push(s);
            }
            out.push(steps);
        }
        Ok(out)
    }
}

/// `rip demo` without a name: the scenarios, one per line.
pub fn list() -> String {
    let mut out = String::new();
    for (name, text) in BUILTIN {
        let title = Scenario::parse(text).map_or_else(|e| format!("{e:#}"), |s| s.title);
        out += &format!("  {name:<12} {title}\n");
    }
    out
}

/// A scenario by built-in name, or the file `--script` names: its text and what it parses to.
pub fn load(name: Option<&str>, file: Option<&str>) -> Result<(String, Scenario)> {
    let text = match (name, file) {
        (_, Some(f)) => std::fs::read_to_string(f).with_context(|| format!("reading {f}"))?,
        (Some(n), None) => match builtin(n) {
            Some(t) => t.to_string(),
            None => bail!(
                "no scenario '{n}'; `rip demo` lists them, `rip demo --script FILE` plays a file"
            ),
        },
        (None, None) => bail!("name a scenario (`rip demo` lists them) or pass --script FILE"),
    };
    let sc = Scenario::parse(&text)?;
    Ok((text, sc))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_scenario_parses_and_has_an_autopilot() {
        for (name, text) in BUILTIN {
            let s = Scenario::parse(text).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            assert!(!s.person.is_empty(), "{name} has no [[person]] steps");
            assert!(s.person.iter().any(|p| !p.caption.is_empty()), "{name}");
        }
    }

    #[test]
    fn mistakes_name_the_step() {
        let bad = |t: &str| format!("{:#}", Scenario::parse(t).unwrap_err());
        let head = "title = 't'\n[agents.main]\n";
        assert!(
            bad(&format!(
                "{head}[[agents.main.scene]]\n[[agents.main.scene.step]]\nsay = 'a'\nwait = 5\n"
            ))
            .contains("exactly one")
        );
        assert!(
            bad(&format!(
                "{head}[[agents.main.scene]]\n[[agents.main.scene.step]]\ntool = 'Bash'\n"
            ))
            .contains("`arg` is missing")
        );
        assert!(
            bad(&format!("{head}[[agents.main.scene]]\n[[agents.main.scene.step]]\nchild = 'x'\nprompt = 'p'\n"))
                .contains("no [agents.x]")
        );
        assert!(bad("title = 't'\nnope = 1\n").contains("nope"));
        assert!(
            bad(&format!("{head}[[agents.main.scene]]\n[[agents.main.scene.step]]\nsay = 'a'\n[[person]]\nkey = 'a'\ntype = 'b'\n"))
                .contains("only one of")
        );
    }

    #[test]
    fn code_and_mermaid_become_fenced_blocks() {
        let s = Scenario::parse(
            "title = 't'\n[agents.main]\n[[agents.main.scene]]\n[[agents.main.scene.step]]\ncode = 'rust'\ntext = 'fn main() {}'\n[[agents.main.scene.step]]\nmermaid = 'graph TD; A-->B'\n",
        )
        .unwrap();
        let steps = &s.scenes("main").unwrap()[0];
        assert_eq!(steps[0], Step::Say("```rust\nfn main() {}\n```\n\n".into()));
        assert_eq!(
            steps[1],
            Step::Say("```mermaid\ngraph TD; A-->B\n```\n\n".into())
        );
    }
}
