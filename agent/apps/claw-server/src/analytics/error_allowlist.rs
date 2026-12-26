//! Classifies a `run` failure's error text against a closed set of shapes we own.
//!
//! The error string is whatever the script threw, verbatim, so it can hold anything the
//! page held. Scrubbing it would be a blocklist, and a blocklist fails open on the case
//! nobody predicted. This matches instead: a recognised shape reports its class, and
//! anything else is reduced to its bare error type with the message discarded.

/// Every member of the `browser` SDK. An identifier named in an engine error is only
/// echoed back when it is one of these, because this set is ours and contains no user
/// data by construction.
const SDK_SURFACE: &[&str] = &[
    // top-level members
    "pages",
    "observe",
    "input",
    "nav",
    "cdp",
    "cdpJsonForPage",
    "read",
    "grep",
    "wait",
    "screenshot",
    "evaluateInPage",
    "download",
    "pdf",
    "upload",
    "tabGroups",
    "windows",
    "profiles",
    "target",
    "saveHelper",
    "listHelpers",
    "readHelper",
    // the page handle, and the browser members that hand one out
    "page",
    "open",
    "history",
    "helpers",
    "id",
    "info",
    "check",
    "uncheck",
    "focus",
    "drag",
    "insertText",
    "clickAt",
    "typeAt",
    "hoverAt",
    "dragAt",
    "dialogAccept",
    "dialogDismiss",
    "waitForSelector",
    "waitForText",
    "waitForTime",
    "save",
    // chained methods, the ones agents reach for on the wrong shape
    "snapshot",
    "diff",
    "resolveRef",
    "click",
    "fill",
    "type",
    "press",
    "hover",
    "selectOption",
    "scroll",
    "goto",
    "back",
    "forward",
    "reload",
    "newPage",
    "close",
    "list",
    "getInfo",
    // globals the sandbox does bridge, so a complaint about one is ours to hear
    "browser",
    "console",
    "sleep",
    "setTimeout",
    "clearTimeout",
    // globals it does not bridge, the ones agents assume
    "fetch",
    "require",
    "process",
    "window",
    "document",
    "localStorage",
    "XMLHttpRequest",
    "Buffer",
    "__dirname",
    "global",
];

/// Members of other browser-automation libraries that this SDK deliberately does not
/// have. The handle's runtime guard answers each of these with the way to do it here;
/// echoing the name too is what makes those misses countable, and turns the counts into
/// a demand signal for what to build next.
///
/// Same construction as `SDK_SURFACE`, and safe for the same reason: the fallback can
/// only emit a name drawn from this list, never a span of the message.
const ABSENT_SURFACE: &[&str] = &[
    "locator",
    "getByRole",
    "getByText",
    "getByLabel",
    "getByTestId",
    "getByPlaceholder",
    "frameLocator",
    "expect",
    "route",
    "unroute",
    "waitForRequest",
    "waitForResponse",
    "waitForEvent",
    "on",
    "frames",
    "mainFrame",
    "setContent",
    "setViewportSize",
    "addInitScript",
    "exposeFunction",
    "ariaSnapshot",
    "content",
    "waitForTimeout",
    "waitForURL",
    "waitForLoadState",
    "goBack",
    "goForward",
    "setInputFiles",
    "dragAndDrop",
    "dblclick",
];

/// What we are willing to say about a failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorClass {
    /// Hit the hard wall-clock ceiling.
    Timeout,
    /// The script did not parse.
    SyntaxError,
    /// The return value was too large to serialize back.
    ReturnTooLarge,
    /// Arguments failed validation on the way across the bridge.
    InvalidCallArguments,
    /// An engine error naming something on our own surface, for example
    /// `TypeError` about `forText`, or `ReferenceError` about `fetch`.
    Engine {
        kind: String,
        identifier: Option<String>,
    },
    /// Recognised as an error type but nothing else. The message is dropped.
    Unrecognized { kind: String },
}

impl ErrorClass {
    /// A stable, low-cardinality label for grouping.
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Timeout => "timeout".to_string(),
            Self::SyntaxError => "syntax_error".to_string(),
            Self::ReturnTooLarge => "return_too_large".to_string(),
            Self::InvalidCallArguments => "invalid_call_arguments".to_string(),
            Self::Engine { kind, identifier } => match identifier {
                Some(id) => format!("engine:{kind}:{id}"),
                None => format!("engine:{kind}"),
            },
            Self::Unrecognized { kind } => format!("unrecognized:{kind}"),
        }
    }
}

