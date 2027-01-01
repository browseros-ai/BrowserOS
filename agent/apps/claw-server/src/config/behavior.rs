//! The behaviour file (`neo.toml`, named by [`super::BEHAVIOR_FILE_ENV`]): what a deployment can
//! tune about this server, and how a file written for any server version applies to this one.
//!
//! A deployment's `neo.toml` and claw-server can come from different versions. The server keeps
//! the default for an unknown section, key or value and reports it, suggesting the nearest known
//! key for likely typos. Only invalid TOML stops startup, since none of the file can be applied.

use serde::Deserialize;
use std::{fmt, num::NonZeroU32, time::Duration};

/// The server's behavior settings, fixed for the process.
///
/// Override any of the settings registered in [`KNOBS`] through `neo.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Behavior {
    pub tab_grouping: TabGrouping,
    /// Which tabs a run script may see and drive. `browser` keeps desktop ownership advisories;
    /// `task` fences scripts to their own task's tabs with a typed `page_not_in_task` error (#4143).
    pub tab_scope: TabScope,
    /// Grace after a session ends before its tabs and owned groups are cleaned up. Config
    /// passes this resolved value to both cleanup paths as `session_retention`, which also
    /// bounds the retained session state used to finish that cleanup.
    pub tab_close_after: Duration,
    /// Whether BrowserOS's DOM-only page scripts run in its isolated JavaScript world, which the
    /// page cannot see or tamper with (`browseros_core::page_js`). Off runs every script in the
    /// page's own world, as before isolated worlds; it is the rollout's off switch.
    pub isolated_world: bool,
    /// Whether pages neo acts on show the working overlay and hold the person's input until they
    /// take over (`browseros_core::overlay`). The person can still turn it off in Settings; this
    /// is the rollout's off switch.
    pub working_overlay: bool,
    /// Hard/default script budget, shared by MCP discovery, execution and saved flows.
    pub run_policy: browseros_mcp::RunPolicy,
    /// Maximum concurrently executing SDK runs across every agent connection. Further
    /// runs wait in a bounded queue instead of piling onto the browser (#4029).
    pub run_max_concurrent: NonZeroU32,
    /// How long a run may wait for a concurrency slot before failing with a typed
    /// `queue_timeout` and retry hint.
    pub run_queue_timeout: Duration,
    /// Whether page/OOPIF sessions keep a live Blink accessibility tree
    /// (`browseros_core::AccessibilityDomain`). The default (`auto`) keeps the pre-policy
    /// behaviour (domain enabled) until the product decision on eager versus on-demand trees;
    /// `never` attaches with the domain off (`Accessibility.getFullAXTree` still builds the
    /// tree on demand for snapshots/refs). Rollback: `always` or remove the key.
    pub accessibility: AccessibilityMode,
}

impl Default for Behavior {
    fn default() -> Self {
        Self {
            tab_grouping: TabGrouping::Automatic,
            tab_scope: TabScope::Browser,
            // A conversation that resumes takes its group back, so a finished group only
            // needs to outlast a short pause before it stops crowding the tab strip.
            tab_close_after: Duration::from_secs(30 * 60),
            isolated_world: true,
            working_overlay: true,
            run_policy: browseros_mcp::RunPolicy::default(),
            run_max_concurrent: NonZeroU32::new(8).unwrap_or(NonZeroU32::MIN),
            run_queue_timeout: Duration::from_secs(15),
            accessibility: AccessibilityMode::default(),
        }
    }
}

/// When the desktop session enables Chromium's `Accessibility` domain (`[browser] accessibility`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccessibilityMode {
    /// Default. Preserve the pre-policy session behaviour (domain enabled) until the product
    /// decision on on-demand trees lands.
    Auto,
    /// Keep the accessibility tree live on every attached page and OOPIF (pre-policy behaviour).
    Always,
    /// Never enable the domain; tree reads still build and return it on demand.
    Never,
}

impl Default for AccessibilityMode {
    fn default() -> Self {
        Self::Auto
    }
}

impl AccessibilityMode {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Always => "always",
            Self::Never => "never",
        }
    }

    /// The domain setting handed to `browseros_core::BrowserSession`.
    #[must_use]
    pub fn domain(self) -> browseros_core::AccessibilityDomain {
        match self {
            Self::Auto | Self::Always => browseros_core::AccessibilityDomain::Enabled,
            Self::Never => browseros_core::AccessibilityDomain::Off,
        }
    }
}

