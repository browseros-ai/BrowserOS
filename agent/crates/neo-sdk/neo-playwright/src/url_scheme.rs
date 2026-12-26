//! Which pages Neo leaves alone, read from their URL, for the host's door, init-script guards
//! and the target watcher alike. The door (`neo-server`'s `refused_page` and `HostOperation`)
//! refuses ops on a tab that shows such a page, init scripts and bindings skip them at
//! `document_start`, and the watcher sends them nothing of a page domain
//! (`events::target_watcher`). One rule in one place, so they never disagree.

/// The BrowserOS cockpit extension's fixed Chrome extension id.
pub const COCKPIT_EXTENSION_ID: &str = "pjimfkbpehlcllblajnpfamdfjhhlgkc";

/// The BrowserOS cockpit extension origin.
pub const COCKPIT_EXTENSION_ORIGIN: &str = "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc";

/// Schemes a script may navigate to with `goto`, `reload`, or `neo.openTabInWindow`.
/// `goto` additionally passes `javascript:` to Chromium on non-refused pages; `file:`, cockpit
/// documents, and other browser-internal schemes are refused.
pub const NAVIGABLE_SCHEMES: [&str; 4] = ["http", "https", "data", "about"];

/// What every refusal of a `file:` page says after its `which`, whatever the route: what is
/// blocked, and what a script uses instead.
pub const FILE_PAGES: &str = "a script cannot open file: pages; use a URL, or page.setContent";

/// What every refusal of a cockpit or new-tab document says after its `which`, whatever the route.
pub const COCKPIT_PAGES: &str = "a script cannot read or act on the BrowserOS cockpit or new-tab \
    page; navigate to a web URL or close the tab instead";

/// The kind of person-only page Neo refuses to read or interact with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusedPage {
    /// A `file:` document on the owner's disk.
    File,
    /// A BrowserOS cockpit extension document or Chromium new-tab page.
    Cockpit,
}

impl RefusedPage {
    /// The shared explanation clause appended to every refusal of this page kind.
    #[must_use]
    pub const fn rule_message(self) -> &'static str {
        match self {
            Self::File => FILE_PAGES,
            Self::Cockpit => COCKPIT_PAGES,
        }
    }

    /// Formats one refusal message with `which` context followed by the shared clause.
    #[must_use]
    pub fn refusal_message(self, which: &str) -> String {
        format!("{which}: {}.", self.rule_message())
    }
}

/// Hosts under `chrome://` that belong to Chromium's new-tab page (which BrowserOS overrides with
/// the cockpit extension).
const CHROME_NEW_TAB_HOSTS: [&str; 3] = ["newtab", "new-tab-page", "new-tab-page-third-party"];

/// Hosts under `chrome-untrusted://` that belong to Chromium's new-tab page.
const CHROME_UNTRUSTED_NEW_TAB_HOSTS: [&str; 1] = ["new-tab-page"];

/// The scheme of `url` as the URL Standard reads it: leading and trailing C0 controls and spaces
/// dropped, tabs and newlines removed wherever they are, then an ASCII letter and letters,
/// digits, `+`, `-` or `.` up to the first `:`, lowercased. `None` when there is none. Chromium
/// trims, strips and lowercases the same way, so ` JavaScript:` and `java\tscript:` are
/// `javascript:` to it too; a scheme with any other character is no URL it navigates to.
#[must_use]
pub fn url_scheme(url: &str) -> Option<String> {
    let mut scheme = String::new();
    let chars = url
        .trim_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'));
    for c in chars {
        match c {
            ':' if !scheme.is_empty() => return Some(scheme),
            'a'..='z' | 'A'..='Z' => scheme.push(c.to_ascii_lowercase()),
            '0'..='9' | '+' | '-' | '.' if !scheme.is_empty() => scheme.push(c),
            _ => return None,
        }
    }
    None
}

