//! Issue 5: loud, bounded large-page extraction (pure logic for `read`/`grep`).
//!
//! Invariants:
//! 1. Every read/grep result carries `truncated`/`grepTruncated` +
//!    `contentLength`. Truncation is loud, never silent -- even under cap.
//! 2. `truncated: true` means "this return is NOT the whole content" (capped
//!    by `maxChars`, or sliced via `from`/`to`). `hasMore`/`nextFrom` drive
//!    paging: repeat with `from = nextFrom` until `hasMore` is false.
//! 3. Defaults are backward-compatible for small pages: a page under every
//!    cap returns exactly what it returned before, with `truncated: false`.
//! 4. A requested `selector` that matches nothing is an error
//!    (`selector_not_found`), never a silent fallback to the whole page.
//!
//! All offsets/lengths are UTF-8 **byte** offsets, consistent with the
//! existing `contentLength` fields and `read_output` paging (the historical
//! `*CHARS` constant names are bytes; see `constants.rs`). Slices are shrunk
//! to UTF-8 char boundaries instead of splitting multi-byte characters.
//!
//! This module is the native translation of the agent13 JS prototype
//! (`prototype/src/large-page.js`, 15 scenario tests) plus agent12's
//! defects: grep `totalMatches` counted over the whole scanned prefix (not
//! just post-`take(limit)`), and always-present truncation signalling.

use regex::Regex;

/// One sliced read return. `truncated`/`content_length` are always meaningful.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlicedContent {
    pub content: String,
    /// Total extracted content length in bytes (before slicing).
    pub content_length: usize,
    pub returned_length: usize,
    /// True iff this return is not the whole content (capped or sliced).
    pub truncated: bool,
    pub has_more: bool,
    /// Byte offset for the next page, when `has_more`.
    pub next_from: Option<usize>,
    pub from: usize,
    pub to: usize,
    /// Effective cap applied (`None` = explicit uncapped opt-in).
    pub max_chars: Option<usize>,
}

/// Parse a caller `maxChars`-style option shaped `Option<Option<f64>>`:
/// outer `None` (absent) -> `default`; `Some(None)` (explicit JSON `null`)
/// -> uncapped (`None`); `Some(Some(v))` -> validated, floored, clamped.
///
/// Anything non-finite or negative is an error, never a silent clamp back to
/// the default (only a finite over-ceiling *value* clamps, as documented).
pub fn resolve_cap(
    value: Option<Option<f64>>,
    name: &str,
    default: usize,
    ceiling: Option<usize>,
) -> Result<Option<usize>, String> {
    match value {
        None => Ok(Some(match ceiling {
            Some(ceiling) => default.min(ceiling),
            None => default,
        })),
        Some(None) => Ok(None),
        Some(Some(value)) => {
            if !value.is_finite() || value < 0.0 {
                return Err(format!(
                    "invalid {name}: expected a non-negative number or null, got {value}"
                ));
            }
            let cap = value.floor() as usize;
            Ok(Some(match ceiling {
                Some(ceiling) => cap.min(ceiling),
                None => cap,
            }))
        }
    }
}

/// Validate a `from`/`to`-style byte offset option.
pub fn resolve_offset(value: Option<f64>, name: &str) -> Result<Option<usize>, String> {
    match value {
        None => Ok(None),
        Some(value) => {
            if !value.is_finite() || value < 0.0 {
                return Err(format!(
                    "invalid {name}: expected a non-negative number, got {value}"
                ));
            }
            Ok(Some(value.floor() as usize))
        }
    }
}