/// Who decides which tab group an agent's page joins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TabGrouping {
    /// The server keeps each session's pages in a `<client>/<task>` group that it creates,
    /// titles, collapses and closes.
    #[serde(rename = "auto")]
    Automatic,
    /// The caller manages the tab layout. A page joins a group only when the call names `groupId`.
    Explicit,
}

impl TabGrouping {
    /// The spelling the behaviour file uses.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Automatic => "auto",
            Self::Explicit => "explicit",
        }
    }

    #[must_use]
    pub fn is_automatic(self) -> bool {
        self == Self::Automatic
    }
}

/// Which tabs a run script may see and drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TabScope {
    /// Every tab is visible, with desktop ownership advisories telling the agent whose it is.
    Browser,
    /// A bound task's scripts only see its own tabs; foreign tabs fail with `page_not_in_task`.
    Task,
}

impl TabScope {
    /// The spelling the behavior file and the engine settings use.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Task => "task",
        }
    }
}

/// A behaviour file applied to the defaults, with every entry this build could not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub behavior: Behavior,
    pub ignored: Vec<Ignored>,
}

/// One entry of the behaviour file this server did not apply; the knob kept its default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ignored {
    /// `section` or `section.key`, as the file spells it.
    pub key: String,
    pub reason: String,
}

impl fmt::Display for Ignored {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.key, self.reason)
    }
}

/// One key the behaviour file may set, and how its value lands on [`Behavior`]. A value that does
/// not decode leaves the field as it was.
struct Knob {
    section: &'static str,
    key: &'static str,
    apply: fn(&mut Behavior, toml::Value) -> Result<(), toml::de::Error>,
}

/// Every key the behaviour file may set.
const KNOBS: &[Knob] = &[
    Knob {
        section: "run",
        key: "wall_timeout_seconds",
        apply: |behavior, value| {
            let seconds: NonZeroU32 = value.try_into()?;
            behavior.run_policy = browseros_mcp::RunPolicy::from_seconds(seconds);
            Ok(())
        },
    },
    Knob {
        section: "run",
        key: "max_concurrent",
        apply: |behavior, value| {
            let concurrent: NonZeroU32 = value.try_into()?;
            behavior.run_max_concurrent = concurrent;
            Ok(())
        },
    },
    Knob {
        section: "run",
        key: "queue_timeout_seconds",
        apply: |behavior, value| {
            let seconds: NonZeroU32 = value.try_into()?;
            behavior.run_queue_timeout = Duration::from_secs(u64::from(seconds.get()));
            Ok(())
        },
    },
    Knob {
        section: "tabs",
        key: "grouping",
        apply: |behavior, value| {
            behavior.tab_grouping = named(value)?;
            Ok(())
        },
    },
    Knob {
        section: "tabs",
        key: "scope",
        apply: |behavior, value| {
            behavior.tab_scope = named(value)?;
            Ok(())
        },
    },
    Knob {
        section: "tabs",
        key: "close_after_minutes",
        apply: |behavior, value| {
            let minutes: NonZeroU32 = value.try_into()?;
            behavior.tab_close_after = Duration::from_secs(u64::from(minutes.get()) * 60);
            Ok(())
        },
    },
    Knob {
        section: "scripts",
        key: "isolated_world",
        apply: |behavior, value| {
            behavior.isolated_world = value.try_into()?;
            Ok(())
        },
    },
    Knob {
        section: "pages",
        key: "working_overlay",
        apply: |behavior, value| {
            behavior.working_overlay = value.try_into()?;
            Ok(())
        },
    },
    Knob {
        section: "browser",
        key: "accessibility",
        apply: |behavior, value| {
            behavior.accessibility = named(value)?;
            Ok(())
        },
    },
];

/// Decodes a knob whose values are names. Decoding the enum straight from the value would also
/// accept TOML's table spelling of a variant (`{ auto = {} }`), applying a value of the wrong type.
fn named<T: serde::de::DeserializeOwned>(value: toml::Value) -> Result<T, toml::de::Error> {
    let name: String = value.try_into()?;
    toml::Value::String(name).try_into()
}

