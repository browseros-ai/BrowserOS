//! The captured side is immutable even when the current loop's answers change.
use serde_json::Value;

#[test]
fn before_file_covers_every_pursue_case() {
    let table: Value = serde_json::from_str(include_str!(
        "../../../contracts/claw-mcp/fixtures/write-safety-cases.json"
    ))
    .unwrap();
    let before: Value = serde_json::from_str(include_str!(
        "../../../contracts/claw-mcp/fixtures/pursue-before.json"
    ))
    .unwrap();
    let ids = |table: &Value, shared: bool| {
        table["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| !shared || case.get("pursue").is_some())
            .map(|case| case["id"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&before, false), ids(&table, true));
}
