//! Pure validation and canonical fingerprinting helpers for connectors:
//!
//! - Account label rule: `a-z`, digits, hyphen, starting with a letter, 1..=24 characters.
//! - Shallow JSON Schema input check (required keys, top-level types, enum values, unknown
//!   keys) that refuses obvious mistakes unsent with paths listed.
//! - Canonical JSON serialization (object keys sorted at every depth, independent of map
//!   iteration order) and SHA-256 intent fingerprinting for the change ledger.
//! - Nearest action name matching for unknown action refusals.

use super::types::AccountId;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

const MAX_LABEL_LEN: usize = 24;

/// Validates an account label against design 7.5:
/// lowercase ASCII letters, digits, or hyphen, starting with a letter, 1 to 24 characters.
pub fn validate_label(label: &str) -> Result<(), &'static str> {
    if label.is_empty() || label.len() > MAX_LABEL_LEN {
        return Err("label must be between 1 and 24 characters");
    }
    let mut bytes = label.bytes();
    let Some(first) = bytes.next() else {
        return Err("label must not be empty");
    };
    if !first.is_ascii_lowercase() {
        return Err("label must start with a lowercase letter (a-z)");
    }
    if !bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
        return Err(
            "label may contain only lowercase letters (a-z), digits (0-9), and hyphens (-)",
        );
    }
    Ok(())
}

