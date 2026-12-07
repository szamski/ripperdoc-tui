//! `rip rules`: the "always allow" rules ripd saved (`rules.list`, `rules.delete`), so one that is
//! too broad can be taken back.

use crate::conn::Conn;
use anyhow::Result;
use clap::Subcommand;
use rip_proto::rules::SavedRule;
use serde_json::json;

#[derive(Subcommand)]
pub enum RulesCmd {
    /// List the saved rules (the default).
    Ls {
        #[arg(long)]
        json: bool,
    },
    /// Forget a rule: the next matching request asks again. ID is from `rip rules ls`, or a
    /// unique start of it.
    Rm { id: String },
}

pub fn run(cmd: Option<RulesCmd>) -> Result<()> {
    let mut c = Conn::open()?;
    match cmd.unwrap_or(RulesCmd::Ls { json: false }) {
        RulesCmd::Ls { json } => {
            let rules: Vec<SavedRule> = serde_json::from_value(c.call("rules.list", json!({}))?)?;
            if json {
                println!("{}", serde_json::to_string(&rules)?);
            } else if rules.is_empty() {
                println!("no saved rules");
            } else {
                for r in rules {
                    // `ssh host …` for a prefix rule: what it covers, not its syntax.
                    println!(
                        "{}  {}  {}",
                        r.id,
                        rip_proto::rules::describe(&r.rule),
                        r.project
                    );
                }
            }
        }
        RulesCmd::Rm { id } => {
            let r: SavedRule = serde_json::from_value(c.call("rules.delete", json!({"id": id}))?)?;
            println!("{}  forgot {}  ({})", r.id, r.rule, r.project);
        }
    }
    Ok(())
}
