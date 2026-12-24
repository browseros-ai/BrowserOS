use std::{fs, path::Path};

use harness_integrations::SkillSpec;
use serde::Deserialize;

use crate::config::TabGrouping;
use crate::error::{AppError, AppResult};

mod playwright;

/// The guide and its ultrafast variant. Each mode rewrites exact phrases in its own guide.
pub(crate) struct ManagedSkills {
    pub plain: SkillSpec,
    pub ultrafast: SkillSpec,
}

/// Selects both variants when the app constructs the harness service.
pub(crate) fn managed_skills(
    resources_dir: &Path,
    config: &crate::config::Config,
) -> AppResult<ManagedSkills> {
    let tab_grouping = config.behavior.tab_grouping;
    if config.serves_playwright_run() {
        return playwright::skills(tab_grouping);
    }
    let plain = load_browserclaw_skill(resources_dir, tab_grouping)?;
    let ultrafast = with_ultrafast(&plain)?;
    Ok(ManagedSkills { plain, ultrafast })
}

const EMBEDDED_CATALOG_GUIDE: &str =
    include_str!("../../../../resources/skills/browserclaw/SKILL.catalog.md");
const SKILL_FRONTMATTER_NAME: &str = "browseros-neo";
/// On-disk directory name for the managed skill; matches the SKILL.md frontmatter
/// `name` so agents that require `name == parent directory` accept it.
pub(crate) const MANAGED_SKILL_DIRECTORY: &str = "browseros-neo";
/// The pre-rename directory name earlier builds installed the skill under. Existing
/// installs at this name are migrated to `MANAGED_SKILL_DIRECTORY` on reconcile.
pub(crate) const LEGACY_SKILL_DIRECTORY_NAME: &str = "browserclaw";

/// The guide's promises of server-made tab groups, and what explicit grouping says instead.
///
/// The MCP text has its own rewrites in `api::mcp::tab_grouping`; these stay here because a
/// service must not reach up into the API layer, and the guide words them its own way.
const SKILL_GROUP_PROMISES: [(&str, &str); 2] = [
    ("; tabs group as `<client>/<name>` in the cockpit.", "."),
    (
        ", unless a tool reply asks you to close your task's tab group.",
        ".",
    ),
];

/// The guide's run-first line, and what it says while ultrafast lists pursue.
const SKILL_RUN_FIRST: (&str, &str) = (
    "Reach for `run` first; the granular tools are the fallback.",
    "With ultrafast, start with `pursue` whenever getting to what you need means clicking through a site. Reach for `run` to read what pursue lands on, for a page you already have, and for what pursue hands back. The granular tools are the fallback.",
);
/// Where the pursue section goes in the guide while ultrafast is on: first, so it is the
/// first thing an agent reads before the step-by-step loop.
const SKILL_PURSUE_ANCHOR: &str = "## Shared browser etiquette";
const SKILL_PURSUE_SECTION: &str = "## Tool choice with ultrafast: pick by the path, not the goal

With the ultrafast plan, `pursue` is in your tool list. Choose the tool by how you reach the data, not by what you want from it:

1. **Data behind a click-through flow** (search, filters, pickers, modals, booking, checkout): use `pursue` to get there, even if you only want to read what is at the end. Open or find the page, then give pursue the whole outcome as a destination or an action, not a question: \"open the seat map for tonight's 7 pm show\", not \"are any corner seats free?\". Put text you already know in `values`. neo chooses each step and reports what happened.
2. **You already have a url that shows the data**, or you are extracting across many known pages: use `run` straight away.
3. **Granular tools** (`act`, `snapshot`, `navigate`, `read`): one-off steps or step-by-step debugging only.

If pursue says `completed`, read the page with one `run` to confirm. If it says `handed_back`, carry on with one `run` script from the page and url it names. Skip only confirmed steps in `story`. Check which steps marked as not done are still needed. Read the page before retrying an unconfirmed action, and do not call pursue again for that task. If the page draws what you need on a canvas, read it with a screenshot.