/// Applies a behaviour file to `defaults`. Fails only when `raw` is not TOML.
pub fn read(raw: &str, defaults: Behavior) -> Result<Applied, toml::de::Error> {
    let file: toml::Table = raw.parse()?;
    let mut behavior = defaults;
    let mut ignored = Vec::new();
    for (section, entries) in file {
        let knobs: Vec<&Knob> = KNOBS
            .iter()
            .filter(|knob| knob.section == section)
            .collect();
        if knobs.is_empty() {
            let reason = unknown_section(&section);
            ignored.push(Ignored {
                key: section,
                reason,
            });
            continue;
        }
        let toml::Value::Table(entries) = entries else {
            ignored.push(Ignored {
                reason: format!("expected a table, found {}", entries.type_str()),
                key: section,
            });
            continue;
        };
        for (key, value) in entries {
            let path = format!("{section}.{key}");
            match knobs.iter().find(|knob| knob.key == key) {
                Some(knob) => {
                    if let Err(error) = (knob.apply)(&mut behavior, value) {
                        ignored.push(Ignored {
                            key: path,
                            reason: error.message().to_string(),
                        });
                    }
                }
                None => {
                    let near = closest(&key, knobs.iter().map(|knob| knob.key))
                        .map(|near| format!("{section}.{near}"));
                    ignored.push(Ignored {
                        key: path,
                        reason: unknown("key", near),
                    });
                }
            }
        }
    }
    Ok(Applied { behavior, ignored })
}

fn unknown_section(section: &str) -> String {
    // A key written above every table header lands at the top level, where it reads as a section.
    let misplaced = KNOBS
        .iter()
        .find(|knob| knob.key == section)
        .map(|knob| format!("{}.{}", knob.section, knob.key));
    let near = misplaced
        .or_else(|| closest(section, KNOBS.iter().map(|knob| knob.section)).map(str::to_string));
    unknown("section", near)
}

fn unknown(kind: &str, near: Option<String>) -> String {
    match near {
        Some(near) => format!("unknown {kind}; did you mean `{near}`?"),
        None => format!("unknown {kind}"),
    }
}

/// The candidate within a few edits of `name`, for a typo's suggestion. The allowance grows with
/// the name so a short word is not matched to an unrelated one.
fn closest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let allowance = (name.chars().count() / 3).max(1);
    candidates
        .map(|candidate| (edit_distance(name, candidate), candidate))
        .filter(|(distance, _)| *distance <= allowance)
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, candidate)| candidate)
}

fn edit_distance(left: &str, right: &str) -> usize {
    let right: Vec<char> = right.chars().collect();
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    for (row, left_char) in left.chars().enumerate() {
        let mut current = vec![row + 1; right.len() + 1];
        for (column, right_char) in right.iter().enumerate() {
            let substitution = previous[column] + usize::from(left_char != *right_char);
            current[column + 1] = substitution
                .min(previous[column + 1] + 1)
                .min(current[column] + 1);
        }
        previous = current;
    }
    previous[right.len()]
}

#[cfg(test)]
mod tests {
    use super::{Behavior, Ignored, KNOBS, TabGrouping, TabScope, read};
    use std::time::Duration;

    fn ignored(key: &str, reason: &str) -> Ignored {
        Ignored {
            key: key.to_string(),
            reason: reason.to_string(),
        }
    }

    #[test]
    fn browser_accessibility_is_configurable_and_keeps_get_full_ax_tree_working()
    -> Result<(), toml::de::Error> {
        use super::AccessibilityMode;
        let defaults = Behavior::default();
        assert_eq!(defaults.accessibility, AccessibilityMode::Auto);
        // The policy knob preserves the pre-policy desktop behaviour by default.
        assert_eq!(
            defaults.accessibility.domain(),
            browseros_core::AccessibilityDomain::Enabled
        );
        for (raw, mode) in [
            ("auto", AccessibilityMode::Auto),
            ("always", AccessibilityMode::Always),
            ("never", AccessibilityMode::Never),
        ] {
            let applied = read(
                &format!("[browser]\naccessibility = \"{raw}\"\n"),
                defaults,
            )?;
            assert!(applied.ignored.is_empty(), "{:?}", applied.ignored);
            assert_eq!(applied.behavior.accessibility, mode);
            assert_eq!(mode.as_str(), raw);
        }
        assert_eq!(
            AccessibilityMode::Always.domain(),
            browseros_core::AccessibilityDomain::Enabled
        );
        assert_eq!(
            AccessibilityMode::Never.domain(),
            browseros_core::AccessibilityDomain::Off
        );
        let invalid = read("[browser]\naccessibility = \"sometimes\"\n", defaults)?;
        assert_eq!(invalid.behavior, defaults);
        assert_eq!(invalid.ignored[0].key, "browser.accessibility");
        Ok(())
    }

