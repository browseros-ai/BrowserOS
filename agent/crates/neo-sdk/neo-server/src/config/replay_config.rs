//! Replay, confirmation, kept-output and trace-store pool bounds (`P1-1`), parsed once at the
//! process boundary.
//!
//! The caps default to safe finite values. `NEO_REPLAY_BUDGET=off` restores the previous
//! unbounded behavior for every replay/confirmation/kept-output bound; `observe` counts and logs
//! what would be evicted without changing stored state; `enforce` (default) applies the caps.
//! Individual `0` values mean unlimited for that one bound.

use std::str::FromStr;

use super::ConfigError;
use super::defaults::Defaults;
use super::memory_config::parse_bytes;

pub(crate) const NEO_REPLAY_BUDGET: &str = "NEO_REPLAY_BUDGET";
pub(crate) const NEO_REPLAY_MAX_REPLIES: &str = "NEO_REPLAY_MAX_REPLIES";
pub(crate) const NEO_REPLAY_MAX_BYTES: &str = "NEO_REPLAY_MAX_BYTES";
pub(crate) const NEO_CONFIRM_QUEUE_MAX: &str = "NEO_CONFIRM_QUEUE_MAX";
pub(crate) const NEO_KEPT_OUTPUT_BYTES: &str = "NEO_KEPT_OUTPUT_BYTES";
pub(crate) const NEO_TRACE_SQLITE_POOL_MAX: &str = "NEO_TRACE_SQLITE_POOL_MAX";

/// Whether the replay/confirmation/kept-output bounds are applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplayBudgetMode {
    /// Count and log would-be evictions, keep everything (previous behavior).
    Off,
    /// Count and log would-be evictions, keep everything.
    Observe,
    /// Apply the bounds.
    Enforce,
}

impl ReplayBudgetMode {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "off" => Some(Self::Off),
            "observe" => Some(Self::Observe),
            "enforce" => Some(Self::Enforce),
            _ => None,
        }
    }
}

/// Startup configuration for the P1-1 bounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReplayBudgetConfig {
    pub(crate) mode: ReplayBudgetMode,
    /// `NEO_REPLAY_MAX_REPLIES`; `0` = unlimited.
    pub(crate) max_replay_replies: usize,
    /// `NEO_REPLAY_MAX_BYTES`; `0` = unlimited.
    pub(crate) max_replay_bytes: u64,
    /// `NEO_CONFIRM_QUEUE_MAX`; `0` = unlimited.
    pub(crate) confirm_queue_max: usize,
    /// `NEO_KEPT_OUTPUT_BYTES`; `0` = unlimited.
    pub(crate) kept_output_bytes: u64,
    /// `NEO_TRACE_SQLITE_POOL_MAX` (minimum 1).
    pub(crate) trace_sqlite_pool_max: u32,
}

impl Default for ReplayBudgetConfig {
    fn default() -> Self {
        Self {
            mode: ReplayBudgetMode::Enforce,
            max_replay_replies: Defaults::REPLAY_MAX_REPLIES,
            max_replay_bytes: Defaults::REPLAY_MAX_BYTES as u64,
            confirm_queue_max: Defaults::CONFIRM_QUEUE_MAX,
            kept_output_bytes: Defaults::KEPT_OUTPUT_BYTES,
            trace_sqlite_pool_max: Defaults::TRACE_SQLITE_POOL_MAX,
        }
    }
}

impl ReplayBudgetConfig {
    pub(crate) fn from_lookup(
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let read = |name: &str| {
            let value = lookup(name)?.trim().to_owned();
            (!value.is_empty()).then_some(value)
        };
        let mut config = Self::default();
        if let Some(text) = read(NEO_REPLAY_BUDGET) {
            match ReplayBudgetMode::parse(&text) {
                Some(mode) => config.mode = mode,
                None => {
                    tracing::warn!(
                        variable = NEO_REPLAY_BUDGET,
                        value = %text,
                        "unknown replay budget mode; falling back to enforce"
                    );
                    config.mode = ReplayBudgetMode::Enforce;
                }
            }
        }
        if let Some(text) = read(NEO_REPLAY_MAX_REPLIES) {
            config.max_replay_replies = parse_u64_usize(&read, NEO_REPLAY_MAX_REPLIES, &text)?;
        }
        if let Some(text) = read(NEO_REPLAY_MAX_BYTES) {
            config.max_replay_bytes = parse_bytes(&text).map_err(|why| ConfigError::Env {
                name: NEO_REPLAY_MAX_BYTES,
                why,
            })?;
        }
        if let Some(text) = read(NEO_CONFIRM_QUEUE_MAX) {
            config.confirm_queue_max = parse_u64_usize(&read, NEO_CONFIRM_QUEUE_MAX, &text)?;
        }
        if let Some(text) = read(NEO_KEPT_OUTPUT_BYTES) {
            config.kept_output_bytes = parse_bytes(&text).map_err(|why| ConfigError::Env {
                name: NEO_KEPT_OUTPUT_BYTES,
                why,
            })?;
        }
        if let Some(text) = read(NEO_TRACE_SQLITE_POOL_MAX) {
            let value = u32::from_str(&text).map_err(|error| ConfigError::Env {
                name: NEO_TRACE_SQLITE_POOL_MAX,
                why: format!("{text:?} is not a whole number: {error}"),
            })?;
            if value == 0 || value > 64 {
                return Err(ConfigError::Env {
                    name: NEO_TRACE_SQLITE_POOL_MAX,
                    why: format!("{text:?} must be between 1 and 64"),
                });
            }
            config.trace_sqlite_pool_max = value;
        }
        Ok(config)
    }

