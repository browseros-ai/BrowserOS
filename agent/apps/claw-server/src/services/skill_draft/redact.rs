//! Scrubbing for everything that leaves this computer in a skill draft digest. The digest is built
//! from task history the agent already recorded, but page titles, URLs and step text can still
//! carry an email, a phone number or an order id, so every kept string passes through here first.

use std::{borrow::Cow, sync::LazyLock};

use percent_encoding::percent_decode_str;
use regex::Regex;
use url::{Host, Url};

/// What a removed value reads as in the digest, so the model knows something was there.
pub const REMOVED: &str = "[removed]";
/// Maximum scrubbed page title length kept for skill drafts and sidecar page facts.
pub const MAX_PAGE_TITLE_CHARS: usize = 120;
const MAX_PATH_CHARS: usize = 300;

/// Pre-scrubbed page facts derived from an in-memory operation before raw page metadata is
/// discarded. Kept non-serializable so it cannot accidentally leak into HTTP DTOs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SanitizedPage {
    pub host: String,
    pub path: String,
    pub title: Option<String>,
    pub search_term: Option<String>,
}

static EMAIL: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)[a-z0-9._%+-]+@[a-z0-9.-]+\.[a-z]{2,}").ok());
/// IBAN-like account numbers: two letters, two digits, then 10 to 30 alphanumeric body chars
/// (continuous, uppercase grouped, or 4-char grouped without Title Case prose words).
static IBAN: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\b(?:",
        r"[A-Za-z]{2}\d{2}[A-Za-z0-9]{10,30}",
        r"|[A-Z]{2}\d{2} [A-Z0-9](?:[ ]?[A-Z0-9]){9,29}",
        r"|[A-Za-z]{2}\d{2}(?:(?: (?:[A-Z0-9]{4}|[a-z0-9]{4})){7}(?: (?:[A-Z0-9]{1,2}|[a-z0-9]{1,2}))?|(?: (?:[A-Z0-9]{4}|[a-z0-9]{4})){3,6}(?: (?:[A-Z0-9]{1,3}|[a-z0-9]{1,3}))?|(?: (?:[A-Z0-9]{4}|[a-z0-9]{4})){2} (?:[A-Z0-9]{2,3}|[a-z0-9]{2,3}))",
        r")\b",
    ))
    .ok()
});
/// Runs of seven or more digits, with the spaces, dots and dashes phone and card numbers use.
static LONG_NUMBER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\+?\d(?:[ ().-]?\d){6,}").ok());
/// Tokens, ids and keys: 20 or more letters and digits that mix both, or pure hex strings.
static TOKEN: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\b[A-Za-z0-9_-]{20,}\b").ok());

const OPAQUE_URL_SCHEMES: &[&str] = &[
    "about:",
    "blob:",
    "data:",
    "filesystem:",
    "javascript:",
    "mailto:",
    "view-source:",
];

/// Removes emails, phone and card numbers, account numbers and long tokens, collapses whitespace
/// and cuts the result to `max` characters. Fails closed: if a pattern is unavailable the text is
/// dropped rather than sent unscrubbed.
#[must_use]
pub fn scrub_text(raw: &str, max: usize) -> String {
    let (Some(email), Some(iban), Some(long_number), Some(token)) = (
        EMAIL.as_ref(),
        IBAN.as_ref(),
        LONG_NUMBER.as_ref(),
        TOKEN.as_ref(),
    ) else {
        return String::new();
    };
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = email.replace_all(&collapsed, REMOVED);
    let text = iban.replace_all(&text, |found: &regex::Captures| {
        let matched = &found[0];
        if is_iban_candidate(matched) {
            REMOVED.to_string()
        } else {
            matched.to_string()
        }
    });
    // Run token scrubbing before long numbers so UUIDs and alphanumeric tokens containing
    // 7+ consecutive digits are scrubbed atomically rather than split into fragments.
    let text = token.replace_all(&text, |found: &regex::Captures| {
        let token = &found[0];
        let digits = token.bytes().any(|byte| byte.is_ascii_digit());
        let letters = token.bytes().any(|byte| byte.is_ascii_alphabetic());
        if (digits && letters) || token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            REMOVED.to_string()
        } else {
            token.to_string()
        }
    });
    let text = long_number.replace_all(&text, REMOVED);
    cut(&text.split_whitespace().collect::<Vec<_>>().join(" "), max)
}

fn is_iban_candidate(matched: &str) -> bool {
    let body = matched.get(4..).unwrap_or_default();
    body.bytes().filter(u8::is_ascii_digit).count() >= 6
}

