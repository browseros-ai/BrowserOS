//! Explicit in-repo action policy tables: reviewed reads, held actions, identity reads,
//! featured connector order, and refused provider meta actions.
//!
//! Provider hints are best effort and cannot widen access. Only an entry in [`READS`]
//! without any change hint (`createHint`, `updateHint`, `destructiveHint`) makes an action
//! a reviewed read (`ActionClass::ReviewedRead`). Every entry carries the Context7
//! documentation URL it was checked against.

use super::types::{ActionClass, ActionHints};

/// One action confirmed read-only from provider documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadEntry {
    pub action: &'static str,
    pub connector: &'static str,
    pub doc_url: &'static str,
}

/// One action refused by name until a dedicated handler (such as `FILE_READS`) lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldEntry {
    pub action: &'static str,
    pub connector: &'static str,
    pub reason: &'static str,
    pub doc_url: &'static str,
}

/// One reviewed read used to confirm an account's real address from the app itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityRead {
    pub connector: &'static str,
    pub action: &'static str,
    /// Candidate field names inside the unwrapped reply payload holding the address.
    /// Confirmed against documentation in the Composio adapter ticket.
    pub address_fields: &'static [&'static str],
    /// Default JSON input passed to the identity read action.
    pub default_input: &'static str,
    pub doc_url: &'static str,
}