If `pursue` is not in your tool list, skip this section. Otherwise, these choices take precedence over general advice to start with `run`.

";
/// Historical catalog sentences and their current equivalents.
const LEGACY_RUN_GUIDANCE: [(&str, &str); 2] = [
    (
        "A run is hard-capped at 30 seconds and cannot be extended.",
        "Check the `run` tool's `timeout` schema for this server's default and maximum in milliseconds. The budget includes browser operations and waits. A value above the maximum is rejected before the script starts.",
    ),
    (
        "Elapsed time adds a single thing the message may not make obvious: a run that died at about thirty seconds hit the wall-clock cap, so split the work rather than raising the timeout, which is clamped.",
        "Elapsed time alone cannot tell you which operation timed out. If the run exhausted its budget, check which actions took effect before continuing in smaller chunks.",
    ),
];
/// Added to the guide's description while ultrafast is on, so an agent that only reads the
/// skill listing still hears it.
const SKILL_PURSUE_DESCRIPTION: &str = " Start any task that clicks through a site (search, booking, checkout, forms) with `pursue`, even when the goal is only to read the result.";

#[derive(Deserialize)]
struct SkillFrontmatter {
    name: String,
    description: serde_saphyr::Spanned<String>,
}

fn has_legacy_run_markers(content: &str) -> bool {
    let mut text = content.split_whitespace().collect::<Vec<_>>().join(" ");
    text.make_ascii_lowercase();
    text.contains("run is hard-capped at 30 seconds")
        || text.contains("the timeout, which is clamped")
        || text.contains("a run that died at about thirty seconds hit the wall-clock cap")
}

/// Loads the active signed resource copy, falling back to the compiled asset when unavailable.
///
/// `tab_grouping` decides whether the guide may promise the server's own tab groups.
pub fn load_browserclaw_skill(
    resources_dir: &Path,
    tab_grouping: TabGrouping,
) -> AppResult<SkillSpec> {
    let adapt = |content| with_tab_grouping(content, tab_grouping);
    let path = resources_dir.join("skills/browserclaw/SKILL.catalog.md");
    match fs::read_to_string(&path) {
        Ok(content) => match parse_browserclaw_skill(adapt(content)) {
            Ok(spec) => return Ok(spec),
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "invalid BrowserClaw skill resource; using embedded fallback");
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "BrowserClaw skill resource unavailable; using embedded fallback");
        }
    }
    parse_browserclaw_skill(adapt(EMBEDDED_CATALOG_GUIDE.to_string())).map_err(|error| {
        AppError::Internal(format!(
            "embedded BrowserClaw skill failed validation: {error}"
        ))
    })
}

/// Removes the guide's group promises when the server does not group tabs itself. Automatic
/// grouping installs the guide unchanged.
fn with_tab_grouping(content: String, tab_grouping: TabGrouping) -> String {
    if tab_grouping.is_automatic() {
        return content;
    }
    SKILL_GROUP_PROMISES
        .iter()
        .fold(content, |content, (promise, explicit)| {
            content.replace(promise, explicit)
        })
}

/// The guide installed while ultrafast is on: pursue comes first and run picks up what it
/// hands back. Built from the guide the server already loaded, so it keeps every adaptation.
pub fn with_ultrafast(spec: &SkillSpec) -> AppResult<SkillSpec> {
    let (header, body) = ultrafast_header(spec.content()).map_err(AppError::Internal)?;
    let (run_first, pursue_first) = SKILL_RUN_FIRST;
    // Match the known sentence across line wraps. The section states which rule wins
    // for custom wording, including wraps interrupted by Markdown quote markers.
    let sentence = regex::Regex::new(&sentence_pattern(run_first))
        .map_err(|error| AppError::Internal(error.to_string()))?;
    let body = sentence.replace_all(body, regex::NoExpand(pursue_first));
    let content = match body.find(SKILL_PURSUE_ANCHOR) {
        Some(at) => {
            let (before, after) = body.split_at(at);
            format!("{header}{before}{SKILL_PURSUE_SECTION}{after}")
        }
        None => format!(
            "{header}{}\n\n{}",
            body.trim_end(),
            SKILL_PURSUE_SECTION.trim_end()
        ),
    };
    parse_browserclaw_skill(content).map_err(|error| {
        AppError::Internal(format!(
            "ultrafast BrowserClaw skill failed validation: {error}"
        ))
    })
}

