//! Memory governor and realm-pool knobs (`P0-1`): parsed once at the process boundary.
//!
//! Every limit has a safe default: policy is `observe` (which never changes admission), the JS
//! heap ceiling stays `Defaults::JS_MEMORY_BYTES`, and an invalid policy falls back to `observe`
//! with a warning instead of failing the start. Malformed numeric or boolean values do fail the
//! start naming their variable, as every other environment variable in this crate does.

use std::str::FromStr;
use std::time::Duration;

use super::{ConfigError, Defaults};

/// How the process reports the effective limit it derived. Annotated as a gauge label.
/// (Kept as its own type so the configuration module has no telemetry dependency.)
pub(crate) const NEO_MEMORY_LIMIT_BYTES: &str = "NEO_MEMORY_LIMIT_BYTES";
pub(crate) const NEO_MEMORY_POLICY: &str = "NEO_MEMORY_POLICY";
pub(crate) const NEO_RUN_MAX_CONCURRENT: &str = "NEO_RUN_MAX_CONCURRENT";
pub(crate) const NEO_RUN_HEAP_RESERVATION_BYTES: &str = "NEO_RUN_HEAP_RESERVATION_BYTES";
pub(crate) const NEO_RUN_QUEUE_TIMEOUT_MS: &str = "NEO_RUN_QUEUE_TIMEOUT_MS";
pub(crate) const NEO_JS_POOL_FRACTION: &str = "NEO_JS_POOL_FRACTION";
pub(crate) const NEO_JS_MEMORY_BYTES: &str = "NEO_JS_MEMORY_BYTES";
pub(crate) const NEO_REALM_POOL_MAX_READY: &str = "NEO_REALM_POOL_MAX_READY";
pub(crate) const NEO_REALM_MIN_READY: &str = "NEO_REALM_MIN_READY";
pub(crate) const NEO_MEMORY_SAMPLE_INTERVAL_MS: &str = "NEO_MEMORY_SAMPLE_INTERVAL_MS";
pub(crate) const NEO_MEMORY_TELEMETRY: &str = "NEO_MEMORY_TELEMETRY";
pub(crate) const NEO_MEMORY_WATCH_ENTER_PCT: &str = "NEO_MEMORY_WATCH_ENTER_PCT";
pub(crate) const NEO_MEMORY_WATCH_EXIT_PCT: &str = "NEO_MEMORY_WATCH_EXIT_PCT";
pub(crate) const NEO_MEMORY_PRESSURE_ENTER_PCT: &str = "NEO_MEMORY_PRESSURE_ENTER_PCT";
pub(crate) const NEO_MEMORY_PRESSURE_EXIT_PCT: &str = "NEO_MEMORY_PRESSURE_EXIT_PCT";
pub(crate) const NEO_MEMORY_CRITICAL_ENTER_PCT: &str = "NEO_MEMORY_CRITICAL_ENTER_PCT";
pub(crate) const NEO_MEMORY_CRITICAL_EXIT_PCT: &str = "NEO_MEMORY_CRITICAL_EXIT_PCT";
pub(crate) const NEO_JS_POOL_COMMITTED_PCT: &str = "NEO_JS_POOL_COMMITTED_PCT";
pub(crate) const NEO_MEMORY_ENTER_SAMPLES: &str = "NEO_MEMORY_ENTER_SAMPLES";
pub(crate) const NEO_MEMORY_EXIT_SAMPLES: &str = "NEO_MEMORY_EXIT_SAMPLES";

/// Memory policy for the process-wide governor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemoryPolicy {
    /// No admission limits and no pool pressure reactions; counters still count.
    Off,
    /// Sample and report pressure, never queue/refuse or shrink the pool.
    Observe,
    /// Apply admission queueing/refusals and realm-pool pressure control.
    Enforce,
}

impl MemoryPolicy {
    /// Parses `off`, `observe` or `enforce`.
    fn parse(text: &str) -> Option<Self> {
        match text {
            "off" => Some(Self::Off),
            "observe" => Some(Self::Observe),
            "enforce" => Some(Self::Enforce),
            _ => None,
        }
    }
}