/// Documented read-only actions of the featured connectors confirmed via Context7
/// (`/websites/composio_dev`). Deprecated actions and file-download actions are excluded.
pub const READS: &[ReadEntry] = &[
    // Gmail (https://docs.composio.dev/toolkits/gmail)
    ReadEntry {
        action: "GMAIL_FETCH_EMAILS",
        connector: "gmail",
        doc_url: "https://docs.composio.dev/toolkits/gmail",
    },
    ReadEntry {
        action: "GMAIL_FETCH_MESSAGE_BY_MESSAGE_ID",
        connector: "gmail",
        doc_url: "https://docs.composio.dev/toolkits/gmail",
    },
    ReadEntry {
        action: "GMAIL_FETCH_MESSAGE_BY_THREAD_ID",
        connector: "gmail",
        doc_url: "https://docs.composio.dev/toolkits/gmail",
    },
    ReadEntry {
        action: "GMAIL_LIST_THREADS",
        connector: "gmail",
        doc_url: "https://docs.composio.dev/toolkits/gmail",
    },
    ReadEntry {
        action: "GMAIL_LIST_LABELS",
        connector: "gmail",
        doc_url: "https://docs.composio.dev/toolkits/gmail",
    },
    ReadEntry {
        action: "GMAIL_GET_LABEL",
        connector: "gmail",
        doc_url: "https://docs.composio.dev/toolkits/gmail",
    },
    ReadEntry {
        action: "GMAIL_LIST_DRAFTS",
        connector: "gmail",
        doc_url: "https://docs.composio.dev/toolkits/gmail",
    },
    ReadEntry {
        action: "GMAIL_GET_PROFILE",
        connector: "gmail",
        doc_url: "https://docs.composio.dev/toolkits/gmail",
    },
    ReadEntry {
        action: "GMAIL_WHO_AM_I",
        connector: "gmail",
        doc_url: "https://docs.composio.dev/toolkits/gmail",
    },
    // Google Calendar (https://docs.composio.dev/toolkits/googlecalendar)
    ReadEntry {
        action: "GOOGLECALENDAR_GET_CURRENT_USER",
        connector: "googlecalendar",
        doc_url: "https://docs.composio.dev/toolkits/googlecalendar",
    },
    ReadEntry {
        action: "GOOGLECALENDAR_EVENTS_LIST",
        connector: "googlecalendar",
        doc_url: "https://docs.composio.dev/toolkits/googlecalendar",
    },
    ReadEntry {
        action: "GOOGLECALENDAR_FIND_EVENT",
        connector: "googlecalendar",
        doc_url: "https://docs.composio.dev/toolkits/googlecalendar",
    },
    ReadEntry {
        action: "GOOGLECALENDAR_LIST_CALENDARS",
        connector: "googlecalendar",
        doc_url: "https://docs.composio.dev/toolkits/googlecalendar",
    },
    ReadEntry {
        action: "GOOGLECALENDAR_GET_CALENDAR",
        connector: "googlecalendar",
        doc_url: "https://docs.composio.dev/toolkits/googlecalendar",
    },
    ReadEntry {
        action: "GOOGLECALENDAR_FREE_BUSY_QUERY",
        connector: "googlecalendar",
        doc_url: "https://docs.composio.dev/toolkits/googlecalendar",
    },
    ReadEntry {
        action: "GOOGLECALENDAR_FIND_FREE_SLOTS",
        connector: "googlecalendar",
        doc_url: "https://docs.composio.dev/toolkits/googlecalendar",
    },
    // Slack (https://docs.composio.dev/toolkits/slack)
    ReadEntry {
        action: "SLACK_FETCH_CONVERSATION_HISTORY",
        connector: "slack",
        doc_url: "https://docs.composio.dev/toolkits/slack",
    },
    ReadEntry {
        action: "SLACK_LIST_ALL_CHANNELS",
        connector: "slack",
        doc_url: "https://docs.composio.dev/toolkits/slack",
    },
    ReadEntry {
        action: "SLACK_FIND_CHANNELS",
        connector: "slack",
        doc_url: "https://docs.composio.dev/toolkits/slack",
    },
    ReadEntry {
        action: "SLACK_SEARCH_MESSAGES",
        connector: "slack",
        doc_url: "https://docs.composio.dev/toolkits/slack",
    },
    ReadEntry {
        action: "SLACK_LIST_ALL_USERS",
        connector: "slack",
        doc_url: "https://docs.composio.dev/toolkits/slack",
    },
    ReadEntry {
        action: "SLACK_RETRIEVE_CONVERSATION_INFORMATION",
        connector: "slack",
        doc_url: "https://docs.composio.dev/toolkits/slack",
    },
    // Google Drive (https://docs.composio.dev/toolkits/googledrive)
    ReadEntry {
        action: "GOOGLEDRIVE_FIND_FILE",
        connector: "googledrive",
        doc_url: "https://docs.composio.dev/toolkits/googledrive",
    },
    ReadEntry {
        action: "GOOGLEDRIVE_FIND_FOLDER",
        connector: "googledrive",
        doc_url: "https://docs.composio.dev/toolkits/googledrive",
    },
    ReadEntry {
        action: "GOOGLEDRIVE_GET_FILE_METADATA",
        connector: "googledrive",
        doc_url: "https://docs.composio.dev/toolkits/googledrive",
    },
    ReadEntry {
        action: "GOOGLEDRIVE_LIST_COMMENTS",
        connector: "googledrive",
        doc_url: "https://docs.composio.dev/toolkits/googledrive",
    },
    // GitHub (https://docs.composio.dev/toolkits/github)
    ReadEntry {
        action: "GITHUB_GET_THE_AUTHENTICATED_USER",
        connector: "github",
        doc_url: "https://docs.composio.dev/toolkits/github",
    },
    ReadEntry {
        action: "GITHUB_LIST_REPOSITORIES",
        connector: "github",
        doc_url: "https://docs.composio.dev/toolkits/github",
    },
    ReadEntry {
        action: "GITHUB_GET_A_REPOSITORY",
        connector: "github",
        doc_url: "https://docs.composio.dev/toolkits/github",
    },
    ReadEntry {
        action: "GITHUB_LIST_REPOSITORY_ISSUES",
        connector: "github",
        doc_url: "https://docs.composio.dev/toolkits/github",
    },
    ReadEntry {
        action: "GITHUB_GET_AN_ISSUE",
        connector: "github",
        doc_url: "https://docs.composio.dev/toolkits/github",
    },
    ReadEntry {
        action: "GITHUB_SEARCH_ISSUES",
        connector: "github",
        doc_url: "https://docs.composio.dev/toolkits/github",
    },
    ReadEntry {
        action: "GITHUB_LIST_PULL_REQUESTS",
        connector: "github",
        doc_url: "https://docs.composio.dev/toolkits/github",
    },
    ReadEntry {
        action: "GITHUB_GET_A_PULL_REQUEST",
        connector: "github",
        doc_url: "https://docs.composio.dev/toolkits/github",
    },
    // Linear (https://docs.composio.dev/toolkits/linear)
    ReadEntry {
        action: "LINEAR_GET_CURRENT_USER",
        connector: "linear",
        doc_url: "https://docs.composio.dev/toolkits/linear",
    },
    ReadEntry {
        action: "LINEAR_LIST_LINEAR_TEAMS",
        connector: "linear",
        doc_url: "https://docs.composio.dev/toolkits/linear",
    },
    ReadEntry {
        action: "LINEAR_LIST_LINEAR_PROJECTS",
        connector: "linear",
        doc_url: "https://docs.composio.dev/toolkits/linear",
    },
    ReadEntry {
        action: "LINEAR_LIST_LINEAR_ISSUES",
        connector: "linear",
        doc_url: "https://docs.composio.dev/toolkits/linear",
    },
    ReadEntry {
        action: "LINEAR_LIST_ISSUES_BY_TEAM_ID",
        connector: "linear",
        doc_url: "https://docs.composio.dev/toolkits/linear",
    },
    ReadEntry {
        action: "LINEAR_GET_LINEAR_ISSUE",
        connector: "linear",
        doc_url: "https://docs.composio.dev/toolkits/linear",
    },
    ReadEntry {
        action: "LINEAR_SEARCH_ISSUES",
        connector: "linear",
        doc_url: "https://docs.composio.dev/toolkits/linear",
    },
    // Notion (https://docs.composio.dev/toolkits/notion)
    ReadEntry {
        action: "NOTION_SEARCH_NOTION_PAGE",
        connector: "notion",
        doc_url: "https://docs.composio.dev/toolkits/notion",
    },
    ReadEntry {
        action: "NOTION_FETCH_DATA",
        connector: "notion",
        doc_url: "https://docs.composio.dev/toolkits/notion",
    },
    ReadEntry {
        action: "NOTION_FETCH_BLOCK_CONTENTS",
        connector: "notion",
        doc_url: "https://docs.composio.dev/toolkits/notion",
    },
    ReadEntry {
        action: "NOTION_FETCH_BLOCK_METADATA",
        connector: "notion",
        doc_url: "https://docs.composio.dev/toolkits/notion",
    },
    ReadEntry {
        action: "NOTION_FETCH_ROW",
        connector: "notion",
        doc_url: "https://docs.composio.dev/toolkits/notion",
    },
    ReadEntry {
        action: "NOTION_FETCH_DATABASE",
        connector: "notion",
        doc_url: "https://docs.composio.dev/toolkits/notion",
    },
    ReadEntry {
        action: "NOTION_QUERY_DATABASE",
        connector: "notion",
        doc_url: "https://docs.composio.dev/toolkits/notion",
    },
    ReadEntry {
        action: "NOTION_RETRIEVE_DATABASE_PROPERTY",
        connector: "notion",
        doc_url: "https://docs.composio.dev/toolkits/notion",
    },
    ReadEntry {
        action: "NOTION_LIST_USERS",
        connector: "notion",
        doc_url: "https://docs.composio.dev/toolkits/notion",
    },
    ReadEntry {
        action: "NOTION_GET_ABOUT_USER",
        connector: "notion",
        doc_url: "https://docs.composio.dev/toolkits/notion",
    },
];