/// Scrubs a page title, dropping address-like titles and stripping embedded URLs or query/fragment
/// components so URL secrets never survive through document titles.
#[must_use]
pub fn sanitize_title(raw: &str, max: usize) -> Option<String> {
    let mut tokens = raw.split_whitespace();
    let first = tokens.next()?;
    if is_address_like_token(first) {
        return None;
    }
    let mut kept = vec![first];
    for token in tokens {
        if is_address_like_token(token) {
            kept.push(REMOVED);
            if token.contains('?') || token.contains('#') {
                // Decoded spaces inside a URL query or fragment can split secrets into
                // trailing tokens, so drop the remainder of the embedded address.
                break;
            }
        } else {
            kept.push(token);
        }
    }
    let cleaned = scrub_text(&kept.join(" "), max);
    (!cleaned.is_empty() && cleaned != REMOVED).then_some(cleaned)
}

fn is_address_like_token(token: &str) -> bool {
    let candidate = token
        .trim_matches(|ch: char| {
            matches!(
                ch,
                '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | ';'
            )
        })
        .trim_end_matches('.');
    if candidate.is_empty() {
        return false;
    }
    if has_scheme_authority(candidate) {
        return true;
    }
    let lower = candidate.to_ascii_lowercase();
    if OPAQUE_URL_SCHEMES
        .iter()
        .any(|scheme| lower.starts_with(scheme) && lower.len() > scheme.len())
    {
        return true;
    }
    if candidate
        .split_once('?')
        .is_some_and(|(_, query)| query.contains('='))
    {
        return true;
    }
    if candidate.starts_with('/') && candidate.contains('#') {
        return true;
    }
    if !candidate
        .bytes()
        .any(|byte| matches!(byte, b'/' | b'?' | b'#' | b':'))
    {
        return false;
    }
    let Ok(url) = Url::parse(&format!("https://{candidate}")) else {
        return false;
    };
    let valid_host = match url.host() {
        Some(Host::Ipv4(ip)) => candidate.contains(&ip.to_string()),
        Some(Host::Ipv6(_)) => true,
        Some(Host::Domain(domain)) => {
            domain.eq_ignore_ascii_case("localhost")
                || (bare_host(domain).is_some()
                    && domain.rsplit('.').next().is_some_and(|tld| {
                        tld.len() >= 2 && tld.bytes().all(|byte| byte.is_ascii_alphabetic())
                    }))
        }
        None => false,
    };
    valid_host
        && (candidate.contains('/')
            || candidate.contains('?')
            || candidate.contains('#')
            || url.port().is_some()
            || url.password().is_some())
}

fn has_scheme_authority(candidate: &str) -> bool {
    let Some((prefix, _)) = candidate.split_once("://") else {
        return false;
    };
    let scheme = prefix
        .rsplit(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '+' | '-' | '.'))
        .next()
        .unwrap_or_default();
    scheme
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
}

/// The first `max` characters of `text`, trimmed.
#[must_use]
pub fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.trim().to_string();
    }
    text.chars()
        .take(max)
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// A page's host (lowercase, no `www.`) and its path with the query and fragment dropped and any
/// segment that looks like an id replaced by `{id}`.
#[must_use]
pub fn host_and_path(raw: &str) -> Option<(String, String)> {
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = bare_host(url.host_str()?)?;
    let path = url
        .path_segments()
        .map(|segments| {
            sanitize_path_segments(
                segments
                    .filter(|segment| !segment.is_empty())
                    .map(|segment| percent_decode_str(segment).decode_utf8_lossy()),
            )
        })
        .unwrap_or_else(|| "/".to_string());
    Some((host, path))
}

/// Scrubs path segments, skips segments that collapse to empty after scrubbing, and enforces
/// the path character cap on whole segments so `{id}` and `[removed]` are never sliced mid-token.
pub(crate) fn sanitize_path_segments<'a>(segments: impl IntoIterator<Item = Cow<'a, str>>) -> String {
    let mut path = String::from("/");
    let mut chars = 1;
    for segment in segments {
        let cleaned = if segment == "{id}" || is_id_like(&segment) {
            "{id}".to_string()
        } else {
            scrub_text(&segment, 60)
        };
        if cleaned.is_empty() {
            continue;
        }
        let seg_chars = cleaned.chars().count();
        let needed = if path.len() == 1 {
            seg_chars
        } else {
            1 + seg_chars
        };
        if chars + needed > MAX_PATH_CHARS {
            break;
        }
        if path.len() > 1 {
            path.push('/');
        }
        path.push_str(&cleaned);
        chars += needed;
    }
    path
}

