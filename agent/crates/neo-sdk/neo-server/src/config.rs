//! What a process starts with (design D2): Chromium's launch JSON, a handful of env vars, and
//! named constants. There is no config file. Choices about one run arrive in its `_meta`, and
//! choices about one takeover arrive in its request body.
//!
//! ```text
//!  --config <file> ─▶ LaunchConfig::read ────────┐
//!  process env     ─▶ EnvConfig::from_lookup ────┤
//!                  ─▶ CaptchaConfig::from_lookup ┼▶ AppConfig: parsed once in main, trusted after
//!  CaptchaConfig: neo-captcha's provider key files, read once
//!  Defaults: fixed values; changing one is a code change, reviewed like one
//! ```
//!
//! Everything is validated here, at the process boundary, so the rest of the crate reads typed
//! fields and never an env var or a JSON key.

mod app_config;
mod defaults;
mod env_config;
mod launch_config;
mod memory_config;
mod replay_config;

pub use app_config::{AppConfig, ConfigError};
pub(crate) use defaults::Defaults;
#[cfg(any(unix, feature = "test-support"))]
pub(crate) use env_config::HostApiConfig;
pub(crate) use env_config::{EnvConfig, HostedMode, NeoHome};
#[cfg(unix)]
pub(crate) use env_config::{JEV_ENABLED_ENV, JEV_KEY_FILE_ENV};
pub(crate) use launch_config::LaunchConfig;
pub(crate) use memory_config::{MemoryConfig, MemoryPolicy};
pub(crate) use replay_config::{ReplayBudgetConfig, ReplayBudgetMode};