/// Actions known to return signed download links or sensitive artifacts, refused by name
/// until moved to `FILE_READS` (design 7.2 and 7.9).
pub const HELD: &[HeldEntry] = &[HeldEntry {
    action: "GMAIL_GET_ATTACHMENT",
    connector: "gmail",
    reason: "returns a download link that is held until server-side file saving is enabled",
    doc_url: "https://docs.composio.dev/toolkits/gmail",
}];

/// Per-connector reviewed read used after sign-in to confirm which account signed in
/// (design 7.5).
///
/// Confirmed against Context7 (`/websites/composio_dev`):
/// - `gmail`: `GMAIL_GET_PROFILE` (`user_id: "me"`) returns the mailbox profile with
///   `emailAddress` (https://docs.composio.dev/toolkits/gmail,
///   https://docs.composio.dev/examples/restrict-gmail-domain).
/// - `googlecalendar`: `GOOGLECALENDAR_GET_CURRENT_USER` identifies the connected Google
///   Calendar user from the primary calendar resource, returning account identifier, email
///   when available, and primary calendar ID (https://docs.composio.dev/toolkits/googlecalendar;
///   exact nested JSON key names are not enumerated in the APIDOC table).
pub const IDENTITY_READS: &[IdentityRead] = &[
    IdentityRead {
        connector: "gmail",
        action: "GMAIL_GET_PROFILE",
        address_fields: &["emailAddress", "email_address", "email"],
        default_input: r#"{"user_id":"me"}"#,
        doc_url: "https://docs.composio.dev/toolkits/gmail",
    },
    IdentityRead {
        connector: "googlecalendar",
        action: "GOOGLECALENDAR_GET_CURRENT_USER",
        address_fields: &["email", "id"],
        default_input: r#"{}"#,
        doc_url: "https://docs.composio.dev/toolkits/googlecalendar",
    },
];

