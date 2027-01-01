use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::{env, io};

use neo_http::{Settings, SettingsDefaults};
use neo_playwright::{FileAccess, ProtectedPath};

use neo_captcha::config::CaptchaConfig;
use neo_jev::{Jev, JevConfig};

use super::{EnvConfig, LaunchConfig, NeoHome};

/// Everything a process starts with, parsed once at the boundary (`main`) and trusted after.
#[derive(Clone, Debug)]
pub struct AppConfig {
    pub(crate) launch: LaunchConfig,
    pub(crate) env: EnvConfig,
    /// `neo.solveCaptcha`'s providers, from neo-captcha's own variables
    /// (`BROWSEROS_CAPSOLVER_API_KEY_FILE`, `BROWSEROS_2CAPTCHA_API_KEY_FILE` and their
    /// neighbors). The key files are read here, once, so the solver never touches the
    /// environment or the disk on a run. Its `Debug` redacts the keys.
    pub(crate) captcha: CaptchaConfig,
    /// Jev client configuration, enabled only when `NEO_JEV_ENABLED=1` and `NEO_JEV_KEY_FILE`
    /// holds a readable non-blank bearer. Preserves `key_file` so the `neo-jev` crate re-reads a
    /// rotated bearer once after a 401. Its `Debug` redacts the bearer.
    pub(crate) jev: Option<JevConfig>,
}

/// A config Neo cannot start with. `main` prints it on one line and exits 1, never 2, which
/// Chromium reads as "port in use".
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The launch file is missing or unreadable.
    #[error("reading {}: {source}", path.display())]
    Read {
        /// The `--config` path.
        path: PathBuf,
        /// Why it could not be read.
        source: io::Error,
    },
    /// The launch file is not the JSON Chromium writes.
    #[error("parsing {}: {source}", path.display())]
    Parse {
        /// The `--config` path.
        path: PathBuf,
        /// Where and why the JSON failed.
        source: serde_json::Error,
    },
    /// An env var has a value Neo cannot use.
    #[error("{name}: {why}")]
    Env {
        /// The variable.
        name: &'static str,
        /// What is wrong with its value.
        why: String,
    },
}