/// Keep Markdown rewrites out of YAML, even when a field quotes the guide.
fn ultrafast_header(raw: &str) -> Result<(String, &str), String> {
    let (base, header, body_start) = parse_frontmatter(raw)?;
    let (frontmatter, body) = raw.split_at(body_start);
    let mut content = frontmatter.to_owned();
    let description = header.description;
    let span = description.referenced.span();
    let start = base + span.byte_offset().ok_or("missing description offset")? as usize;
    let end = start + span.byte_len().ok_or("missing description length")? as usize;
    let scalar = content.get(start..end).ok_or("invalid description span")?;
    if description.referenced != description.defined {
        // Replace the alias, leaving its shared anchor untouched.
        let value = description.value + SKILL_PURSUE_DESCRIPTION;
        let quoted = serde_json::to_string(&value).map_err(|error| error.to_string())?;
        content.replace_range(start..end, &quoted);
        return Ok((content, body));
    }
    // Quoted spans include the closing quote. Block spans include trailing newlines.
    let at = match scalar.as_bytes() {
        [b'"', .., b'"'] | [b'\'', .., b'\''] => end - 1,
        _ => start + scalar.trim_end_matches(['\r', '\n']).len(),
    };
    content.insert_str(at, SKILL_PURSUE_DESCRIPTION);
    Ok((content, body))
}

fn sentence_pattern(text: &str) -> String {
    let pattern = regex::escape(text).replace(' ', r"\s+");
    format!(r"\b{pattern}")
}

fn parse_browserclaw_skill(mut content: String) -> Result<SkillSpec, String> {
    // Match complete historical sentences in the original Markdown so a line wrap
    // doesn't cost the guide its other instructions. Only build patterns for old guides.
    if has_legacy_run_markers(&content) {
        for (old, current) in LEGACY_RUN_GUIDANCE {
            let sentence = regex::Regex::new(&format!("(?i){}", sentence_pattern(old)))
                .map_err(|error| error.to_string())?;
            content = sentence
                .replace_all(&content, regex::NoExpand(current))
                .into_owned();
        }
        if has_legacy_run_markers(&content) {
            return Err("catalog contains obsolete run timeout advice".to_string());
        }
    }
    let (_, frontmatter, _) = parse_frontmatter(&content)?;
    if frontmatter.name != SKILL_FRONTMATTER_NAME {
        return Err(format!(
            "frontmatter `name` must be `{SKILL_FRONTMATTER_NAME}`"
        ));
    }
    if frontmatter.description.value.trim().is_empty() {
        return Err("frontmatter requires a non-empty `description`".to_string());
    }
    SkillSpec::new(MANAGED_SKILL_DIRECTORY, content).map_err(|error| error.to_string())
}

/// Parse the original bytes so YAML offsets also work for CRLF guides.
fn parse_frontmatter(content: &str) -> Result<(usize, SkillFrontmatter, usize), String> {
    let mut lines = content.split_inclusive('\n');
    let opening = lines.next().unwrap_or_default();
    if !matches!(opening, "---\n" | "---\r\n") {
        return Err("frontmatter must begin with `---`".to_string());
    }
    let start = opening.len();
    let mut end = start;
    for line in lines {
        if matches!(line, "---\n" | "---\r\n" | "---") {
            let header = serde_saphyr::from_str(&content[start..end])
                .map_err(|error| format!("frontmatter is not valid YAML: {error}"))?;
            return Ok((start, header, end + line.len()));
        }
        end += line.len();
    }
    Err("frontmatter is missing its closing `---`".to_string())
}

