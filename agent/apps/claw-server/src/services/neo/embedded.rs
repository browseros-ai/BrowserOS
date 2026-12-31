//! Desktop policy and launch facts for the listener-free SDK.

use std::{env, path::Path};

use neo_captcha::config::{
    CAPSOLVER_KEY_FILE_ENV, CAPSOLVER_URL_ENV, PAID_TASK_LIMIT_ENV, TEST_FORCE_METHOD_ENV,
    TWOCAPTCHA_KEY_FILE_ENV, TWOCAPTCHA_URL_ENV,
};
use neo_server::hosted::{EmbeddedEngine, EmbeddedOptions};
use serde_json::{Value, json};

use super::EngineLaunch;

pub(super) async fn start(
    launch: EngineLaunch,
    overlay: std::sync::Arc<dyn neo_server::hosted::WorkingOverlay>,
    native_holds: std::sync::Arc<browseros_core::capture_holds::CaptureHolds>,
) -> anyhow::Result<EmbeddedEngine> {
    let original: Value = serde_json::from_slice(&tokio::fs::read(&launch.config_path).await?)?;
    let root = launch.config_path.parent().unwrap_or_else(|| Path::new(""));
    let execution_dir = original["directories"]["execution"]
        .as_str()
        .filter(|path| !path.is_empty())
        .map(|path| std::path::absolute(root.join(path)))
        .transpose()?;
    let providers = [
        CAPSOLVER_KEY_FILE_ENV,
        CAPSOLVER_URL_ENV,
        TWOCAPTCHA_KEY_FILE_ENV,
        TWOCAPTCHA_URL_ENV,
        PAID_TASK_LIMIT_ENV,
        TEST_FORCE_METHOD_ENV,
        "NEO_JEV_ENABLED",
        "NEO_JEV_KEY_FILE",
        "NEO_JEV_URL",
        "NEO_JEV_MODEL",
    ]
    .into_iter()
    .filter_map(|key| env::var(key).ok().map(|value| (key.to_owned(), value)))
    .collect();
    let options = EmbeddedOptions {
        metadata_only: true,
        native_holds,
        state_dir: std::path::absolute(launch.state_dir)?,
        resources_dir: std::path::absolute(launch.resources_dir)?,
        execution_dir,
        browseros_version: launch
            .capabilities
            .browseros_version()
            .map(|v| v.to_string()),
        working_overlay: Some(overlay),
        script_cdp: false,
        host_methods: super::methods::METHODS
            .iter()
            .map(|method| neo_server::hosted::HostMethod {
                name: method.name,
                writes: method.writes,
                args: match method.gate {
                    Some(super::methods::Gate::Native(feature))
                        if !launch.capabilities.supports(feature) =>
                    {
                        neo_server::hosted::HostArgs::Unavailable
                    }
                    _ => method.handler.args(),
                },
            })
            .chain([neo_server::hosted::HostMethod {
                name: super::methods::BEGIN_READ_ONLY,
                writes: false,
                args: neo_server::hosted::HostArgs::Value,
            }])
            .collect(),
        profile_dir: env::var("CLAW_PROFILE_DIR")
            .ok()
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(Into::into),
        downloads_dir: launch
            .downloads_dir
            .or_else(|| env::home_dir().map(|home| home.join("Downloads"))),
        providers,
        // The task selects the session's default page. Browser scope preserves explicit
        // access to other tabs with the desktop ownership advisory; the opt-in task scope
        // fences scripts to their own tabs with `page_not_in_task`.
        settings: json!({
            "tabs": {"scope": launch.tab_scope.as_str(), "idleCloseSeconds": 86400},
            "trace": {"screenshots": "perOperation"},
            "input": {"cursor": "on"}
        }),
    };
    Ok(EmbeddedEngine::start(launch.cdp_port, options).await?)
}