    #[test]
    fn run_wall_timeout_is_a_recognized_deployment_setting() -> Result<(), toml::de::Error> {
        let applied = read("[run]\nwall_timeout_seconds = 120\n", Behavior::default())?;
        assert!(applied.ignored.is_empty(), "{:?}", applied.ignored);
        assert_eq!(
            applied.behavior.run_policy.wall_timeout(),
            Duration::from_secs(120)
        );
        Ok(())
    }

    #[test]
    fn run_concurrency_limiter_is_a_recognized_deployment_setting() -> Result<(), toml::de::Error> {
        let defaults = Behavior::default();
        assert_eq!(defaults.run_max_concurrent.get(), 8);
        assert_eq!(defaults.run_queue_timeout, Duration::from_secs(15));
        let applied = read(
            "[run]\nmax_concurrent = 2\nqueue_timeout_seconds = 4\n",
            defaults,
        )?;
        assert!(applied.ignored.is_empty(), "{:?}", applied.ignored);
        assert_eq!(applied.behavior.run_max_concurrent.get(), 2);
        assert_eq!(applied.behavior.run_queue_timeout, Duration::from_secs(4));
        for raw in ["0", "-1", "true"] {
            let applied = read(&format!("[run]\nmax_concurrent = {raw}\n"), defaults)?;
            assert_eq!(applied.behavior, defaults);
            assert_eq!(applied.ignored[0].key, "run.max_concurrent");
        }
        Ok(())
    }

    #[test]
    fn tabs_scope_opts_into_task_fencing() -> Result<(), toml::de::Error> {
        let defaults = Behavior::default();
        assert_eq!(defaults.tab_scope, TabScope::Browser);
        let applied = read("[tabs]\nscope = \"task\"\n", defaults)?;
        assert!(applied.ignored.is_empty(), "{:?}", applied.ignored);
        assert_eq!(applied.behavior.tab_scope, TabScope::Task);
        assert_eq!(TabScope::Task.as_str(), "task");
        let applied = read("[tabs]\nscope = \"browser\"\n", defaults)?;
        assert_eq!(applied.behavior.tab_scope, TabScope::Browser);
        let invalid = read("[tabs]\nscope = \"all\"\n", defaults)?;
        assert_eq!(invalid.behavior, defaults);
        assert_eq!(invalid.ignored[0].key, "tabs.scope");
        Ok(())
    }

    #[test]
    fn invalid_run_budgets_warn_and_retain_the_default() -> Result<(), toml::de::Error> {
        let defaults = Behavior::default();
        assert_eq!(defaults.run_policy.wall_timeout(), Duration::from_secs(60));
        for raw in ["0", "-1", "1.5", "true", "\"120\"", "4294967296"] {
            let applied = read(&format!("[run]\nwall_timeout_seconds = {raw}\n"), defaults)?;
            assert_eq!(applied.behavior, defaults);
            assert_eq!(applied.ignored.len(), 1);
            assert_eq!(applied.ignored[0].key, "run.wall_timeout_seconds");
        }
        Ok(())
    }

    #[test]
    fn tests_that_known_keys_override_the_defaults_and_absent_ones_keep_them()
    -> Result<(), toml::de::Error> {
        let applied = read(
            "[tabs]\ngrouping = \"explicit\"\n[scripts]\nisolated_world = false\n",
            Behavior::default(),
        )?;
        assert_eq!(applied.behavior.tab_grouping, TabGrouping::Explicit);
        assert!(!applied.behavior.isolated_world);
        assert!(applied.ignored.is_empty());

        for unset in [
            "",
            "# [tabs]\n# grouping = \"explicit\"\n",
            "[tabs]\n[scripts]\n",
        ] {
            let applied = read(unset, Behavior::default())?;
            assert_eq!(applied.behavior, Behavior::default(), "{unset:?}");
            assert!(applied.ignored.is_empty(), "{unset:?}");
        }
        Ok(())
    }

