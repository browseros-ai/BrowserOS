//! A cached client can still call the former tool. Only run may reach the worker.

use super::*;

#[tokio::test]
async fn only_run_offers_pursue_and_a_cached_call_never_reaches_the_worker() -> anyhow::Result<()> {
    for ultrafast in [false, true] {
        for worker in [false, true] {
            let app = test_app_with_behavior(
                Setup {
                    ultrafast,
                    worker,
                    ..ULTRAFAST_DESKTOP
                },
                Behavior {
                    playwright_run: true,
                    ..Behavior::defaults(ServerMode::Desktop)
                },
            )
            .await?;
            let (session, instructions) = connect_reading_instructions(&app).await?;
            assert_eq!(listed(&app, &session).await?, ["run"]);
            assert_eq!(
                instructions.contains("neo.pursue"),
                ultrafast && worker,
                "{instructions}"
            );
            let body = call_pursue(&app, &session).await?;
            let reply = &body["result"];
            assert_eq!(reply["isError"], true, "{body}");
            assert!(
                reply["content"][0]["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("neo.pursue")),
                "{body}"
            );
            assert!(reply["structuredContent"].is_null(), "{body}");
            assert!(app.worker.requests().is_empty());
            assert_eq!(app.state.sessions.used_count().await, 0);
            assert!(
                app.state
                    .audit_log
                    .list_dispatches(Default::default())
                    .await?
                    .rows
                    .is_empty()
            );
        }
    }
    Ok(())
}