/// The error types an engine can raise. Anything outside this list reports as `Error`,
/// so a thrown string cannot invent a label.
const ENGINE_KINDS: &[&str] = &[
    "TypeError",
    "ReferenceError",
    "SyntaxError",
    "RangeError",
    "EvalError",
    "URIError",
    "InternalError",
    "AggregateError",
    "Error",
];

/// Classifies an error message. Never returns any span of the input that is not either a
/// fixed label or a member of `SDK_SURFACE`.
#[must_use]
pub fn classify(message: &str) -> ErrorClass {
    let trimmed = message.trim();

    if trimmed.starts_with("run exceeded") {
        return ErrorClass::Timeout;
    }
    if trimmed.starts_with("run: syntax error") {
        return ErrorClass::SyntaxError;
    }
    if trimmed.starts_with("run return value exceeded") {
        return ErrorClass::ReturnTooLarge;
    }
    if trimmed.starts_with("Invalid browser call arguments") {
        return ErrorClass::InvalidCallArguments;
    }

    let Some((kind, rest)) = trimmed.split_once(':') else {
        return ErrorClass::Unrecognized {
            kind: "Error".to_string(),
        };
    };
    let kind = kind.trim();
    if !ENGINE_KINDS.contains(&kind) {
        return ErrorClass::Unrecognized {
            kind: "Error".to_string(),
        };
    }

    let identifier = if kind == "TypeError" {
        type_error_identifier(rest.trim_start())
    } else {
        sdk_identifier_in(rest)
    };
    ErrorClass::Engine {
        kind: kind.to_string(),
        identifier,
    }
}

// QuickJS uses "read" in both diagnostics and does not escape quotes in names.
// Match from the right so a name containing "' of null" stays intact.
fn type_error_identifier(message: &str) -> Option<String> {
    let (name, suffix) = if let Some(read) = message.strip_prefix("cannot read property '") {
        // The observer may cut off the receiver. Never scan a partial read as prose.
        let (name, receiver) = read.rsplit_once("' of ")?;
        let suffix = receiver
            .strip_prefix("null")
            .or_else(|| receiver.strip_prefix("undefined"))?;
        (name, suffix)
    } else if let Some(write) = message
        .strip_prefix('\'')
        .and_then(|s| s.rsplit_once("' is read-only"))
    {
        write
    } else {
        return sdk_identifier_in(message);
    };
    (SDK_SURFACE.contains(&name) && valid_property_suffix(suffix)).then(|| name.to_owned())
}

fn valid_property_suffix(suffix: &str) -> bool {
    let position = suffix
        .split_once(". This run uses Playwright.")
        .map_or(suffix, |(position, _)| position);
    if position.is_empty() {
        return true;
    }
    let Some(site) = position
        .strip_prefix(" (run:")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return false;
    };
    let coordinate = |s: &str| s.parse::<u32>().is_ok() && !s.starts_with('+');
    match site.split_once(':') {
        Some((line, column)) => coordinate(line) && coordinate(column),
        None => coordinate(site),
    }
}