/// Thresholds for the pressure state machine, in percent of the effective limit (the JS path
/// uses its own committed share of the JS pool budget). Exit thresholds sit below their enter
/// thresholds for hysteresis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MemoryThresholds {
    pub(crate) watch_enter_pct: u8,
    pub(crate) watch_exit_pct: u8,
    pub(crate) pressure_enter_pct: u8,
    pub(crate) pressure_exit_pct: u8,
    pub(crate) critical_enter_pct: u8,
    pub(crate) critical_exit_pct: u8,
    pub(crate) js_committed_pct: u8,
    pub(crate) enter_samples: u32,
    pub(crate) exit_samples: u32,
}

impl Default for MemoryThresholds {
    fn default() -> Self {
        Self {
            watch_enter_pct: Defaults::MEMORY_WATCH_ENTER_PCT,
            watch_exit_pct: Defaults::MEMORY_WATCH_EXIT_PCT,
            pressure_enter_pct: Defaults::MEMORY_PRESSURE_ENTER_PCT,
            pressure_exit_pct: Defaults::MEMORY_PRESSURE_EXIT_PCT,
            critical_enter_pct: Defaults::MEMORY_CRITICAL_ENTER_PCT,
            critical_exit_pct: Defaults::MEMORY_CRITICAL_EXIT_PCT,
            js_committed_pct: Defaults::JS_POOL_COMMITTED_PCT,
            enter_samples: Defaults::MEMORY_ENTER_SAMPLES,
            exit_samples: Defaults::MEMORY_EXIT_SAMPLES,
        }
    }
}

/// Startup configuration for the memory governor, the realm pool and the memory sampler.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MemoryConfig {
    /// `NEO_MEMORY_LIMIT_BYTES`; `None` lets cgroup discovery decide. When both are present,
    /// the effective limit is the smaller of this value and the discovered cgroup ceiling.
    pub(crate) limit_bytes: Option<u64>,
    /// `NEO_MEMORY_POLICY`, default `observe`.
    pub(crate) policy: MemoryPolicy,
    /// `NEO_RUN_MAX_CONCURRENT`: caps the derived concurrency when a limit is known, and is the
    /// concurrency itself when no limit is known.
    pub(crate) max_concurrent: Option<usize>,
    /// `NEO_RUN_HEAP_RESERVATION_BYTES`: bytes counted per executing run toward the JS budget.
    pub(crate) heap_reservation_bytes: usize,
    /// `NEO_RUN_QUEUE_TIMEOUT_MS`: how long a fresh run waits for a permit before refusing.
    pub(crate) queue_timeout: Duration,
    /// `NEO_JS_POOL_FRACTION`: share of the effective limit reserved for JS heaps.
    pub(crate) js_pool_fraction: f64,
    /// `NEO_JS_MEMORY_BYTES`: one Run's QuickJS heap ceiling (default 128 MiB).
    pub(crate) js_memory_bytes: usize,
    /// `NEO_REALM_POOL_MAX_READY`: hard cap on ready realms (default 8).
    pub(crate) realm_pool_max_ready: usize,
    /// `NEO_REALM_MIN_READY`: minimum ready realms kept under pressure (default 1).
    pub(crate) realm_min_ready: usize,
    /// `NEO_MEMORY_SAMPLE_INTERVAL_MS`: sampler cadence (default 5000).
    pub(crate) sample_interval: Duration,
    /// `NEO_MEMORY_TELEMETRY`: run the process/cgroup sampler and install metric source.
    pub(crate) telemetry_enabled: bool,
    /// Pressure state machine thresholds.
    pub(crate) thresholds: MemoryThresholds,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            limit_bytes: None,
            policy: MemoryPolicy::Observe,
            max_concurrent: None,
            heap_reservation_bytes: Defaults::RUN_HEAP_RESERVATION_BYTES
                .min(Defaults::JS_MEMORY_BYTES),
            queue_timeout: Defaults::RUN_QUEUE_TIMEOUT,
            js_pool_fraction: Defaults::JS_POOL_FRACTION,
            js_memory_bytes: Defaults::JS_MEMORY_BYTES,
            realm_pool_max_ready: Defaults::REALM_POOL_MAX_READY,
            realm_min_ready: Defaults::REALM_MIN_READY,
            sample_interval: Defaults::MEMORY_SAMPLE_INTERVAL,
            telemetry_enabled: true,
            thresholds: MemoryThresholds::default(),
        }
    }
}