impl AppConfig {
    /// Reads Chromium's launch file at `path` and the process environment.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let lookup = |name: &str| env::var(name).ok();
        let launch = LaunchConfig::read(path)?;
        Self::from_lookup(launch, &lookup, &env::home_dir)
    }

    /// The single configuration path shared by normal sidecar startup and hosted startup.
    ///
    /// Parses environment variables, CAPTCHA keys, and Jev config (`NEO_JEV_ENABLED=1` plus a
    /// usable `NEO_JEV_KEY_FILE`) once through the same lookup so normal and hosted modes agree
    /// on gating, key rotation and file-access protection.
    pub(crate) fn from_lookup(
        launch: LaunchConfig,
        lookup: &dyn Fn(&str) -> Option<String>,
        users_home: &dyn Fn() -> Option<PathBuf>,
    ) -> Result<Self, ConfigError> {
        let env = EnvConfig::from_lookup(lookup, users_home)?;
        let jev = resolve_jev(env.jev_enabled, lookup);
        Ok(Self {
            launch,
            env,
            // A key file that cannot be read leaves its provider off, as the crate decides;
            // app.rs logs the outcome once logging is up.
            captcha: CaptchaConfig::from_lookup(lookup),
            jev,
        })
    }

    /// Builds the process's single Jev client when Jev is enabled with usable credentials.
    #[must_use]
    pub(crate) fn jev_client(&self) -> Option<Arc<Jev>> {
        self.jev.clone().map(|config| Arc::new(Jev::new(config)))
    }

    /// Reads the process environment as [`AppConfig::load`] does, with no launch file: the
    /// binary's `--check-config`. The image runs it before it starts the browser, so a variable
    /// Neo cannot use stops the container with its error instead of failing every relaunch.
    pub fn check_env() -> Result<(), ConfigError> {
        let lookup = |name: &str| env::var(name).ok();
        EnvConfig::from_lookup(&lookup, &env::home_dir).map(drop)
    }

    /// The application owns filesystem layout; settings stores only the host's overrides.
    pub(crate) fn settings_defaults(&self) -> SettingsDefaults {
        if self.env.downloads_dir.is_none() {
            tracing::warn!(
                "downloads directory could not be discovered; files.readDirs defaults to an empty list"
            );
        }
        SettingsDefaults {
            read_dirs: self.env.downloads_dir.iter().cloned().collect(),
        }
    }

    /// Connects live settings to the library's path policy once for either startup mode.
    /// Protected paths stay configured even before their files or directories exist.
    pub(crate) fn file_access(&self, settings: Settings) -> Arc<FileAccess> {
        let mut own = vec![ProtectedPath::Directory(self.env.state_dir.clone())];
        let profile = self.env.profile_dir.as_deref().or_else(|| {
            self.launch
                .execution_dir
                .as_deref()
                .filter(|execution| {
                    execution
                        .file_name()
                        .is_some_and(|name| name == ".browseros")
                })
                .and_then(Path::parent)
        });
        if let Some(profile) = profile {
            own.push(ProtectedPath::Directory(profile.to_owned()));
        } else {
            tracing::warn!(
                "browser profile is not protected: set CLAW_PROFILE_DIR when the launch execution directory does not identify .browseros"
            );
        }
        own.extend(
            self.env
                .host_api
                .token_file
                .iter()
                .cloned()
                .map(ProtectedPath::File),
        );
        own.extend(
            self.env
                .captcha_key_files
                .iter()
                .cloned()
                .map(ProtectedPath::File),
        );
        own.extend(
            self.env
                .jev_key_file
                .iter()
                .cloned()
                .map(ProtectedPath::File),
        );
        // The home is protected as a whole, except where the host lets a script work: the
        // downloads folder and the read roots, when they lie in it (`ProtectedPath::Home`).
        match &self.env.neo_home {
            NeoHome::Own(home) => own.push(ProtectedPath::Home {
                path: home.clone(),
                open: self.env.downloads_dir.iter().cloned().collect(),
            }),
            NeoHome::Unknown => tracing::warn!(
                "Neo's home is not protected: neither HOME nor the passwd entry names one"
            ),
            NeoHome::NotNeos => {}
        }
        Arc::new(FileAccess::new(move || settings.read_dirs(), own))
    }

    /// The native browser's version for core's capability gates: the developer's
    /// `CLAW_NATIVE_BROWSEROS_VERSION` when set, else what Chromium wrote in the launch file.
    #[must_use]
    pub(crate) fn browseros_version(&self) -> Option<&str> {
        self.env
            .native_version
            .as_deref()
            .or(self.launch.browseros_version.as_deref())
    }
}

