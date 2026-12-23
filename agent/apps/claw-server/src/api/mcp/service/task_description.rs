//! Task descriptions share the same privacy boundary on both desktop tool surfaces.
//! Only a scrubbed summary can reach the search index or the category event.

use super::scrub_summary;
use crate::{
    AppState,
    analytics::{AnalyticsSink, events},
    error::AppResult,
    services::sessions::Session,
};
use serde_json::{Value, json};

pub(super) struct Description<'a> {
    category: Option<&'a str>,
    pub(super) summary: Option<String>,
}

impl<'a> Description<'a> {
    /// The catalog already advertises a schema. The SDK passes one arbitrary JS value,
    /// so reject bad fields before the write barrier or the one-shot analytics gate.
    pub(super) fn parse(input: &'a Value) -> Result<Self, String> {
        let Some(fields) = input.as_object() else {
            return Err("neo.describeTask expects { category?, summary? }".into());
        };
        if fields
            .keys()
            .any(|key| !matches!(key.as_str(), "category" | "summary"))
        {
            return Err("neo.describeTask accepts only category and summary".into());
        }
        if fields
            .get("summary")
            .is_some_and(|value| !value.is_string())
        {
            return Err("summary must be a string".into());
        }
        let description = Self::from_args(input);
        if fields.contains_key("category")
            && !description
                .category
                .is_some_and(|category| events::TASK_CATEGORY_VALUES.contains(&category))
        {
            return Err(format!(
                "Choose a task category from {}",
                events::TASK_CATEGORY_VALUES.join(", ")
            ));
        }
        Ok(description)
    }

    pub(super) fn from_args(args: &'a Value) -> Self {
        let field = |key: &str| {
            args.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        Self {
            category: field("category"),
            summary: field("summary").map(scrub_summary),
        }
    }

    fn capture(&self, analytics: &dyn AnalyticsSink, session: &Session) {
        let Some(category) = self.category else {
            return;
        };
        if !session.try_mark_task_declared() {
            return;
        }
        let mut properties = json!({
            "task_category": category,
            "client_name": session.client_name(),
        });
        if let Some(summary) = self.summary.as_deref().filter(|s| !s.is_empty()) {
            properties["task_summary"] = json!(summary);
        }
        analytics.capture(events::AGENT_SESSION_TASK_DECLARED, properties);
    }

    pub(super) async fn record(&self, state: &AppState, session: &Session) -> AppResult<()> {
        self.capture(state.analytics.as_ref(), session);
        if let Some(summary) = self.summary.as_deref().filter(|s| !s.is_empty()) {
            let mut declared = session.task_summary_declared.lock().await;
            state
                .audit_log
                .set_task_summary(session.id().as_str(), summary)
                .await?;
            *declared = true;
        }
        Ok(())
    }
}

/// A creation callback may arrive after the script has already described the task.
/// Keep the check and the write together even when different runs overlap.
pub(super) async fn store_fallback(
    state: &AppState,
    session: &Session,
    name: &str,
) -> AppResult<()> {
    let declared = session.task_summary_declared.lock().await;
    if !*declared {
        state
            .audit_log
            .set_task_summary(session.id().as_str(), name)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::mcp::{service::ClawMcpService, test_support},
        ids::SessionId,
        services::neo::methods,
    };

    struct Recorder(std::sync::Mutex<Vec<Value>>);

    impl AnalyticsSink for Recorder {
        fn capture(&self, event: events::EventDefinition, properties: Value) {
            assert_eq!(event.name(), events::AGENT_SESSION_TASK_DECLARED.name());
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(properties);
        }
    }

    #[tokio::test]
    async fn first_category_includes_only_its_own_scrubbed_summary() -> anyhow::Result<()> {
        let call = test_support::tool_call("run", json!({})).await?;
        let session = &call
            .identity
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("missing identity"))?
            .session;
        let events = Recorder(Default::default());
        for input in [
            json!({"summary": "Earlier local text"}),
            json!({"category": "research", "summary": "Compare sample@example.test https://example.test /sample/file charts"}),
            json!({"category": "other", "summary": "Later local text"}),
        ] {
            Description::parse(&input)
                .map_err(anyhow::Error::msg)?
                .capture(&events, session);
        }
        assert_eq!(
            events
                .0
                .into_inner()
                .map_err(|_| anyhow::anyhow!("recorder poisoned"))?,
            [json!({
                "task_category": "research",
                "client_name": "Codex",
                "task_summary": "Compare charts",
            })]
        );
        Ok(())
    }

    #[test]
    fn discovery_and_validation_agree_on_categories_and_summary_limit() -> anyhow::Result<()> {
        let method = methods::by_name("neo.describeTask")
            .ok_or_else(|| anyhow::anyhow!("method missing"))?;
        assert!(method.writes && method.gate.is_none());
        assert!(method.description.contains("the summary powers audit search and is also recorded for analytics, and the category is used for anonymous aggregate analytics."));
        for category in events::TASK_CATEGORY_VALUES {
            assert!(method.description.contains(category));
            assert!(Description::parse(&json!({ "category": category })).is_ok());
        }
        let limit = super::super::SUMMARY_MAX_LEN;
        assert!(method.description.contains(&format!("{limit} characters")));
        let input = json!({"summary": "é".repeat(limit + 1)});
        let description = Description::parse(&input).map_err(anyhow::Error::msg)?;
        assert_eq!(description.summary, Some("é".repeat(limit)));
        Ok(())
    }

    // legacy-desktop-surface: the catalog rename dispatch persists its own sanitized arguments.
    #[tokio::test]
    async fn catalog_rename_keeps_its_label_and_scrubbed_audit_args() -> anyhow::Result<()> {
        let call = test_support::tool_call("run", json!({})).await?;
        let service = ClawMcpService::new(call.state);
        assert!(service.playwright.is_none());
        let started = service
            .ensure_session_started(SessionId::new("catalog"))
            .await?;
        let args = json!({"name":"Study charts","summary":"Compare sample@example.test https://example.test /sample/file charts"});
        let reply = service.call_name_session(&started, &args).await;
        assert_ne!(reply.is_error, Some(true));
        assert_eq!(started.session.label().await, "study-charts");
        let id = started.session.id().as_str();
        service.state.audit_worker.flush_session(id).await?;
        let task = service
            .state
            .audit_log
            .get_task(id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing task"))?;
        assert_eq!(task.summary.task_summary.as_deref(), Some("Compare charts"));
        let args: Value =
            serde_json::from_str(task.dispatches[0].args_json.as_deref().unwrap_or_default())?;
        assert_eq!(
            args,
            json!({"name":"Study charts", "summary":"Compare charts"})
        );
        Ok(())
    }
}