impl MemoryConfig {
    /// Parses the memory variables through `lookup`. Blank values count as unset.
    pub(crate) fn from_lookup(
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let read = |name: &str| non_blank(lookup(name));
        let mut config = Self::default();
        config.limit_bytes = read(NEO_MEMORY_LIMIT_BYTES)
            .map(|text| parse_bytes_env(NEO_MEMORY_LIMIT_BYTES, &text))
            .transpose()?
            .filter(|bytes| *bytes > 0);
        if let Some(text) = read(NEO_MEMORY_POLICY) {
            match MemoryPolicy::parse(&text) {
                Some(policy) => config.policy = policy,
                None => {
                    tracing::warn!(
                        variable = NEO_MEMORY_POLICY,
                        value = %text,
                        "unknown memory policy; falling back to observe (no behavior change)"
                    );
                    config.policy = MemoryPolicy::Observe;
                }
            }
        }
        config.max_concurrent = read(NEO_RUN_MAX_CONCURRENT)
            .map(|text| parse_positive_usize_env(NEO_RUN_MAX_CONCURRENT, &text))
            .transpose()?;
        if let Some(bytes) = read(NEO_RUN_HEAP_RESERVATION_BYTES) {
            config.heap_reservation_bytes =
                parse_positive_usize_bytes_env(NEO_RUN_HEAP_RESERVATION_BYTES, &bytes)?;
        }
        if let Some(millis) = read(NEO_RUN_QUEUE_TIMEOUT_MS) {
            let value = parse_positive_u64_env(NEO_RUN_QUEUE_TIMEOUT_MS, &millis)?;
            config.queue_timeout = Duration::from_millis(value);
        }
        if let Some(text) = read(NEO_JS_POOL_FRACTION) {
            let fraction: f64 = text.parse().map_err(|error| ConfigError::Env {
                name: NEO_JS_POOL_FRACTION,
                why: format!("{text:?} is not a fraction between 0 and 1: {error}"),
            })?;
            if !fraction.is_finite() || fraction <= 0.0 || fraction > 1.0 {
                return Err(ConfigError::Env {
                    name: NEO_JS_POOL_FRACTION,
                    why: format!("{text:?} must be greater than 0 and at most 1"),
                });
            }
            config.js_pool_fraction = fraction;
        }
        if let Some(bytes) = read(NEO_JS_MEMORY_BYTES) {
            config.js_memory_bytes = parse_positive_usize_bytes_env(NEO_JS_MEMORY_BYTES, &bytes)?;
        }
        // The default reservation is min(64 MiB, JS heap ceiling): keep that relation when only
        // the heap ceiling was overridden below 64 MiB.
        let reservation_explicit = read(NEO_RUN_HEAP_RESERVATION_BYTES).is_some();
        if !reservation_explicit {
            config.heap_reservation_bytes =
                Defaults::RUN_HEAP_RESERVATION_BYTES.min(config.js_memory_bytes);
        }
        if let Some(text) = read(NEO_REALM_POOL_MAX_READY) {
            let value = parse_positive_usize_env(NEO_REALM_POOL_MAX_READY, &text)?;
            if value > 64 {
                return Err(ConfigError::Env {
                    name: NEO_REALM_POOL_MAX_READY,
                    why: format!("{text:?} is above the supported maximum 64"),
                });
            }
            config.realm_pool_max_ready = value;
        }
        if let Some(text) = read(NEO_REALM_MIN_READY) {
            config.realm_min_ready = parse_usize_env(NEO_REALM_MIN_READY, &text)?;
        }
        if config.realm_min_ready > config.realm_pool_max_ready {
            return Err(ConfigError::Env {
                name: NEO_REALM_MIN_READY,
                why: format!(
                    "{} is greater than {} ({})",
                    config.realm_min_ready, NEO_REALM_POOL_MAX_READY, config.realm_pool_max_ready
                ),
            });
        }
        if let Some(text) = read(NEO_MEMORY_SAMPLE_INTERVAL_MS) {
            let value = parse_positive_u64_env(NEO_MEMORY_SAMPLE_INTERVAL_MS, &text)?;
            config.sample_interval = Duration::from_millis(value);
        }
        if let Some(text) = read(NEO_MEMORY_TELEMETRY) {
            config.telemetry_enabled = match text.as_str() {
                "on" | "1" | "true" => true,
                "off" | "0" | "false" => false,
                _ => {
                    return Err(ConfigError::Env {
                        name: NEO_MEMORY_TELEMETRY,
                        why: format!("{text:?} is not on or off"),
                    });
                }
            };
        }
        config.thresholds = parse_thresholds(&read)?;
        validate_thresholds(&config.thresholds, &|name| read(name).is_some())?;
        Ok(config)
    }

