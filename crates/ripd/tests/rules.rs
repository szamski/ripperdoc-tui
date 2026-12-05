//! `rules.list` / `rules.delete` on a real ripd: the methods exist, list what is saved and refuse
//! what names no rule.

mod common;
use common::*;
use serde_json::json;

#[test]
fn rules_list_and_delete_answer_over_rpc() {
    let home = dir("rules-rpc").join("home");
    let _d = start(&home);
    assert_eq!(call(&home, "rules.list", json!({})), json!([]));
    let e = try_call(&home, "rules.delete", json!({"id": "deadbeef"})).unwrap_err();
    assert!(e.contains("no saved rule"), "{e}");
}