/// Pre-scrubs one page's URL and title into host, id-collapsed path, optional title, and
/// optional URL search term. Returns `None` for non-web schemes and hosts the worker rejects.
#[must_use]
pub fn sanitize_page(url: &str, title: Option<&str>) -> Option<SanitizedPage> {
    let (host, path) = host_and_path(url)?;
    let title = title.and_then(|title| sanitize_title(title, MAX_PAGE_TITLE_CHARS));
    let search_term = search_term(url);
    Some(SanitizedPage {
        host,
        path,
        title,
        search_term,
    })
}

/// A host as the worker accepts it: lowercase letters, digits, dashes and dots, without `www.`.
#[must_use]
pub fn bare_host(host: &str) -> Option<String> {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    let valid = host.contains('.')
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        });
    valid.then_some(host)
}

/// The search term a site put in its own URL (`?q=`, `?query=`, ...), scrubbed. This is the one
/// typed value the digest carries: it is what a person changes between runs, and the site already
/// made it part of the page address.
#[must_use]
pub fn search_term(raw: &str) -> Option<String> {
    const KEYS: [&str; 7] = ["q", "query", "search", "k", "keyword", "keywords", "term"];
    let url = Url::parse(raw).ok()?;
    url.query_pairs()
        .find(|(key, value)| KEYS.contains(&key.as_ref()) && !value.trim().is_empty())
        .map(|(_, value)| scrub_text(&value, 200))
        .filter(|value| !value.is_empty() && value != REMOVED)
}