    /// `realm_min_ready` clamped to the configured maximum.
    pub(crate) fn realm_pool_min_ready(&self) -> usize {
        self.realm_min_ready.min(self.realm_pool_max_ready)
    }

    /// The JS pool budget for an effective limit: `floor(L * fraction)`, saturated.
    #[must_use]
    pub(crate) fn js_pool_bytes(&self, limit: u64) -> u64 {
        (limit as f64 * self.js_pool_fraction)
            .floor()
            .min(u64::MAX as f64) as u64
    }

    /// Derived max concurrent runs for `limit` (`None` when no limit is known): clamp of
    /// `floor(B_js / R)` to at least 1, capped by the explicit `max_concurrent` when set.
    #[must_use]
    pub(crate) fn max_concurrent_for(&self, limit: Option<u64>) -> Option<usize> {
        let reservation = u64::try_from(self.heap_reservation_bytes)
            .unwrap_or(u64::MAX)
            .max(1);
        match limit {
            Some(limit) => {
                let budget = self.js_pool_bytes(limit);
                let derived = usize::try_from(budget / reservation).unwrap_or(usize::MAX);
                let mut concurrent = derived.max(1);
                if let Some(cap) = self.max_concurrent {
                    concurrent = concurrent.min(cap.max(1));
                }
                Some(concurrent)
            }
            None => self.max_concurrent,
        }
    }
}

fn parse_thresholds(
    read: &dyn Fn(&str) -> Option<String>,
) -> Result<MemoryThresholds, ConfigError> {
    let mut thresholds = MemoryThresholds::default();
    let percent = |name: &'static str, field: &mut u8| -> Result<(), ConfigError> {
        if let Some(text) = read(name) {
            let value = parse_positive_u64_env(name, &text)?;
            if value > 100 {
                return Err(ConfigError::Env {
                    name,
                    why: format!("{text:?} is above 100 percent"),
                });
            }
            *field = u8::try_from(value).unwrap_or(100);
        }
        Ok(())
    };
    percent(NEO_MEMORY_WATCH_ENTER_PCT, &mut thresholds.watch_enter_pct)?;
    percent(NEO_MEMORY_WATCH_EXIT_PCT, &mut thresholds.watch_exit_pct)?;
    percent(
        NEO_MEMORY_PRESSURE_ENTER_PCT,
        &mut thresholds.pressure_enter_pct,
    )?;
    percent(
        NEO_MEMORY_PRESSURE_EXIT_PCT,
        &mut thresholds.pressure_exit_pct,
    )?;
    percent(
        NEO_MEMORY_CRITICAL_ENTER_PCT,
        &mut thresholds.critical_enter_pct,
    )?;
    percent(
        NEO_MEMORY_CRITICAL_EXIT_PCT,
        &mut thresholds.critical_exit_pct,
    )?;
    percent(NEO_JS_POOL_COMMITTED_PCT, &mut thresholds.js_committed_pct)?;
    if let Some(text) = read(NEO_MEMORY_ENTER_SAMPLES) {
        let value = parse_positive_u64_env(NEO_MEMORY_ENTER_SAMPLES, &text)?;
        thresholds.enter_samples = u32::try_from(value).map_err(|_| ConfigError::Env {
            name: NEO_MEMORY_ENTER_SAMPLES,
            why: format!("{text:?} is too large"),
        })?;
    }
    if let Some(text) = read(NEO_MEMORY_EXIT_SAMPLES) {
        let value = parse_positive_u64_env(NEO_MEMORY_EXIT_SAMPLES, &text)?;
        thresholds.exit_samples = u32::try_from(value).map_err(|_| ConfigError::Env {
            name: NEO_MEMORY_EXIT_SAMPLES,
            why: format!("{text:?} is too large"),
        })?;
    }
    Ok(thresholds)
}

