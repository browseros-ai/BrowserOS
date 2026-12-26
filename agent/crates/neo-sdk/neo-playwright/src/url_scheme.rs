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

/// Wraps a `Page.addScriptToEvaluateOnNewDocument` script so it never executes in a `file:` or
/// cockpit document even if a tab navigates into one via its own `history.back()`. Preserves
/// top-level scope semantics on allowed documents and needs no `eval`. When `clear_binding` is
/// `true`, the refused branch also deletes `globalThis.__playwright__binding__` installed by
/// `Runtime.addBinding`.
#[must_use]
pub fn guard_new_document_script(source: &str, clear_binding: bool) -> String {
    if clear_binding {
        format!(
            "if (!({REFUSED_DOCUMENT_JS})) {{\n{source}\n}} else {{ try {{ delete globalThis['__playwright__binding__']; }} catch {{}} }}"
        )
    } else {
        format!("if (!({REFUSED_DOCUMENT_JS})) {{\n{source}\n}}")
    }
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
    fn tests_that_new_document_script_guard_wraps_source_and_optionally_clears_binding() {
        let plain = guard_new_document_script("window.x = 1; // trailing comment", false);
        assert!(plain.contains("window.x = 1; // trailing comment\n}"));
        assert!(plain.contains("pjimfkbpehlcllblajnpfamdfjhhlgkc"));
        assert!(!plain.contains("delete globalThis['__playwright__binding__']"));

        let plumbing = guard_new_document_script("(() => {})()", true);
        assert!(plumbing.contains("delete globalThis['__playwright__binding__']"));
    }
}
