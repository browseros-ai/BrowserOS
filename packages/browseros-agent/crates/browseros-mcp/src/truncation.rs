//! One structured shape for "was this cut?", so no caller has to infer it from prose.
use serde_json::Value;

/// Records the complete size and whether the caller received less than all of it.
pub fn mark(structured: &mut Value, content_length: usize, truncated: bool) {
    if let Value::Object(object) = structured {
        object.insert("contentLength".to_string(), content_length.into());
        object.insert("truncated".to_string(), truncated.into());
    }
}

#[cfg(test)]
mod tests {
    use super::mark;
    use serde_json::json;

    #[test]
    fn marks_complete_and_cut_results_the_same_way() {
        let mut whole = json!({ "page": 1 });
        mark(&mut whole, 120, false);
        assert_eq!(
            whole,
            json!({ "page": 1, "contentLength": 120, "truncated": false })
        );

        let mut cut = json!({ "page": 1, "writtenToFile": true });
        mark(&mut cut, 90_000, true);
        assert_eq!(cut["contentLength"], json!(90_000));
        assert_eq!(cut["truncated"], json!(true));
        assert_eq!(cut["writtenToFile"], json!(true));
    }
}