fn validate_thresholds(
    thresholds: &MemoryThresholds,
    explicitly_set: &dyn Fn(&str) -> bool,
) -> Result<(), ConfigError> {
    let pairs: [(&'static str, u8, &'static str, u8); 3] = [
        (
            NEO_MEMORY_WATCH_ENTER_PCT,
            thresholds.watch_enter_pct,
            NEO_MEMORY_WATCH_EXIT_PCT,
            thresholds.watch_exit_pct,
        ),
        (
            NEO_MEMORY_PRESSURE_ENTER_PCT,
            thresholds.pressure_enter_pct,
            NEO_MEMORY_PRESSURE_EXIT_PCT,
            thresholds.pressure_exit_pct,
        ),
        (
            NEO_MEMORY_CRITICAL_ENTER_PCT,
            thresholds.critical_enter_pct,
            NEO_MEMORY_CRITICAL_EXIT_PCT,
            thresholds.critical_exit_pct,
        ),
    ];
    for (enter_name, enter, exit_name, exit) in pairs {
        if exit >= enter {
            // Name the variable the user set; a default pair that was not overridden would
            // otherwise be blamed on the partner variable.
            let name = if explicitly_set(exit_name) || !explicitly_set(enter_name) {
                exit_name
            } else {
                enter_name
            };
            return Err(ConfigError::Env {
                name,
                why: format!("{exit}% must be below {enter_name}={enter}% for hysteresis"),
            });
        }
    }
    if thresholds.watch_enter_pct > thresholds.pressure_enter_pct {
        return Err(ConfigError::Env {
            name: NEO_MEMORY_PRESSURE_ENTER_PCT,
            why: "the pressure enter threshold must not be below the watch enter threshold"
                .to_owned(),
        });
    }
    if thresholds.pressure_enter_pct > thresholds.critical_enter_pct {
        return Err(ConfigError::Env {
            name: NEO_MEMORY_CRITICAL_ENTER_PCT,
            why: "the critical enter threshold must not be below the pressure enter threshold"
                .to_owned(),
        });
    }
    Ok(())
}

