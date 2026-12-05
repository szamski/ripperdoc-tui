// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//
// Port of the LLM impact formula of EcoLogits (https://github.com/genai-impact/ecologits,
// `ecologits/impacts/llm.py`, v0.12.0, MPL-2.0) by GenAI Impact. `eco.json` is a trimmed copy of its
// data (models.json, electricity_mixes.json, PROVIDER_CONFIG_MAP). The rest of this repository is
// not under the MPL; this file and `eco.json` are, and stay so.

//! Energy, carbon and water estimate for the output tokens of a model: a range (min..max), because
//! the architectures of proprietary models are estimates. Only the usage phase is modelled: no
//! embodied impact, and input and cache tokens are not counted. A model that is not in the table
//! (Grok, anything unknown) has no estimate: `None`, not a guess.

use rip_proto::Eco;
use serde::Deserialize;
use std::{collections::HashMap, sync::OnceLock};

const GPU_ENERGY_ALPHA: f64 = 1.166_527_317_045_191_4e-6;
const GPU_ENERGY_BETA: f64 = -0.011_205_921_025_579_175;
const GPU_ENERGY_GAMMA: f64 = 4.052_928_146_734_005e-5;
const GPU_MEMORY_GB: f64 = 80.0;
const SERVER_GPUS: f64 = 8.0;
const SERVER_POWER_KW: f64 = 1.2;
const BATCH_SIZE: f64 = 64.0;
const QUANTIZATION_BITS: f64 = 16.0;

type Range = [f64; 2];

#[derive(Deserialize)]
struct Provider {
    mix: String,
    pue: Range,
    wue: Range,
}

#[derive(Deserialize)]
struct Mix {
    gwp: f64,
    wue: f64,
}

#[derive(Deserialize)]
struct Model {
    provider: String,
    name: String,
    total: Range,
    active: Range,
    tps: Option<f64>,
    ttft: Option<f64>,
}

#[derive(Deserialize)]
struct Alias {
    alias: String,
    name: String,
}

#[derive(Deserialize)]
struct Table {
    providers: HashMap<String, Provider>,
    mixes: HashMap<String, Mix>,
    aliases: Vec<Alias>,
    models: Vec<Model>,
}

fn table() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| serde_json::from_str(include_str!("eco.json")).expect("eco.json"))
}

/// The table's entry for a model as an agent names it: `claude-opus-5-5[1m]` and
/// `claude-haiku-5-5-20260101` are `claude-opus-5-5` and `claude-haiku-5-5`.
fn find(model: &str) -> Option<&'static Model> {
    let t = table();
    let name = model.split('[').next().unwrap_or(model);
    let dateless = name
        .rsplit_once('-')
        .filter(|(_, d)| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()))
        .map(|(n, _)| n);
    [Some(name), dateless].into_iter().flatten().find_map(|n| {
        // EcoLogits: the model called `alias` is also known as `name` (`claude-opus-4-5`).
        let n = t
            .aliases
            .iter()
            .find(|a| a.name == n)
            .map_or(n, |a| &a.alias);
        t.models.iter().find(|m| m.name == n)
    })
}

/// kWh, kgCO2eq and litres for `tokens` output tokens in one request, for one choice of the
/// uncertain inputs (active and total parameters, PUE, WUE).
fn one(
    m: &Model,
    mix: &Mix,
    tokens: f64,
    (active, total, pue, wue): (f64, f64, f64, f64),
) -> [f64; 3] {
    let gpu_per_token = (GPU_ENERGY_ALPHA * (GPU_ENERGY_BETA * BATCH_SIZE).exp() * active
        + GPU_ENERGY_GAMMA)
        / 1000.0;
    let gpus = (1.2 * total * QUANTIZATION_BITS / 8.0 / GPU_MEMORY_GB)
        .ceil()
        .log2()
        .ceil()
        .exp2();
    // No measured latency: the table's speed (`tps`, first token `ttft`), else the regression.
    let latency = match m.tps {
        Some(tps) => tokens / tps + m.ttft.unwrap_or(0.0),
        None => {
            tokens
                * (0.000_678_508_809_435_366_3 * active
                    + 0.000_311_931_031_168_825_9 * BATCH_SIZE
                    + 0.019_473_717_579_473_387)
        }
    };
    let server = latency / 3600.0 * SERVER_POWER_KW * (gpus / SERVER_GPUS) / BATCH_SIZE;
    let it = server + gpus * tokens * gpu_per_token;
    [pue * it, pue * it * mix.gwp, it * (wue + pue * mix.wue)]
}