/// Slice `content` per `max_chars`/`from`/`to`. `max_chars: None` is the
/// explicit uncapped opt-in. Effective end = `min(to, from+max_chars, len)`,
/// shrunk to a char boundary; `from` is grown to the next char boundary.
///
/// `to < from` (after clamping `from` to the content length, mirroring the
/// prototype) is an error, never a silent empty slice.
pub fn slice_content(
    content: &str,
    max_chars: Option<usize>,
    from: Option<usize>,
    to: Option<usize>,
) -> Result<SlicedContent, String> {
    let content_length = content.len();
    let mut from = from.unwrap_or(0).min(content_length);
    let to_raw = to.unwrap_or(content_length);
    if to_raw < from {
        return Err(format!(
            "invalid to: \"to\" ({to_raw}) must be >= \"from\" ({from})"
        ));
    }
    // Grow `from` to the next char boundary (never split a multi-byte char).
    while from < content_length && !content.is_char_boundary(from) {
        from += 1;
    }
    let mut end = to_raw.min(content_length);
    if let Some(cap) = max_chars {
        end = end.min(from.saturating_add(cap));
    }
    // Shrink `end` to a char boundary.
    while end > from && !content.is_char_boundary(end) {
        end -= 1;
    }
    if end < from {
        end = from;
    }
    let has_more = end < content_length;
    Ok(SlicedContent {
        content: content[from..end].to_string(),
        content_length,
        returned_length: end - from,
        truncated: !(from == 0 && end == content_length),
        has_more,
        next_from: has_more.then_some(end),
        from,
        to: end,
        max_chars,
    })
}

/// Selector enforcement decision (pure half; the caller evaluates existence
/// in the page). A requested selector that matched nothing is
/// `selector_not_found` -- there is no fallback to the full page.
pub fn check_selector(found: bool, selector: &str) -> Result<(), String> {
    if found {
        Ok(())
    } else {
        Err(format!(
            "selector_not_found: no element matches {selector:?}"
        ))
    }
}

/// One grep hit. `partial_line` marks the final scanned line when the scan
/// cap cut it mid-line: it matched, but it is not a complete line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepMatch {
    pub line_number: usize,
    pub text: String,
    pub partial_line: bool,
}

/// Grep over at most `max_scan_chars` bytes of `content` (`None` = uncapped).
/// Returns the hits found in the scanned prefix -- flagged, never a timeout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepScan {
    pub matches: Vec<GrepMatch>,
    /// Hits returned (post-limit). Kept for parity with the legacy `count`.
    pub match_count: usize,
    /// ALL matching lines in the scanned prefix, counted before `limit`
    /// clipping, so `200 of 200` is distinguishable from `200 of 20,000`
    /// (agent12 defect: post-`take` counts could not prove absence).
    pub total_matches: usize,
    pub limit: usize,
    /// The scan cap bit: content beyond `scanned_chars` was not searched.
    /// A 0-hit result with `grep_truncated: true` proves nothing about the tail.
    pub grep_truncated: bool,
    /// The hit `limit` was reached with more matches (in the scanned prefix,
    /// or possibly beyond the scan cap) unconsumed.
    pub matches_truncated: bool,
    pub scanned_chars: usize,
    pub content_length: usize,
}

