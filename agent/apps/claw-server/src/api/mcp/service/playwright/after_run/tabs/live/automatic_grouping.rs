use super::*;

#[tokio::test]
async fn run_groups_an_opened_page_with_an_empty_agent_catalog() -> anyhow::Result<()> {
    let fixture = Fixture::new(TabGrouping::Automatic).await?;
    assert!(fixture.service.catalog.is_empty());

    let host = fixture.host(None);
    host.tab_opened(TabId(101));
    finish(&host, &[101]).await?;

    assert_eq!(fixture.activity().await, [(101, 1)]);
    assert_eq!(
        fixture.writes(),
        [(
            "Browser.createTabGroup".into(),
            json!({"title": "codex/agile-alpaca", "tabIds": [101]})
        )]
    );
    Ok(())
}