/// The estimate for `tokens` output tokens of `model` (as the agent names it), with the electricity
/// mix `mix` (`USA`, `WOR`, `POL`; an unknown one is the provider's own). `None` for a model that
/// is not in the table.
// ponytail: one request per call, so a turn of many API calls counts the first-token latency once;
// per-request accounting needs the call count the stream does not give in one place.
pub fn impact(model: &str, tokens: u64, mix: Option<&str>) -> Option<Eco> {
    let t = table();
    let m = find(model)?;
    let p = &t.providers[&m.provider];
    let mix = mix.and_then(|z| t.mixes.get(z)).unwrap_or(&t.mixes[&p.mix]);
    let tokens = tokens as f64;
    let lo = one(
        m,
        mix,
        tokens,
        (m.active[0], m.total[0], p.pue[0], p.wue[0]),
    );
    let hi = one(
        m,
        mix,
        tokens,
        (m.active[1], m.total[1], p.pue[1], p.wue[1]),
    );
    Some(Eco {
        wh_min: lo[0] * 1e3,
        wh_max: hi[0] * 1e3,
        gco2_min: lo[1] * 1e3,
        gco2_max: hi[1] * 1e3,
        ml_min: lo[2] * 1e3,
        ml_max: hi[2] * 1e3,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() <= b * 1e-6, "{a} != {b}");
    }

    /// The numbers of the stage 17 notes (a Python port of the same formula), 1000 output tokens, USA.
    #[test]
    fn matches_the_reference_numbers() {
        let h = impact("claude-haiku-5-5", 1000, None).unwrap();
        close(h.wh_min, 0.055_912_732_637_586_87);
        close(h.wh_max, 0.149_411_665_337_219_4);
        close(h.gco2_min, 0.021_492_854_425_888_396);
        close(h.gco2_max, 0.057_433_844_155_627_134);
        close(h.ml_min, 0.181_792_760_942_705_33);
        close(h.ml_max, 0.598_904_078_469_268_1);
        let o = impact("claude-opus-5-5", 1000, Some("USA")).unwrap();
        close(o.wh_min, 3.028_836_256_905_574);
        close(o.wh_max, 5.868_162_117_939_842);
        close(o.gco2_min, 1.164_284_657_154_502_5);
        close(o.gco2_max, 2.255_721_518_136_075_2);
        close(o.ml_min, 9.847_855_391_994_98);
        close(o.ml_max, 23.522_033_688_741_395);
        // Poland's coal-heavy mix: the same energy, more carbon.
        let pl = impact("claude-opus-5-5", 1000, Some("POL")).unwrap();
        close(pl.wh_min, o.wh_min);
        assert!(pl.gco2_min > o.gco2_min);
    }

    #[test]
    fn knows_models_by_alias_and_suffix_and_not_the_rest() {
        let a = impact("claude-opus-5-5[1m]", 1, None).unwrap();
        assert_eq!(a, impact("claude-opus-5-5-20260101", 1, None).unwrap());
        assert_eq!(
            impact("claude-haiku-4-5", 1, None),
            impact("claude-haiku-4-5-20251001", 1, None)
        );
        assert!(impact("claude-haiku-4-5", 1, None).is_some());
        assert!(impact("gpt-5.5", 1, None).is_some());
        assert_eq!(impact("grok-4.7-build", 1000, None), None);
        assert_eq!(impact("", 1000, None), None);
    }
}