/// Extracts `(scheme, host)` using the same URL Standard preprocessing as [`url_scheme`].
/// Leading slashes after `:` are stripped so both `chrome://newtab/` and `chrome:newtab` yield
/// the same lowercased host.
fn scheme_and_host(url: &str) -> Option<(String, String)> {
    let cleaned: String = url
        .trim_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let (_, after_colon) = cleaned.split_once(':')?;
    let scheme = url_scheme(&cleaned)?;
    let rest = after_colon.trim_start_matches(['/', '\\']);
    let host = rest
        .split(['/', '\\', '?', '#', ':'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    Some((scheme, host))
}

/// Whether `scheme` is one of [`NAVIGABLE_SCHEMES`].
#[must_use]
pub fn is_navigable_scheme(scheme: &str) -> bool {
    NAVIGABLE_SCHEMES.contains(&scheme)
}

/// Whether `url` names a BrowserOS cockpit document: the cockpit extension origin or a Chromium
/// new-tab page (`chrome://newtab`, `chrome://new-tab-page`, `chrome://new-tab-page-third-party`,
/// `chrome-untrusted://new-tab-page`). `about:blank` is explicitly allowed.
#[must_use]
pub fn is_cockpit_page(url: &str) -> bool {
    let Some((scheme, host)) = scheme_and_host(url) else {
        return false;
    };
    match scheme.as_str() {
        "chrome" => CHROME_NEW_TAB_HOSTS.contains(&host.as_str()),
        "chrome-untrusted" => CHROME_UNTRUSTED_NEW_TAB_HOSTS.contains(&host.as_str()),
        "chrome-extension" => host == COCKPIT_EXTENSION_ID,
        _ => false,
    }
}

/// Which person-only rule refuses `url`, if any: `file:` or a cockpit/new-tab document.
#[must_use]
pub fn refused_page_kind(url: &str) -> Option<RefusedPage> {
    if url_scheme(url).as_deref() == Some("file") {
        Some(RefusedPage::File)
    } else if is_cockpit_page(url) {
        Some(RefusedPage::Cockpit)
    } else {
        None
    }
}

/// Whether Neo refuses a page at `url`: a `file:` page or a BrowserOS cockpit / new-tab page,
/// however its URL is spelled or cased. The door refuses ops on a tab that shows one, init
/// scripts and bindings skip it, and the target watcher sends it nothing of a page domain.
#[must_use]
pub fn refuses_page(url: &str) -> bool {
    refused_page_kind(url).is_some()
}

/// Synchronous, CSP-safe JS predicate that returns `true` when the current document (or any of
/// its ancestor documents, checked via `ancestorOrigins` and `top.location`) is a refused `file:`
/// or cockpit/new-tab document. Uses no `eval` or `Function` constructor.
const REFUSED_DOCUMENT_JS: &str = "(() => {\
const r = (u) => {\
const s = String(u || '').trim().replace(/[\\t\\n\\r]/g, '');\
const i = s.indexOf(':');\
if (i <= 0) return false;\
const p = s.slice(0, i).toLowerCase();\
if (p === 'file') return true;\
const rest = s.slice(i + 1).replace(/^[/\\\\]+/, '');\
const end = rest.search(/[/\\\\?#:]/);\
const h = (end === -1 ? rest : rest.slice(0, end)).toLowerCase();\
if (p === 'chrome') return h === 'newtab' || h === 'new-tab-page' || h === 'new-tab-page-third-party';\
if (p === 'chrome-untrusted') return h === 'new-tab-page';\
if (p === 'chrome-extension') return h === 'pjimfkbpehlcllblajnpfamdfjhhlgkc';\
return false;\
};\
try {\
const loc = globalThis.location;\
if (loc && r(loc.href)) return true;\
const ao = loc && loc.ancestorOrigins;\
if (ao) { for (let i = 0; i < ao.length; i++) { if (r(ao[i])) return true; } }\
} catch {}\
try {\
if (globalThis.top && globalThis.top !== globalThis && r(globalThis.top.location && globalThis.top.location.href)) return true;\
} catch {}\
return false;\
})()";

/// Error message thrown synchronously when a guarded user init script aborts on a refused
/// `file:` or BrowserOS cockpit document.
pub const REFUSED_INIT_SCRIPT_ERROR: &str =
    "BrowserOS blocked an init script on a person-only page";

/// Wraps a `Page.addScriptToEvaluateOnNewDocument` script so it never executes in a `file:` or
/// cockpit document even if a tab navigates into one via its own `history.back()`. Needs no `eval`.
///
/// When `clear_binding` is `true`, wraps Neo's internal binding controller IIFE in an `if`/`else`
/// and deletes `globalThis.__playwright__binding__` on refused documents without throwing.
///
/// When `clear_binding` is `false`, keeps `source` at top-level classic script scope (preserving
/// top-level `let`/`const`/`class` declarations for subsequent page scripts and any leading
/// `"use strict"` directive prologue) while aborting synchronously on refused documents before any
/// statement of `source` runs.
#[must_use]
pub fn guard_new_document_script(source: &str, clear_binding: bool) -> String {
    if clear_binding {
        return format!(
            "if (!({REFUSED_DOCUMENT_JS})) {{\n{source}\n}} else {{ try {{ delete globalThis['__playwright__binding__']; }} catch {{}} }}"
        );
    }
    let stripped = source.strip_prefix('\u{feff}').unwrap_or(source);
    let guard = format!(
        "if ({REFUSED_DOCUMENT_JS}) {{ throw new Error(\"{REFUSED_INIT_SCRIPT_ERROR}\"); }}\n"
    );
    if has_strict_directive_prologue(stripped) {
        format!("\"use strict\";\n{guard}{stripped}")
    } else {
        format!("{guard}{stripped}")
    }
}

/// Wraps one of Neo's own self-contained internal binding scripts (stub or cleanup IIFE) so it
/// skips refused `file:` and cockpit documents silently without throwing.
#[must_use]
pub(crate) fn guard_internal_document_script(source: &str) -> String {
    format!("if (!({REFUSED_DOCUMENT_JS})) {{\n{source}\n}}")
}

/// Returns `true` when `source` contains an ECMA-262 §11.2.1 Use Strict Directive (`"use strict"`
/// or `'use strict'` with no escape sequences) in its leading Directive Prologue.
fn has_strict_directive_prologue(source: &str) -> bool {
    let mut rest = source;
    loop {
        let Some(next) = skip_js_ws_and_comments(rest, &mut false) else {
            return false;
        };
        rest = next;
        let (is_use_strict, after_string) = if let Some(after) = rest.strip_prefix("'use strict'") {
            (true, after)
        } else if let Some(after) = rest.strip_prefix("\"use strict\"") {
            (true, after)
        } else if let Some(after) = skip_js_string_literal(rest) {
            (false, after)
        } else {
            return false;
        };

        let mut saw_line_terminator = false;
        let Some(after) = skip_js_ws_and_comments(after_string, &mut saw_line_terminator) else {
            return false;
        };
        rest = after;
        if rest.is_empty() {
            return is_use_strict;
        }
        if let Some(after_semi) = rest.strip_prefix(';') {
            if is_use_strict {
                return true;
            }
            rest = after_semi;
            continue;
        }
        if saw_line_terminator && !starts_expression_continuation(rest) {
            if is_use_strict {
                return true;
            }
            continue;
        }
        return false;
    }
}

fn is_js_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn skip_js_ws_and_comments<'a>(
    mut rest: &'a str,
    saw_line_terminator: &mut bool,
) -> Option<&'a str> {
    loop {
        if let Some(ch) = rest.chars().next()
            && ch.is_whitespace()
        {
            if is_js_line_terminator(ch) {
                *saw_line_terminator = true;
            }
            rest = rest.strip_prefix(ch)?;
            continue;
        }
        if let Some(after_line_comment) = rest
            .strip_prefix("//")
            .or_else(|| rest.strip_prefix("<!--"))
        {
            let mut chars = after_line_comment.chars();
            for ch in chars.by_ref() {
                if is_js_line_terminator(ch) {
                    *saw_line_terminator = true;
                    break;
                }
            }
            rest = chars.as_str();
            continue;
        }
        if let Some(mut body) = rest.strip_prefix("/*") {
            let mut closed = false;
            while !body.is_empty() {
                if let Some(after_block) = body.strip_prefix("*/") {
                    rest = after_block;
                    closed = true;
                    break;
                }
                let ch = body.chars().next()?;
                if is_js_line_terminator(ch) {
                    *saw_line_terminator = true;
                }
                body = body.strip_prefix(ch)?;
            }
            if !closed {
                return None;
            }
            continue;
        }
        return Some(rest);
    }
}

