//! Usage over time (`usage.history`): what finished turns cost and how the limit windows filled,
//! aggregated by ripd so the answer stays small. Everything is sparse (empty buckets are not
//! sent) and ascending by time; the client fills the gaps it draws.

use serde::{Deserialize, Serialize};

/// `usage.history` request. ripd keeps 90 days; an older `since` is cut to that.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HistoryParams {
    /// First instant of the range, unix seconds. Default: 30 days ago. Pass local midnight of the
    /// first day to draw, so the first day bar is whole.
    #[serde(default)]
    pub since: Option<i64>,
    /// Local time minus UTC, in seconds (CEST: 7200): where the day and hour buckets begin.
    #[serde(default)]
    pub tz_offset: i32,
}

/// Tokens and cost of the turns that fell in one bucket.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Spend {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// At list prices, as the agent reports it (an API equivalent for a subscription).
    pub cost_usd: f64,
    /// Finished turns (a turn that used two models counts twice).
    pub turns: u64,
}

/// A local day or hour.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Bucket {
    /// Its first instant, unix seconds (local midnight / start of the local hour).
    pub start: i64,
    #[serde(flatten)]
    pub spend: Spend,
}

/// One model's total over the range.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelSpend {
    /// `claude`, `grok`, ...
    pub provider: String,
    /// As the agent names it.
    pub model: String,
    #[serde(flatten)]
    pub spend: Spend,
}

/// How full a window was at `ts` (every change, thinned to the last of each 10 minutes). Samples
/// of one window run: same `provider`, `window` and `resets_at`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LimitSample {
    pub provider: String,
    /// `five_hour`, `seven_day`, ...
    pub window: String,
    /// Unix seconds.
    pub ts: i64,
    /// 0..100.
    pub used_pct: f64,
    /// Unix seconds: the end of the window this sample belongs to.
    pub resets_at: i64,
}

/// `usage.history` answer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct History {
    /// ripd's clock, unix seconds.
    pub now: i64,
    /// Local days from `since`.
    pub days: Vec<Bucket>,
    /// Local hours of the last 24 hours (whatever `since` is).
    pub hours: Vec<Bucket>,
    /// Totals per model since `since`, biggest (input + output) first.
    pub models: Vec<ModelSpend>,
    /// Window samples since `since`, by provider, window, time.
    pub limits: Vec<LimitSample>,
}
