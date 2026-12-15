use std::env;
use std::path::PathBuf;

use super::HostedError;
use crate::config::{AppConfig, LaunchConfig, NeoHome};

/// The host's launch facts. No process environment is changed.
#[derive(Clone, Debug, Default)]
pub struct HostedOptions {
    /// Required state root; the trace is stored in `claw-sdk/trace.db` underneath it.
    pub state_dir: PathBuf,
    /// Optional absolute folders for path reads. Omission uses the browser's downloads folder;
    /// an empty list denies path reads. Neo's own files remain protected with any list.
    pub read_dirs: Option<Vec<PathBuf>>,
    /// Browser launch fact, used to discover a .browseros profile when `CLAW_PROFILE_DIR` is unset.
    pub execution_dir: Option<PathBuf>,
    /// The installed browser's version, as `instance.browseros_version` names it.
    pub browseros_version: Option<String>,
    /// Whether the browser was launched in hosted mode (`BROWSERCLAW_HOSTED_MODE=1` in
    /// Chromium's environment). The sidecar reads that variable from its own environment, which
    /// the image shares with the browser; a host in Node launched the browser itself, so it says
    /// which mode it chose. Off by default: then Neo waits for console and page errors, which
    /// hosted BrowserOS never sends (`events.wait` refuses those in hosted mode).
    pub hosted_mode: bool,
}

impl HostedOptions {
    pub(super) fn config(self) -> Result<AppConfig, HostedError> {
        self.config_over(&|name| env::var(name).ok())
    }

    /// [`HostedOptions::config`] over `process_env`, Node's environment in production and a
    /// test's map otherwise.
    pub(super) fn config_over(
        self,
        process_env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<AppConfig, HostedError> {
        if self.state_dir.as_os_str().is_empty() {
            return Err(HostedError(
                "state_dir must name a private state directory".to_owned(),
            ));
        }
        // Read the product settings without mutating Node's process environment. The host
        // owns its state root and states the browser's mode. The embedding's telemetry is off
        // (`HostedStack`), so none of its variables are read: Node's own `OTEL_*` configure the
        // host's SDK, not Neo, and a value Neo could not use must not fail the embedding's start.
        let hosted_mode = self.hosted_mode;
        let lookup = |name: &str| match name {
            "BROWSERCLAW_DIR" => Some("/".to_owned()),
            "BROWSERCLAW_HOSTED_MODE" => hosted_mode.then(|| "1".to_owned()),
            name if name.starts_with("OTEL_") || name.starts_with("CLAW_TELEMETRY_") => None,
            _ => process_env(name),
        };
        let launch = LaunchConfig {
            script_cdp: false,
            server_port: 0,
            cdp_port: 0,
            resources_dir: PathBuf::new(),
            execution_dir: self.execution_dir,
            browseros_version: self.browseros_version,
        };
        let mut config = AppConfig::from_lookup(launch, &lookup, &env::home_dir)
            .map_err(HostedError::from_error)?;
        config.env.state_dir = self.state_dir;
        // The host launched the browser under its own home, which may hold the files it hands
        // a script (the spec suite writes its results there); it is not Neo's to protect.
        config.env.neo_home = NeoHome::NotNeos;
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::path::PathBuf;

    use neo_telemetry::TelemetryConfig;

    use super::HostedOptions;
    use crate::config::NeoHome;

    /// Node hosts set `OTEL_*` for their own SDK, often to values Neo's push does not take
    /// (`grpc`); the embedding's telemetry is off, so it reads none of them and still starts.
    #[test]
    fn the_node_embedding_reads_no_telemetry_variable() -> Result<(), Box<dyn Error>> {
        let node_env = |name: &str| match name {
            "CLAW_TELEMETRY_SITE_DETAIL" => Some("everything".to_owned()),
            "OTEL_EXPORTER_OTLP_PROTOCOL" => Some("grpc".to_owned()),
            "OTEL_EXPORTER_OTLP_ENDPOINT" => Some("not a url".to_owned()),
            _ => None,
        };
        let config = HostedOptions {
            state_dir: PathBuf::from("/tmp/neo-state"),
            ..HostedOptions::default()
        }
        .config_over(&node_env)?;
        assert_eq!(
            config.env.telemetry,
            TelemetryConfig::default(),
            "the host's telemetry settings are its own"
        );
        Ok(())
    }

    #[test]
    fn the_node_embedding_never_protects_its_home() -> Result<(), Box<dyn Error>> {
        for hosted_mode in [true, false] {
            let config = HostedOptions {
                state_dir: PathBuf::from("/tmp/neo-state"),
                hosted_mode,
                ..HostedOptions::default()
            }
            .config()?;
            assert_eq!(
                config.env.neo_home,
                NeoHome::NotNeos,
                "hosted_mode {hosted_mode}: the host's home holds what it hands a script"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn hosted_config_shares_jev_gating_and_key_protection_with_normal_startup()
    -> Result<(), Box<dyn Error>> {
        use std::fs;

        use neo_http::{Settings, SettingsDefaults};
        use neo_playwright::FileAccessError;

        let dir = tempfile::tempdir()?;
        let key_file = dir.path().join("jev.key");
        fs::write(&key_file, "hosted-secret-bearer\n")?;
        let key_str = key_file.to_string_lossy().into_owned();
        let state_dir = dir.path().join("state");
        let settings = Settings::defaults(SettingsDefaults::new(vec![dir.path().to_owned()])?);

        // Flag off with key file present -> Jev off, key file still protected.
        let off = HostedOptions {
            state_dir: state_dir.clone(),
            ..HostedOptions::default()
        }
        .config_over(&|name| (name == "NEO_JEV_KEY_FILE").then(|| key_str.clone()))?;
        assert!(off.jev.is_none());
        assert_eq!(
            off.file_access(settings.clone())
                .read(&key_file)
                .await
                .err(),
            Some(FileAccessError::OwnFiles)
        );

        // Flag on without usable key -> Jev off.
        let no_key = HostedOptions {
            state_dir: state_dir.clone(),
            ..HostedOptions::default()
        }
        .config_over(&|name| (name == "NEO_JEV_ENABLED").then(|| "1".to_owned()))?;
        assert!(no_key.jev.is_none());

        // Flag on with readable key + endpoint -> Jev enabled, Debug redacts secret, key protected.
        let on = HostedOptions {
            state_dir,
            ..HostedOptions::default()
        }
        .config_over(&|name| match name {
            "NEO_JEV_ENABLED" => Some("1".to_owned()),
            "NEO_JEV_KEY_FILE" => Some(key_str.clone()),
            "NEO_JEV_URL" => Some("http://127.0.0.1:9999/systemone".to_owned()),
            _ => None,
        })?;
        assert!(on.jev.is_some());
        assert!(!format!("{on:?}").contains("hosted-secret-bearer"));
        assert_eq!(
            on.file_access(settings).read(&key_file).await.err(),
            Some(FileAccessError::OwnFiles)
        );
        Ok(())
    }
}