fn skip_js_string_literal(rest: &str) -> Option<&str> {
    let (quote, after_open) = if let Some(after) = rest.strip_prefix('\'') {
        ('\'', after)
    } else {
        let after = rest.strip_prefix('"')?;
        ('"', after)
    };
    let mut chars = after_open.chars();
    while let Some(ch) = chars.next() {
        if ch == quote {
            return Some(chars.as_str());
        }
        if ch == '\\' {
            let escaped = chars.next()?;
            if escaped == '\r' && chars.as_str().starts_with('\n') {
                let _ = chars.next();
            }
            continue;
        }
        if ch == '\n' || ch == '\r' {
            return None;
        }
    }
    None
}

fn starts_expression_continuation(rest: &str) -> bool {
    let bytes = rest.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if matches!(
        first,
        b'.' | b'['
            | b'('
            | b'`'
            | b'?'
            | b'='
            | b'<'
            | b'>'
            | b'*'
            | b'/'
            | b'%'
            | b'&'
            | b'|'
            | b'^'
            | b','
    ) {
        return true;
    }
    // Only `!=` and `!==` continue a preceding string expression; unary `!` starts a new
    // statement after a line terminator so a preceding `'use strict'` directive stays active.
    if first == b'!' {
        return bytes.get(1) == Some(&b'=');
    }
    // `+` and `-` continue the expression unless they start a prefix `++` / `--` update expression
    // (after a line terminator, `[no LineTerminator here]` forces ASI before `++` / `--`).
    if first == b'+' {
        return bytes.get(1) != Some(&b'+');
    }
    if first == b'-' {
        return bytes.get(1) != Some(&b'-');
    }
    for kw in ["in", "instanceof"] {
        if let Some(after) = rest.strip_prefix(kw)
            && !after
                .chars()
                .next()
                .is_some_and(|ch| ch.is_alphanumeric() || ch == '_' || ch == '$')
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{
        COCKPIT_EXTENSION_ORIGIN, RefusedPage, guard_new_document_script, is_cockpit_page,
        refused_page_kind, refuses_page, url_scheme,
    };

    #[test]
    fn tests_that_a_scheme_is_read_as_chromium_reads_it() {
        for (url, scheme) in [
            ("https://bank.example/", Some("https")),
            ("HTTP://bank.example/", Some("http")),
            (" \u{1}java\tscr\nipt:void(0)", Some("javascript")),
            ("view-source:https://bank.example/", Some("view-source")),
            ("about:blank", Some("about")),
            ("bank.example/path", None),
            ("1http://bank.example/", None),
            ("", None),
        ] {
            assert_eq!(url_scheme(url).as_deref(), scheme, "{url:?}");
        }
    }

    #[test]
    fn tests_that_file_and_cockpit_pages_are_refused_however_spelled() {
        for url in [
            "file:///etc/hosts",
            "FILE:///etc/hosts",
            " \u{1}fi\tl\ne:///etc/hosts",
        ] {
            assert_eq!(refused_page_kind(url), Some(RefusedPage::File), "{url:?}");
            assert!(refuses_page(url), "{url:?} is refused");
            assert!(!is_cockpit_page(url), "{url:?} is not cockpit");
        }
        for url in [
            "chrome://newtab",
            "chrome://newtab/",
            "CHROME://NEWTAB/?foo=1#bar",
            "chrome:newtab",
            "chrome://new-tab-page",
            "chrome://new-tab-page/",
            "chrome://new-tab-page-third-party/",
            "chrome-untrusted://new-tab-page/",
            "chrome-untrusted://NEW-TAB-PAGE/frame.html",
            COCKPIT_EXTENSION_ORIGIN,
            "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc/",
            "chrome-extension://PJIMFKBPEHLCLLBLAJNPFAMDFJHHLGKC/newtab.html?x=1#y",
            " \u{1}chrome-exten\tsion://pjimfkbpehlcllblajnpfamdfjhhlgkc/index.html",
        ] {
            assert_eq!(
                refused_page_kind(url),
                Some(RefusedPage::Cockpit),
                "{url:?}"
            );
            assert!(refuses_page(url), "{url:?} is refused");
            assert!(is_cockpit_page(url), "{url:?} is cockpit");
        }
        for url in [
            "https://bank.example/file:///etc/hosts",
            "https://bank.example/chrome://newtab/",
            "about:blank",
            "data:text/html,x",
            "chrome-extension://abcdefghijklmnop/popup.html",
            "chrome://settings/",
            "",
        ] {
            assert_eq!(refused_page_kind(url), None, "{url:?}");
            assert!(!refuses_page(url), "{url:?} is not refused");
        }
    }

    #[test]
    fn tests_that_new_document_script_guard_preserves_top_level_and_strict_directives() {
        let plain = guard_new_document_script("window.x = 1; // trailing comment", false);
        assert!(plain.ends_with("\nwindow.x = 1; // trailing comment"));
        assert!(!plain.starts_with("\"use strict\";"));
        assert!(plain.contains("pjimfkbpehlcllblajnpfamdfjhhlgkc"));
        assert!(!plain.contains("delete globalThis['__playwright__binding__']"));

        let strict = guard_new_document_script(
            "// leading comment\n'use strict';\nconst initialShowtime = 19;",
            false,
        );
        assert!(strict.starts_with("\"use strict\";\nif ("));
        assert!(
            strict.ends_with("\n// leading comment\n'use strict';\nconst initialShowtime = 19;")
        );

        // Escaped strings, non-directive expressions (including `!=` / `!==` continuations),
        // and late strings are not Use Strict Directives.
        for non_strict in [
            "'use\\x20strict';\nconst a = 1;",
            "'use strict' + '!';",
            "('use strict');",
            "const a = 1;\n'use strict';",
            "'use strict'\n!= 'other';\n!function () {}();",
            "'use strict'\n!== 'other';\n!function () {}();",
        ] {
            let wrapped = guard_new_document_script(non_strict, false);
            assert!(
                !wrapped.starts_with("\"use strict\";"),
                "must not turn non-directive into strict mode: {non_strict}"
            );
        }

        // Multiple directives in prologue and ASI without semicolon (including before unary `!`)
        // still activate strict mode.
        for strict_case in [
            "\"foo\"; 'use strict'; const a = 1;",
            "'use strict'\nconst a = 1;",
            "\u{feff}'use strict';\nconst a = 1;",
            "'use strict'\n!function () { globalThis.strictThis = this === undefined }();\nconst initialShowtime = 19;",
            "'use strict'\n!!flag;",
            "\"foo\"\n'use strict'\n!function () {}();",
        ] {
            let wrapped = guard_new_document_script(strict_case, false);
            assert!(
                wrapped.starts_with("\"use strict\";\n"),
                "must preserve strict mode for {strict_case:?}"
            );
        }

        let plumbing = guard_new_document_script("(() => {})()", true);
        assert!(plumbing.contains("delete globalThis['__playwright__binding__']"));
    }
}