    #[test]
    fn tests_that_what_a_newer_file_adds_keeps_its_default_and_is_reported()
    -> Result<(), toml::de::Error> {
        let applied = read(
            "[tabs]\ngrouping = \"manual\"\nlimit = 4\n[scripts]\nisolated_world = \"yes\"\n[memory]\nbudget = 1\n",
            Behavior::default(),
        )?;
        assert_eq!(applied.behavior, Behavior::default());
        assert_eq!(
            applied.ignored,
            [
                ignored("memory", "unknown section"),
                ignored(
                    "scripts.isolated_world",
                    "invalid type: string \"yes\", expected a boolean"
                ),
                ignored(
                    "tabs.grouping",
                    "unknown variant `manual`, expected `auto` or `explicit`"
                ),
                ignored("tabs.limit", "unknown key"),
            ]
        );
        Ok(())
    }

    #[test]
    fn tests_that_a_near_miss_names_the_key_it_probably_meant() -> Result<(), toml::de::Error> {
        let applied = read(
            "grouping = \"explicit\"\n[tab]\ngrouping = \"explicit\"\n[scripts]\nisolated_wrold = false\n",
            Behavior::default(),
        )?;
        assert_eq!(applied.behavior, Behavior::default());
        assert_eq!(
            applied.ignored,
            [
                ignored("grouping", "unknown section; did you mean `tabs.grouping`?"),
                ignored(
                    "scripts.isolated_wrold",
                    "unknown key; did you mean `scripts.isolated_world`?"
                ),
                ignored("tab", "unknown section; did you mean `tabs`?"),
            ]
        );
        Ok(())
    }

    #[test]
    fn tests_that_a_named_value_written_as_a_table_is_reported() -> Result<(), toml::de::Error> {
        let applied = read("[tabs]\ngrouping = { auto = {} }\n", Behavior::default())?;
        assert_eq!(applied.behavior, Behavior::default());
        assert_eq!(
            applied.ignored,
            [ignored(
                "tabs.grouping",
                "invalid type: map, expected a string"
            )]
        );
        Ok(())
    }

    #[test]
    fn tests_that_a_known_section_written_as_a_value_is_reported() -> Result<(), toml::de::Error> {
        let applied = read("tabs = \"auto\"\n", Behavior::default())?;
        assert_eq!(applied.behavior, Behavior::default());
        assert_eq!(
            applied.ignored,
            [ignored("tabs", "expected a table, found string")]
        );
        Ok(())
    }

    #[test]
    fn tests_that_a_file_that_is_not_toml_is_an_error() {
        assert!(read("[tabs\ngrouping = auto\n", Behavior::default()).is_err());
    }

    /// The server tolerates unknown settings, so check the sample in both directions.
    #[test]
    fn tests_that_the_sample_documents_every_knob_and_each_applies()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/neo.toml");
        let sample = std::fs::read_to_string(&path)?;
        let uncommented = sample
            .lines()
            .map(|line| match line.strip_prefix("# ") {
                Some(rest) if is_table_header(rest) || is_assignment(rest) => rest,
                _ => line,
            })
            .collect::<Vec<_>>()
            .join("\n");

        let applied = read(&uncommented, Behavior::default())?;
        assert!(applied.ignored.is_empty(), "{:?}", applied.ignored);
        assert_eq!(applied.behavior, Behavior::default());
        let documented: toml::Table = uncommented.parse()?;
        for knob in KNOBS {
            assert!(
                documented
                    .get(knob.section)
                    .and_then(|section| section.get(knob.key))
                    .is_some(),
                "{}.{} is not documented in {}",
                knob.section,
                knob.key,
                path.display()
            );
        }
        Ok(())
    }

    fn is_table_header(line: &str) -> bool {
        line.strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .is_some_and(is_identifier)
    }

    fn is_assignment(line: &str) -> bool {
        line.split_once(" = ")
            .is_some_and(|(key, value)| is_identifier(key) && !value.is_empty())
    }

    fn is_identifier(text: &str) -> bool {
        !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    }
}