fn is_id_like(segment: &str) -> bool {
    let digits = segment.bytes().filter(u8::is_ascii_digit).count();
    digits >= 4
        || (segment.len() >= 16 && segment.bytes().all(|byte| byte.is_ascii_hexdigit()))
        || (segment.len() >= 20 && digits > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_text_removes_personal_values_and_keeps_words() {
        let raw = "Sent the order 4111 1111 1111 1111 to jane.doe@example.com, call +91 98765 43210 \
                   or ref GB82WEST12345698765432 token a1b2c3d4e5f6g7h8i9j0k1";
        let clean = scrub_text(raw, 300);
        assert!(!clean.contains("4111"), "{clean}");
        assert!(!clean.contains('@'), "{clean}");
        assert!(!clean.contains("98765"), "{clean}");
        assert!(!clean.contains("GB82"), "{clean}");
        assert!(!clean.contains("a1b2c3"), "{clean}");
        assert!(clean.starts_with("Sent the order"), "{clean}");
    }

    #[test]
    fn scrub_text_keeps_prices_and_long_plain_words() {
        assert_eq!(
            scrub_text("Set the price filter to 30000 on internationalization", 100),
            "Set the price filter to 30000 on internationalization"
        );
    }

    #[test]
    fn host_and_path_drops_query_fragment_and_ids() {
        assert_eq!(
            host_and_path("https://www.Flipkart.com/apple-iphone/p/itm1234567?pid=MOB9&q=x#top"),
            Some((
                "flipkart.com".to_string(),
                "/apple-iphone/p/{id}".to_string()
            ))
        );
        assert!(host_and_path("chrome://newtab").is_none());
    }

    #[test]
    fn host_and_path_scrubs_encoded_personal_values() {
        let (_, path) = host_and_path(
            "https://example.com/users/jane%40example.com/orders/jane%2Bdoe%40mail.co",
        )
        .unwrap_or_default();
        assert!(!path.contains("jane"), "{path}");
        assert!(!path.contains("%40"), "{path}");
        assert!(path.starts_with("/users/[removed]/orders/"), "{path}");
    }

    #[test]
    fn search_term_reads_only_search_keys() {
        assert_eq!(
            search_term("https://www.flipkart.com/search?q=phones+under+30000").as_deref(),
            Some("phones under 30000")
        );
        assert_eq!(
            search_term("https://example.com/login?email=a%40b.co"),
            None
        );
        assert_eq!(
            search_term("https://example.com/s?q=jane%40example.com"),
            None
        );
    }

    #[test]
    fn bare_host_matches_the_worker_rule() {
        assert_eq!(bare_host("WWW.Amazon.in").as_deref(), Some("amazon.in"));
        assert_eq!(bare_host("localhost"), None);
        assert_eq!(bare_host("bad_host.com"), None);
    }

    #[test]
    fn scrub_text_handles_uuids_mixed_tokens_pure_hex_and_lowercase_iban() {
        assert_eq!(
            scrub_text("Session 550e8400-e29b-41d4-a716-446655440000 done", 200),
            "Session [removed] done"
        );
        assert_eq!(
            scrub_text("Key tok_abc123456789xyz012 ready", 200),
            "Key [removed] ready"
        );
        assert_eq!(
            scrub_text(
                "Digest abcdefabcdefabcdefab on internationalization",
                200
            ),
            "Digest [removed] on internationalization"
        );
        assert_eq!(
            scrub_text(
                "IBAN gb82west12345698765432 or de89 3704 0044 0532 0130 00 next",
                200
            ),
            "IBAN [removed] or [removed] next"
        );
        assert_eq!(
            scrub_text("gb82 west 1234 5698 7654 32 done", 200),
            "[removed] done"
        );
        assert_eq!(
            scrub_text("NO93 8601 1117 947 done", 200),
            "[removed] done"
        );
        assert_eq!(
            scrub_text("CS10 Fall 2024 and FY24 Plan 2025", 200),
            "CS10 Fall 2024 and FY24 Plan 2025"
        );
    }

    #[test]
    fn scrub_text_masks_grouped_ibans_with_alphabetic_and_variable_tails_while_keeping_course_labels() {
        let cases = [
            ("MT84 MALT 0110 0001 2345 MTLC AST0 01S", "[removed]"),
            ("mt84 malt 0110 0001 2345 mtlc ast0 01s", "[removed]"),
            ("Mt84 malt 0110 0001 2345 mtlc ast0 01s next", "[removed] next"),
            ("MT84 MALT 0110 0001 2345 MTLC AST0 01S next", "[removed] next"),
            ("SC18 SSBA 0101 0000 0000 0000 1497 VUSD", "[removed]"),
            ("MU17 BOMM 0101 1010 3030 0200 000M UR", "[removed]"),
            ("CH93 0076 2011 6238 5295 K done", "[removed] done"),
            ("BE68 5390 0754 7034 done", "[removed] done"),
            ("DE89 37040044 0532013000", "[removed]"),
            ("GB82 west 1234 5698 7654 32 done", "[removed] done"),
        ];
        for (raw, expected) in cases {
            assert_eq!(scrub_text(raw, 200), expected, "raw={raw}");
        }

        let iban = "MT84 MALT 0110 0001 2345 MTLC AST0 01S";
        let page = sanitize_page(
            &format!("https://catalog.test/search?q={iban}"),
            Some(iban),
        );
        assert_eq!(
            page,
            Some(SanitizedPage {
                host: "catalog.test".to_string(),
                path: "/search".to_string(),
                title: None,
                search_term: None,
            })
        );

        let benign_controls = [
            "CS10 Fall 2024",
            "FY24 Plan 2025",
            "CS10 Fall 2024 Room 101",
            "CS10 FALL 2024 EXAM",
            "cs10 fall 2024 exam",
            "FY24 PLAN 2025 Q4",
        ];
        for control in benign_controls {
            assert_eq!(scrub_text(control, 200), control, "control={control}");
            let control_page = sanitize_page(
                &format!(
                    "https://catalog.test/search?q={}",
                    control.replace(' ', "+")
                ),
                Some(control),
            );
            assert_eq!(
                control_page,
                Some(SanitizedPage {
                    host: "catalog.test".to_string(),
                    path: "/search".to_string(),
                    title: Some(control.to_string()),
                    search_term: Some(control.to_string()),
                }),
                "control={control}"
            );
        }
    }

    #[test]
    fn sanitize_title_drops_address_titles_and_strips_embedded_urls_while_keeping_public_controls() {
        let url = "https://catalog.test/search?q=Navigation&session=rosebud#private";
        assert_eq!(
            sanitize_page(url, Some(url)),
            Some(SanitizedPage {
                host: "catalog.test".to_string(),
                path: "/search".to_string(),
                title: None,
                search_term: Some("Navigation".to_string()),
            })
        );

        for dropped in [
            "https://catalog.test/search?q=Navigation&session=rosebud#private",
            "https://catalog.test/search?q=Navigation books&session=rosebud#private",
            "http://user:secret@127.0.0.1:4173/catalog/search?session=rosebud#private",
            "catalog.test/search?q=Navigation&session=rosebud#private",
            "127.0.0.1:4173/catalog/search?session=rosebud#private",
            "localhost:4173/search?session=rosebud#private",
            "file:///Users/alice/secret.pdf",
            "view-source:https://catalog.test/search?session=rosebud",
            "?q=Navigation&session=rosebud#private",
            "/search?q=Navigation&session=rosebud#private",
        ] {
            assert_eq!(
                sanitize_title(dropped, MAX_PAGE_TITLE_CHARS),
                None,
                "dropped={dropped}"
            );
        }

        let embedded_cases = [
            (
                "Viewing https://catalog.test/search?q=Navigation&session=rosebud#private",
                Some("Viewing [removed]".to_string()),
            ),
            (
                "Viewing https://catalog.test/search?q=Navigation books&session=rosebud#private",
                Some("Viewing [removed]".to_string()),
            ),
            (
                "Search - catalog.test/search?q=Navigation&session=rosebud#private",
                Some("Search - [removed]".to_string()),
            ),
            (
                "Error loading https://catalog.test/books/987654 (timeout)",
                Some("Error loading [removed] (timeout)".to_string()),
            ),
            (
                "jane.doe@example.com - Account",
                Some("[removed] - Account".to_string()),
            ),
        ];
        for (raw, expected) in embedded_cases {
            let clean = sanitize_title(raw, MAX_PAGE_TITLE_CHARS);
            assert_eq!(clean, expected, "raw={raw}");
            assert!(
                !clean.as_deref().unwrap_or_default().contains("rosebud"),
                "raw={raw} clean={clean:?}"
            );
            assert!(
                !clean.as_deref().unwrap_or_default().contains("private"),
                "raw={raw} clean={clean:?}"
            );
        }

        for public_control in [
            "Books Catalog",
            "CS10 Fall 2024",
            "FY24 Plan 2025",
            "Amazon.in",
            "Prices 10:30 AM",
            "Q&A: What is Rust? #1",
            "C++/Rust Guide",
            "v1.2/notes",
            "Books / Fiction & Sci-Fi",
            "Step 1: Open Catalog",
        ] {
            assert_eq!(
                sanitize_title(public_control, MAX_PAGE_TITLE_CHARS).as_deref(),
                Some(public_control),
                "public_control={public_control}"
            );
        }
    }

    #[test]
    fn host_and_path_skips_blank_scrubbed_segments_and_caps_whole_segments() {
        assert_eq!(
            host_and_path("https://example.com/a/%20%20/b"),
            Some(("example.com".to_string(), "/a/b".to_string()))
        );

        // Use non-hex letters (`g`/`h`) so long segments stay ordinary words rather than
        // matching the 16+ pure-hex ID detector.
        let long_a = "g".repeat(59);
        let near_cap = "h".repeat(57);
        let id_url = format!(
            "https://example.com/{long_a}/{long_a}/{long_a}/{long_a}/{near_cap}/987654"
        );
        let (_, id_path) = host_and_path(&id_url).unwrap_or_default();
        assert_eq!(id_path.chars().count(), 298);
        assert!(id_path.ends_with(&near_cap), "{id_path}");
        assert!(!id_path.contains("{i"), "{id_path}");

        let email_url = format!(
            "https://example.com/{long_a}/{long_a}/{long_a}/{long_a}/{near_cap}/jane%40example.com"
        );
        let (_, email_path) = host_and_path(&email_url).unwrap_or_default();
        assert_eq!(email_path.chars().count(), 298);
        assert!(!email_path.contains("[r"), "{email_path}");

        let exact_fit = "h".repeat(54);
        let fit_url = format!(
            "https://example.com/{long_a}/{long_a}/{long_a}/{long_a}/{exact_fit}/987654"
        );
        let (_, fit_path) = host_and_path(&fit_url).unwrap_or_default();
        assert_eq!(fit_path.chars().count(), MAX_PATH_CHARS);
        assert!(fit_path.ends_with("/{id}"), "{fit_path}");
    }

    #[test]
    fn sanitize_page_strips_secrets_and_filters_hosts_and_titles() {
        assert_eq!(
            sanitize_page(
                "http://person:secret@127.0.0.1:4173/catalog/books/987654?session=tok_abc123456789xyz012&q=Navigation#frag",
                Some("Book Detail | Order 4111 1111 1111 1111"),
            ),
            Some(SanitizedPage {
                host: "127.0.0.1".to_string(),
                path: "/catalog/books/{id}".to_string(),
                title: Some("Book Detail | Order [removed]".to_string()),
                search_term: Some("Navigation".to_string()),
            })
        );

        assert_eq!(
            sanitize_page(
                "https://shop.example.com/account",
                Some("jane.doe@example.com"),
            ),
            Some(SanitizedPage {
                host: "shop.example.com".to_string(),
                path: "/account".to_string(),
                title: None,
                search_term: None,
            })
        );

        for rejected in [
            "about:blank",
            "file:///Users/alice/secrets.txt",
            "http://localhost:4173/catalog",
        ] {
            assert_eq!(sanitize_page(rejected, Some("Title")), None, "{rejected}");
        }
    }
}