/// Resolves Jev startup configuration from `lookup`.
///
/// Requires `NEO_JEV_ENABLED=1` AND a readable, non-blank `NEO_JEV_KEY_FILE`. Delegates directly
/// to `JevConfig::from_lookup` so the key file path is preserved for 401 key rotation.
fn resolve_jev(enabled: bool, lookup: &dyn Fn(&str) -> Option<String>) -> Option<JevConfig> {
    if !enabled {
        return None;
    }
    JevConfig::from_lookup(lookup)
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::path::PathBuf;

    use neo_captcha::config::CaptchaConfig;
    use neo_telemetry::TelemetryConfig;

    use super::AppConfig;
    use crate::config::{EnvConfig, HostApiConfig, HostedMode, LaunchConfig, NeoHome};
    use crate::test_support::CLOSED_XVNC;

    fn config(launch_version: Option<&str>, env_version: Option<&str>) -> AppConfig {
        AppConfig {
            launch: LaunchConfig {
                server_port: 9200,
                script_cdp: false,
                cdp_port: 49337,
                resources_dir: PathBuf::from("resources"),
                execution_dir: None,
                browseros_version: launch_version.map(str::to_owned),
            },
            env: EnvConfig {
                state_dir: PathBuf::from("/state"),
                downloads_dir: Some(PathBuf::from("/downloads")),
                profile_dir: None,
                neo_home: NeoHome::NotNeos,
                captcha_key_files: Vec::new(),
                jev_enabled: false,
                jev_key_file: None,
                log_filter: "info".to_owned(),
                hosted_mode: HostedMode::On,
                native_version: env_version.map(str::to_owned),
                ignored_config_file: None,
                host_api: HostApiConfig {
                    socket: PathBuf::from("/state/host.sock"),
                    token_file: None,
                    tcp: None,
                },
                xvnc: CLOSED_XVNC,
                ignored_trace_value_bytes: false,
                telemetry: TelemetryConfig::default(),
                memory: crate::config::MemoryConfig::default(),
                replay: crate::config::ReplayBudgetConfig::default(),
            },
            captcha: CaptchaConfig::default(),
            jev: None,
        }
    }

    #[test]
    fn the_env_version_overrides_the_launch_file() {
        assert_eq!(
            config(Some("0.51.1.3"), Some("0.52.0.0")).browseros_version(),
            Some("0.52.0.0"),
            "a developer's assertion wins over a launcher's stale stamp"
        );
        assert_eq!(
            config(Some("0.51.1.3"), None).browseros_version(),
            Some("0.51.1.3"),
            "otherwise the browser's own report"
        );
        assert_eq!(config(None, None).browseros_version(), None, "unknown");
    }
    #[tokio::test]
    async fn file_policy_uses_the_launch_profile_and_retains_missing_protected_files()
    -> Result<(), Box<dyn Error>> {
        use neo_http::{Settings, SettingsDefaults};
        use neo_playwright::FileAccessError;

        let dir = tempfile::tempdir()?;
        let mut config = config(None, None);
        let profile = dir.path().join("profile");
        config.launch.execution_dir = Some(profile.join(".browseros"));
        config.env.host_api.token_file = Some(dir.path().join("missing-token"));
        config.env.captcha_key_files = vec![
            dir.path().join("missing-key-one"),
            dir.path().join("missing-key-two"),
        ];
        let settings = Settings::defaults(SettingsDefaults::new(vec!["/".into()])?);
        let policy = config.file_access(settings.clone());
        for path in [
            profile.join("Local State"),
            dir.path().join("missing-token"),
            dir.path().join("missing-key-one"),
            dir.path().join("missing-key-two"),
        ] {
            assert_eq!(
                policy.read(&path).await.err(),
                Some(FileAccessError::OwnFiles)
            );
            assert_eq!(
                policy.write(&path).await.err(),
                Some(FileAccessError::OwnFiles)
            );
        }
        config.env.profile_dir = Some(dir.path().join("override"));
        let policy = config.file_access(settings);
        assert!(
            policy.write(&profile.join("ordinary")).await.is_ok(),
            "explicit profile wins over launch discovery"
        );
        assert_eq!(
            policy
                .write(&dir.path().join("override/Local State"))
                .await
                .err(),
            Some(FileAccessError::OwnFiles)
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_hosted_sidecar_protects_its_home_but_not_a_downloads_folder_in_it()
    -> Result<(), Box<dyn Error>> {
        use std::fs;

        use neo_http::{Settings, SettingsDefaults};
        use neo_playwright::FileAccessError;

        let dir = tempfile::tempdir()?;
        let home = dir.path().join("home");
        let downloads = home.join("Downloads");
        fs::create_dir_all(&downloads)?;
        let mut config = config(None, None);
        config.env.neo_home = NeoHome::Own(home.clone());
        config.env.downloads_dir = Some(downloads.clone());
        let settings = Settings::defaults(SettingsDefaults::new(vec![downloads.clone()])?);
        let policy = config.file_access(settings.clone());
        for path in [home.join(".bashrc"), home.join(".pki/nssdb/cert9.db")] {
            assert_eq!(
                policy.write(&path).await.err(),
                Some(FileAccessError::OwnFiles)
            );
        }
        assert!(policy.write(&downloads.join("saved.csv")).await.is_ok());
        assert!(policy.read(&downloads.join("saved.csv")).await.is_ok());
        config.env.neo_home = NeoHome::NotNeos;
        assert!(
            config
                .file_access(settings)
                .write(&home.join(".bashrc"))
                .await
                .is_ok(),
            "outside hosted mode the home is not Neo's"
        );
        Ok(())
    }

    #[tokio::test]
    async fn jev_requires_flag_and_usable_key_file_and_always_protects_and_redacts_secret()
    -> Result<(), Box<dyn Error>> {
        use std::collections::HashMap;
        use std::fs;

        use neo_http::{Settings, SettingsDefaults};
        use neo_playwright::FileAccessError;

        const SECRET: &str = "jev-secret-bearer-token-999";

        let dir = tempfile::tempdir()?;
        let key_file = dir.path().join("jev.key");
        fs::write(&key_file, format!("  {SECRET}\n"))?;
        let blank_file = dir.path().join("blank.key");
        fs::write(&blank_file, "   \n\t ")?;
        let missing_file = dir.path().join("missing.key");
        let launch = config(None, None).launch;

        let build = |vars: &[(&str, &str)]| -> Result<AppConfig, Box<dyn Error>> {
            let mut map: HashMap<&str, String> = HashMap::from([(
                "BROWSERCLAW_DIR",
                dir.path().join("state").to_string_lossy().into_owned(),
            )]);
            for (k, v) in vars {
                map.insert(*k, (*v).to_owned());
            }
            Ok(AppConfig::from_lookup(
                launch.clone(),
                &|name| map.get(name).cloned(),
                &|| None,
            )?)
        };

        let key_str = key_file.to_string_lossy().into_owned();
        let blank_str = blank_file.to_string_lossy().into_owned();
        let missing_str = missing_file.to_string_lossy().into_owned();
        let settings = Settings::defaults(SettingsDefaults::new(vec![dir.path().to_owned()])?);

        // 1. Flag off (default or non-"1") with valid key -> Jev stays off, key still protected.
        for flag in [None, Some("0"), Some("true"), Some(" 1")] {
            let mut vars = vec![("NEO_JEV_KEY_FILE", key_str.as_str())];
            if let Some(value) = flag {
                vars.push(("NEO_JEV_ENABLED", value));
            }
            let cfg = build(&vars)?;
            assert!(
                cfg.jev.is_none() && cfg.jev_client().is_none(),
                "flag {flag:?} must leave Jev disabled even with a valid key file"
            );
            let policy = cfg.file_access(settings.clone());
            assert_eq!(
                policy.read(&key_file).await.err(),
                Some(FileAccessError::OwnFiles)
            );
            assert_eq!(
                policy.write(&key_file).await.err(),
                Some(FileAccessError::OwnFiles)
            );
        }

        // 2. Flag on without usable credentials (missing, blank, unset) -> Jev stays off, missing
        //    configured path stays protected.
        for vars in [
            vec![("NEO_JEV_ENABLED", "1")],
            vec![
                ("NEO_JEV_ENABLED", "1"),
                ("NEO_JEV_KEY_FILE", missing_str.as_str()),
            ],
            vec![
                ("NEO_JEV_ENABLED", "1"),
                ("NEO_JEV_KEY_FILE", blank_str.as_str()),
            ],
        ] {
            let cfg = build(&vars)?;
            assert!(
                cfg.jev.is_none() && cfg.jev_client().is_none(),
                "{vars:?} must leave Jev disabled without usable credentials"
            );
        }
        let missing_cfg = build(&[
            ("NEO_JEV_ENABLED", "1"),
            ("NEO_JEV_KEY_FILE", missing_str.as_str()),
        ])?;
        assert_eq!(
            missing_cfg
                .file_access(settings.clone())
                .read(&missing_file)
                .await
                .err(),
            Some(FileAccessError::OwnFiles),
            "even a missing NEO_JEV_KEY_FILE is protected before it exists"
        );

        // 3. Flag on + readable key + custom endpoint -> enabled, Debug redacts secret, file protected.
        let enabled = build(&[
            ("NEO_JEV_ENABLED", "1"),
            ("NEO_JEV_KEY_FILE", key_str.as_str()),
            ("NEO_JEV_URL", "http://127.0.0.1:9999/systemone"),
            ("NEO_JEV_MODEL", "jev-test"),
        ])?;
        assert!(enabled.jev.is_some());
        assert!(enabled.jev_client().is_some());
        let printed = format!("{enabled:?}");
        assert!(
            !printed.contains(SECRET),
            "AppConfig Debug must redact the Jev bearer: {printed}"
        );
        assert_eq!(
            enabled.file_access(settings).read(&key_file).await.err(),
            Some(FileAccessError::OwnFiles)
        );
        Ok(())
    }
}
