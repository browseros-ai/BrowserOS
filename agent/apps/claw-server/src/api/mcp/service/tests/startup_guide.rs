//! Check the guide selected by application startup before any agent integrations run.

use crate::{
    AppState,
    config::{Behavior, Config, ConfigEnv, ServerMode},
};
use std::{fs, sync::Arc};

#[tokio::test]
async fn only_hosted_startup_loads_the_catalog_guide() -> anyhow::Result<()> {
    let guide = "---\nname: browseros-neo\ndescription: Test guide\n---\nHosted catalog\n";
    for mode in [ServerMode::Desktop, ServerMode::Hosted] {
        let root = tempfile::tempdir()?;
        let sidecar = root.path().join("sidecar.json");
        fs::write(&sidecar, "{}")?;
        let env = ConfigEnv::with_vars(Default::default(), root.path().to_owned());
        let config = Config {
            mode,
            behavior: Behavior::defaults(mode),
            ..Config::load_with_env(sidecar, &env)?
        };
        let resources = config.resources_dir.join("skills/browserclaw");
        fs::create_dir_all(&resources)?;
        fs::write(resources.join("SKILL.catalog.md"), guide)?;
        let state = AppState::new_with_home(Arc::new(config), root.path().to_owned()).await?;
        let managed = state
            .harness
            .startup_guide()
            .ok_or_else(|| anyhow::anyhow!("missing startup guide"))?;
        if mode.is_hosted() {
            assert_eq!(managed, guide);
        } else {
            assert!(managed.contains("neo.createTask"));
            assert!(!managed.contains("Hosted catalog"));
        }
    }
    Ok(())
}