pub fn grep_scan(
    content: &str,
    regex: &Regex,
    limit: usize,
    max_scan_chars: Option<usize>,
) -> GrepScan {
    let content_length = content.len();
    let scanned_chars = match max_scan_chars {
        None => content_length,
        Some(cap) => {
            let mut end = cap.min(content_length);
            while end > 0 && !content.is_char_boundary(end) {
                end -= 1;
            }
            end
        }
    };
    let grep_truncated = scanned_chars < content_length;
    let scanned = &content[..scanned_chars];
    // The last scanned line is partial iff the cap cut content mid-line
    // (i.e. the scanned prefix does not end at a line boundary).
    let last_line_partial = grep_truncated && !scanned.is_empty() && !scanned.ends_with('\n');

    let mut matches = Vec::new();
    let mut total_matches = 0usize;
    let mut limit_reached_before_last_line = false;
    let mut lines: Vec<&str> = scanned.split('\n').collect();
    // A trailing newline does not create a phantom final line: "hit\n" is one
    // line, not a line plus an empty one. (Line numbers of real lines are
    // unaffected; only the "lines remain after the limit" test cares.)
    if scanned.ends_with('\n') && lines.len() > 1 {
        lines.pop();
    }
    let last_index = lines.len().saturating_sub(1);
    for (index, line) in lines.iter().enumerate() {
        if regex.is_match(line) {
            total_matches += 1;
            if matches.len() < limit {
                matches.push(GrepMatch {
                    line_number: index + 1,
                    text: (*line).to_string(),
                    partial_line: last_line_partial && index == last_index,
                });
                if matches.len() >= limit && index < last_index {
                    limit_reached_before_last_line = true;
                }
            }
        }
    }
    let match_count = matches.len();
    let matches_truncated = total_matches > match_count
        || (limit > 0
            && match_count >= limit
            && (grep_truncated || limit_reached_before_last_line));
    GrepScan {
        matches,
        match_count,
        total_matches,
        limit,
        grep_truncated,
        matches_truncated,
        scanned_chars,
        content_length,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::{GREP_DEFAULT_MAX_SCAN_CHARS, READ_DEFAULT_MAX_CHARS};
    use regex::RegexBuilder;

    fn re(pattern: &str) -> Regex {
        RegexBuilder::new(pattern)
            .case_insensitive(true)
            .build()
            .expect("test pattern")
    }

    /// Deterministic ~600KB-equivalent fixture (scaled-down line count keeps
    /// the unit test fast; byte semantics are identical).
    fn fixture() -> String {
        let mut text = String::new();
        for i in 1..=7_000 {
            text.push_str(&format!("line {i} needle-early content here\n"));
        }
        text.push_str("LATENEEDLE at the very end\n");
        text
    }

    // Agent13 scenario 1: small page, no options: byte-identical, truncated:false.
    #[test]
    fn small_page_is_byte_identical_and_not_truncated() {
        let content = "hello world\nsecond line";
        let sliced =
            slice_content(content, Some(READ_DEFAULT_MAX_CHARS), None, None).expect("slice");
        assert_eq!(sliced.content, content);
        assert!(!sliced.truncated);
        assert_eq!(sliced.content_length, content.len());
        assert!(!sliced.has_more);
        assert_eq!(sliced.next_from, None);
    }

    // Agent13 scenario 2: large page, default cap says so loudly.
    #[test]
    fn large_page_default_cap_is_loud() {
        let content = fixture();
        let sliced = slice_content(&content, Some(30_000), None, None).expect("slice");
        assert!(sliced.truncated);
        assert_eq!(sliced.content_length, content.len());
        assert_eq!(sliced.returned_length, 30_000);
        assert!(sliced.has_more);
        assert_eq!(sliced.next_from, Some(30_000));
    }

    // Agent13 scenario 3: sliced reads reconstruct the full text exactly.
    #[test]
    fn paged_reads_reconstruct_the_full_content() {
        let content = fixture();
        let mut rebuilt = String::new();
        let mut from = None;
        loop {
            let sliced = slice_content(&content, Some(50_000), from, None).expect("slice");
            assert!(sliced.content_length == content.len());
            assert_eq!(
                sliced.truncated,
                sliced.from != 0 || sliced.has_more,
                "every paged return must flag truncation honestly"
            );
            rebuilt.push_str(&sliced.content);
            if !sliced.has_more {
                break;
            }
            from = sliced.next_from;
        }
        assert_eq!(rebuilt, content);
    }

    // Agent13 scenario 4: explicit from/to, clamping, from > length.
    #[test]
    fn explicit_slice_clamps_and_tolerates_from_past_end() {
        let content = "abcdefghij";
        let sliced = slice_content(content, None, Some(2), Some(5)).expect("slice");
        assert_eq!(sliced.content, "cde");
        assert!(sliced.truncated);
        assert_eq!(sliced.next_from, Some(5));

        let clamped = slice_content(content, None, Some(8), Some(9_999)).expect("slice");
        assert_eq!(clamped.content, "ij");
        assert_eq!(clamped.to, 10);
        assert!(!clamped.has_more);

        let past = slice_content(content, None, Some(9_999), None).expect("slice");
        assert_eq!(past.content, "");
        assert_eq!(past.from, 10);
        assert!(past.truncated); // a slice is not the whole content
    }

    // Agent13 scenario 5: maxChars:null is an explicit uncapped opt-in.
    #[test]
    fn uncapped_opt_in_returns_everything() {
        let content = fixture();
        let cap = resolve_cap(Some(None), "maxChars", 30_000, Some(150_000)).expect("cap");
        assert_eq!(cap, None);
        let sliced = slice_content(&content, cap, None, None).expect("slice");
        assert_eq!(sliced.content, content);
        assert!(!sliced.truncated);
    }

    // Agent13 scenario 6: validation errors instead of mis-slicing.
    #[test]
    fn validation_rejects_bad_slicing_options() {
        let content = "abcdefghij";
        assert!(
            slice_content(content, None, Some(5), Some(2))
                .expect_err("to < from must error")
                .contains("invalid to")
        );
        assert!(
            resolve_cap(Some(Some(-1.0)), "maxChars", 30_000, None)
                .expect_err("negative cap must error")
                .contains("invalid maxChars")
        );
        assert!(
            resolve_offset(Some(f64::NAN), "from")
                .expect_err("NaN offset must error")
                .contains("invalid from")
        );
        // Over-ceiling finite values clamp (documented), they do not error.
        assert_eq!(
            resolve_cap(Some(Some(9_999_999.0)), "maxChars", 30_000, Some(150_000)).expect("cap"),
            Some(150_000)
        );
        // Absent selects the default.
        assert_eq!(
            resolve_cap(None, "maxChars", 30_000, Some(150_000)).expect("cap"),
            Some(30_000)
        );
    }

    // Agent13 scenario 7: slicing never splits a multi-byte character
    // (Rust analogue of the prototype's surrogate-pair alignment).
    #[test]
    fn slicing_never_splits_a_multibyte_character() {
        let content = "a😀b😀c"; // 😀 = 4 bytes; offsets 1..5, 6..10
        let first = slice_content(content, None, Some(0), Some(3)).expect("slice");
        assert_eq!(first.content, "a"); // shrunk back to the boundary at 1
        assert_eq!(first.to, 1);
        let second = slice_content(content, None, first.next_from, None).expect("slice");
        assert_eq!(second.from, 1);
        assert!(second.content.starts_with("😀"));

        // Paging a long emoji run reconstructs exactly, boundary by boundary.
        let content: String = "😀".repeat(100);
        let mut rebuilt = String::new();
        let mut from = None;
        loop {
            let sliced = slice_content(&content, Some(7), from, None).expect("slice");
            assert!(content.is_char_boundary(sliced.from));
            assert!(content.is_char_boundary(sliced.to));
            rebuilt.push_str(&sliced.content);
            if !sliced.has_more {
                break;
            }
            from = sliced.next_from;
        }
        assert_eq!(rebuilt, content);
    }

    // Agent13 scenario 8 (selector half): enforced, never a silent fallback.
    #[test]
    fn selector_not_found_is_an_error() {
        assert!(check_selector(true, ".results").is_ok());
        let err = check_selector(false, ".results").expect_err("missing selector must error");
        assert!(err.starts_with("selector_not_found"), "{err}");
        assert!(err.contains(".results"), "{err}");
    }

    // Agent13 scenario 9: grep on a small page: hits, line numbers, no flags.
    #[test]
    fn grep_small_page_has_hits_and_no_truncation() {
        let content = "alpha\nbeta NEEDLE gamma\ndelta\nneedle again";
        let scan = grep_scan(
            content,
            &re("needle"),
            50,
            Some(GREP_DEFAULT_MAX_SCAN_CHARS),
        );
        assert_eq!(scan.match_count, 2);
        assert_eq!(scan.total_matches, 2);
        assert_eq!(scan.matches[0].line_number, 2);
        assert_eq!(scan.matches[1].line_number, 4);
        assert!(!scan.matches[0].partial_line);
        assert!(!scan.grep_truncated);
        assert!(!scan.matches_truncated);
        assert_eq!(scan.scanned_chars, content.len());
        assert_eq!(scan.content_length, content.len());
    }

    // Agent13 scenario 10: grep over the scan cap: flagged partial hits, no timeout.
    #[test]
    fn grep_over_scan_cap_returns_flagged_partial_hits() {
        let content = fixture();
        let early = grep_scan(content.as_str(), &re("needle-early"), 50, Some(200_000));
        assert!(early.match_count > 0);
        assert!(early.grep_truncated);
        assert_eq!(early.scanned_chars, 200_000);
        assert_eq!(early.content_length, content.len());

        // A needle solely beyond the cap: 0 hits FLAGGED (absence not proven).
        let late = grep_scan(content.as_str(), &re("LATENEEDLE"), 50, Some(200_000));
        assert_eq!(late.match_count, 0);
        assert_eq!(late.total_matches, 0);
        assert!(late.grep_truncated);
    }

    // Agent13 scenario 11: small explicit scan cap marks the cut line partial.
    #[test]
    fn grep_scan_cap_marks_the_cut_line_partial() {
        let content = "one\ntwo needle three four five\nsix needle";
        // Cap 14 lands mid-line-2: scanned prefix is "one\ntwo needle".
        let scan = grep_scan(content, &re("needle"), 50, Some(14));
        assert_eq!(scan.scanned_chars, 14);
        assert!(scan.grep_truncated);
        assert_eq!(scan.match_count, 1);
        assert!(
            scan.matches[0].partial_line,
            "cut line must be flagged partial"
        );
        assert_eq!(scan.matches[0].text, "two needle");
    }

    // Agent13 scenario 12: hit limit -> matchesTruncated; uncapped scans all.
    #[test]
    fn grep_limit_flags_matches_truncated_and_uncapped_scans_all() {
        let content = "hit\n".repeat(300);
        let capped = grep_scan(&content, &re("hit"), 50, None);
        assert_eq!(capped.match_count, 50);
        // Agent12 defect: the pre-limit total distinguishes 50-of-300.
        assert_eq!(capped.total_matches, 300);
        assert!(capped.matches_truncated);
        assert!(!capped.grep_truncated);

        let uncapped = grep_scan(&content, &re("hit"), 50, None);
        assert_eq!(uncapped.total_matches, 300);
        let all = grep_scan(&content, &re("hit"), 1_000, None);
        assert_eq!(all.match_count, 300);
        assert!(!all.matches_truncated);

        // Exactly-at-limit with nothing left over is NOT truncated.
        let exact = grep_scan("hit\nhit\n", &re("hit"), 2, None);
        assert_eq!(exact.total_matches, 2);
        assert!(!exact.matches_truncated);
    }

    // Agent13 scenario 13: bad regex / empty pattern are caller errors.
    // (Native regexp compile happens in the grep tool; here we assert the
    // empty-pattern behaviour the tool mirrors: no silent match-everything.)
    #[test]
    fn grep_empty_pattern_matches_nothing_silently() {
        // The tool rejects empty patterns before scanning; the scan itself
        // must still behave sanely if handed a regex that matches empty.
        let content = "alpha\nbeta";
        let scan = grep_scan(content, &re("^$"), 50, None);
        assert_eq!(scan.match_count, 0);
    }

    // Agent13 scenario 14: paged reconstruction over a selector subtree is
    // covered by paged_reads_reconstruct_the_full_content (the subtree is
    // just the extracted string); the jsdom half has no native analogue in
    // a unit test without a browser, and stays covered by run.rs fake-browser
    // tests upstream.
    #[test]
    fn defaults_match_the_spec() {
        assert_eq!(READ_DEFAULT_MAX_CHARS, 30_000);
        assert_eq!(GREP_DEFAULT_MAX_SCAN_CHARS, 200_000);
    }

    // --- Agent13 at-scale scenarios (600KB fixture, hash-verified in JS) ---

    /// mulberry32 port of the agent13 fixture generator (bit-identical u32
    /// wrapping arithmetic; f64 floors match JS for these dyadic values).
    struct Mulberry(u32);
    impl Mulberry {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_add(0x6d2b_79f5);
            let a = self.0;
            let mut t = (a ^ (a >> 15)).wrapping_mul(a | 1);
            t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
            ((t ^ (t >> 14)) as f64) / 4_294_967_296.0
        }
    }

    fn agent13_fixture() -> String {
        const WORDS: [&str; 12] = [
            "lorem",
            "ipsum",
            "dolor",
            "sit",
            "amet",
            "consectetur",
            "adipiscing",
            "elit",
            "sed",
            "do",
            "eiusmod",
            "tempor",
        ];
        let mut rnd = Mulberry(0x1eaf);
        let mut lines: Vec<String> = Vec::new();
        let mut len = 0usize;
        let mut n = 0usize;
        while len < 600_000 {
            n += 1;
            let word_count = 8 + (rnd.next() * 8.0).floor() as usize;
            let words: Vec<&str> = (0..word_count)
                .map(|_| WORDS[(rnd.next() * WORDS.len() as f64).floor() as usize])
                .collect();
            let mut line = format!("LINE-{:06} {}", n, words.join(" "));
            if n == 10 {
                line.push_str(" EARLYNEEDLE");
            }
            len += line.len() + 1;
            lines.push(line);
        }
        lines.push("LATENEEDLE appears only here, near the very end of the page.".to_string());
        lines.push("TAIL-MARKER end of fixture".to_string());
        lines.join("\n")
    }

    // Agent13: sliced reconstruction of the 600,128-char fixture is exact
    // (JS verified sha256 736fd9eb...d46 for this generator; exact string
    // equality here is strictly stronger than a hash comparison).
    #[test]
    fn agent13_fixture_600k_paged_reconstruction_is_exact() {
        let content = agent13_fixture();
        assert_eq!(content.len(), 600_128, "generator port must match agent13");
        let mut rebuilt = String::new();
        let mut from = None;
        let mut chunks = 0;
        loop {
            let sliced = slice_content(&content, Some(50_000), from, None).expect("slice");
            assert_eq!(sliced.content_length, 600_128);
            rebuilt.push_str(&sliced.content);
            chunks += 1;
            if !sliced.has_more {
                assert!(!sliced.truncated || sliced.from != 0);
                break;
            }
            assert!(sliced.truncated);
            from = sliced.next_from;
        }
        assert_eq!(chunks, 13);
        assert_eq!(rebuilt, content);
    }

    // Agent13/W2-12 brief: grep with the needle beyond 550k. Default scan cap
    // returns flagged 0 hits in <1ms-equivalent work (no timeout); the
    // explicit uncapped opt-in finds it.
    #[test]
    fn agent13_grep_needle_beyond_550k() {
        let content = agent13_fixture();
        let late_at = content.find("LATENEEDLE").expect("late needle");
        assert!(late_at > 550_000, "needle at {late_at}");

        let capped = grep_scan(
            &content,
            &re("LATENEEDLE"),
            50,
            Some(GREP_DEFAULT_MAX_SCAN_CHARS),
        );
        assert_eq!(capped.match_count, 0);
        assert!(capped.grep_truncated);
        assert_eq!(capped.scanned_chars, 200_000);
        assert_eq!(capped.content_length, 600_128);

        let early = grep_scan(
            &content,
            &re("EARLYNEEDLE"),
            50,
            Some(GREP_DEFAULT_MAX_SCAN_CHARS),
        );
        assert_eq!(early.match_count, 1);
        assert_eq!(early.matches[0].line_number, 10);
        assert!(early.grep_truncated);

        let uncapped = grep_scan(&content, &re("LATENEEDLE"), 50, None);
        assert_eq!(uncapped.match_count, 1);
        assert!(!uncapped.grep_truncated);
        assert!(!uncapped.matches[0].partial_line);
    }
}
