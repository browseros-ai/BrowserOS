//! Drive the desktop host callback against the real session and audit store, without CDP.

use super::super::{after_run::naming, run};
use super::*;
use crate::{
    api::mcp::{service::ClawMcpService, test_support},
    config::{Behavior, ServerMode, TabGrouping},
    db::audit_log::ListTasksQuery,
    ids::SessionId,
};

async fn fixture() -> anyhow::Result<(ClawMcpService, RunHost)> {
    let call = test_support::tool_call_with_behavior(
        "run",
        json!({}),
        ServerMode::Desktop,
        Behavior {
            playwright_run: true,
            tab_grouping: TabGrouping::Explicit,
            ..Behavior::default()
        },
    )
    .await?;
    let service = ClawMcpService::new(call.state);
    let started = service
        .ensure_session_started(SessionId::new("description"))
        .await?;
    let host = RunHost::new(
        service.page_actions(),
        &started,
        started.session.child_token(),
        None,
        crate::clock::now_epoch_ms(),
    );
    Ok((service, host))
}

fn method() -> anyhow::Result<&'static Method> {
    methods::by_name("neo.describeTask").ok_or_else(|| anyhow::anyhow!("missing host method"))
}

async fn describe(host: &RunHost, input: Value) -> anyhow::Result<()> {
    let value = host
        .handoff(method()?, input, &[], None, || Ok(()))
        .await
        .map_err(anyhow::Error::msg)?;
    assert_eq!(value, true);
    Ok(())
}

async fn name(host: &RunHost, label: &str) {
    naming::apply_name(
        &host.actions.state,
        &host.started,
        label.to_owned(),
        host.started.session.declare_sdk_name(),
        None,
    )
    .await;
}

#[tokio::test]
async fn declared_summary_wins_in_both_orders_and_is_searchable() -> anyhow::Result<()> {
    for name_first in [false, true] {
        let (service, host) = fixture().await?;
        let session = &host.started.session;
        let id = session.id().as_str();
        if name_first {
            name(&host, "compare-optics").await;
        }
        let old_label = session.label().await;
        describe(&host, json!({"summary": "Compare  sample@example.test https://example.test /sample/file\n telescope specifications"})).await?;
        assert_eq!(session.label().await, old_label);
        if !name_first {
            name(&host, "compare-optics").await;
        }
        describe(&host, json!({"category":"research"})).await?;
        describe(&host, json!({"summary":"https://example.test"})).await?;

        // Even a run that fails before entering the SDK leaves a parent dispatch.
        // Recompute must preserve the summary and keep its raw source out of replay.
        let result = run::call(
            &service,
            &host.started,
            serde_json::from_value(json!({
                "code": "await neo.describeTask({ summary: 'sample@example.test' })"
            }))?,
            CancellationToken::new(),
        )
        .await;
        assert_eq!(result.is_error, Some(true));
        let rows = service.state.cockpit.list(&Default::default()).await?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "compare-optics");
        assert_eq!(
            rows[0].task.task_summary.as_deref(),
            Some("Compare telescope specifications")
        );
        let audit = &service.state.audit_log;
        let task = audit
            .get_task(id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing task"))?;
        assert!(
            audit
                .local_run_source(id, task.dispatches[0].id)
                .await?
                .is_none()
        );
        let search = || {
            audit.list_tasks(ListTasksQuery {
                search: Some("telescope".into()),
                ..Default::default()
            })
        };
        let hits = search().await?;
        assert_eq!(hits.tasks.len(), 1);
        assert_eq!(hits.tasks[0].session_id, id);
        describe(&host, json!({"summary":"Check focal lengths"})).await?;
        assert!(search().await?.tasks.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn concurrent_name_and_description_keep_the_declared_summary() -> anyhow::Result<()> {
    let (service, host) = fixture().await?;
    let (_, saved) = tokio::join!(
        name(&host, "compare-optics"),
        describe(&host, json!({"summary":"Compare lenses"}))
    );
    saved?;
    let id = host.started.session.id().as_str();
    let task = service
        .state
        .audit_log
        .get_task_summary(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("missing task"))?;
    assert_eq!(task.task_summary.as_deref(), Some("Compare lenses"));
    Ok(())
}

#[tokio::test]
async fn malformed_and_stopped_descriptions_have_no_side_effects() -> anyhow::Result<()> {
    let (service, host) = fixture().await?;
    for input in [
        json!({"category":"unknown","summary":"should never land"}),
        json!({"category":""}),
        json!({"category": 4}),
        json!({"summary":false}),
        json!({"name":"not a rename"}),
        json!([]),
    ] {
        let refusal = host
            .handoff(method()?, input.clone(), &[], None, || {
                panic!("invalid input crossed the write barrier")
            })
            .await;
        let message = refusal
            .err()
            .ok_or_else(|| anyhow::anyhow!("accepted invalid input"))?;
        if input.get("category").is_some() {
            assert!(message.contains(&crate::analytics::events::TASK_CATEGORY_VALUES.join(", ")));
        }
    }
    let stopped = host
        .handoff(
            method()?,
            json!({"category":"research", "summary":"stopped"}),
            &[],
            None,
            || Err(AppError::forbidden("stopped")),
        )
        .await;
    assert_eq!(stopped, Err("stopped".to_owned()));
    assert!(host.started.session.try_mark_task_declared());
    let id = host.started.session.id().as_str();
    let task = service
        .state
        .audit_log
        .get_task_summary(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("missing task"))?;
    assert!(task.task_summary.is_none());
    Ok(())
}