/// Performs the shallow input check (design 4 and 15): verifies `input` is a JSON object,
/// checks `required` keys, top-level property types and enums, and rejects unknown top-level
/// keys when `properties` are declared without `additionalProperties: true` (or a schema).
///
/// Returns every failing path so scripts can fix all mistakes in one turn.
pub fn validate_input(input: &Value, schema: &Value) -> Result<(), Vec<String>> {
    let Some(obj) = input.as_object() else {
        return Err(vec!["$: expected object".to_string()]);
    };
    let Some(schema_obj) = schema.as_object() else {
        return Ok(());
    };

    let mut errors = Vec::new();
    let properties = schema_obj.get("properties").and_then(Value::as_object);

    // 1. Required top-level keys.
    if let Some(required) = schema_obj.get("required").and_then(Value::as_array) {
        for req in required {
            if let Some(key) = req.as_str() {
                let prop_schema = properties.and_then(|props| props.get(key));
                match obj.get(key) {
                    None => errors.push(format!("{key}: missing required field")),
                    Some(Value::Null) if !allows_null(prop_schema) => {
                        errors.push(format!("{key}: missing required field"));
                    }
                    Some(_) => {}
                }
            }
        }
    }

    // 2. Unknown top-level keys.
    let additional_allowed = match schema_obj.get("additionalProperties") {
        Some(Value::Bool(true)) | Some(Value::Object(_)) => true,
        Some(Value::Bool(false)) => false,
        _ => properties.is_none_or(Map::is_empty),
    };
    if !additional_allowed {
        for key in obj.keys() {
            let known = properties.is_some_and(|props| props.contains_key(key));
            if !known {
                errors.push(format!("{key}: unknown field"));
            }
        }
    }

    // 3. Top-level property types and enum constraints.
    if let Some(props) = properties {
        for (key, value) in obj {
            let Some(prop_schema) = props.get(key).and_then(Value::as_object) else {
                continue;
            };
            if value.is_null() && allows_null(props.get(key)) {
                continue;
            }
            if let Some(expected_type) = prop_schema.get("type")
                && !matches_schema_type(value, expected_type)
            {
                errors.push(format!(
                    "{key}: expected {}, got {}",
                    describe_schema_type(expected_type),
                    json_type_name(value)
                ));
            }
            if let Some(allowed_values) = prop_schema.get("enum").and_then(Value::as_array)
                && !allowed_values.contains(value)
            {
                errors.push(format!("{key}: value is not one of the allowed options"));
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        errors.sort();
        errors.dedup();
        Err(errors)
    }
}

fn allows_null(prop_schema: Option<&Value>) -> bool {
    let Some(obj) = prop_schema.and_then(Value::as_object) else {
        return false;
    };
    if obj.get("nullable").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    match obj.get("type") {
        Some(Value::String(t)) => t == "null",
        Some(Value::Array(types)) => types.iter().any(|t| t.as_str() == Some("null")),
        _ => false,
    }
}

fn matches_schema_type(value: &Value, expected: &Value) -> bool {
    match expected {
        Value::String(kind) => matches_single_type(value, kind),
        Value::Array(kinds) => kinds
            .iter()
            .filter_map(Value::as_str)
            .any(|kind| matches_single_type(value, kind)),
        _ => true,
    }
}

fn matches_single_type(value: &Value, kind: &str) -> bool {
    match kind {
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn describe_schema_type(expected: &Value) -> String {
    match expected {
        Value::String(kind) => kind.clone(),
        Value::Array(kinds) => kinds
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" | "),
        _ => "valid value".to_string(),
    }
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Serializes `value` with object keys sorted lexicographically at every depth.
///
/// Sorting explicitly rather than relying on `serde_json::Map`'s internal ordering ensures
/// deterministic fingerprints even if Cargo feature unification turns on `preserve_order`.
#[must_use]
pub fn canonical_json_bytes(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(num) => out.extend_from_slice(num.to_string().as_bytes()),
        Value::String(text) => {
            if let Ok(encoded) = serde_json::to_vec(text) {
                out.extend_from_slice(&encoded);
            }
        }
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_canonical(item, out);
            }
            out.push(b']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&str, &Value)> =
                map.iter().map(|(k, v)| (k.as_str(), v)).collect();
            entries.sort_unstable_by_key(|(a, _)| *a);
            out.push(b'{');
            for (index, (key, val)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                if let Ok(encoded_key) = serde_json::to_vec(key) {
                    out.extend_from_slice(&encoded_key);
                }
                out.push(b':');
                write_canonical(val, out);
            }
            out.push(b'}');
        }
    }
}

/// Returns the lowercase hex SHA-256 digest of the canonicalized JSON input.
#[must_use]
pub fn input_fingerprint(input: &Value) -> String {
    sha256_hex(&canonical_json_bytes(input))
}

/// Computes the unique change-ledger intent identifier for `(account_id, action, key_or_input)`
/// with a domain separator so an explicit key can never collide with an implicit input digest.
#[must_use]
pub fn intent_hash(
    account_id: &AccountId,
    action: &str,
    explicit_key: Option<&str>,
    input_hash: &str,
) -> String {
    let payload = match explicit_key {
        Some(key) => serde_json::json!(["key", account_id.as_str(), action, key]),
        None => serde_json::json!(["input", account_id.as_str(), action, input_hash]),
    };
    sha256_hex(&canonical_json_bytes(&payload))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Returns up to `max` closest action names from `candidates` for an unknown action error.
#[must_use]
pub fn nearest_action_names(target: &str, candidates: &[&str], max: usize) -> Vec<String> {
    if max == 0 || candidates.is_empty() {
        return Vec::new();
    }
    let needle = target.trim().to_ascii_uppercase();
    let mut scored: Vec<(usize, &str)> = candidates
        .iter()
        .copied()
        .map(|candidate| {
            let upper = candidate.to_ascii_uppercase();
            let dist = levenshtein(&needle, &upper);
            // Prefer candidates sharing a connector prefix or substring.
            let bonus = if upper.contains(&needle) || needle.contains(&upper) {
                0
            } else {
                2
            };
            (dist.saturating_add(bonus), candidate)
        })
        .collect();
    scored.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    scored.dedup_by(|a, b| a.1 == b.1);
    scored
        .into_iter()
        .take(max)
        .map(|(_, name)| name.to_string())
        .collect()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0; b_chars.len() + 1];
    for (i, ca) in a.chars().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn label_rule_accepts_and_rejects_boundary_cases() {
        assert!(validate_label("a").is_ok());
        assert!(validate_label("work").is_ok());
        assert!(validate_label("work-2").is_ok());
        assert!(validate_label("a12345678901234567890123").is_ok()); // 24 chars

        assert!(validate_label("").is_err());
        assert!(validate_label("a123456789012345678901234").is_err()); // 25 chars
        assert!(validate_label("1work").is_err());
        assert!(validate_label("-work").is_err());
        assert!(validate_label("Work").is_err());
        assert!(validate_label("work_1").is_err());
        assert!(validate_label("work 1").is_err());
    }

    #[test]
    fn shallow_input_check_reports_required_type_enum_and_unknown_paths() {
        let schema = json!({
            "type": "object",
            "required": ["summary", "count"],
            "properties": {
                "summary": { "type": "string" },
                "count": { "type": "integer" },
                "send_updates": { "type": "string", "enum": ["all", "none"] }
            },
            "additionalProperties": false
        });
        assert!(
            validate_input(
                &json!({ "summary": "Movie", "count": 2, "send_updates": "none" }),
                &schema
            )
            .is_ok()
        );
        let errors = validate_input(
            &json!({ "count": "two", "send_updates": "everyone", "typo": 1 }),
            &schema,
        )
        .err()
        .unwrap_or_default();
        assert!(errors.iter().any(|e| e.starts_with("summary:")));
        assert!(errors.iter().any(|e| e.starts_with("count:")));
        assert!(errors.iter().any(|e| e.starts_with("send_updates:")));
        assert!(errors.iter().any(|e| e.starts_with("typo:")));
    }

    #[test]
    fn canonical_fingerprint_ignores_key_order_at_all_depths() {
        let a = json!({ "b": 1, "a": { "y": [ { "d": 4, "c": 3 } ], "x": true } });
        let b = json!({ "a": { "x": true, "y": [ { "c": 3, "d": 4 } ] }, "b": 1 });
        assert_eq!(input_fingerprint(&a), input_fingerprint(&b));
    }

    #[test]
    fn nearest_action_names_suggests_close_matches() {
        let found = nearest_action_names(
            "GMAIL_FETCH_EMAIL",
            &[
                "GOOGLECALENDAR_EVENTS_LIST",
                "GMAIL_FETCH_EMAILS",
                "GMAIL_GET_PROFILE",
            ],
            2,
        );
        assert_eq!(
            found.first().map(String::as_str),
            Some("GMAIL_FETCH_EMAILS")
        );
    }
}
