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

/// Documented read-only actions confirmed via Context7 (`/websites/composio_dev`).
pub const READS: &[ReadEntry] = &[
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
        action: "GMAIL_GET_PROFILE",
        connector: "gmail",
        doc_url: "https://docs.composio.dev/toolkits/gmail",
    },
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
/// (design 7.5). Entries are declared here and confirmed against docs in ticket 07.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_reviewed_and_identity_entries_have_documentation_links() {
        for entry in READS {
            assert!(
                entry.doc_url.starts_with("https://"),
                "missing doc link on READS entry {}",
                entry.action
            );
        }
        for entry in HELD {
            assert!(
                entry.doc_url.starts_with("https://"),
                "missing doc link on HELD entry {}",
                entry.action
            );
        }
        for entry in IDENTITY_READS {
            assert!(
                entry.doc_url.starts_with("https://"),
                "missing doc link on IDENTITY_READS entry {}",
                entry.action
            );
            assert!(
                find_reviewed_read(entry.action).is_some(),
                "identity read {} must also be listed in READS",
                entry.action
            );
        }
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
