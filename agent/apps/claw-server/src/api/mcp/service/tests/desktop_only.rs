//! Discovery and stale calls on a desktop with no running browser.
use super::*;
use crate::config::{BEHAVIOR_FILE_ENV, Config, ConfigEnv};

async fn desktop(
    value: &str,
    settings: &str,
) -> anyhow::Result<(tempfile::TempDir, ClawMcpService)> {
    let root = tempfile::tempdir()?;
    let file = root.path().join("behavior.toml");
    std::fs::write(&file, settings)?;
    let sidecar = root.path().join("sidecar.json");
    std::fs::write(&sidecar, "{}")?;
    let env = ConfigEnv::with_vars(
        [
            ("CLAW_PLAYWRIGHT_RUN".into(), value.into()),
            (
                BEHAVIOR_FILE_ENV.into(),
                file.to_string_lossy().into_owned(),
            ),
        ]
        .into(),
        root.path().to_owned(),
    );
    let config = Config::load_with_env(sidecar, &env)?;
    let state = AppState::new_with_home(Arc::new(config), root.path().to_owned()).await?;
    Ok((root, ClawMcpService::new(state)))
}

#[tokio::test]
async fn leftover_variable_never_changes_desktop_discovery() -> anyhow::Result<()> {
    for value in ["0", "1", "nonsense", ""] {
        let (_root, service) = desktop(value, "").await?;
        assert!(service.catalog.is_empty());
        for modern in [false, true] {
            assert_eq!(tool_names(&service, modern), ["run"]);
        }
    }
    Ok(())
}

#[tokio::test]
async fn behavior_file_cannot_disable_playwright_run() -> anyhow::Result<()> {
    let (_root, service) = desktop("0", "[run]\nplaywright_run = false").await?;
    assert_eq!(
        service.state.config.behavior_ignored[0].key,
        "run.playwright_run"
    );
    assert_eq!(tool_names(&service, true), ["run"]);
    Ok(())
}

#[tokio::test]
async fn every_cached_tool_gets_its_hint_without_starting_a_session() -> anyhow::Result<()> {
    let inventory: serde_json::Map<String, Value> = serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/desktop-actions.json"
    ))?;
    let ledger: Value = serde_json::from_str(include_str!(
        "../../../../../../../resources/skills/browserclaw/run-coverage.json"
    ))?;
    let (_root, service) = desktop("0", "").await?;
    let (_client, transport) = tokio::io::duplex(4096);
    let running = rmcp::service::serve_directly(service, transport, None);
    let mut checked = 0;
    for name in inventory.keys().filter(|name| *name != "run") {
        let service = running.service();
        assert!(service.get_tool(name).is_none());
        let context = RequestContext::new(
            rmcp::model::RequestId::Number(checked),
            running.peer().clone(),
        );
        let response = service
            .call_tool(CallToolRequestParams::new(name.clone()), context)
            .await?;
        let CallToolResponse::Complete(reply) = response else {
            anyhow::bail!("expected a refusal for {name}");
        };
        let example = ledger[name][0]["example"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing {name}"))?;
        assert_eq!(reply.is_error, Some(true), "{name}");
        assert!(text_of(&reply).contains(example), "{name}: {reply:?}");
        assert_eq!(service.state.sessions.count().await, 0, "{name}");
        checked += 1;
    }
    assert_eq!(checked, 29);
    running.cancel().await?;
    Ok(())
}