/// Featured connectors shown first in the Connectors catalog when no query is active.
pub const FEATURED_CONNECTORS: &[&str] = &[
    "gmail",
    "googlecalendar",
    "slack",
    "googledrive",
    "github",
    "linear",
    "notion",
];

/// Provider meta actions (remote code, proxy, multi-execute, connection management) that
/// must never be callable through `callConnector` (design 7.2).
///
/// Documented at `https://docs.composio.dev/toolkits/meta-tools` and
/// `https://docs.composio.dev/docs/composio-connect`.
pub const META_ACTIONS: &[&str] = &[
    "COMPOSIO_SEARCH_TOOLS",
    "COMPOSIO_GET_TOOL_SCHEMAS",
    "COMPOSIO_MANAGE_CONNECTIONS",
    "COMPOSIO_WAIT_FOR_CONNECTIONS",
    "COMPOSIO_MULTI_EXECUTE_TOOL",
    "COMPOSIO_PROXY_EXECUTE",
    "COMPOSIO_REMOTE_WORKBENCH",
    "COMPOSIO_REMOTE_BASH_TOOL",
];

/// Returns the reviewed-read entry for `action`, if listed.
#[must_use]
pub fn find_reviewed_read(action: &str) -> Option<&'static ReadEntry> {
    let normalized = action.trim();
    READS
        .iter()
        .find(|entry| entry.action.eq_ignore_ascii_case(normalized))
}

/// Returns the held-action entry for `action`, if listed.
#[must_use]
pub fn find_held_action(action: &str) -> Option<&'static HeldEntry> {
    let normalized = action.trim();
    HELD.iter()
        .find(|entry| entry.action.eq_ignore_ascii_case(normalized))
}

/// Returns the identity-read entry for `connector`, if listed.
#[must_use]
pub fn find_identity_read(connector: &str) -> Option<&'static IdentityRead> {
    let normalized = connector.trim();
    IDENTITY_READS
        .iter()
        .find(|entry| entry.connector.eq_ignore_ascii_case(normalized))
}

