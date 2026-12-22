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
/// Maximum scrubbed search term length kept for skill drafts and sidecar page facts.
pub const MAX_SEARCH_TERM_CHARS: usize = 200;
const MAX_PATH_CHARS: usize = 300;
const MAX_PERCENT_DECODE_PASSES: usize = 4;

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
/// Runs of seven or more digits, with the spaces, dots and dashes phone and card numbers use.
static LONG_NUMBER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\+?\d(?:[ ().-]?\d){6,}").ok());
/// Tokens, ids and keys: 20 or more letters and digits that mix both, or pure hex strings.
static TOKEN: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\b[A-Za-z0-9_-]{20,}\b").ok());

/// Official ISO 13616 IBAN country specs: `(country_code, total_length, bban_allows_letters)`,
/// kept strictly sorted by country code for binary search.
const IBAN_COUNTRIES: &[([u8; 2], usize, bool)] = &[
    (*b"AD", 24, true),
    (*b"AE", 23, false),
    (*b"AL", 28, true),
    (*b"AT", 20, false),
    (*b"AZ", 28, true),
    (*b"BA", 20, false),
    (*b"BE", 16, false),
    (*b"BG", 22, true),
    (*b"BH", 22, true),
    (*b"BI", 27, false),
    (*b"BR", 29, true),
    (*b"BY", 28, true),
    (*b"CH", 21, true),
    (*b"CR", 22, false),
    (*b"CY", 28, true),
    (*b"CZ", 24, false),
    (*b"DE", 22, false),
    (*b"DJ", 27, false),
    (*b"DK", 18, false),
    (*b"DO", 28, true),
    (*b"EE", 20, false),
    (*b"EG", 29, false),
    (*b"ES", 24, false),
    (*b"FI", 18, false),
    (*b"FK", 18, true),
    (*b"FO", 18, false),
    (*b"FR", 27, true),
    (*b"GB", 22, true),
    (*b"GE", 22, true),
    (*b"GI", 23, true),
    (*b"GL", 18, false),
    (*b"GR", 27, true),
    (*b"GT", 28, true),
    (*b"HN", 28, true),
    (*b"HR", 21, false),
    (*b"HU", 28, false),
    (*b"IE", 22, true),
    (*b"IL", 23, false),
    (*b"IQ", 23, true),
    (*b"IS", 26, false),
    (*b"IT", 27, true),
    (*b"JO", 30, true),
    (*b"KW", 30, true),
    (*b"KZ", 20, true),
    (*b"LB", 28, true),
    (*b"LC", 32, true),
    (*b"LI", 21, true),
    (*b"LT", 20, false),
    (*b"LU", 20, true),
    (*b"LV", 21, true),
    (*b"LY", 25, false),
    (*b"MC", 27, true),
    (*b"MD", 24, true),
    (*b"ME", 22, false),
    (*b"MK", 19, true),
    (*b"MN", 20, false),
    (*b"MR", 27, false),
    (*b"MT", 31, true),
    (*b"MU", 30, true),
    (*b"NI", 28, true),
    (*b"NL", 18, true),
    (*b"NO", 15, false),
    (*b"OM", 23, true),
    (*b"PK", 24, true),
    (*b"PL", 28, false),
    (*b"PS", 29, true),
    (*b"PT", 25, false),
    (*b"QA", 29, true),
    (*b"RO", 24, true),
    (*b"RS", 22, false),
    (*b"RU", 33, true),
    (*b"SA", 24, true),
    (*b"SC", 31, true),
    (*b"SD", 18, false),
    (*b"SE", 24, false),
    (*b"SI", 19, false),
    (*b"SK", 24, false),
    (*b"SM", 27, true),
    (*b"SO", 23, false),
    (*b"ST", 25, false),
    (*b"SV", 28, true),
    (*b"TL", 23, false),
    (*b"TN", 24, false),
    (*b"TR", 26, true),
    (*b"UA", 29, true),
    (*b"VA", 22, false),
    (*b"VG", 24, true),
    (*b"XK", 20, false),
    (*b"YE", 30, true),
];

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
    let (Some(email), Some(long_number), Some(token)) =
        (EMAIL.as_ref(), LONG_NUMBER.as_ref(), TOKEN.as_ref())
    else {
        return String::new();
    };
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = email.replace_all(&collapsed, REMOVED);
    let text = scrub_ibans(&text);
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

struct WordSpan<'a> {
    start: usize,
    end: usize,
    text: &'a str,
}

fn scrub_ibans(text: &str) -> String {
    let words = ascii_word_spans(text);
    if words.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut index = 0;
    while index < words.len() {
        if let Some((end_index, end_byte)) = match_iban_at(text, &words, index) {
            out.push_str(&text[cursor..words[index].start]);
            out.push_str(REMOVED);
            cursor = end_byte;
            index = end_index + 1;
        } else {
            index += 1;
        }
    }
    out.push_str(&text[cursor..]);
    out
}

fn ascii_word_spans(text: &str) -> Vec<WordSpan<'_>> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            spans.push(WordSpan {
                start,
                end: i,
                text: &text[start..i],
            });
        } else {
            i += 1;
        }
    }
    spans
}