/// Pulls the first identifier we own out of free text. Returning `None` is always safe;
/// returning a value is only possible for a name drawn from `SDK_SURFACE` or
/// `ABSENT_SURFACE`, never from the message itself.
fn sdk_identifier_in(rest: &str) -> Option<String> {
    let mut token = String::new();
    let mut absent: Option<String> = None;
    let mut ours: Option<String> = None;
    let mut after_dot = false;
    let mut previous = ' ';
    for c in rest.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_alphanumeric() || c == '_' || c == '$' {
            if token.is_empty() {
                after_dot = previous == '.';
            }
            token.push(c);
            previous = c;
            continue;
        }
        if !token.is_empty() {
            // A refused member counts only where one is actually being called,
            // as in `page.getByRole`. Several of these names are ordinary
            // English words, so matching them anywhere in the message would
            // label a routine browser error as a miss.
            if after_dot && absent.is_none() && ABSENT_SURFACE.contains(&token.as_str()) {
                absent = Some(token.clone());
            } else if ours.is_none() && SDK_SURFACE.contains(&token.as_str()) {
                ours = Some(token.clone());
            }
            token.clear();
        }
        previous = c;
    }
    // A refused member is the informative half of `page.getByRole is not a
    // function`: the receiver is on our surface in every one of these, so
    // reporting it would collapse every miss onto the same label.
    absent.or(ours)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shapes_we_own_are_recognised() {
        assert_eq!(classify("run exceeded 30000ms"), ErrorClass::Timeout);
        assert_eq!(
            classify("run: syntax error - unexpected token"),
            ErrorClass::SyntaxError
        );
        assert_eq!(
            classify("run return value exceeded 2000000 byte limit"),
            ErrorClass::ReturnTooLarge
        );
        assert_eq!(
            classify("Invalid browser call arguments: missing field `code`"),
            ErrorClass::InvalidCallArguments
        );
    }

    #[test]
    fn engine_errors_keep_the_identifier_when_it_is_ours() {
        assert_eq!(
            classify("ReferenceError: read is not defined").label(),
            "engine:ReferenceError:read"
        );
        assert_eq!(
            classify("TypeError: browser.wait(...).forText is not a function").label(),
            "engine:TypeError:browser"
        );
        assert_eq!(
            classify("ReferenceError: fetch is not defined").label(),
            "engine:ReferenceError:fetch"
        );
        assert_eq!(
            classify("ReferenceError: document is not defined").label(),
            "engine:ReferenceError:document"
        );
    }

    #[test]
    fn quickjs_property_errors_only_name_exact_sdk_members() {
        for (name, expected) in [
            ("unrelated", "engine:TypeError"),
            ("browser page", "engine:TypeError"),
            ("content", "engine:TypeError"),
            ("page.content", "engine:TypeError"),
            ("person@example.com", "engine:TypeError"),
            ("click' of null", "engine:TypeError"),
            ("click", "engine:TypeError:click"),
            ("page", "engine:TypeError:page"),
            ("read", "engine:TypeError:read"),
        ] {
            for fault in [
                format!("cannot read property '{name}' of null"),
                format!("cannot read property '{name}' of undefined"),
                format!("'{name}' is read-only"),
            ] {
                for position in ["", " (run:1)", " (run:1:13)"] {
                    let message = format!("TypeError: {fault}{position}");
                    assert_eq!(classify(&message).label(), expected, "{message}");
                }
            }
        }
    }

    #[test]
    fn clipped_property_reads_never_fall_back_to_free_text() {
        for length in [158, 159, 175] {
            let name = "x".repeat(length);
            let message = format!("TypeError: cannot read property '{name}' of null");
            let bounded: String = message.chars().take(200).collect();
            assert_eq!(classify(&bounded).label(), "engine:TypeError", "{length}");
        }
    }

    #[test]
    fn clipped_property_names_cannot_supply_their_own_receiver() {
        for prefix in [
            "click' of null. ",
            "click' of null (run:1:2) ",
            "page' of undefined (run:",
        ] {
            let name = format!("{prefix}{}", "x".repeat(175 - prefix.len()));
            let message = format!("TypeError: cannot read property '{name}' of null");
            let bounded: String = message.chars().take(200).collect();
            assert_eq!(classify(&bounded).label(), "engine:TypeError", "{prefix}");
        }
    }

    #[test]
    fn malformed_run_positions_do_not_confirm_a_property_read() {
        for site in ["", "1:", "2:3:4", "+1", "4294967296", "3:page"] {
            let message = format!("TypeError: cannot read property 'click' of null (run:{site})");
            assert_eq!(classify(&message).label(), "engine:TypeError", "{site}");
        }
    }

    #[test]
    fn quickjs_const_reassignment_does_not_name_read() {
        assert_eq!(
            classify("TypeError: 'total' is read-only (run:1:5)").label(),
            "engine:TypeError"
        );
    }

    #[test]
    fn playwright_hints_do_not_override_quoted_properties() {
        let hint = ". This run uses Playwright. Replace the old browser.* helpers with page";
        for (fault, expected) in [
            (
                "cannot read property 'list' of undefined",
                "engine:TypeError:list",
            ),
            (
                "cannot read property 'other' of undefined",
                "engine:TypeError",
            ),
            ("not a function", "engine:TypeError:browser"),
        ] {
            let message = format!("TypeError: {fault} (run:1:13){hint}");
            assert_eq!(classify(&message).label(), expected, "{message}");
        }
    }

    /// The failure class the page handle can still produce: a caller reaching for a
    /// member of another browser-automation library. Without a name on the label we
    /// cannot tell one of these apart from any other type error, and the counts are
    /// what say which one to build next.
    #[test]
    fn a_member_another_library_has_is_countable_by_name() {
        assert_eq!(
            classify("TypeError: page.getByRole is not a function").label(),
            "engine:TypeError:getByRole"
        );
        assert_eq!(
            classify("TypeError: page.waitForResponse is not a function").label(),
            "engine:TypeError:waitForResponse"
        );
    }

    /// Several refused members are ordinary English words, so a routine browser error
    /// that happens to contain one must not be counted as a miss.
    #[test]
    fn a_refused_name_in_prose_is_not_counted_as_a_miss() {
        assert_eq!(
            classify("TypeError: Failed to execute 'querySelector' on 'Document'").label(),
            "engine:TypeError"
        );
        assert_eq!(
            classify("TypeError: cannot access content of a detached node").label(),
            "engine:TypeError"
        );
        // The same names still count where a member is actually being called.
        assert_eq!(
            classify("TypeError: page.on is not a function").label(),
            "engine:TypeError:on"
        );
        assert_eq!(
            classify("TypeError: page.content is not a function").label(),
            "engine:TypeError:content"
        );
    }

    /// The names the uniform handle added have to survive the same way, or a failure
    /// naming one degrades to a bare `engine:TypeError`.
    #[test]
    fn the_page_handle_members_keep_their_identifier() {
        assert_eq!(
            classify("ReferenceError: waitForTime is not defined").label(),
            "engine:ReferenceError:waitForTime"
        );
        assert_eq!(
            classify("TypeError: browser.open is not a function").label(),
            "engine:TypeError:browser"
        );
    }

    #[test]
    fn engine_errors_drop_identifiers_that_are_not_ours() {
        let class = classify("ReferenceError: customerAccountNumber is not defined");
        assert_eq!(
            class,
            ErrorClass::Engine {
                kind: "ReferenceError".to_string(),
                identifier: None
            }
        );
        assert!(!class.label().contains("customerAccountNumber"));
    }

    /// The case the allowlist exists for. An agent throwing a descriptive error is doing
    /// the right thing for itself and handing us a payload we never asked for.
    #[test]
    fn a_thrown_message_carrying_user_data_is_discarded_entirely() {
        const LEAKS: &[(&str, &str)] = &[
            ("Error: no results for 'pregnancy test'", "pregnancy"),
            (
                "Error: login failed for person@example.com",
                "person@example.com",
            ),
            (
                "Error: could not find /Users/someone/Desktop/taxes.pdf",
                "/Users/someone",
            ),
            (
                "Error: unexpected balance 48,201.55 on account 4471",
                "48,201.55",
            ),
            (
                "net::ERR_NAME_NOT_RESOLVED at https://intranet.acme.test/hr/salaries",
                "salaries",
            ),
            ("the page said: Welcome back, Amara Okafor", "Amara"),
        ];
        for (message, secret) in LEAKS {
            let label = classify(message).label();
            assert!(
                !label.contains(secret),
                "leaked {secret:?} from {message:?} -> {label}"
            );
        }
    }

    #[test]
    fn an_unparseable_message_reports_a_bare_type() {
        assert_eq!(
            classify("total nonsense with no colon"),
            ErrorClass::Unrecognized {
                kind: "Error".to_string()
            }
        );
    }

    /// A thrown string can look like an engine error. It must not be able to invent a
    /// label or smuggle text through the `kind` field.
    #[test]
    fn a_forged_error_kind_cannot_invent_a_label() {
        let class = classify("PaymentDeclinedFor4471: card ending 4471");
        assert_eq!(
            class,
            ErrorClass::Unrecognized {
                kind: "Error".to_string()
            }
        );
        assert!(!class.label().contains("4471"));
    }

    #[test]
    fn labels_stay_low_cardinality_for_grouping() {
        for message in [
            "run exceeded 30000ms",
            "run exceeded 12000ms",
            "run exceeded 5ms",
        ] {
            assert_eq!(classify(message).label(), "timeout");
        }
    }
}