/// True when `action` is a provider meta action that must be refused by name.
#[must_use]
pub fn is_meta_action(action: &str) -> bool {
    let normalized = action.trim();
    META_ACTIONS
        .iter()
        .any(|meta| meta.eq_ignore_ascii_case(normalized))
        || normalized
            .get(..9)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("COMPOSIO_"))
}

/// Returns the featured sort rank of a connector slug, if featured.
#[must_use]
pub fn featured_rank(connector: &str) -> Option<usize> {
    FEATURED_CONNECTORS
        .iter()
        .position(|slug| slug.eq_ignore_ascii_case(connector))
}

/// Returns the canonical display name for a featured connector slug, used as an offline fallback
/// when audit rows are emitted before the provider catalog has been fetched.
#[must_use]
pub fn featured_connector_name(connector: &str) -> Option<&'static str> {
    match connector.trim().to_ascii_lowercase().as_str() {
        "gmail" => Some("Gmail"),
        "googlecalendar" => Some("Google Calendar"),
        "slack" => Some("Slack"),
        "googledrive" => Some("Google Drive"),
        "github" => Some("GitHub"),
        "linear" => Some("Linear"),
        "notion" => Some("Notion"),
        _ => None,
    }
}

/// Classifies an action into one of the three classes of design 7.2:
///
/// - **Reviewed read**: listed in [`READS`] AND no create/update/destructive hint.
/// - **Unreviewed read**: not on [`READS`], provider hints `readOnlyHint` AND no change hint.
/// - **Change**: everything else, including missing hints, contradictory hints, or a listed
///   read carrying any change hint.
#[must_use]
pub fn classify_action(action: &str, hints: &ActionHints) -> ActionClass {
    if hints.has_change_hint() {
        return ActionClass::Change;
    }
    if find_reviewed_read(action).is_some() {
        return ActionClass::ReviewedRead;
    }
    if hints.read_only {
        return ActionClass::UnreviewedRead;
    }
    ActionClass::Change
}

