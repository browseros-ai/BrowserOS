use super::*;

#[tokio::test]
async fn run_groups_an_opened_page_with_an_empty_agent_catalog() -> anyhow::Result<()> {
    let mut fixture = Fixture::new(TabGrouping::Automatic).await?;
    Arc::get_mut(&mut fixture.service)
        .ok_or_else(|| anyhow::anyhow!("fixture already shared"))?
        .catalog = Arc::new(Vec::new());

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
