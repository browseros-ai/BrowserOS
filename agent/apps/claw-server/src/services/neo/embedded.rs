//! Desktop policy and launch facts for the listener-free SDK.

use std::{env, path::Path, time::Duration};

use neo_captcha::config::{
    CAPSOLVER_KEY_FILE_ENV, CAPSOLVER_URL_ENV, PAID_TASK_LIMIT_ENV, TEST_FORCE_METHOD_ENV,
    TWOCAPTCHA_KEY_FILE_ENV, TWOCAPTCHA_URL_ENV,
};
use neo_server::hosted::{EmbeddedEngine, EmbeddedOptions};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

use super::{EngineLaunch, RunOutcome, reply};

pub(super) async fn start(
    launch: EngineLaunch,
    overlay: std::sync::Arc<dyn neo_server::hosted::WorkingOverlay>,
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
        state_dir: std::path::absolute(launch.state_dir)?,
        resources_dir: std::path::absolute(launch.resources_dir)?,
        execution_dir,
        browseros_version: launch.browseros_version,
        working_overlay: Some(overlay),
        script_cdp: false,
        host_methods: super::methods::METHODS
            .iter()
            .map(|method| neo_server::hosted::HostMethod {
                name: method.name,
                writes: method.writes,
                args: method.handler.args(),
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
        downloads_dir: env::home_dir().map(|home| home.join("Downloads")),
        providers,
        // The task selects the session's default page. Browser scope preserves explicit
        // access to other tabs with the desktop ownership advisory.
        settings: json!({
            "tabs": {"scope": "browser", "idleCloseSeconds": 86400},
            "trace": {"screenshots": "off"},
            "input": {"cursor": "on"}
        }),
    };
    Ok(EmbeddedEngine::start(launch.cdp_port, options).await?)
}

/// Present large images only when every marker in this run resolves within the budget.
/// Failure leaves the SDK's original markers and the inline-image indices intact.
pub(super) async fn hydrate(engine: &EmbeddedEngine, outcome: &mut RunOutcome) {
    const MAX_BLOB_BYTES: u64 = 16 * 1024 * 1024;
    let Some(requests) = reply::blob_requests(&outcome.reply) else {
        return;
    };
    if requests.is_empty() {
        return;
    }
    let fetch = async {
        let run = outcome.run_id.parse().ok()?;
        let mut remaining = MAX_BLOB_BYTES;
        let mut blobs = std::collections::BTreeMap::new();
        for (id, size) in requests {
            remaining = remaining.checked_sub(size)?;
            let blob = engine.blob(run, id.parse().ok()?).await.ok()??;
            if blob.size != size {
                return None;
            }
            let mut bytes = vec![0; usize::try_from(size).ok()?];
            blob.file.take(size).read_exact(&mut bytes).await.ok()?;
            blobs.insert(id, bytes);
        }
        Some(blobs)
    };
    match tokio::time::timeout(Duration::from_millis(2500), fetch).await {
        Ok(Some(blobs)) => outcome.reply = reply::shape_with_blobs(outcome.reply.clone(), &blobs),
        _ => tracing::warn!("SDK blob presentation skipped"),
    }
}