fn non_blank(value: Option<String>) -> Option<String> {
    let trimmed = value?.trim().to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Parses a byte count: plain decimal bytes or a binary suffix (`kib`, `mib`, `gib`, and the
/// shorter `k`, `m`, `g`; `kb`/`mb`/`gb` are accepted as binary too). Strictly rejects anything
/// else, including negative numbers and unknown suffixes.
pub(crate) fn parse_bytes(text: &str) -> Result<u64, String> {
    let trimmed = text.trim();
    let digits_end = trimmed
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(trimmed.len());
    if digits_end == 0 {
        return Err(format!("{text:?} is not a byte count"));
    }
    let number: u64 = trimmed[..digits_end]
        .parse()
        .map_err(|error| format!("{text:?} is not a byte count: {error}"))?;
    let suffix = trimmed[digits_end..].trim().to_ascii_lowercase();
    let multiplier: u64 = match suffix.as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1024,
        "m" | "mb" | "mib" => 1024 * 1024,
        "g" | "gb" | "gib" => 1024 * 1024 * 1024,
        "t" | "tb" | "tib" => 1024_u64.pow(4),
        other => return Err(format!("{text:?} has an unknown byte suffix {other:?}")),
    };
    number
        .checked_mul(multiplier)
        .ok_or_else(|| format!("{text:?} is too large"))
}

fn parse_bytes_env(name: &'static str, text: &str) -> Result<u64, ConfigError> {
    parse_bytes(text).map_err(|why| ConfigError::Env { name, why })
}

fn parse_usize_env(name: &'static str, text: &str) -> Result<usize, ConfigError> {
    text.parse().map_err(|error| ConfigError::Env {
        name,
        why: format!("{text:?} is not a whole number: {error}"),
    })
}

fn parse_positive_usize_env(name: &'static str, text: &str) -> Result<usize, ConfigError> {
    let value = parse_usize_env(name, text)?;
    if value == 0 {
        return Err(ConfigError::Env {
            name,
            why: format!("{text:?} must be at least 1"),
        });
    }
    Ok(value)
}

fn parse_positive_usize_bytes_env(name: &'static str, text: &str) -> Result<usize, ConfigError> {
    let value = parse_bytes_env(name, text)?;
    let value = usize::try_from(value).map_err(|_| ConfigError::Env {
        name,
        why: format!("{text:?} is too large"),
    })?;
    if value == 0 {
        return Err(ConfigError::Env {
            name,
            why: format!("{text:?} must be at least 1"),
        });
    }
    Ok(value)
}

fn parse_positive_u64_env(name: &'static str, text: &str) -> Result<u64, ConfigError> {
    let value = u64::from_str(text).map_err(|error| ConfigError::Env {
        name,
        why: format!("{text:?} is not a whole number: {error}"),
    })?;
    if value == 0 {
        return Err(ConfigError::Env {
            name,
            why: format!("{text:?} must be at least 1"),
        });
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::error::Error;
    use std::time::Duration;

    use super::{MemoryConfig, MemoryPolicy, parse_bytes};
    use crate::config::{ConfigError, Defaults};

    fn config(vars: &[(&str, &str)]) -> Result<MemoryConfig, ConfigError> {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        MemoryConfig::from_lookup(&|name| map.get(name).cloned())
    }

    #[test]
    fn defaults_are_observe_with_the_documented_values() -> Result<(), Box<dyn Error>> {
        let config = config(&[])?;
        assert_eq!(config, MemoryConfig::default());
        assert_eq!(config.policy, MemoryPolicy::Observe);
        assert_eq!(config.limit_bytes, None);
        assert_eq!(config.heap_reservation_bytes, 64 * 1024 * 1024);
        assert_eq!(config.js_memory_bytes, Defaults::JS_MEMORY_BYTES);
        assert_eq!(config.js_pool_fraction, 0.55);
        assert_eq!(config.queue_timeout, Duration::from_secs(15));
        assert_eq!(config.realm_pool_max_ready, 8);
        assert_eq!(config.realm_min_ready, 1);
        assert_eq!(config.sample_interval, Duration::from_secs(5));
        assert_eq!(config.thresholds.watch_enter_pct, 60);
        assert_eq!(config.thresholds.watch_exit_pct, 50);
        assert_eq!(config.thresholds.pressure_enter_pct, 75);
        assert_eq!(config.thresholds.pressure_exit_pct, 60);
        assert_eq!(config.thresholds.critical_enter_pct, 85);
        assert_eq!(config.thresholds.critical_exit_pct, 70);
        assert_eq!(config.thresholds.js_committed_pct, 90);
        assert_eq!(config.thresholds.enter_samples, 3);
        assert_eq!(config.thresholds.exit_samples, 6);
        Ok(())
    }

    #[test]
    fn parses_every_override_and_byte_suffixes() -> Result<(), Box<dyn Error>> {
        let config = config(&[
            ("NEO_MEMORY_LIMIT_BYTES", "1GiB"),
            ("NEO_MEMORY_POLICY", "enforce"),
            ("NEO_RUN_MAX_CONCURRENT", "6"),
            ("NEO_RUN_HEAP_RESERVATION_BYTES", "32MiB"),
            ("NEO_RUN_QUEUE_TIMEOUT_MS", "2500"),
            ("NEO_JS_POOL_FRACTION", "0.5"),
            ("NEO_JS_MEMORY_BYTES", "67108864"),
            ("NEO_REALM_POOL_MAX_READY", "4"),
            ("NEO_REALM_MIN_READY", "0"),
            ("NEO_MEMORY_SAMPLE_INTERVAL_MS", "1000"),
            ("NEO_MEMORY_TELEMETRY", "off"),
            ("NEO_MEMORY_WATCH_ENTER_PCT", "55"),
            ("NEO_MEMORY_WATCH_EXIT_PCT", "45"),
        ])?;
        assert_eq!(config.limit_bytes, Some(1024 * 1024 * 1024));
        assert_eq!(config.policy, MemoryPolicy::Enforce);
        assert_eq!(config.max_concurrent, Some(6));
        assert_eq!(config.heap_reservation_bytes, 32 * 1024 * 1024);
        assert_eq!(config.queue_timeout, Duration::from_millis(2500));
        assert_eq!(config.js_pool_fraction, 0.5);
        assert_eq!(config.js_memory_bytes, 64 * 1024 * 1024);
        assert_eq!(config.realm_pool_max_ready, 4);
        assert_eq!(config.realm_min_ready, 0);
        assert_eq!(config.sample_interval, Duration::from_secs(1));
        assert!(!config.telemetry_enabled);
        assert_eq!(config.thresholds.watch_enter_pct, 55);
        assert_eq!(config.thresholds.watch_exit_pct, 45);
        assert_eq!(parse_bytes(" 64MiB ").unwrap(), 64 * 1024 * 1024);
        assert_eq!(parse_bytes("4096").unwrap(), 4096);
        Ok(())
    }

    #[test]
    fn reservation_follows_a_smaller_heap_override_unless_set_explicitly()
    -> Result<(), Box<dyn Error>> {
        let smaller = config(&[("NEO_JS_MEMORY_BYTES", "32MiB")])?;
        assert_eq!(smaller.heap_reservation_bytes, 32 * 1024 * 1024);
        let explicit = config(&[
            ("NEO_JS_MEMORY_BYTES", "32MiB"),
            ("NEO_RUN_HEAP_RESERVATION_BYTES", "16MiB"),
        ])?;
        assert_eq!(explicit.heap_reservation_bytes, 16 * 1024 * 1024);
        Ok(())
    }

    #[test]
    fn derived_concurrency_uses_the_js_pool_budget() -> Result<(), Box<dyn Error>> {
        let defaults = config(&[])?;
        // 1 GiB * 0.55 = 576 MiB / 64 MiB = 9 runs (floor of 576716800 / 67108864 = 8).
        assert_eq!(
            defaults.max_concurrent_for(Some(1024 * 1024 * 1024)),
            Some(8)
        );
        assert_eq!(defaults.max_concurrent_for(None), None);
        let capped = config(&[("NEO_RUN_MAX_CONCURRENT", "3")])?;
        assert_eq!(
            capped.max_concurrent_for(Some(1024 * 1024 * 1024)),
            Some(3),
            "an explicit max caps the derived value"
        );
        assert_eq!(
            capped.max_concurrent_for(None),
            Some(3),
            "without a limit an explicit max still applies in enforce mode"
        );
        let tiny = config(&[("NEO_MEMORY_LIMIT_BYTES", "128MiB")])?;
        assert_eq!(
            tiny.max_concurrent_for(Some(128 * 1024 * 1024)),
            Some(1),
            "always at least one run"
        );
        Ok(())
    }

    #[test]
    fn invalid_policy_falls_back_to_observe() -> Result<(), Box<dyn Error>> {
        let config = config(&[("NEO_MEMORY_POLICY", "strict")])?;
        assert_eq!(config.policy, MemoryPolicy::Observe);
        Ok(())
    }

    #[test]
    fn malformed_values_fail_naming_their_variable() {
        for (name, value) in [
            ("NEO_MEMORY_LIMIT_BYTES", "lots"),
            ("NEO_MEMORY_LIMIT_BYTES", "-1"),
            ("NEO_RUN_MAX_CONCURRENT", "0"),
            ("NEO_RUN_MAX_CONCURRENT", "many"),
            ("NEO_RUN_HEAP_RESERVATION_BYTES", "0"),
            ("NEO_RUN_HEAP_RESERVATION_BYTES", "lots"),
            ("NEO_RUN_QUEUE_TIMEOUT_MS", "0"),
            ("NEO_JS_POOL_FRACTION", "0"),
            ("NEO_JS_POOL_FRACTION", "1.5"),
            ("NEO_JS_POOL_FRACTION", "half"),
            ("NEO_JS_MEMORY_BYTES", "lots"),
            ("NEO_REALM_POOL_MAX_READY", "0"),
            ("NEO_REALM_POOL_MAX_READY", "1000"),
            ("NEO_REALM_MIN_READY", "9"),
            ("NEO_REALM_MIN_READY", "-1"),
            ("NEO_MEMORY_SAMPLE_INTERVAL_MS", "0"),
            ("NEO_MEMORY_WATCH_EXIT_PCT", "60"),
            ("NEO_MEMORY_CRITICAL_ENTER_PCT", "50"),
            ("NEO_MEMORY_EXIT_SAMPLES", "0"),
            ("NEO_MEMORY_TELEMETRY", "maybe"),
        ] {
            let result = config(&[(name, value)]);
            assert!(
                matches!(&result, Err(ConfigError::Env { name: failed, .. }) if *failed == name),
                "{name}={value:?} must fail naming {name}: {result:?}"
            );
        }
    }
}