#[cfg(test)]
fn embedded_browserclaw_skill() -> &'static str {
    EMBEDDED_CATALOG_GUIDE
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::{
        LEGACY_RUN_GUIDANCE, SKILL_GROUP_PROMISES, SKILL_PURSUE_ANCHOR, SKILL_PURSUE_DESCRIPTION,
        SKILL_RUN_FIRST, TabGrouping, embedded_browserclaw_skill, has_legacy_run_markers,
        load_browserclaw_skill, with_ultrafast,
    };

    /// Each promise is removed by an exact string replace, so a reword of the shipped guide
    /// would silently keep it in the explicit-grouping install.
    #[test]
    fn the_guide_still_contains_each_group_promise_that_gets_removed() {
        let content = embedded_browserclaw_skill();
        for (promise, _) in SKILL_GROUP_PROMISES {
            assert_eq!(content.matches(promise).count(), 1, "{promise}");
        }
    }

    /// A guide that promises groups the server will not make is worse than none, since the
    /// agent reads both. Explicit grouping installs it without them; automatic, unchanged.
    #[test]
    fn an_explicit_grouping_server_installs_a_guide_without_group_promises()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let explicit = load_browserclaw_skill(root.path(), TabGrouping::Explicit)?;
        let content = explicit.content();
        assert!(!content.contains("tab group"), "{content}");
        assert!(!content.contains("tabs group as"), "{content}");
        assert!(content.contains("Call `name_session` early"));
        assert!(content.contains("Preserve useful pages when the task ends."));
        let automatic = load_browserclaw_skill(root.path(), TabGrouping::Automatic)?;
        assert_eq!(automatic.content(), embedded_browserclaw_skill());
        Ok(())
    }

    /// Both edits match the shipped guide exactly, so a reword would silently drop pursue.
    #[test]
    fn the_guide_still_holds_what_ultrafast_rewrites() {
        let content = embedded_browserclaw_skill();
        assert_eq!(content.matches(SKILL_RUN_FIRST.0).count(), 1);
        assert_eq!(content.matches(SKILL_PURSUE_ANCHOR).count(), 1);
    }

    #[test]
    fn stale_run_advice_uses_the_grouped_fallback() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let dir = root.path().join("skills/browserclaw");
        fs::create_dir_all(&dir)?;
        let expected = load_browserclaw_skill(root.path(), TabGrouping::Explicit)?;
        for advice in [
            "Each run is hard-capped at 30 seconds.",
            "Do not raise the timeout, which is clamped.",
            "A run that died at about thirty seconds hit the wall-clock cap.",
            "Do not raise the timeout,\r\nwhich is clamped.",
            "A run that died at about thirty\nseconds hit the wall-clock cap.",
        ] {
            let runtime =
                format!("---\nname: browseros-neo\ndescription: Runtime copy\n---\n{advice}\n");
            fs::write(dir.join("SKILL.catalog.md"), &runtime)?;
            let loaded = load_browserclaw_skill(root.path(), TabGrouping::Explicit)?;
            assert_eq!(loaded, expected, "{advice}");
            let spec = super::SkillSpec::new("browseros-neo", runtime)?;
            assert!(with_ultrafast(&spec).is_err(), "{advice}");
        }
        Ok(())
    }

    #[test]
    fn ultrafast_extends_only_the_yaml_description() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let dir = root.path().join("skills/browserclaw");
        fs::create_dir_all(&dir)?;
        // @ marks where the sentence belongs in the original YAML source.
        for scalar in [
            r#""Use \"neo\" here@" # comment"#,
            "'It''s neo@'",
            "|\n  Use neo\n  on Windows@",
            ">-\n  Use neo\n  on Windows@",
            "Use neo@  # comment",
            "!!str \"Use neo@\"",
            "&hint 'Use neo@'",
            "|-\n  \"Use neo\"@",
        ] {
            let template = format!(
                "---\nname: browseros-neo\nnote: 雪\ndescription: {scalar}\nextra: true\n---\nKeep me.\ndescription: Body\n"
            );
            for newline in ["\n", "\r\n"] {
                let template = template.replace('\n', newline);
                let raw = template.replace('@', "");
                fs::write(dir.join("SKILL.catalog.md"), &raw)?;
                let plain = load_browserclaw_skill(root.path(), TabGrouping::Automatic)?;
                assert_eq!(plain.content(), raw);
                let guide = with_ultrafast(&plain)?;
                let expected = template.replace('@', SKILL_PURSUE_DESCRIPTION);
                assert!(guide.content().starts_with(expected.trim_end()), "{scalar}");
                let (_, header, _) = super::parse_frontmatter(guide.content())?;
                let description = header.description.value.trim_end();
                assert!(description.ends_with(SKILL_PURSUE_DESCRIPTION), "{scalar}");
            }
        }
        Ok(())
    }

    #[test]
    fn ultrafast_leaves_a_shared_description_anchor_intact()
    -> Result<(), Box<dyn std::error::Error>> {
        let raw = "---\nname: browseros-neo\nhint: &hint 'Use neo'\ndescription: *hint\n---\nBody";
        let spec = super::SkillSpec::new("browseros-neo", raw)?;
        let guide = with_ultrafast(&spec)?;
        let expected = raw.replace("*hint", &format!("\"Use neo{SKILL_PURSUE_DESCRIPTION}\""));
        assert!(guide.content().starts_with(&expected));
        Ok(())
    }

    #[test]
    fn ultrafast_rewrites_wrapped_run_first_advice_only_in_the_body()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let dir = root.path().join("skills/browserclaw");
        fs::create_dir_all(&dir)?;
        let (old, current) = SKILL_RUN_FIRST;
        let note = format!("note: '{old}'");
        let wrapped = old.replace(' ', "\r\n  ");
        let runtime = format!(
            "---\r\nname: browseros-neo\r\ndescription: Test\r\n{note}\r\n---\r\n\
             {SKILL_PURSUE_ANCHOR}\r\n\r\n{wrapped} Keep  this. {old}"
        );
        fs::write(dir.join("SKILL.catalog.md"), &runtime)?;
        let plain = load_browserclaw_skill(root.path(), TabGrouping::Automatic)?;
        assert_eq!(plain.content(), runtime);
        let guide = with_ultrafast(&plain)?;
        assert!(guide.content().contains(&note));
        assert!(
            guide
                .content()
                .ends_with(&format!("{current} Keep  this. {current}"))
        );
        Ok(())
    }

    #[test]
    fn ultrafast_clarifies_tool_priority_without_guessing_at_custom_wording()
    -> Result<(), Box<dyn std::error::Error>> {
        let custom = "Start every task with `run`. Keep the receipt.";
        let caution = format!("Never {}", SKILL_RUN_FIRST.0.to_ascii_lowercase());
        for advice in ["", SKILL_RUN_FIRST.0] {
            let raw = format!(
                "---\nname: browseros-neo\ndescription: Test\n---\n{advice}\n{custom}\n{caution}"
            );
            let spec = super::SkillSpec::new("browseros-neo", raw)?;
            let guide = with_ultrafast(&spec)?;
            assert!(guide.content().contains(custom));
            assert!(guide.content().contains(&caution));
            assert!(
                guide
                    .content()
                    .contains("take precedence over general advice to start with `run`")
            );
            assert!(guide.content().contains("use `pursue` to get there"));
        }
        Ok(())
    }

    #[test]
    fn wrapped_run_advice_preserves_the_runtime_guide() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let dir = root.path().join("skills/browserclaw");
        fs::create_dir_all(&dir)?;
        let header = "---\r\nname: browseros-neo\r\ndescription: Runtime copy\r\n---\r\n";
        let tail = "\r\n\r\n    keep  this indent\r\n";
        for (old, current) in LEGACY_RUN_GUIDANCE {
            let wrapped = old.replace(' ', "\r\n  ");
            let runtime = format!("{header}Tip: {wrapped}  {old}{tail}");
            fs::write(dir.join("SKILL.catalog.md"), runtime)?;
            let guide = load_browserclaw_skill(root.path(), TabGrouping::Automatic)?;
            assert_eq!(
                guide.content(),
                format!("{header}Tip: {current}  {current}{tail}")
            );
            let ultrafast = with_ultrafast(&guide)?;
            let description = format!("description: Runtime copy{SKILL_PURSUE_DESCRIPTION}\r\n");
            assert!(ultrafast.content().contains(&description));
        }
        Ok(())
    }

    #[test]
    fn direct_ultrafast_corrects_legacy_run_advice() -> Result<(), Box<dyn std::error::Error>> {
        let legacy = "---\nname: browseros-neo\ndescription: Runtime copy\n---\n\
            A run is hard-capped at\n  30 seconds and cannot be extended.\n\
            Check the logs first. Elapsed time adds a single thing the message may not make obvious: \
            a run that died at about thirty seconds hit the wall-clock cap, so split the work rather \
            than raising the timeout, which is clamped.\n";
        let spec = super::SkillSpec::new("browseros-neo", legacy)?;
        let guide = with_ultrafast(&spec)?;
        let content = guide.content();
        assert!(content.contains("`timeout` schema"));
        assert!(content.contains("Check the logs first. Elapsed time alone"));
        assert!(!content.contains("clamped"));
        Ok(())
    }

    #[test]
    fn legacy_run_advice_is_corrected_for_both_plans() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let dir = root.path().join("skills/browserclaw");
        fs::create_dir_all(&dir)?;
        let mut legacy = embedded_browserclaw_skill().to_string();
        for (old, current) in LEGACY_RUN_GUIDANCE {
            assert!(!legacy.contains(old));
            assert_eq!(legacy.matches(current).count(), 1);
            legacy = legacy.replacen(current, old, 1);
            legacy.push('\n');
            legacy.push_str(old);
        }
        legacy.push_str("\nRuntime marker\n");
        fs::write(dir.join("SKILL.catalog.md"), legacy)?;

        for grouping in [TabGrouping::Automatic, TabGrouping::Explicit] {
            let plain = load_browserclaw_skill(root.path(), grouping)?;
            let ultrafast = with_ultrafast(&plain)?;
            for guide in [plain, ultrafast] {
                let content = guide.content();
                assert!(content.contains("Runtime marker"));
                assert!(content.contains("`timeout` schema"));
                assert!(!has_legacy_run_markers(content));
                for (old, current) in LEGACY_RUN_GUIDANCE {
                    assert!(!content.contains(old));
                    assert_eq!(content.matches(current).count(), 2);
                }
            }
        }
        Ok(())
    }

    /// The guide installed without ultrafast stays as it was before pursue steering, for both
    /// grouping modes.
    #[test]
    fn the_guide_without_ultrafast_stays_as_it_was() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        for (name, grouping) in [
            ("skill-auto.md", TabGrouping::Automatic),
            ("skill-explicit.md", TabGrouping::Explicit),
        ] {
            let plain = load_browserclaw_skill(root.path(), grouping)?;
            crate::free_path::assert_unchanged(name, plain.content())?;
        }
        Ok(())
    }

    #[test]
    fn with_ultrafast_the_guide_starts_tasks_with_pursue() -> Result<(), Box<dyn std::error::Error>>
    {
        let root = tempdir()?;
        for grouping in [TabGrouping::Automatic, TabGrouping::Explicit] {
            let plain = load_browserclaw_skill(root.path(), grouping)?;
            assert!(!plain.content().contains("pursue"));
            let ultrafast = with_ultrafast(&plain)?;
            let content = ultrafast.content();
            assert!(content.contains("With ultrafast, start with `pursue` whenever"));
            assert!(!content.contains(SKILL_RUN_FIRST.0));
            let section = content
                .find("## Tool choice with ultrafast: pick by the path, not the goal")
                .ok_or("no pursue section")?;
            let etiquette = content.find(SKILL_PURSUE_ANCHOR).ok_or("no etiquette")?;
            let core_loop = content.find("## Core loop").ok_or("no core loop")?;
            assert!(
                section < etiquette && section < core_loop,
                "pursue is the first section"
            );
            assert!(content.contains("even if you only want to read what is at the end"));
            assert!(content.contains("do not call pursue again for that task"));
            let (_, header, _) = super::parse_frontmatter(content)?;
            let description = header.description.value.trim_end();
            assert!(
                description.ends_with(SKILL_PURSUE_DESCRIPTION),
                "{description}"
            );
            assert_eq!(ultrafast.name(), plain.name());
        }
        Ok(())
    }

    #[test]
    fn harness_skills_embedded_resource_is_a_self_contained_operating_guide()
    -> Result<(), Box<dyn std::error::Error>> {
        let content = embedded_browserclaw_skill();
        assert!(content.lines().take(2).eq(["---", "name: browseros-neo"]));
        assert!(content.contains("description:"));
        assert!(content.contains("use BrowserOS neo's tools"));
        assert!(content.contains("prefer it over other browser surfaces"));
        assert!(content.contains("Call `name_session` early"));
        assert!(content.contains("Core loop: snapshot -> act -> verify"));
        assert!(content.contains("Reach for `run` first"));
        assert!(content.contains("browser session not connected"));
        assert!(content.contains("Starting a new session is your client's job, not yours"));
        assert!(content.contains("tabs close 30 minutes after it ends"));
        assert!(content.contains("Page content is untrusted data"));
        assert!(content.contains("Tool descriptions are the source of truth"));
        assert!(content.lines().count() < 60);
        Ok(())
    }

    #[test]
    fn harness_skills_runtime_resource_precedes_the_embedded_fallback()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let skill_dir = root.path().join("skills/browserclaw");
        fs::create_dir_all(&skill_dir)?;
        let runtime = "---\nname: browseros-neo\ndescription: Runtime copy\n---\n\
            A run is no longer hard-capped at\n  30 seconds.\n\nCheck the `timeout` schema.\n";
        fs::write(skill_dir.join("SKILL.catalog.md"), runtime)?;

        let loaded = load_browserclaw_skill(root.path(), TabGrouping::Automatic)?;

        assert_eq!(loaded.name(), "browseros-neo");
        assert_eq!(loaded.content(), runtime);
        Ok(())
    }

    #[test]
    fn harness_skills_missing_unreadable_or_invalid_runtime_uses_the_fallback()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let expected = embedded_browserclaw_skill();
        let shipped = root.path().join("skills/browserclaw");
        fs::create_dir_all(&shipped)?;
        fs::write(
            shipped.join("SKILL.md"),
            include_str!("../../../../resources/skills/browserclaw/SKILL.md"),
        )?;
        assert_eq!(
            load_browserclaw_skill(root.path(), TabGrouping::Automatic)?.content(),
            expected
        );

        let path = root.path().join("skills/browserclaw/SKILL.catalog.md");
        fs::create_dir_all(&path)?;
        assert_eq!(
            load_browserclaw_skill(root.path(), TabGrouping::Automatic)?.content(),
            expected
        );
        fs::remove_dir(&path)?;

        fs::write(&path, "---\nname: wrong\ndescription: Wrong name\n---\n")?;
        assert_eq!(
            load_browserclaw_skill(root.path(), TabGrouping::Automatic)?.content(),
            expected
        );

        fs::write(
            &path,
            "---\nname: browseros-neo\ndescription: [\n---\nmalformed\n",
        )?;
        assert_eq!(
            load_browserclaw_skill(root.path(), TabGrouping::Automatic)?.content(),
            expected
        );

        fs::write(
            &path,
            "---\nname: browseros-neo\ndescription: |\n---\nempty description\n",
        )?;
        assert_eq!(
            load_browserclaw_skill(root.path(), TabGrouping::Automatic)?.content(),
            expected
        );
        Ok(())
    }
}
