//! One text line on each browser tool result naming the profile, session, tab group and
//! window that produced it, and when. Only `tabs list` carried this before, so two agents
//! that saw different auth states on the same site could not tell which browser or moment
//! each observation came from.

use rmcp::model::{CallToolResult, ContentBlock};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StampProfile {
    pub name: String,
    pub directory: String,
    /// The task selected this profile with `browser_target`; otherwise it fell back to Default.
    pub bound: bool,
}

/// What a stamp names, gathered from the call's captured scope and its session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Stamp {
    /// `None` on a browser without profile targeting, where every call shares one profile.
    pub profile: Option<StampProfile>,
    pub session: String,
    pub tab_group: Option<String>,
    pub window: Option<String>,
    pub observed_at: OffsetDateTime,
}

pub(super) fn line(stamp: &Stamp) -> String {
    let mut parts = Vec::new();
    if let Some(profile) = &stamp.profile {
        let target = if profile.bound {
            "bound"
        } else {
            "default, no browser_target set"
        };
        parts.push(format!(
            "profile \"{}\" (directory \"{}\", {target})",
            profile.name, profile.directory
        ));
    }
    parts.push(format!("session \"{}\"", stamp.session));
    if let Some(group) = &stamp.tab_group {
        parts.push(format!("tab group {group}"));
    }
    if let Some(window) = &stamp.window {
        parts.push(format!("window {window}"));
    }
    parts.push(format!("observed {}", rfc3339_seconds(stamp.observed_at)));
    format!("[neo context: {}]", parts.join(" · "))
}

/// Placed right after the result's first block, so a client reading the lead block sees the
/// tool's own output unchanged and trailing hints keep their position at the end.
pub(super) fn insert(result: &mut CallToolResult, line: String) {
    let at = result.content.len().min(1);
    result.content.insert(at, ContentBlock::text(line));
}

/// Appends the stamp for replies whose structured content names content positions, such as
/// a desktop run that returns `[image at content[N]]`.
pub(super) fn push(result: &mut CallToolResult, line: String) {
    result.content.push(ContentBlock::text(line));
}

fn rfc3339_seconds(at: OffsetDateTime) -> String {
    let at = at.replace_nanosecond(0).unwrap_or(at);
    at.format(&Rfc3339)
        .unwrap_or_else(|_| at.unix_timestamp().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp() -> Stamp {
        Stamp {
            profile: Some(StampProfile {
                name: "Personal".to_string(),
                directory: "Profile 2".to_string(),
                bound: false,
            }),
            session: "claude/brave-otter".to_string(),
            tab_group: Some("12".to_string()),
            window: Some("3".to_string()),
            observed_at: OffsetDateTime::from_unix_timestamp(1_797_312_000)
                .unwrap_or(OffsetDateTime::UNIX_EPOCH)
                .replace_nanosecond(250_000_000)
                .unwrap_or(OffsetDateTime::UNIX_EPOCH),
        }
    }

    fn texts(result: &CallToolResult) -> Vec<String> {
        result
            .content
            .iter()
            .filter_map(|block| block.as_text().map(|text| text.text.clone()))
            .collect()
    }

    #[test]
    fn a_default_profile_call_names_its_fallback() {
        assert_eq!(
            line(&stamp()),
            "[neo context: profile \"Personal\" (directory \"Profile 2\", default, no browser_target set) · session \"claude/brave-otter\" · tab group 12 · window 3 · observed 2026-12-15T05:20:00Z]"
        );
    }

    #[test]
    fn a_bound_call_without_group_or_window_omits_them() {
        let stamp = Stamp {
            profile: Some(StampProfile {
                bound: true,
                ..stamp().profile.unwrap_or_else(|| unreachable!())
            }),
            tab_group: None,
            window: None,
            ..stamp()
        };
        assert_eq!(
            line(&stamp),
            "[neo context: profile \"Personal\" (directory \"Profile 2\", bound) · session \"claude/brave-otter\" · observed 2026-12-15T05:20:00Z]"
        );
    }

    #[test]
    fn a_browser_without_profiles_still_names_session_and_time() {
        let stamp = Stamp {
            profile: None,
            window: None,
            ..stamp()
        };
        assert_eq!(
            line(&stamp),
            "[neo context: session \"claude/brave-otter\" · tab group 12 · observed 2026-12-15T05:20:00Z]"
        );
    }

    #[test]
    fn the_stamp_follows_the_lead_block_and_leaves_the_tail_last() {
        let mut result = CallToolResult::success(vec![
            ContentBlock::text("opened page 1"),
            ContentBlock::text("Tip: last"),
        ]);
        insert(&mut result, "[neo context: x]".to_string());
        assert_eq!(
            texts(&result),
            ["opened page 1", "[neo context: x]", "Tip: last"]
        );
    }

    #[test]
    fn an_empty_result_gets_the_stamp_alone() {
        let mut result = CallToolResult::success(vec![]);
        insert(&mut result, "[neo context: x]".to_string());
        assert_eq!(texts(&result), ["[neo context: x]"]);
    }
}