    /// Whether bounds are actually applied (`enforce`).
    pub(crate) fn enforces(&self) -> bool {
        self.mode == ReplayBudgetMode::Enforce
    }
}

fn parse_u64_usize(
    read: &dyn Fn(&str) -> Option<String>,
    name: &'static str,
    text: &str,
) -> Result<usize, ConfigError> {
    let _ = read;
    let value = u64::from_str(text).map_err(|error| ConfigError::Env {
        name,
        why: format!("{text:?} is not a whole number: {error}"),
    })?;
    usize::try_from(value).map_err(|_| ConfigError::Env {
        name,
        why: format!("{text:?} is too large"),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{
        NEO_REPLAY_BUDGET, NEO_TRACE_SQLITE_POOL_MAX, ReplayBudgetConfig, ReplayBudgetMode,
    };

    fn config(vars: &[(&str, &str)]) -> Result<ReplayBudgetConfig, crate::config::ConfigError> {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        ReplayBudgetConfig::from_lookup(&|name| map.get(name).cloned())
    }

    #[test]
    fn defaults_match_the_plan() {
        let config = config(&[]).expect("defaults");
        assert_eq!(config, ReplayBudgetConfig::default());
        assert_eq!(config.mode, ReplayBudgetMode::Enforce);
        assert_eq!(config.max_replay_replies, 4096);
        assert_eq!(config.max_replay_bytes, 64 * 1024 * 1024);
        assert_eq!(config.confirm_queue_max, 4096);
        assert_eq!(config.kept_output_bytes, 1024 * 1024 * 1024);
        assert_eq!(config.trace_sqlite_pool_max, 4);
    }

    #[test]
    fn parses_overrides_and_zero_means_unlimited() {
        let config = config(&[
            (NEO_REPLAY_BUDGET, "off"),
            ("NEO_REPLAY_MAX_REPLIES", "0"),
            ("NEO_REPLAY_MAX_BYTES", "8MiB"),
            ("NEO_CONFIRM_QUEUE_MAX", "16"),
            ("NEO_KEPT_OUTPUT_BYTES", "0"),
            (NEO_TRACE_SQLITE_POOL_MAX, "8"),
        ])
        .expect("parsed");
        assert_eq!(config.mode, ReplayBudgetMode::Off);
        assert!(!config.enforces());
        assert_eq!(config.max_replay_replies, 0);
        assert_eq!(config.max_replay_bytes, 8 * 1024 * 1024);
        assert_eq!(config.confirm_queue_max, 16);
        assert_eq!(config.kept_output_bytes, 0);
        assert_eq!(config.trace_sqlite_pool_max, 8);
    }

    #[test]
    fn invalid_values_fail_naming_the_variable() {
        for (name, value) in [
            ("NEO_REPLAY_MAX_REPLIES", "-1"),
            ("NEO_REPLAY_MAX_BYTES", "lots"),
            ("NEO_CONFIRM_QUEUE_MAX", "many"),
            ("NEO_KEPT_OUTPUT_BYTES", "many"),
            (NEO_TRACE_SQLITE_POOL_MAX, "0"),
            (NEO_TRACE_SQLITE_POOL_MAX, "65"),
        ] {
            let result = config(&[(name, value)]);
            assert!(
                matches!(&result, Err(crate::config::ConfigError::Env { name: failed, .. }) if *failed == name),
                "{name}={value:?}: {result:?}"
            );
        }
    }
}
