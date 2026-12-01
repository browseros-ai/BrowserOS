//! A process config for tests, without a launch file or the real environment.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::Path;

use neo_captcha::config::CaptchaConfig;
use neo_takeover::Xvnc;
use neo_telemetry::TelemetryConfig;

use crate::config::{
    AppConfig, ConfigError, Defaults, EnvConfig, HostApiConfig, HostedMode, LaunchConfig, NeoHome,
};

/// The config Chromium would give a hosted Neo, with its state and its browser profile under
/// `state_dir` and the agent port left to the OS (port 0; `App::local_addr` reports the one it
/// got). There is no host listener, no CAPTCHA provider key, Jev is off, and there is no telemetry
/// push, whatever the test's environment holds, and the CDP port goes unused once the app starts
/// on a `FakeCdp`. Neo's screen is [`CLOSED_XVNC`].
#[must_use]
pub fn test_config(state_dir: &Path) -> AppConfig {
    let launch = test_launch(state_dir);
    let env = EnvConfig {
        state_dir: state_dir.to_path_buf(),
        downloads_dir: Some(state_dir.join("downloads")),
        profile_dir: Some(state_dir.join("profile")),
        neo_home: NeoHome::NotNeos,
        captcha_key_files: Vec::new(),
        jev_enabled: false,
        jev_key_file: None,
        log_filter: Defaults::LOG_FILTER.to_owned(),
        hosted_mode: HostedMode::On,
        native_version: None,
        ignored_config_file: None,
        host_api: HostApiConfig {
            socket: state_dir.join("host.sock"),
            token_file: None,
            tcp: None,
        },
        xvnc: CLOSED_XVNC,
        ignored_trace_value_bytes: false,
        telemetry: TelemetryConfig::default(),
    };
    AppConfig {
        launch,
        env,
        captcha: CaptchaConfig::default(),
        jev: None,
    }
}

/// Like [`test_config`], applying `vars` through the production `AppConfig::from_lookup` path
/// over `state_dir` without mutating the process environment. `BROWSERCLAW_DIR`,
/// `CLAW_DOWNLOADS_DIR`, `CLAW_PROFILE_DIR`, `BROWSERCLAW_HOSTED_MODE` and `CLAW_XVNC_ADDR`
/// default to the test layout unless `vars` overrides them.
///
/// # Errors
/// Returns [`ConfigError`] if any variable in `vars` fails `EnvConfig` validation.
pub fn test_config_with_env(
    state_dir: &Path,
    vars: &[(&str, &str)],
) -> Result<AppConfig, ConfigError> {
    let state = state_dir.to_string_lossy().into_owned();
    let downloads = state_dir.join("downloads").to_string_lossy().into_owned();
    let profile = state_dir.join("profile").to_string_lossy().into_owned();
    let xvnc = CLOSED_XVNC.addr.to_string();
    let lookup = |name: &str| {
        if let Some((_, value)) = vars.iter().find(|(key, _)| *key == name) {
            return Some((*value).to_owned());
        }
        match name {
            "BROWSERCLAW_DIR" => Some(state.clone()),
            "CLAW_DOWNLOADS_DIR" => Some(downloads.clone()),
            "CLAW_PROFILE_DIR" => Some(profile.clone()),
            "BROWSERCLAW_HOSTED_MODE" => Some("1".to_owned()),
            "CLAW_XVNC_ADDR" => Some(xvnc.clone()),
            _ => None,
        }
    };
    let mut config = AppConfig::from_lookup(test_launch(state_dir), &lookup, &|| None)?;
    config.env.neo_home = NeoHome::NotNeos;
    Ok(config)
}

fn test_launch(state_dir: &Path) -> LaunchConfig {
    LaunchConfig {
        server_port: 0,
        script_cdp: false,
        cdp_port: Defaults::CDP_PORT,
        resources_dir: state_dir.join("resources"),
        execution_dir: Some(state_dir.join("profile").join(".browseros")),
        browseros_version: None,
    }
}

/// Neo's screen at a local port nothing listens on (discard, 9). The service puts the screen home
/// as it starts; at Xvnc's real 5900 that could resize a developer's macOS Screen Sharing, while
/// here the dial is refused at once and only logged.
pub const CLOSED_XVNC: Xvnc = Xvnc {
    addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9)),
    home: Defaults::SCREEN,
};
