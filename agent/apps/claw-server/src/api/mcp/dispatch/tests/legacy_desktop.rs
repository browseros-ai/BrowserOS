use crate::config::{Behavior, ServerMode};

// legacy-desktop-surface: The desktop catalog groups both direct and scripted tab creations.
#[tokio::test]
async fn desktop_catalog_respects_grouping_policy() -> anyhow::Result<()> {
    super::assert_grouping_policy(
        ServerMode::Desktop,
        Behavior {
            playwright_run: false,
            ..Behavior::defaults(ServerMode::Desktop)
        },
    )
    .await
}
