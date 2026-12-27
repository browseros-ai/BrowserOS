//! Neutralized wrapper for provider JSON leaving the connectors module.
//!
//! Neo's QuickJS runtime revives objects carrying a `"$neo"` sentinel key into live SDK
//! handles (`page`, `element`, `bytes`). `Inert` is the single exit type for provider JSON
//! and recursively removes every `"$neo"` key at any nesting depth before data can reach
//! scripts or durable storage.

use serde_json::Value;

const NEO_SENTINEL_KEY: &str = "$neo";

/// Provider JSON guaranteed to contain no `"$neo"` keys at any depth.
#[derive(Debug, Clone, PartialEq)]
pub struct Inert(Value);

impl Inert {
    /// Wraps raw provider JSON, immediately stripping every `"$neo"` key at any depth.
    #[must_use]
    pub fn new(mut value: Value) -> Self {
        strip_neo_keys(&mut value);
        Self(value)
    }

    /// Consumes the wrapper and returns the neutralized JSON value.
    #[must_use]
    pub fn into_value(self) -> Value {
        self.0
    }

    /// Borrows the neutralized JSON value.
    #[must_use]
    pub fn as_value(&self) -> &Value {
        &self.0
    }
}

/// Recursively removes every `"$neo"` object property from `value` in place.
pub fn strip_neo_keys(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.remove(NEO_SENTINEL_KEY);
            for child in map.values_mut() {
                strip_neo_keys(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_neo_keys(item);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::Inert;
    use serde_json::{Value, json};

    fn contains_neo_key(value: &Value) -> bool {
        match value {
            Value::Object(map) => map.contains_key("$neo") || map.values().any(contains_neo_key),
            Value::Array(items) => items.iter().any(contains_neo_key),
            _ => false,
        }
    }

    #[test]
    fn strips_neo_keys_at_three_depths_while_preserving_siblings() {
        let raw = json!({
            "$neo": { "kind": "page", "id": 1 },
            "ok": true,
            "nested": {
                "$neo": { "kind": "bytes", "data": "abc" },
                "list": [
                    {
                        "label": "item",
                        "deep": {
                            "$neo": { "kind": "element", "ref": "e1" },
                            "kept": 42
                        }
                    }
                ]
            }
        });
        let value = Inert::new(raw).into_value();
        assert!(!contains_neo_key(&value));
        assert_eq!(value["ok"], json!(true));
        assert_eq!(value["nested"]["list"][0]["label"], json!("item"));
        assert_eq!(value["nested"]["list"][0]["deep"]["kept"], json!(42));
    }
}
