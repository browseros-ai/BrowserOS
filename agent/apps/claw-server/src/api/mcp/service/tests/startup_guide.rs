//! Check the guide selected by application startup before any agent integrations run.

use crate::{
    AppState,
    config::{Config, ConfigEnv},
};
use std::{fs, sync::Arc};

#[tokio::test]
async fn startup_installs_the_playwright_guide_even_with_old_resources() -> anyhow::Result<()> {
    let guide = "---\nname: browseros-neo\ndescription: Test guide\n---\nLegacy catalog\n";
    let root = tempfile::tempdir()?;
    let sidecar = root.path().join("sidecar.json");
    fs::write(&sidecar, "{}")?;
    let env = ConfigEnv::with_vars(Default::default(), root.path().to_owned());
    let config = Config::load_with_env(sidecar, &env)?;
    let resources = config.resources_dir.join("skills/browserclaw");
    fs::create_dir_all(&resources)?;
    fs::write(resources.join("SKILL.catalog.md"), guide)?;
    let state = AppState::new_with_home(Arc::new(config), root.path().to_owned()).await?;
    let managed = state
        .harness
        .startup_guide()
        .ok_or_else(|| anyhow::anyhow!("missing startup guide"))?;
    assert!(managed.contains("neo.createTask"));
    assert!(!managed.contains("Legacy catalog"));
    Ok(())
}
