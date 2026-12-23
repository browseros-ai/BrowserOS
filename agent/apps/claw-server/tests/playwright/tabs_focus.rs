//! Run the policy example verbatim through the SDK with a synthetic browser.

use super::*;
use anyhow::Context;

#[tokio::test]
async fn focus_alternative_offers_the_background_page_for_review() -> anyhow::Result<()> {
    let ledger: Value = serde_json::from_str(include_str!(
        "../../../../resources/skills/browserclaw/run-coverage.json"
    ))?;
    let example = ledger["tabs"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["action"] == "focus"))
        .and_then(|row| row["example"].as_str())
        .context("missing tabs.focus example")?;
    let harness = DesktopHarness::start(world(), false).await?;
    let session = harness.connect("tabs-focus").await?;
    // A fresh session's default Page has no tab id until the first async operation.
    let page = run(&harness, &session, "await page.opener(); return page.tabId")
        .await?
        .as_i64()
        .context("missing tab id")?;
    assert_ne!(page, 101);
    let creates = harness.cdp.calls("Browser.createTab");
    assert_eq!(creates.len(), 1);
    assert_eq!(creates[0].params["background"], true);
    let mut changes = harness.state.help.subscribe();
    let review = async {
        changes.changed().await?;
        let id = SessionId::new(&session);
        let help = harness
            .state
            .help
            .get(&id)
            .await
            .context("no help request")?;
        assert_eq!(help.browser_tab_id(), Some(page));
        assert!(harness.state.help.resolve(&id, None).await);
        anyhow::Ok(help.request_id().to_owned())
    };
    let (reply, request_id) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::try_join!(run(&harness, &session, example), review)
    })
    .await??;
    assert_eq!(reply, json!({"status":"resolved", "requestId": request_id}));
    assert!(harness.cdp.calls("Browser.activateTab").is_empty());
    assert!(harness.cdp.calls("Target.activateTarget").is_empty());
    harness.shutdown().await;
    Ok(())
}
