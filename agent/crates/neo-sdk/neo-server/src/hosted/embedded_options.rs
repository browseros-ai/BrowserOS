//! Explicit launch facts for the SDK's own script executor.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use super::{HostMethod, HostedError};
use crate::config::{AppConfig, LaunchConfig};
use browseros_core::capture_holds::CaptureHolds;

/// A listener-free host supplies its own paths, browser identity and provider configuration.
/// No process settings, signal handlers or logging subscribers are installed by the engine.
#[derive(Default)]
pub struct EmbeddedOptions {
    /// Omit values, page text and output files regardless of saved trace preferences.
    /// Use `EmbeddedEngine::run_with_outputs` to receive large results in memory.
    pub metadata_only: bool,
    /// Document holds shared with the host's preview camera.
    pub native_holds: Arc<CaptureHolds>,
    /// Extra methods for runs with an authenticated host callback.
    pub host_methods: Vec<HostMethod>,
    /// Absolute path to the private directory for the trace, task book and run outputs.
    pub state_dir: PathBuf,
    /// Browser resources directory.
    pub resources_dir: PathBuf,
    /// The browser's execution directory, for protecting its profile.
    pub execution_dir: Option<PathBuf>,
    /// Native version used for capability checks.
    pub browseros_version: Option<String>,
    /// Draw and yield a working overlay for page input. Disabled by default.
    pub working_overlay: Option<Arc<dyn super::WorkingOverlay>>,
    /// Allow the script CDP method.
    pub script_cdp: bool,
    /// Default file read root.
    pub downloads_dir: Option<PathBuf>,
    /// Protected profile path. Takes precedence over discovery from `execution_dir`.
    pub profile_dir: Option<PathBuf>,
    /// Provider key file paths and overrides, keyed by the CAPTCHA and Jev config names.
    pub providers: BTreeMap<String, String>,
    /// Host overrides in the SDK settings format. Other saved preferences still apply.
    pub settings: serde_json::Value,
}

impl fmt::Debug for EmbeddedOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmbeddedOptions")
            .field("script_cdp", &self.script_cdp)
            .field("browseros_version", &self.browseros_version)
            .finish_non_exhaustive()
    }
}

impl EmbeddedOptions {
    pub(super) fn config(self, cdp_port: u16) -> Result<AppConfig, HostedError> {
        if !self.state_dir.is_absolute() {
            return Err(HostedError("state_dir must be absolute".to_owned()));
        }
        let launch = LaunchConfig {
            cdp_port,
            server_port: 0,
            resources_dir: self.resources_dir,
            execution_dir: self.execution_dir,
            browseros_version: self.browseros_version,
            script_cdp: self.script_cdp,
        };
        // Share the sidecar's provider validation and protection of key files, even
        // when their provider is off. No fallback to the embedding process's home.
        let lookup = |name: &str| match name {
            "BROWSERCLAW_DIR" => Some("/".to_owned()),
            name if name.starts_with("BROWSEROS_") || name.starts_with("NEO_JEV_") => {
                self.providers.get(name).cloned()
            }
            _ => None,
        };
        let mut config =
            AppConfig::from_lookup(launch, &lookup, &|| None).map_err(HostedError::from_error)?;
        config.env.state_dir = self.state_dir;
        config.env.profile_dir = self.profile_dir;
        config.env.downloads_dir = self.downloads_dir;
        Ok(config)
    }
}
