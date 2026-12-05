//! Telling when a usage limit that stopped a turn resets.
//!
//! Claude says it twice: a `rate_limit_event` whose `status` is `rejected` (stored with the other
//! windows by `hub::usage`; its `resetsAt` is the reset), and the `result` of the turn with
//! `is_error`, whose text may carry the reset. The wording varies by CLI version ("Claude AI usage
//! limit reached|1760000000", "You've hit your limit · resets 3pm"), so this reads the text loosely
//! and takes a time only where it is a unix time; a failed turn without one gets the reset of the
//! rejected window (see `Hub::rejected_reset`).

use serde_json::Value;

/// The phrases (lower case) by which an error names a usage limit.
const PHRASES: [&str; 5] = [
    "usage limit",
    "limit reached",
    "hit your limit",
    "reached your limit",
    "limit will reset",
];

/// The text of a failed `result` (its message and `errors`), lower case, when it names a usage
/// limit; `None` for a success and for any other failure.
fn limit_text(v: &Value) -> Option<String> {
    if v["type"] != "result" || v["is_error"] != true {
        return None;
    }
    let mut text = v["result"].as_str().unwrap_or_default().to_string();
    for e in v["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        text.push(' ');
        text.push_str(e);
    }
    let lower = text.to_lowercase();
    PHRASES.iter().any(|p| lower.contains(p)).then_some(text)
}

/// Whether `v` is a failed `result` whose text names a usage limit (with or without a time).
pub fn names_limit(v: &Value) -> bool {
    limit_text(v).is_some()
}

/// The reset (unix seconds) that the text of a failed `result` names, when it names a usage limit
/// and gives the time as `|1760000000` (seconds or milliseconds).
pub fn reset_in_result(v: &Value) -> Option<i64> {
    let text = limit_text(v)?;
    let digits = text.rsplit_once('|')?.1.trim();
    let n: i64 = digits.parse().ok().filter(|_| digits.len() >= 10)?;
    Some(if n > 100_000_000_000 { n / 1000 } else { n })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn result(text: &str) -> Value {
        json!({"type": "result", "subtype": "success", "is_error": true, "result": text})
    }

    #[test]
    fn a_limit_error_with_a_unix_time_gives_the_reset() {
        assert_eq!(
            reset_in_result(&result("Claude AI usage limit reached|1796427600")),
            Some(1_796_427_600)
        );
        assert_eq!(
            reset_in_result(&result("Claude AI usage limit reached|1796427600000")),
            Some(1_796_427_600)
        );
    }

    #[test]
    fn wordings_without_a_unix_time_and_other_results_give_none() {
        for t in [
            "You've hit your limit · resets 3pm (Europe/Warsaw)",
            "5-hour limit reached ∙ resets 3pm",
            "usage limit reached|soon",
            "API Error: 500 overloaded|1796427600",
            "tool failed: disk limit",
        ] {
            assert_eq!(reset_in_result(&result(t)), None, "{t}");
        }
        let errors = json!({"type": "result", "is_error": true, "errors": ["Your limit will reset at 3pm|1796427600"]});
        assert_eq!(reset_in_result(&errors), Some(1_796_427_600));
        let ok = json!({"type": "result", "is_error": false, "result": "usage limit reached|1796427600"});
        assert_eq!(reset_in_result(&ok), None);
        assert_eq!(reset_in_result(&json!({"type": "assistant"})), None);
    }
}
