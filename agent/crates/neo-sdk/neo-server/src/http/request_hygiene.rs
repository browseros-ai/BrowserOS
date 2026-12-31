//! What keeps web pages in Neo's own browser away from `/mcp`.

use axum::extract::Request;
use axum::http::{Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// claw-server's `mcp_request_hygiene`, copied. The agent port has no auth, so these request
/// checks stop a page open in the browser Neo drives from
/// calling `run`:
/// - `OPTIONS` answers 204, as a preflight would, and goes no further;
/// - a request carrying `Origin` or `Sec-Fetch-Site` is 403: browser fetches carry one, native
///   MCP clients do not;
/// - a `POST`, `PUT` or `PATCH` (or a `DELETE` with a body) that is not JSON is 415.
pub(crate) async fn request_hygiene(request: Request, next: Next) -> Response {
    if request.method() == Method::OPTIONS {
        return StatusCode::NO_CONTENT.into_response();
    }
    let headers = request.headers();
    if headers.contains_key(header::ORIGIN) || headers.contains_key("sec-fetch-site") {
        return (
            StatusCode::FORBIDDEN,
            "browser requests are not served here",
        )
            .into_response();
    }
    let needs_json = match *request.method() {
        Method::POST | Method::PUT | Method::PATCH => true,
        Method::DELETE => headers.contains_key(header::CONTENT_TYPE),
        _ => false,
    };
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(contains_json_media_type);
    if needs_json && !is_json {
        return (StatusCode::UNSUPPORTED_MEDIA_TYPE, "send application/json").into_response();
    }
    next.run(request).await
}

/// Whether `value` contains `application/json` under ASCII case folding. Allocation-free where
/// the old `to_ascii_lowercase().contains(..)` allocated a new string per request.
fn contains_json_media_type(value: &str) -> bool {
    const NEEDLE: &[u8] = b"application/json";
    value
        .as_bytes()
        .windows(NEEDLE.len())
        .any(|window| window.eq_ignore_ascii_case(NEEDLE))
}

#[cfg(test)]
mod tests {
    use super::contains_json_media_type;

    #[test]
    fn json_content_type_matching_is_ascii_case_insensitive_and_allocation_free() {
        assert!(contains_json_media_type("application/json"));
        assert!(contains_json_media_type("Application/JSON; charset=utf-8"));
        assert!(contains_json_media_type("application/json;charset=UTF-8"));
        assert!(
            contains_json_media_type("application/jsonx"),
            "substring containment stays as permissive as the old lowercased contains"
        );
        assert!(!contains_json_media_type("text/plain"));
        assert!(!contains_json_media_type("application/jso"));
        assert!(!contains_json_media_type(""));
    }
}
