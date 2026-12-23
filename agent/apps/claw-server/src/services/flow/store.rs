//! flow.md: the verified flow beside a skill's SKILL.md. YAML frontmatter (each value written
//! as JSON, which YAML reads as a flow scalar), then one `### step N` heading and fenced `js`
//! block per prose step. The step the flow must not repeat is headed `### step N (commit)`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

pub const FLOW_FILE: &str = "flow.md";
/// Upper bound on one step's source, so a submitted flow cannot fill the disk.
pub const MAX_STEP_BYTES: usize = 16 * 1024;
/// Examples kept per flow: the original run plus the newest others. Bounds verification time.
pub const MAX_EXAMPLES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effects {
    Read,
    Write,
}

impl Effects {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Example {
    pub input: Map<String, Value>,
    /// `original` (the run the skill was saved from), `agent` (picked when saving) or
    /// `handover` (an input that once made the flow hand back).
    pub source: String,
    /// `done`, or `either` when a clean hand-back is also an acceptable answer.
    pub expect: String,
}

/// Files saved before the SDK migration contain catalog scripts. Unknown dialects fail to parse.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dialect {
    #[default]
    Catalog,
    Playwright,
}

impl Dialect {
    pub(crate) fn save(self) -> &'static str {
        match self {
            Self::Catalog => "save_skill",
            Self::Playwright => "neo.saveSkill",
        }
    }

    pub(crate) fn mark(self) -> &'static str {
        match self {
            Self::Catalog => "mark_skill_run",
            Self::Playwright => "neo.markSkillRun",
        }
    }

    pub(crate) fn run(self) -> &'static str {
        match self {
            Self::Catalog => "run_skill",
            Self::Playwright => "neo.runSkill",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowMeta {
    #[serde(default)]
    pub dialect: Dialect,
    pub name: String,
    pub flow_version: i64,
    pub effects: Effects,
    #[serde(default)]
    pub hosts: Vec<String>,
    /// Input name to its type: `string`, `number` or `boolean`.
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
    #[serde(default)]
    pub output: BTreeMap<String, String>,
    #[serde(default)]
    pub examples: Vec<Example>,
    #[serde(default)]
    pub source_session: Option<String>,
    /// Fingerprint of the SKILL.md steps the flow was verified against.
    #[serde(default)]
    pub prose_hash: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlowStep {
    pub n: u32,
    pub commit: bool,
    pub confirm: bool,
    pub src: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FlowDoc {
    pub meta: FlowMeta,
    pub steps: Vec<FlowStep>,
}

impl FlowDoc {
    #[must_use]
    pub fn playwright_write(&self) -> bool {
        self.meta.dialect == Dialect::Playwright && self.meta.effects == Effects::Write
    }

    /// Old Playwright files have no confirm marker. Keep them for a full rewrite,
    /// just as we keep a file saved for the other engine.
    #[must_use]
    pub fn needs_rewrite(&self, dialect: Dialect) -> bool {
        self.meta.dialect != dialect || (self.playwright_write() && !self.has_write_steps())
    }

    #[must_use]
    pub fn has_write_steps(&self) -> bool {
        matches!(self.steps.as_slice(), [prep @ .., write, confirm]
            if prep.iter().all(|step| !step.commit && !step.confirm)
                && write.commit && !write.confirm && confirm.confirm && !confirm.commit)
    }

    #[must_use]
    pub fn commit_step(&self) -> Option<u32> {
        self.steps
            .iter()
            .find(|step| step.commit)
            .map(|step| step.n)
    }

    #[must_use]
    pub fn step(&self, n: u32) -> Option<&FlowStep> {
        self.steps.iter().find(|step| step.n == n)
    }

    /// Replaces one step's source, keeping its number and whether it is the commit step.
    pub fn patch_step(&mut self, n: u32, src: &str) -> Result<(), String> {
        let src = src.trim();
        if src.is_empty() {
            return Err(format!("the patch for step {n} is empty"));
        }
        let step = self
            .steps
            .iter_mut()
            .find(|step| step.n == n)
            .ok_or_else(|| format!("the flow has no step {n}"))?;
        step.src = src.to_string();
        Ok(())
    }

    /// Adds an example within the cap. The oldest handover input goes first, so the original
    /// and the agent's varied examples that verification requires are kept. An input already
    /// listed is not added twice.
    pub fn push_example(&mut self, example: Example) {
        if self
            .meta
            .examples
            .iter()
            .any(|existing| existing.input == example.input)
        {
            return;
        }
        self.meta.examples.push(example);
        while self.meta.examples.len() > MAX_EXAMPLES {
            let examples = &self.meta.examples;
            let Some(index) = examples
                .iter()
                .position(|existing| existing.source == "handover")
                .or_else(|| {
                    examples
                        .iter()
                        .position(|existing| existing.source != "original")
                })
            else {
                break;
            };
            self.meta.examples.remove(index);
        }
    }
}

#[must_use]
pub fn flow_path(skill_dir: &Path) -> PathBuf {
    skill_dir.join(FLOW_FILE)
}

fn json_scalar(value: &impl Serialize) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

#[must_use]
pub fn render(doc: &FlowDoc) -> String {
    let meta = &doc.meta;
    let mut out = String::from("---\n");
    out.push_str(&format!("name: {}\n", json_scalar(&meta.name)));
    out.push_str(&format!("dialect: {}\n", json_scalar(&meta.dialect)));
    out.push_str(&format!("flowVersion: {}\n", meta.flow_version));
    out.push_str(&format!("effects: {}\n", meta.effects.as_str()));
    out.push_str(&format!("hosts: {}\n", json_scalar(&meta.hosts)));
    out.push_str(&format!("inputs: {}\n", json_scalar(&meta.inputs)));
    out.push_str(&format!("output: {}\n", json_scalar(&meta.output)));
    if meta.examples.is_empty() {
        out.push_str("examples: []\n");
    } else {
        out.push_str("examples:\n");
        for example in &meta.examples {
            out.push_str(&format!("  - {}\n", json_scalar(example)));
        }
    }
    if let Some(session) = &meta.source_session {
        out.push_str(&format!("sourceSession: {}\n", json_scalar(session)));
    }
    if let Some(hash) = &meta.prose_hash {
        out.push_str(&format!("proseHash: {}\n", json_scalar(hash)));
    }
    out.push_str("---\n");
    for step in &doc.steps {
        let marker = if step.commit {
            " (commit)"
        } else if step.confirm {
            " (confirm)"
        } else {
            ""
        };
        let fence = fence_for(&step.src);
        out.push_str(&format!(
            "\n### step {}{marker}\n\n{fence}js\n{}\n{fence}\n",
            step.n,
            step.src.trim_end()
        ));
    }
    out
}

/// A fence longer than any backtick run in the source, so a template literal never closes it.
fn fence_for(src: &str) -> String {
    let longest = src.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    "`".repeat(longest.max(2) + 1)
}

/// Parses a flow file. Steps come back in step order.
pub fn parse(content: &str) -> Result<FlowDoc, String> {
    use pulldown_cmark::{CodeBlockKind, Event, MetadataBlockKind, Options, Parser, Tag, TagEnd};

    let parser = Parser::new_ext(content, Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);
    let mut frontmatter = String::new();
    let mut heading = String::new();
    let mut code = String::new();
    let (mut in_meta, mut in_heading, mut in_js) = (false, false, false);
    let mut current: Option<(u32, bool, bool)> = None;
    let mut steps = Vec::new();
    for event in parser {
        match event {
            Event::Start(Tag::MetadataBlock(MetadataBlockKind::YamlStyle)) => in_meta = true,
            Event::End(TagEnd::MetadataBlock(_)) => in_meta = false,
            Event::Start(Tag::Heading { .. }) => {
                in_heading = true;
                heading.clear();
            }
            Event::End(TagEnd::Heading(_)) => {
                in_heading = false;
                current = parse_step_heading(&heading);
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(lang)))
                if matches!(lang.split_whitespace().next(), Some("js" | "javascript")) =>
            {
                in_js = true;
                code.clear();
            }
            Event::End(TagEnd::CodeBlock) if in_js => {
                in_js = false;
                if let Some((n, commit, confirm)) = current.take() {
                    steps.push(FlowStep {
                        n,
                        confirm,
                        commit,
                        src: code.trim().to_string(),
                    });
                }
            }
            Event::Text(text) | Event::Code(text) => {
                if in_meta {
                    frontmatter.push_str(&text);
                } else if in_heading {
                    heading.push_str(&text);
                } else if in_js {
                    code.push_str(&text);
                }
            }
            _ => {}
        }
    }
    let meta = serde_saphyr::from_str::<FlowMeta>(&frontmatter)
        .map_err(|error| format!("flow.md frontmatter: {error}"))?;
    steps.sort_by_key(|step| step.n);
    Ok(FlowDoc { meta, steps })
}

fn parse_step_heading(text: &str) -> Option<(u32, bool, bool)> {
    let rest = text.trim().strip_prefix("step ")?;
    let (number, tail) = rest
        .split_once(char::is_whitespace)
        .map_or((rest, ""), |(number, tail)| (number, tail));
    let n = number.parse().ok()?;
    Some((n, tail.trim() == "(commit)", tail.trim() == "(confirm)"))
}

pub fn read(skill_dir: &Path) -> io::Result<Option<FlowDoc>> {
    match std::fs::read_to_string(flow_path(skill_dir)) {
        Ok(content) => parse(&content)
            .map(Some)
            .map_err(|message| io::Error::new(io::ErrorKind::InvalidData, message)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Writes through a temp file and rename, so a reader never sees half a flow.
pub fn write(skill_dir: &Path, doc: &FlowDoc) -> io::Result<()> {
    std::fs::create_dir_all(skill_dir)?;
    let path = flow_path(skill_dir);
    let tmp = skill_dir.join(format!(".{FLOW_FILE}.tmp"));
    std::fs::write(&tmp, render(doc))?;
    std::fs::rename(tmp, path)
}

pub fn remove(skill_dir: &Path) -> io::Result<()> {
    match std::fs::remove_file(flow_path(skill_dir)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> FlowDoc {
        let input = |q: &str| {
            json!({ "query": q })
                .as_object()
                .cloned()
                .unwrap_or_default()
        };
        FlowDoc {
            meta: FlowMeta {
                dialect: Dialect::Playwright,
                name: "neo-shop-add".to_string(),
                flow_version: 3,
                effects: Effects::Write,
                hosts: vec!["127.0.0.1:4455".to_string()],
                inputs: BTreeMap::from([("query".to_string(), "string".to_string())]),
                output: BTreeMap::from([("added".to_string(), "string".to_string())]),
                examples: vec![Example {
                    input: input("sensodyne: \"450g\""),
                    source: "original".to_string(),
                    expect: "done".to_string(),
                }],
                source_session: Some("01J0".to_string()),
                prose_hash: Some("5f1d0c3a9b7e2468".to_string()),
            },
            steps: vec![
                FlowStep {
                    n: 1,
                    confirm: false,
                    commit: false,
                    src: "async ({ page, inputs }) => {\n  await page.goto(`http://x/s?k=${inputs.query}`)\n}".to_string(),
                },
                FlowStep {
                    n: 2,
                    confirm: false,
                    commit: true,
                    src: "async ({ page, inputs, commit }) => {\n/*\n```\n*/\n  await commit(page.getByRole('button'), { identifiedBy: [inputs.query] })\n}"
                        .to_string(),
                },
                FlowStep {
                    n: 3,
                    confirm: true,
                    commit: false,
                    src: "async ({ page }) => page.getByRole('listitem').allInnerTexts()".into(),
                },
            ],
        }
    }

    #[test]
    fn a_flow_round_trips_through_markdown() -> anyhow::Result<()> {
        let doc = sample();
        let parsed = parse(&render(&doc)).map_err(anyhow::Error::msg)?;
        assert_eq!(parsed, doc);
        assert_eq!(parsed.commit_step(), Some(2));
        Ok(())
    }

    #[test]
    fn only_unmarked_flows_default_to_the_catalog() -> anyhow::Result<()> {
        let doc = sample();
        let file = render(&doc);
        assert_eq!(parse(&file).map_err(anyhow::Error::msg)?, doc);
        let legacy = file.replace("dialect: \"playwright\"\n", "");
        assert_eq!(
            parse(&legacy).map_err(anyhow::Error::msg)?.meta.dialect,
            Dialect::Catalog
        );
        assert!(parse(&file.replace("playwright", "unknown")).is_err());
        Ok(())
    }

    #[test]
    fn handover_examples_never_push_out_the_varied_ones() {
        let mut doc = sample();
        for (query, source) in [("colgate", "agent"), ("dove", "agent")] {
            doc.meta.examples.push(Example {
                input: json!({ "query": query })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                source: source.to_string(),
                expect: "done".to_string(),
            });
        }
        for i in 0..12 {
            doc.push_example(Example {
                input: json!({ "query": format!("h{i}") })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                source: "handover".to_string(),
                expect: "either".to_string(),
            });
        }
        let sources: Vec<&str> = doc
            .meta
            .examples
            .iter()
            .map(|example| example.source.as_str())
            .collect();
        assert_eq!(doc.meta.examples.len(), MAX_EXAMPLES);
        assert_eq!(&sources[..3], ["original", "agent", "agent"]);
        assert_eq!(doc.meta.examples[MAX_EXAMPLES - 1].input["query"], "h11");
        assert_eq!(doc.meta.examples[3].input["query"], "h7");
    }

    #[test]
    fn examples_keep_the_original_and_the_newest() {
        let mut doc = sample();
        for i in 0..12 {
            doc.push_example(Example {
                input: json!({ "query": format!("q{i}") })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                source: "handover".to_string(),
                expect: "either".to_string(),
            });
        }
        assert_eq!(doc.meta.examples.len(), MAX_EXAMPLES);
        assert_eq!(doc.meta.examples[0].source, "original");
        assert_eq!(doc.meta.examples[MAX_EXAMPLES - 1].input["query"], "q11");
        let before = doc.meta.examples.len();
        doc.push_example(doc.meta.examples[3].clone());
        assert_eq!(doc.meta.examples.len(), before);
    }

    #[test]
    fn a_patch_swaps_one_step_and_keeps_the_rest() -> anyhow::Result<()> {
        let mut doc = sample();
        doc.patch_step(
            2,
            "async ({ page, inputs, commit }) => commit(page.locator('#other'), { identifiedBy: [inputs.query] })",
        )
        .map_err(anyhow::Error::msg)?;
        assert!(doc.steps[1].src.contains("#other"));
        assert!(doc.steps[1].commit);
        assert_eq!(doc.steps[0], sample().steps[0]);
        assert_eq!(doc.steps[2], sample().steps[2]);
        assert!(doc.patch_step(9, "x").is_err());
        assert!(doc.patch_step(1, "  ").is_err());
        Ok(())
    }

    #[test]
    fn files_round_trip_on_disk() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        assert!(read(dir.path())?.is_none());
        write(dir.path(), &sample())?;
        assert_eq!(read(dir.path())?, Some(sample()));
        remove(dir.path())?;
        assert!(read(dir.path())?.is_none());
        Ok(())
    }
}
