//! Claude's `AskUserQuestion` tool, as it comes through the permission prompt
//! (`can_use_tool`, `tool_name: "AskUserQuestion"`) and as it is answered: the allow response's
//! `updatedInput` is the original input plus `answers`, a map from each question's text to the
//! chosen label (several of a multi-select joined with `", "`; free text for "Other").

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const TOOL: &str = "AskUserQuestion";

/// Longest answer ripd passes on to the agent (a client may be a remote one).
const MAX_ANSWER: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opt {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub question: String,
    /// Short label (the tool asks for at most 12 characters).
    #[serde(default)]
    pub header: String,
    #[serde(default)]
    pub options: Vec<Opt>,
    #[serde(default, rename = "multiSelect")]
    pub multi_select: bool,
}

impl Question {
    /// What names the question in a line: its header, else its text.
    pub fn name(&self) -> &str {
        if self.header.is_empty() {
            &self.question
        } else {
            &self.header
        }
    }
}

/// The `questions` array of a tool input (or of an approval request's payload). `None` when it is
/// missing or malformed, and the request is then an ordinary approval.
pub fn parse(questions: &Value) -> Option<Vec<Question>> {
    let qs: Vec<Question> = serde_json::from_value(questions.clone()).ok()?;
    let sane = !qs.is_empty()
        && qs.len() <= 8
        && qs
            .iter()
            .all(|q| !q.question.trim().is_empty() && q.options.len() <= 20);
    sane.then_some(qs)
}

/// The tool input that answers `qs`: `input` with `answers` added. `answers[i]` holds the chosen
/// labels, or the typed text, of question `i`; every question needs one, and only a multi-select
/// takes more than one.
pub fn answer_input(
    input: &Value,
    qs: &[Question],
    answers: &[Vec<String>],
) -> Result<Value, String> {
    if answers.len() != qs.len() {
        return Err(format!(
            "expected {} answers, got {}",
            qs.len(),
            answers.len()
        ));
    }
    let mut map = Map::new();
    for (q, a) in qs.iter().zip(answers) {
        let a: Vec<&str> = a
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if a.is_empty() {
            return Err(format!("no answer to \"{}\"", q.name()));
        }
        if a.len() > 1 && !q.multi_select {
            return Err(format!("\"{}\" takes one answer", q.name()));
        }
        if a.iter().any(|s| s.chars().count() > MAX_ANSWER) {
            return Err(format!("answer to \"{}\" is too long", q.name()));
        }
        map.insert(q.question.clone(), json!(a.join(", ")));
    }
    let mut out = input.clone();
    out["answers"] = Value::Object(map);
    Ok(out)
}

/// `Format: Summary · Scope: A, B`: the transcript's record of what was answered.
pub fn summary(qs: &[Question], answers: &[Vec<String>]) -> String {
    qs.iter()
        .zip(answers)
        .map(|(q, a)| format!("{}: {}", q.name(), a.join(", ")))
        .collect::<Vec<_>>()
        .join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the CLI sends (SDK docs, "Question format").
    fn input() -> Value {
        json!({"questions": [
            {"question": "How should I format the output?", "header": "Format", "multiSelect": false,
             "options": [{"label": "Summary", "description": "Brief overview"},
                         {"label": "Detailed", "description": "Full explanation"}]},
            {"question": "Which sections?", "header": "Sections", "multiSelect": true,
             "options": [{"label": "Intro", "description": ""}, {"label": "Outro", "description": ""}]}
        ]})
    }

    #[test]
    fn the_tool_input_parses() {
        let qs = parse(&input()["questions"]).unwrap();
        assert_eq!(qs.len(), 2);
        assert_eq!(qs[0].header, "Format");
        assert_eq!(qs[0].options[1].label, "Detailed");
        assert!(!qs[0].multi_select && qs[1].multi_select);
        // What ripd forwards parses back to the same.
        assert_eq!(parse(&serde_json::to_value(&qs).unwrap()), Some(qs));
    }

    #[test]
    fn a_missing_flag_or_description_is_tolerated_and_junk_is_not() {
        let qs = parse(&json!([{"question": "Q?", "options": [{"label": "A"}]}])).unwrap();
        assert!(!qs[0].multi_select);
        assert_eq!(qs[0].options[0].description, "");
        assert_eq!(qs[0].name(), "Q?");
        for bad in [
            json!(null),
            json!([]),
            json!("x"),
            json!([{"question": "  "}]),
            json!([{"options": []}]),
            json!([{"question": "Q", "options": [{"description": "no label"}]}]),
        ] {
            assert_eq!(parse(&bad), None, "{bad}");
        }
    }

    #[test]
    fn answers_serialize_into_the_updated_input() {
        let input = input();
        let qs = parse(&input["questions"]).unwrap();
        let out = answer_input(
            &input,
            &qs,
            &[
                vec!["Summary".into()],
                vec!["Intro".into(), " Outro ".into()],
            ],
        )
        .unwrap();
        // The original questions go back untouched, the answers are keyed by question text.
        assert_eq!(out["questions"], input["questions"]);
        assert_eq!(
            out["answers"],
            json!({"How should I format the output?": "Summary", "Which sections?": "Intro, Outro"})
        );
        // Free text ("Other") is just the answer.
        let out = answer_input(
            &input,
            &qs,
            &[vec!["as a haiku".into()], vec!["Intro".into()]],
        )
        .unwrap();
        assert_eq!(
            out["answers"]["How should I format the output?"],
            "as a haiku"
        );
    }

    #[test]
    fn answers_that_do_not_fit_the_questions_are_refused() {
        let input = input();
        let qs = parse(&input["questions"]).unwrap();
        let one = || vec!["Summary".to_string()];
        let long = || vec!["x".repeat(2001)];
        for (answers, why) in [
            (vec![one()], "expected 2 answers"),
            (vec![one(), vec![]], "no answer to \"Sections\""),
            (vec![one(), vec!["  ".into()]], "no answer"),
            (
                vec![vec!["a".into(), "b".into()], one()],
                "takes one answer",
            ),
            (vec![one(), long()], "too long"),
        ] {
            let e = answer_input(&input, &qs, &answers).unwrap_err();
            assert!(e.contains(why), "{e} / {why}");
        }
    }

    #[test]
    fn the_summary_names_each_answer() {
        let qs = parse(&input()["questions"]).unwrap();
        let a = [vec!["Summary".into()], vec!["Intro".into(), "Outro".into()]];
        assert_eq!(summary(&qs, &a), "Format: Summary · Sections: Intro, Outro");
    }
}