fn starts_like_iban_prefix(word: &str) -> bool {
    let bytes = word.as_bytes();
    bytes.len() >= 4
        && bytes[0].is_ascii_alphabetic()
        && bytes[1].is_ascii_alphabetic()
        && bytes[2].is_ascii_digit()
        && bytes[3].is_ascii_digit()
        && bytes.iter().all(u8::is_ascii_alphanumeric)
}

fn match_iban_at(text: &str, words: &[WordSpan<'_>], start: usize) -> Option<(usize, usize)> {
    let first = words[start].text;
    if !starts_like_iban_prefix(first) || first.len() > 34 {
        return None;
    }

    // Collect the entire candidate run (starting with all body chars in the first token
    // plus any following space-separated alphanumeric groups up to ISO 13616's 34-char max)
    // into one bounded buffer before deciding the span so missing spaces or mixed-case
    // groups never split an account mid-span.
    let mut compact = String::with_capacity(34);
    compact.push_str(&first.to_ascii_uppercase());
    let mut prefixes: Vec<(usize, usize)> = Vec::new();
    if first.len() >= 14 {
        prefixes.push((start, first.len()));
    }

    let mut end = start;
    while end + 1 < words.len() {
        let next = &words[end + 1];
        if &text[words[end].end..next.start] != " "
            || !next.text.bytes().all(|byte| byte.is_ascii_alphanumeric())
            || compact.len() + next.text.len() > 34
        {
            break;
        }
        end += 1;
        compact.push_str(&next.text.to_ascii_uppercase());
        if compact.len() >= 14 {
            prefixes.push((end, compact.len()));
        }
    }
    if prefixes.is_empty() {
        return None;
    }

    for &(end_idx, len) in prefixes.iter().rev() {
        if is_checksum_iban(&words[start..=end_idx], &compact[..len]) {
            return Some((end_idx, words[end_idx].end));
        }
    }
    for &(end_idx, len) in prefixes.iter().rev() {
        if is_country_structured_iban(&words[start..=end_idx], &compact[..len]) {
            return Some((end_idx, words[end_idx].end));
        }
    }
    for &(end_idx, len) in prefixes.iter().rev() {
        if is_fallback_iban(&words[start..=end_idx], &compact[..len]) {
            return Some((end_idx, words[end_idx].end));
        }
    }
    None
}

fn iban_country_spec(compact: &str) -> Option<(usize, bool)> {
    let [a, b, ..] = compact.as_bytes() else {
        return None;
    };
    let code = [a.to_ascii_uppercase(), b.to_ascii_uppercase()];
    IBAN_COUNTRIES
        .binary_search_by_key(&code, |&(entry, _, _)| entry)
        .ok()
        .map(|idx| (IBAN_COUNTRIES[idx].1, IBAN_COUNTRIES[idx].2))
}

fn has_valid_iban_checksum(compact: &str) -> bool {
    if !(14..=34).contains(&compact.len()) {
        return false;
    }
    let bytes = compact.as_bytes();
    let mut rem: u32 = 0;
    for &byte in bytes[4..].iter().chain(&bytes[..4]) {
        if byte.is_ascii_digit() {
            rem = (rem * 10 + u32::from(byte - b'0')) % 97;
        } else if byte.is_ascii_alphabetic() {
            let val = u32::from(byte.to_ascii_uppercase() - b'A') + 10;
            rem = (rem * 100 + val) % 97;
        } else {
            return false;
        }
    }
    rem == 1
}

/// Every non-final group is a positive multiple of 4 chars, matching standard 4-char IBAN
/// grouping even when one or more internal spaces were omitted.
fn is_4char_aligned_grouping(slice: &[WordSpan<'_>]) -> bool {
    let Some((_, head)) = slice.split_last() else {
        return false;
    };
    head.iter()
        .all(|word| word.text.len() >= 4 && word.text.len() % 4 == 0)
}

fn is_all_upper(slice: &[WordSpan<'_>]) -> bool {
    slice
        .iter()
        .all(|word| !word.text.bytes().any(|byte| byte.is_ascii_lowercase()))
}

fn is_valid_grouping(slice: &[WordSpan<'_>]) -> bool {
    is_4char_aligned_grouping(slice) || is_all_upper(slice)
}

fn has_title_case_body_word(slice: &[WordSpan<'_>]) -> bool {
    slice[1..].iter().any(|word| {
        let bytes = word.text.as_bytes();
        bytes.len() >= 2
            && bytes.iter().all(u8::is_ascii_alphabetic)
            && bytes[0].is_ascii_uppercase()
            && bytes[1..].iter().any(u8::is_ascii_lowercase)
    })
}

fn has_mixed_alnum_bban_block(compact: &str) -> bool {
    compact
        .as_bytes()
        .get(4..)
        .unwrap_or_default()
        .chunks(4)
        .any(|chunk| {
            chunk.len() == 4
                && chunk.iter().any(u8::is_ascii_digit)
                && chunk.iter().any(u8::is_ascii_alphabetic)
        })
}

fn body_digit_count(compact: &str) -> usize {
    compact
        .as_bytes()
        .get(4..)
        .unwrap_or_default()
        .iter()
        .filter(|byte| byte.is_ascii_digit())
        .count()
}

fn bban_matches_char_class(allows_letters: bool, compact: &str) -> bool {
    allows_letters
        || compact
            .as_bytes()
            .get(4..)
            .unwrap_or_default()
            .iter()
            .all(u8::is_ascii_digit)
}

fn is_compact_iban(word: &str, compact: &str) -> bool {
    if !word.bytes().any(|byte| byte.is_ascii_lowercase()) {
        return true;
    }
    if has_valid_iban_checksum(compact) || body_digit_count(compact) >= 6 {
        return true;
    }
    iban_country_spec(compact).is_some_and(|(expected_len, allows_letters)| {
        compact.len() == expected_len && bban_matches_char_class(allows_letters, compact)
    })
}

fn is_checksum_iban(slice: &[WordSpan<'_>], compact: &str) -> bool {
    if !has_valid_iban_checksum(compact) {
        return false;
    }
    match iban_country_spec(compact) {
        Some((expected_len, allows_letters)) => {
            compact.len() == expected_len && bban_matches_char_class(allows_letters, compact)
        }
        None => {
            if slice.len() == 1 {
                is_compact_iban(slice[0].text, compact)
            } else {
                is_valid_grouping(slice)
                    && !has_title_case_body_word(slice)
                    && body_digit_count(compact) >= 3
            }
        }
    }
}

fn is_country_structured_iban(slice: &[WordSpan<'_>], compact: &str) -> bool {
    let Some((expected_len, allows_letters)) = iban_country_spec(compact) else {
        return false;
    };
    if compact.len() != expected_len || !bban_matches_char_class(allows_letters, compact) {
        return false;
    }
    if slice.len() == 1 {
        return is_compact_iban(slice[0].text, compact);
    }
    if !is_valid_grouping(slice) {
        return false;
    }
    let digits = body_digit_count(compact);
    if digits >= 6 {
        return true;
    }
    !has_title_case_body_word(slice)
        && ((is_all_upper(slice) && digits >= 1)
            || (digits >= 3 && has_mixed_alnum_bban_block(compact)))
}

fn is_fallback_iban(slice: &[WordSpan<'_>], compact: &str) -> bool {
    if slice.len() == 1 {
        return is_compact_iban(slice[0].text, compact);
    }
    if !is_valid_grouping(slice) || has_title_case_body_word(slice) {
        return false;
    }
    let digits = body_digit_count(compact);
    let qualifies =
        digits >= 6 || (is_all_upper(slice) && digits >= 3 && has_mixed_alnum_bban_block(compact));
    if !qualifies {
        return false;
    }
    // Avoid swallowing a trailing lowercase prose word (e.g. `done`, `next`) when the preceding
    // prefix already stands on its own as a conservative fallback account.
    if let Some((last, prefix)) = slice.split_last()
        && !prefix.is_empty()
        && last.text.bytes().all(|byte| byte.is_ascii_lowercase())
    {
        let prefix_len = compact.len() - last.text.len();
        if prefix_len >= 14 && body_digit_count(&compact[..prefix_len]) >= 6 {
            return false;
        }
    }
    true
}

/// Scrubs a page title, dropping address-like titles and stripping embedded URLs or query/fragment
/// components so URL secrets never survive through document titles.
#[must_use]
pub fn sanitize_title(raw: &str, max: usize) -> Option<String> {
    sanitize_without_addresses(raw, max)
}

/// Scrubs a URL search term, dropping address-like values and stripping embedded URLs or
/// query/fragment components so URL secrets never survive through search fields.
#[must_use]
pub fn sanitize_search_term(raw: &str) -> Option<String> {
    sanitize_without_addresses(raw, MAX_SEARCH_TERM_CHARS)
}

fn sanitize_without_addresses(raw: &str, max: usize) -> Option<String> {
    let mut tokens = split_address_tokens(raw).into_iter();
    let first = tokens.next()?;
    if is_address_like_token(first) {
        return None;
    }
    let mut kept = vec![first];
    let mut last_address_idx = None;
    for token in tokens {
        if let Some(idx) = last_address_idx
            && is_split_address_tail(token)
        {
            kept.truncate(idx + 1);
            break;
        }
        if is_address_like_token(token) {
            if kept.last() != Some(&REMOVED) {
                kept.push(REMOVED);
            }
            last_address_idx = Some(kept.len() - 1);
            if has_query_or_fragment(token) {
                // Decoded spaces inside a URL query or fragment can split secrets into
                // trailing tokens, so drop the remainder of the embedded address.
                break;
            }
        } else {
            kept.push(token);
        }
    }
    let cleaned = scrub_text(&kept.join(" "), max);
    (!cleaned.is_empty() && cleaned.split_whitespace().any(|token| token != REMOVED))
        .then_some(cleaned)
}

fn split_address_tokens(raw: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut iter = raw.char_indices().peekable();
    while let Some(&(start, ch)) = iter.peek() {
        if ch.is_whitespace() {
            iter.next();
            continue;
        }
        let mut end = start;
        while let Some(&(idx, ch)) = iter.peek() {
            if ch.is_whitespace() {
                break;
            }
            if ch == '['
                && idx > start
                && let Some(after_brackets) = bracketed_assignment_end(raw, idx)
            {
                end = after_brackets;
                while let Some(&(next_idx, _)) = iter.peek() {
                    if next_idx >= end {
                        break;
                    }
                    iter.next();
                }
                continue;
            }
            iter.next();
            end = idx + ch.len_utf8();
        }
        tokens.push(&raw[start..end]);
    }
    tokens
}

/// If `raw[bracket_start..]` consists of one or more balanced `[...]` groups immediately followed
/// by `=` or `!=`, returns the byte index right after the closing `]` so spaces inside a
/// bracketed form key stay attached to the assignment token.
fn bracketed_assignment_end(raw: &str, bracket_start: usize) -> Option<usize> {
    let mut pos = bracket_start;
    let mut matched = false;
    while raw[pos..].starts_with('[') {
        let mut depth: usize = 0;
        let mut closed_at = None;
        for (offset, ch) in raw[pos..].char_indices() {
            match ch {
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        closed_at = Some(pos + offset + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        pos = closed_at?;
        matched = true;
    }
    let tail = &raw[pos..];
    (matched && (tail.starts_with('=') || tail.starts_with("!="))).then_some(pos)
}

fn trim_token_wrappers(token: &str) -> &str {
    token
        .trim_matches(|ch: char| {
            matches!(
                ch,
                '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | ';'
            )
        })
        .trim_end_matches('.')
}

fn with_percent_decoded_passes(token: &str, mut predicate: impl FnMut(&str) -> bool) -> bool {
    if predicate(token) {
        return true;
    }
    if !token.contains('%') {
        return false;
    }
    let mut current = token.to_string();
    for _ in 0..MAX_PERCENT_DECODE_PASSES {
        let decoded = percent_decode_str(&current).decode_utf8_lossy();
        if decoded == current {
            break;
        }
        if predicate(&decoded) {
            return true;
        }
        if !decoded.contains('%') {
            break;
        }
        current = decoded.into_owned();
    }
    false
}

fn has_query_or_fragment(token: &str) -> bool {
    with_percent_decoded_passes(token, |decoded| {
        decoded.contains('?') || decoded.contains('#') || has_query_continuation(decoded)
    })
}

fn is_address_like_token(token: &str) -> bool {
    let candidate = trim_token_wrappers(token);
    if candidate.is_empty() {
        return false;
    }
    with_percent_decoded_passes(candidate, |decoded| {
        let trimmed = trim_token_wrappers(decoded.trim());
        if trimmed.is_empty() {
            return false;
        }
        if is_address_like_candidate(trimmed) {
            return true;
        }
        trimmed.contains(char::is_whitespace)
            && split_address_tokens(trimmed)
                .into_iter()
                .any(|part| is_address_like_candidate(trim_token_wrappers(part)))
    })
}

fn is_split_address_tail(token: &str) -> bool {
    let candidate = trim_token_wrappers(token);
    if candidate.is_empty() {
        return false;
    }
    with_percent_decoded_passes(candidate, |decoded| {
        let trimmed = trim_token_wrappers(decoded.trim());
        is_split_address_tail_candidate(trimmed)
    })
}

fn is_split_address_tail_candidate(candidate: &str) -> bool {
    if candidate.is_empty() || has_scheme_authority(candidate) {
        return false;
    }
    let lower = candidate.to_ascii_lowercase();
    if OPAQUE_URL_SCHEMES
        .iter()
        .any(|scheme| lower.starts_with(scheme) && lower.len() > scheme.len())
    {
        return false;
    }
    has_query_continuation(candidate)
        || candidate
            .split_once('?')
            .is_some_and(|(_, query)| !query.is_empty())
        || candidate.split_once('#').is_some_and(|(prefix, fragment)| {
            !fragment.is_empty()
                && (!prefix.is_empty()
                    || has_param_assignment(fragment, true)
                    || fragment.starts_with('/')
                    || !fragment.bytes().all(|byte| byte.is_ascii_digit()))
        })
}

fn is_address_like_candidate(candidate: &str) -> bool {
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
    if candidate.starts_with('?')
        && candidate
            .as_bytes()
            .get(1)
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
    {
        return true;
    }
    if has_query_continuation(candidate) || has_fragment_assignment(candidate) {
        return true;
    }
    if candidate.starts_with('/')
        && (candidate.contains('#')
            || candidate
                .split_once('?')
                .is_some_and(|(_, query)| !query.is_empty()))
    {
        return true;
    }
    if has_host_and_address_tail(candidate) {
        return true;
    }
    candidate.split_once(':').is_some_and(|(prefix, rest)| {
        !prefix.is_empty()
            && prefix.bytes().all(|byte| byte.is_ascii_alphabetic())
            && has_host_and_address_tail(rest)
    })
}

fn has_query_continuation(candidate: &str) -> bool {
    candidate
        .split_once('&')
        .is_some_and(|(before, after)| has_param_assignment(after, before.is_empty()))
}

fn has_fragment_assignment(candidate: &str) -> bool {
    candidate.split_once('#').is_some_and(|(before, fragment)| {
        fragment.starts_with('/') || has_param_assignment(fragment, before.is_empty())
    })
}

fn has_param_assignment(text: &str, allow_bang_key: bool) -> bool {
    text.split(['&', ';']).any(|part| {
        let Some((key, _)) = part.split_once('=') else {
            return false;
        };
        let trimmed = key.trim();
        let ends_comparison = matches!(trimmed.as_bytes().last(), Some(b'<' | b'>'))
            || (!allow_bang_key && trimmed.ends_with('!'));
        !trimmed.is_empty()
            && !ends_comparison
            && trimmed
                .chars()
                .any(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | '[' | ']'))
    })
}

fn has_host_and_address_tail(candidate: &str) -> bool {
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
pub(crate) fn sanitize_path_segments<'a>(
    segments: impl IntoIterator<Item = Cow<'a, str>>,
) -> String {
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
        .and_then(|(_, value)| sanitize_search_term(&value))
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
            scrub_text("Digest abcdefabcdefabcdefab on internationalization", 200),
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
        assert_eq!(scrub_text("NO93 8601 1117 947 done", 200), "[removed] done");
        assert_eq!(
            scrub_text("CS10 Fall 2024 and FY24 Plan 2025", 200),
            "CS10 Fall 2024 and FY24 Plan 2025"
        );
    }

    #[test]
    fn iban_country_table_is_strictly_sorted() {
        for pair in IBAN_COUNTRIES.windows(2) {
            assert!(
                pair[0].0 < pair[1].0,
                "IBAN_COUNTRIES out of order: {:?} >= {:?}",
                pair[0].0,
                pair[1].0
            );
        }
    }

    #[test]
    fn scrub_text_masks_grouped_ibans_with_alphabetic_and_variable_tails_while_keeping_course_labels()
     {
        let cases = [
            ("LU46 001A BCDE FGHI JKLM", "[removed]"),
            ("LU46001ABCDEFGHIJKLM", "[removed]"),
            ("lu46 001a bcde fghi jklm", "[removed]"),
            ("LU46 001a BCDE fghi JKLM", "[removed]"),
            ("LU46 001A BCDE FGHI JKLM next", "[removed] next"),
            ("LU00 001A BCDE FGHI JKLM", "[removed]"),
            ("lu00 001a bcde fghi jklm", "[removed]"),
            ("MT84 MALT 0110 0001 2345 MTLC AST0 01S", "[removed]"),
            ("MT84 MALT 0110 0001 2345 mtlc ast0 01s", "[removed]"),
            ("MT84 MALT 0110 0001 2345 Mtlc Ast0 01s", "[removed]"),
            ("MT00 MALT 0110 0001 2345 mtlc ast0 01s", "[removed]"),
            ("mt84 malt 0110 0001 2345 mtlc ast0 01s", "[removed]"),
            (
                "Mt84 malt 0110 0001 2345 mtlc ast0 01s next",
                "[removed] next",
            ),
            (
                "MT84 MALT 0110 0001 2345 MTLC AST0 01S next",
                "[removed] next",
            ),
            ("SC18 SSBA 0101 0000 0000 0000 1497 VUSD", "[removed]"),
            ("MU17 BOMM 0101 1010 3030 0200 000M UR", "[removed]"),
            ("CH93 0076 2011 6238 5295 K done", "[removed] done"),
            ("BE68 5390 0754 7034 done", "[removed] done"),
            ("be68 5390 0754 7034 done", "[removed] done"),
            ("DE89 37040044 0532013000", "[removed]"),
            ("GB82 west 1234 5698 7654 32 done", "[removed] done"),
            ("gb82 west 123456 98765432", "[removed]"),
            (
                "DE89 3704 0044 0532 0130 00 GB82 WEST 1234 5698 7654 32",
                "[removed] [removed]",
            ),
        ];
        for (raw, expected) in cases {
            assert_eq!(scrub_text(raw, 200), expected, "raw={raw}");
        }

        for iban in [
            "MT84 MALT 0110 0001 2345 MTLC AST0 01S",
            "MT84 MALT 0110 0001 2345 mtlc ast0 01s",
            "LU46 001A BCDE FGHI JKLM",
            "LU46001ABCDEFGHIJKLM",
        ] {
            let page = sanitize_page(&format!("https://catalog.test/search?q={iban}"), Some(iban));
            assert_eq!(
                page,
                Some(SanitizedPage {
                    host: "catalog.test".to_string(),
                    path: "/search".to_string(),
                    title: None,
                    search_term: None,
                }),
                "iban={iban}"
            );
        }

        let benign_controls = [
            "CS10 Fall 2024",
            "FY24 Plan 2025",
            "CS10 Fall 2024 Room 101",
            "CS10 FALL 2024 EXAM",
            "cs10 fall 2024 exam",
            "FY24 PLAN 2025 Q4",
            "EE10 Fall 2024 Room 101",
            "NO10 FALL 2024 LAB",
            "DE24 FALL 2024 EXAM",
            "es2024features",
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
    fn sanitize_title_drops_address_titles_and_strips_embedded_urls_while_keeping_public_controls()
    {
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
        let id_url =
            format!("https://example.com/{long_a}/{long_a}/{long_a}/{long_a}/{near_cap}/987654");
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
        let fit_url =
            format!("https://example.com/{long_a}/{long_a}/{long_a}/{long_a}/{exact_fit}/987654");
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

    #[test]
    fn scrub_text_and_sanitize_page_mask_every_single_removed_separator_and_malformed_accounts() {
        let grouped_fixtures = [
            "LU46 001A BCDE FGHI JKLM",
            "LU00 001A BCDE FGHI JKLM",
            "lu00 001a bcde fghi jklm",
            "GB82 WEST 1234 5698 7654 32",
            "GB00 WEST 1234 5698 7654 32",
            "GB00 West 1234 5698 7654 32",
            "MT84 MALT 0110 0001 2345 MTLC AST0 01S",
            "MT84 MALT 0110 0001 2345 mtlc ast0 01s",
            "DE89 3704 0044 0532 0130 00",
            "DE89 3704 0044 0532 013X 00",
            "de89 3704 0044 0532 013x 00",
            "NO93 8601 1117 947",
            "BE68 5390 0754 7034",
            "CH93 0076 2011 6238 5295 K",
            "MU17 BOMM 0101 1010 3030 0200 000M UR",
            "SC18 SSBA 0101 0000 0000 0000 1497 VUSD",
        ];
        for fixture in grouped_fixtures {
            let space_positions: Vec<usize> = fixture
                .char_indices()
                .filter_map(|(idx, ch)| (ch == ' ').then_some(idx))
                .collect();
            assert!(!space_positions.is_empty(), "{fixture}");
            for pos in space_positions {
                let mut variant = String::with_capacity(fixture.len() - 1);
                variant.push_str(&fixture[..pos]);
                variant.push_str(&fixture[pos + 1..]);
                assert_eq!(
                    scrub_text(&variant, 200),
                    "[removed]",
                    "fixture={fixture} variant={variant}"
                );
                let page = sanitize_page(
                    &format!("https://catalog.test/search?q={variant}"),
                    Some(&variant),
                );
                assert_eq!(
                    page,
                    Some(SanitizedPage {
                        host: "catalog.test".to_string(),
                        path: "/search".to_string(),
                        title: None,
                        search_term: None,
                    }),
                    "fixture={fixture} variant={variant}"
                );
            }
        }

        let extra_cases = [
            ("DE89 3704 0044 0532 013X 00", "[removed]"),
            ("DE89 3704 0044 0532 013X 00 next", "[removed] next"),
            ("DE89370400440532 013X 00", "[removed]"),
            ("DE89370400440532013X00 next", "[removed] next"),
            ("BE68 5390 0754 703X done", "[removed] done"),
            ("LU46001ABCDEFGHI JKLM", "[removed]"),
            ("LU00001ABCDEFGHI JKLM", "[removed]"),
            ("LU46001A BCDE FGHI JKLM next", "[removed] next"),
            ("GB82WEST12345698 7654 32", "[removed]"),
            ("é (LU46\u{a0}001A BCDE FGHI JKLM)!", "é ([removed])!"),
            ("CS10 Fall 2024", "CS10 Fall 2024"),
            ("Navigation", "Navigation"),
        ];
        for (raw, expected) in extra_cases {
            assert_eq!(scrub_text(raw, 200), expected, "raw={raw}");
        }
    }

    #[test]
    fn search_term_drops_standalone_and_strips_embedded_urls_while_keeping_benign_queries() {
        for dropped_url in [
            "http://127.0.0.1:4173/catalog/search?q=https%3A%2F%2F127.0.0.1%3A4173%2Freset%3Ftoken%3Drosebud%23private",
            "http://127.0.0.1:4173/catalog/search?q=https%3A%2F%2F127.0.0.1%3A4173%2Freset%23private",
            "http://127.0.0.1:4173/catalog/search?q=https%253A%252F%252F127.0.0.1%253A4173%252Freset%253Ftoken%253Drosebud%2523private",
            "http://127.0.0.1:4173/catalog/search?q=127.0.0.1%3A4173%2Freset%3Ftoken%3Drosebud%23private",
            "http://127.0.0.1:4173/catalog/search?q=catalog.test%2Freset%3Ftoken%3Drosebud%23private",
            "http://127.0.0.1:4173/catalog/search?q=site%3A127.0.0.1%3A4173%2Freset%23private",
            "http://127.0.0.1:4173/catalog/search?q=%3Ftoken%3Drosebud%23private",
            "http://127.0.0.1:4173/catalog/search?q=%2Freset%3Frosebud",
            "http://127.0.0.1:4173/catalog/search?q=check%2520https%253A%252F%252F127.0.0.1%253A4173%252Freset%253Ftoken%253Drosebud%2523private",
            "http://127.0.0.1:4173/catalog/search?q=jane%40example.com+https%3A%2F%2F127.0.0.1%3A4173%2Freset%3Ftoken%3Drosebud",
        ] {
            assert_eq!(search_term(dropped_url), None, "url={dropped_url}");
            let page = sanitize_page(dropped_url, Some("Search"));
            assert_eq!(
                page.as_ref().and_then(|value| value.search_term.as_deref()),
                None,
                "url={dropped_url}"
            );
        }

        let embedded_cases = [
            (
                "http://127.0.0.1:4173/catalog/search?q=check+https%3A%2F%2F127.0.0.1%3A4173%2Freset%3Ftoken%3Drosebud%23private",
                Some("check [removed]"),
            ),
            (
                "http://127.0.0.1:4173/catalog/search?q=check+https%3A%2F%2F127.0.0.1%3A4173%2Freset%23private",
                Some("check [removed]"),
            ),
            (
                "http://127.0.0.1:4173/catalog/search?q=check+https%3A%2F%2F127.0.0.1%3A4173%2Freset%3Fq%3Dhello+world%26token%3Drosebud%23private",
                Some("check [removed]"),
            ),
            (
                "http://127.0.0.1:4173/catalog/search?q=check+https%253A%252F%252F127.0.0.1%253A4173%252Freset%253Ftoken%253Drosebud%2523private",
                Some("check [removed]"),
            ),
            (
                "http://127.0.0.1:4173/catalog/search?q=check+127.0.0.1%3A4173%2Freset%3Ftoken%3Drosebud%23private",
                Some("check [removed]"),
            ),
        ];
        for (url, expected) in embedded_cases {
            let term = search_term(url);
            assert_eq!(term.as_deref(), expected, "url={url}");
            let text = term.unwrap_or_default();
            for leaked in ["rosebud", "private", "token="] {
                assert!(!text.contains(leaked), "{leaked} leaked: {text}");
            }
        }

        for raw_fact in [
            "https://127.0.0.1:4173/reset?token=rosebud#private",
            "https%3A%2F%2F127.0.0.1%3A4173%2Freset%3Ftoken%3Drosebud%23private",
            "127.0.0.1:4173/reset?token=rosebud#private",
        ] {
            assert_eq!(sanitize_search_term(raw_fact), None, "raw_fact={raw_fact}");
        }
        assert_eq!(
            sanitize_search_term("check https://127.0.0.1:4173/reset?token=rosebud#private")
                .as_deref(),
            Some("check [removed]")
        );

        for url in [
            "http://127.0.0.1:4173/catalog/search?q=Navigation",
            "http://127.0.0.1:4173/catalog/search?q=phones+under+30000",
            "http://127.0.0.1:4173/catalog/search?q=rust+async+tokio+guide",
            "http://127.0.0.1:4173/catalog/search?q=CS10+Fall+2024",
            "http://127.0.0.1:4173/catalog/search?q=50%25+off+books",
            "http://127.0.0.1:4173/catalog/search?q=site%3Acatalog.test+books",
        ] {
            let expected = Url::parse(url)
                .ok()
                .and_then(|parsed| {
                    parsed
                        .query_pairs()
                        .next()
                        .map(|(_, value)| value.into_owned())
                })
                .unwrap_or_default();
            assert_eq!(
                search_term(url).as_deref(),
                Some(expected.as_str()),
                "url={url}"
            );
        }
    }

    #[test]
    fn sanitize_scrubs_detached_assignments_and_split_tails_keeping_code_and_hashtags()
    -> anyhow::Result<()> {
        for dropped in [
            "&token=rosebud",
            "&filters[name]=rosebud",
            "&filters[first name]=rosebud",
            "&filters[first name][last name]=rosebud",
            "&filters[first name]!=rosebud",
            "&filters[user][email]=rosebud",
            "&key!=rosebud",
            "#key!=rosebud",
            "#user[first name]=rosebud",
            "&token[]=rosebud",
            "&_=rosebud",
            "&-=rosebud",
            "#.=rosebud",
            "&..-=rosebud",
            "#access_token=rosebud",
            "#user[name]=rosebud",
            "reset#access_token=rosebud",
            "reset#user[name]=rosebud",
            "?rosebud",
            "#/reset/rosebud",
            "%26token%3Drosebud",
            "%26filters%5Bname%5D%3Drosebud",
            "%23access_token%3Drosebud",
            "%23user%5Bname%5D%3Drosebud",
            "https%253A%252F%252F127.0.0.1%252Freset%253Ftoken%253Drosebud",
            "https%25253A%25252F%25252F127.0.0.1%25252Freset%25253Ftoken%25253Drosebud",
        ] {
            let mut url = Url::parse("http://127.0.0.1:4173/search")?;
            url.query_pairs_mut().append_pair("q", dropped);
            let page = sanitize_page(url.as_str(), Some(dropped));
            assert_eq!(
                page.as_ref().and_then(|value| value.title.as_deref()),
                None,
                "dropped title={dropped}"
            );
            assert_eq!(
                page.as_ref().and_then(|value| value.search_term.as_deref()),
                None,
                "dropped search_term={dropped}"
            );
            assert_eq!(
                sanitize_title(dropped, MAX_PAGE_TITLE_CHARS),
                None,
                "raw title={dropped}"
            );
            assert_eq!(
                sanitize_search_term(dropped),
                None,
                "raw search_term={dropped}"
            );
        }

        let scrubbed_cases = [
            ("check &token=rosebud", "check [removed]"),
            ("check &filters[name]=rosebud", "check [removed]"),
            ("check &filters[first name]=rosebud", "check [removed]"),
            (
                "lookup &filters[first name]=hello rosebud",
                "lookup [removed]",
            ),
            (
                "check &filters[first name][last name]=rosebud",
                "check [removed]",
            ),
            ("check &filters[first name]!=rosebud", "check [removed]"),
            ("check &filters[user][email]=rosebud", "check [removed]"),
            ("check &key!=rosebud", "check [removed]"),
            ("check #key!=rosebud", "check [removed]"),
            ("check #user[first name]=rosebud", "check [removed]"),
            ("check %26key%21%3Drosebud", "check [removed]"),
            ("check &token[]=rosebud", "check [removed]"),
            ("check &_=rosebud", "check [removed]"),
            ("check &-=rosebud", "check [removed]"),
            ("check #.=rosebud", "check [removed]"),
            ("check &..-=rosebud", "check [removed]"),
            ("check &token=hello rosebud", "check [removed]"),
            ("check #access_token=rosebud", "check [removed]"),
            ("check #user[name]=rosebud", "check [removed]"),
            ("check #access_token=hello rosebud", "check [removed]"),
            ("check %26token%3Drosebud", "check [removed]"),
            ("lookup %26filters%5Bname%5D%3Drosebud", "lookup [removed]"),
            (
                "check %26filters%5Bfirst%20name%5D%3Drosebud",
                "check [removed]",
            ),
            ("check %23access_token%3Drosebud", "check [removed]"),
            ("check %23user%5Bname%5D%3Drosebud", "check [removed]"),
            ("check ?rosebud", "check [removed]"),
            (
                "check https://127.0.0.1/my report#access_token=rosebud",
                "check [removed]",
            ),
            (
                "check https://127.0.0.1/my report#rosebud",
                "check [removed]",
            ),
            (
                "check https://127.0.0.1/my report?rosebud",
                "check [removed]",
            ),
            (
                "check https://127.0.0.1/my big report#rosebud extra",
                "check [removed]",
            ),
            (
                "check https://127.0.0.1/my report%23rosebud",
                "check [removed]",
            ),
            (
                "Compare https://a.test/one and https://b.test/two?token=rosebud",
                "Compare [removed] and [removed]",
            ),
        ];
        for (raw, expected) in scrubbed_cases {
            let mut url = Url::parse("http://127.0.0.1:4173/search")?;
            url.query_pairs_mut().append_pair("q", raw);
            let page = sanitize_page(url.as_str(), Some(raw));
            assert_eq!(
                page.as_ref().and_then(|value| value.title.as_deref()),
                Some(expected),
                "write title={raw}"
            );
            assert_eq!(
                page.as_ref().and_then(|value| value.search_term.as_deref()),
                Some(expected),
                "write search_term={raw}"
            );
            assert_eq!(
                sanitize_title(raw, MAX_PAGE_TITLE_CHARS).as_deref(),
                Some(expected),
                "readback title={raw}"
            );
            assert_eq!(
                sanitize_search_term(raw).as_deref(),
                Some(expected),
                "readback search_term={raw}"
            );
        }

        let preserved_controls = [
            "Navigation",
            "phones under 30000",
            "50% off books",
            "CS10 Fall 2024",
            "#rust",
            "Issue #123",
            "C# async #1 guide",
            "F# vs C# #programming",
            "Q&A: What is Rust? #1",
            "R&D &str &mut self x&=1 a && b",
            "a[0]&=1 x&=-1 mask&flag!=0 mask&flag<=0 mask&flag>=0 C#!=Java C#==F#",
            "[Books Catalog] Navigation",
            "a[i + 1]&=1 arr[first index]=42",
            "Vec#push and Option::map?",
            "Books / Fiction & Sci-Fi",
            "Error loading https://catalog.test/books/987654 for C# guide",
            "Error loading https://catalog.test/books/987654 ready?",
            "See https://catalog.test/issues #1",
        ];
        for control in preserved_controls {
            let expected = control
                .replace("https://catalog.test/books/987654", "[removed]")
                .replace("https://catalog.test/issues", "[removed]");
            let mut url = Url::parse("http://127.0.0.1:4173/search")?;
            url.query_pairs_mut().append_pair("q", control);
            let page = sanitize_page(url.as_str(), Some(control));
            assert_eq!(
                page.as_ref().and_then(|value| value.title.as_deref()),
                Some(expected.as_str()),
                "control title={control}"
            );
            assert_eq!(
                page.as_ref().and_then(|value| value.search_term.as_deref()),
                Some(expected.as_str()),
                "control search_term={control}"
            );
        }
        Ok(())
    }
}