/// Verifies that every entry in `reads`, `held`, and `identity_reads` carries a non-empty
/// `https://` documentation link and that every identity read is also listed in `reads`.
pub fn validate_documentation_links(
    reads: &[ReadEntry],
    held: &[HeldEntry],
    identity_reads: &[IdentityRead],
) -> Result<(), String> {
    let is_valid_doc_url = |url: &str| {
        url.starts_with("https://")
            && url::Url::parse(url)
                .ok()
                .is_some_and(|parsed| parsed.scheme() == "https" && parsed.host_str().is_some())
    };

    for entry in reads {
        if !is_valid_doc_url(entry.doc_url) {
            return Err(format!(
                "missing or invalid doc link on READS entry {}",
                entry.action
            ));
        }
    }
    for entry in held {
        if !is_valid_doc_url(entry.doc_url) {
            return Err(format!(
                "missing or invalid doc link on HELD entry {}",
                entry.action
            ));
        }
    }
    for entry in identity_reads {
        if !is_valid_doc_url(entry.doc_url) {
            return Err(format!(
                "missing or invalid doc link on IDENTITY_READS entry {}",
                entry.action
            ));
        }
        if !reads
            .iter()
            .any(|read| read.action.eq_ignore_ascii_case(entry.action))
        {
            return Err(format!(
                "identity read {} must also be listed in READS",
                entry.action
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn all_reviewed_and_identity_entries_have_documentation_links() {
        assert_eq!(
            validate_documentation_links(READS, HELD, IDENTITY_READS),
            Ok(())
        );

        let mut seen = HashSet::new();
        for entry in READS {
            assert!(
                seen.insert(entry.action.to_ascii_uppercase()),
                "duplicate READS entry {}",
                entry.action
            );
            assert!(
                find_held_action(entry.action).is_none(),
                "action {} cannot appear in both READS and HELD",
                entry.action
            );
            assert!(
                !is_meta_action(entry.action),
                "meta action {} must never appear in READS",
                entry.action
            );
        }

        // Every featured connector has at least one documented read action.
        for featured in FEATURED_CONNECTORS {
            assert!(
                READS
                    .iter()
                    .any(|entry| entry.connector.eq_ignore_ascii_case(featured)),
                "featured connector {featured} has no documented READS entry"
            );
        }
    }

    #[test]
    fn validator_fails_on_entry_without_source_link() {
        let missing_read = [ReadEntry {
            action: "GMAIL_FETCH_EMAILS",
            connector: "gmail",
            doc_url: "",
        }];
        assert!(validate_documentation_links(&missing_read, &[], &[]).is_err());

        let non_https_read = [ReadEntry {
            action: "GMAIL_FETCH_EMAILS",
            connector: "gmail",
            doc_url: "http://docs.composio.dev/toolkits/gmail",
        }];
        assert!(validate_documentation_links(&non_https_read, &[], &[]).is_err());

        let missing_identity = [IdentityRead {
            connector: "gmail",
            action: "GMAIL_GET_PROFILE",
            address_fields: &["emailAddress"],
            default_input: r#"{"user_id":"me"}"#,
            doc_url: "",
        }];
        assert!(validate_documentation_links(READS, HELD, &missing_identity).is_err());
    }

    #[test]
    fn classification_matrix_matches_design_7_2() {
        let none = ActionHints::default();
        let read_only = ActionHints {
            read_only: true,
            ..Default::default()
        };
        let destructive = ActionHints {
            destructive: true,
            ..Default::default()
        };
        let contradictory = ActionHints {
            read_only: true,
            destructive: true,
            ..Default::default()
        };
        let create = ActionHints {
            create: true,
            ..Default::default()
        };
        let update = ActionHints {
            update: true,
            ..Default::default()
        };

        assert_eq!(
            classify_action("GMAIL_FETCH_EMAILS", &none),
            ActionClass::ReviewedRead
        );
        assert_eq!(
            classify_action("GMAIL_FETCH_EMAILS", &read_only),
            ActionClass::ReviewedRead
        );
        // A listed read carrying a destructive, create, or update hint becomes a Change.
        assert_eq!(
            classify_action("GMAIL_FETCH_EMAILS", &destructive),
            ActionClass::Change
        );
        assert_eq!(
            classify_action("GMAIL_FETCH_EMAILS", &contradictory),
            ActionClass::Change
        );
        assert_eq!(
            classify_action("GMAIL_FETCH_EMAILS", &create),
            ActionClass::Change
        );
        assert_eq!(
            classify_action("GMAIL_FETCH_EMAILS", &update),
            ActionClass::Change
        );

        // Unlisted actions.
        assert_eq!(
            classify_action("SLACK_LIST_MESSAGES", &read_only),
            ActionClass::UnreviewedRead
        );
        assert_eq!(
            classify_action("SLACK_LIST_MESSAGES", &none),
            ActionClass::Change
        );
        assert_eq!(
            classify_action("SLACK_LIST_MESSAGES", &contradictory),
            ActionClass::Change
        );
    }

    #[test]
    fn meta_and_held_actions_are_recognized() {
        assert!(find_held_action("GMAIL_GET_ATTACHMENT").is_some());
        assert!(is_meta_action("COMPOSIO_MULTI_EXECUTE_TOOL"));
        assert!(is_meta_action("COMPOSIO_REMOTE_WORKBENCH"));
        assert!(is_meta_action("COMPOSIO_PROXY_EXECUTE"));
        assert!(is_meta_action("COMPOSIO_MANAGE_CONNECTIONS"));
        assert!(is_meta_action("COMPOSIO_FUTURE_META_ACTION"));
        assert!(!is_meta_action("GMAIL_FETCH_EMAILS"));
    }
}
