//! A private desktop contract server with a signed test plan. Keep the test
//! gateway and its signing key out of the desktop executable.

#[path = "../tests/support/fake_gateway.rs"]
mod fake_gateway;

use std::{path::PathBuf, sync::Arc};

use clap::Parser;
use claw_server::{
    AppState, build_router,
    config::Config,
    services::{billing::Secret, decisions::Decisions, neo::EngineLaunch},
};
use fake_gateway::{FakeGateway, KEY};

#[derive(Parser)]
struct Fixture {
    #[arg(long)]
    config: PathBuf,
    #[arg(long)]
    worker_port: u16,
    // legacy-desktop-surface: explicitly opt into the catalog for paired shop cases.
    #[arg(long)]
    catalog: bool,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let fixture = Fixture::parse();
    let root = fixture
        .config
        .parent()
        .ok_or_else(|| anyhow::anyhow!("missing contract root"))?;
    let mut config = Config::load(&fixture.config)?;
    anyhow::ensure!(!config.mode.is_hosted());
    // legacy-desktop-surface: use the contract server's ordinary catalog path.
    if fixture.catalog {
        config.behavior.playwright_run = false;
    } else {
        anyhow::ensure!(config.serves_playwright_run());
    }
    let config = Arc::new(config);
    browseros_core::page_js::set_isolated_world_enabled(config.behavior.isolated_world);
    browseros_core::overlay::set_enabled(config.behavior.working_overlay);
    anyhow::ensure!(config.browserclaw_dir == root.join("browserclaw"));
    // Refuse to open any existing state, even when invoked outside the suite.
    tokio::fs::create_dir(&config.browserclaw_dir).await?;
    let gateway = FakeGateway::start().await?;
    gateway.set_plan(Some(FakeGateway::active_plan()));
    let mut state = AppState::new_with_home_and_billing(
        config.clone(),
        root.join("home"),
        Some(gateway.config()?),
    )
    .await?;
    state.decisions = Arc::new(Decisions::new(Some(
        format!("http://127.0.0.1:{}/", fixture.worker_port).parse()?,
    )));
    state
        .billing
        .activate(Secret::new(KEY.to_owned()), None)
        .await
        .map_err(|error| anyhow::anyhow!("activating test plan: {error:?}"))?;
    state.sync_ultrafast_with_plan().await;
    state.browser.connect_once_for_testing().await?;
    state
        .start_neo(EngineLaunch::from_config(&config, &fixture.config))
        .await;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", config.server_port)).await?;
    axum::serve(listener, build_router(state)).await?;
    Ok(())
}
