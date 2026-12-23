use crate::{
    analytics::{AnalyticsSink, NoopAnalyticsSink, events},
    db::{
        SkillsRepository,
        entities::{skill_flows, skill_runs, skills},
    },
    error::{AppError, AppResult, IoPath},
    services::{
        flow::{
            self,
            store::{Dialect, Example, FlowDoc},
        },
        harness::HarnessService,
    },
};
use harness_integrations::{AgentId, SkillSpec};
use std::{
    collections::{BTreeSet, HashMap},
    path::PathBuf,
    str::FromStr,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;

/// The embedded product skill owns this directory name; user skills may not
/// reuse it or they would clobber the managed BrowserOS skill.
const RESERVED_SKILL_NAMES: [&str; 1] = ["browserclaw"];

/// Every user- and agent-authored skill is namespaced under this prefix so its
/// on-disk and linked-agent directory can never collide with a user's own
/// skill, and so a user can list them all by typing `/neo` in their agent.
const NEO_SKILL_PREFIX: &str = "neo-";
const DEFAULT_RUN_LIMIT: u64 = 25;
const MAX_RUN_LIMIT: u64 = 100;

/// Where the agent gets told to drive the browser from a skill's frontmatter.
const SKILL_TOOLS: &str = "browseros-neo";
const PLAYWRIGHT_MARKER: &str = "browseros-run: playwright";

/// Skill creation surface, independent of transport. The MCP tool and the REST
/// handler both build this.
pub struct CreateSkill {
    pub name: String,
    pub description: String,
    pub site: Option<String>,
    pub steps: Vec<String>,
    pub learned_notes: Vec<String>,
    pub origin: SkillOrigin,
    pub source_session_id: Option<String>,
}

pub(crate) struct SuppliedSections {
    pub steps: bool,
    pub learned_notes: bool,
}

pub struct UpdateSkill {
    pub description: Option<String>,
    pub site: Option<String>,
    pub steps: Option<Vec<String>>,
    pub learned_notes: Option<Vec<String>>,
    pub body: Option<String>,
}

#[derive(Clone, Copy)]
pub enum SkillOrigin {
    Agent,
    Manual,
    Directory,
    /// Made in the app from a finished task, from a draft the person reviewed.
    History,
}

impl SkillOrigin {
    fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Manual => "manual",
            Self::Directory => "directory",
            Self::History => "history",
        }
    }
}

/// One part of a skill that changes between runs, with an example taken from the task.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SkillInput {
    pub name: String,
    pub label: String,
    pub example: String,
    pub kind: String,
}

/// What a skill made from a finished task carries beyond a regular one.
pub struct FromTask {
    /// One sentence on what the skill does, written above the steps.
    pub summary: Option<String>,
    pub inputs: Vec<SkillInput>,
}

/// Whether saving a skill from a task made a new one or found the one already saved.
pub enum Saved {
    Created(SkillView),
    Existing(SkillView),
}

/// Aggregated run stats for the list and detail views.
#[derive(Default)]
pub struct RunStats {
    pub run_count: i64,
    pub clean_run_count: i64,
    pub first_run_tokens: Option<i64>,
    pub latest_run_tokens: Option<i64>,
    pub last_run_at: Option<i64>,
}

pub struct SkillView {
    pub model: skills::Model,
    pub linked_agents: Vec<AgentId>,
    pub stats: RunStats,
}

pub struct SkillDetailView {
    pub view: SkillView,
    pub body: String,
    pub runs: Vec<skill_runs::Model>,
}

/// Owns user skills end to end: persists rows, keeps the canonical SKILL.md on
/// disk, and links each skill into the connected agents through the harness.
pub struct SkillService {
    repo: SkillsRepository,
    harness: Arc<HarnessService>,
    skills_dir: PathBuf,
    playwright_guidance: bool,
    /// Serializes mutations so the disk, the harness, and the row stay
    /// consistent, and so a get-then-create decision cannot race a
    /// concurrent create of the same new name.
    mutate: Mutex<()>,
    /// Serializes flow.md writes, so an example kept after a handover lands on the newest flow
    /// instead of overwriting a repair saved while that run was going.
    flow_writes: Mutex<()>,
    analytics: Arc<dyn AnalyticsSink>,
}

impl SkillService {
    #[must_use]
    pub fn new(repo: SkillsRepository, harness: Arc<HarnessService>, skills_dir: PathBuf) -> Self {
        Self {
            repo,
            harness,
            skills_dir,
            playwright_guidance: false,
            mutate: Mutex::new(()),
            flow_writes: Mutex::new(()),
            analytics: Arc::new(NoopAnalyticsSink),
        }
    }

    #[must_use]
    pub(crate) fn with_playwright_run(mut self, enabled: bool) -> Self {
        self.playwright_guidance = enabled;
        self
    }

    /// Reports every newly saved skill to `analytics`.
    #[must_use]
    pub fn with_analytics(mut self, analytics: Arc<dyn AnalyticsSink>) -> Self {
        self.analytics = analytics;
        self
    }

    pub async fn list(&self) -> AppResult<Vec<SkillView>> {
        let models = self.repo.all().await?;
        let runs = self.repo.all_runs().await?;
        let mut by_skill: HashMap<String, Vec<skill_runs::Model>> = HashMap::new();
        for run in runs {
            by_skill
                .entry(run.skill_name.clone())
                .or_default()
                .push(run);
        }
        Ok(models
            .into_iter()
            .map(|model| {
                let skill_runs = by_skill.remove(&model.name).unwrap_or_default();
                let stats = stats_from_runs(&skill_runs);
                let linked_agents = parse_linked_agents(&model.linked_agents_json);
                SkillView {
                    model,
                    linked_agents,
                    stats,
                }
            })
            .collect())
    }

    /// The skill's ultrafast lifecycle row, if it ever entered the ultrafast path.
    pub async fn flow_row(&self, name: &str) -> AppResult<Option<skill_flows::Model>> {
        self.repo.get_flow(name).await
    }

    pub async fn flow_rows(&self) -> AppResult<Vec<skill_flows::Model>> {
        self.repo.all_flows().await
    }

    pub async fn put_flow_row(&self, row: skill_flows::Model) -> AppResult<()> {
        self.repo.put_flow(row).await
    }

    /// Saves a flow that just passed verification together with its status row, unless the
    /// skill's steps were edited while it was verified. A repair also carries over handover
    /// inputs added to the file meanwhile, so the next repair still has to handle them.
    pub async fn publish_flow(
        &self,
        name: &str,
        doc: &mut FlowDoc,
        row: skill_flows::Model,
        is_repair: bool,
    ) -> AppResult<Publish> {
        let _guard = self.flow_writes.lock().await;
        let model = self.require(name).await?;
        let steps = flow::prose::prose_steps(&self.read_body(&model.body_path).await);
        if doc
            .meta
            .prose_hash
            .as_deref()
            .is_some_and(|hash| hash != flow::prose::fingerprint(&steps))
        {
            return Ok(Publish::StepsChanged);
        }
        let dir = self.skill_dir(name);
        if is_repair && let Ok(Some(current)) = flow::store::read(&dir) {
            for example in current.meta.examples {
                let input = serde_json::Value::Object(example.input.clone());
                if example.source == "handover" && flow::check_inputs(doc, &input).is_ok() {
                    doc.push_example(example);
                }
            }
        }
        flow::store::write(&dir, doc).with_path(flow::store::flow_path(&dir))?;
        self.repo.put_flow(row).await?;
        Ok(Publish::Saved)
    }

    /// Adds an example to the flow as it is on disk now, not to the copy a run started from.
    /// An input the current flow would reject is dropped, so it cannot fail every later repair.
    pub async fn add_flow_example(&self, name: &str, example: Example) -> std::io::Result<()> {
        let _guard = self.flow_writes.lock().await;
        let dir = self.skill_dir(name);
        let Some(mut doc) = flow::store::read(&dir)? else {
            return Ok(());
        };
        if flow::check_inputs(&doc, &serde_json::Value::Object(example.input.clone())).is_err() {
            return Ok(());
        }
        let before = doc.meta.examples.clone();
        doc.push_example(example);
        if doc.meta.examples == before {
            return Ok(());
        }
        flow::store::write(&dir, &doc)
    }

    /// Sync only the generated flow instructions. The prose and its explicit save marker
    /// survive switching the plan or the run dialect.
    pub async fn rerender(&self, name: &str, mode: SkillMd<'_>) -> AppResult<()> {
        let _guard = self.mutate.lock().await;
        let model = self.require(name).await?;
        let body = self.read_body(&model.body_path).await;
        if flow::prose::prose_steps(&body).is_empty() {
            return Ok(());
        }
        let content = sync_flow_guidance(name, &body, mode, self.playwright_guidance);
        if content == body {
            return Ok(());
        }
        self.update_locked(
            name,
            UpdateSkill {
                description: None,
                site: None,
                steps: None,
                learned_notes: None,
                body: Some(content),
            },
        )
        .await
        .map(|_| ())
    }

    /// After a hand edit, keeps a working flow consistent with the prose it is numbered
    /// against: "Run it fast" comes back while the steps still say what they said when the flow
    /// was verified, and the flow is switched off once they change.
    pub async fn reconcile_flow_after_edit(&self, name: &str) -> AppResult<()> {
        use crate::services::flow::{
            FlowStatus,
            prose::{fingerprint, prose_steps},
            store,
        };
        // Held throughout, so a flow being published cannot interleave with this check.
        let _guard = self.flow_writes.lock().await;
        let Some(mut row) = self.repo.get_flow(name).await? else {
            return Ok(());
        };
        let status = FlowStatus::parse(&row.status);
        if !status.runs() && status != FlowStatus::Broken {
            return Ok(());
        }
        let doc = store::read(&self.skill_dir(name)).ok().flatten();
        // The other dialect cannot run or patch this file. Keep the flow and row intact
        // so a rollback and re-enable never cost another rewrite.
        match (self.playwright_guidance, doc.as_ref()) {
            (true, Some(doc)) if doc.needs_rewrite(Dialect::Playwright) => {
                return self.rerender(name, SkillMd::Rewrite).await;
            }
            (false, Some(doc)) if doc.needs_rewrite(Dialect::Catalog) => {
                return self.rerender(name, SkillMd::Plain).await;
            }
            (true, None) if status == FlowStatus::Broken => return Ok(()),
            _ if status == FlowStatus::Broken => return self.rerender(name, SkillMd::Repair).await,
            _ => {}
        }
        let model = self.require(name).await?;
        let steps = prose_steps(&self.read_body(&model.body_path).await);
        // A flow saved before fingerprints existed is matched on its step count alone.
        let lines_up = |doc: &store::FlowDoc| {
            doc.steps.len() == steps.len()
                && doc
                    .meta
                    .prose_hash
                    .as_deref()
                    .is_none_or(|hash| hash == fingerprint(&steps))
        };
        match doc {
            Some(doc)
                if lines_up(&doc)
                    && !crate::services::flow::consent::offers_run_skill(
                        crate::services::flow::consent::decision(Some(&row), &doc, &steps),
                    ) =>
            {
                // Settled on running with the agent: no "Run it fast" to send it to a refusal.
                self.rerender(name, SkillMd::Plain).await
            }
            Some(doc) if lines_up(&doc) => {
                let fast = RunItFast {
                    status: status.as_str(),
                    inputs: doc
                        .meta
                        .inputs
                        .iter()
                        .map(|(input, kind)| (input.clone(), kind.clone()))
                        .collect(),
                };
                self.rerender(name, SkillMd::Fast(&fast)).await
            }
            _ => {
                row.status = FlowStatus::Off.as_str().to_string();
                row.status_reason = Some(
                    "the steps were edited and no longer match the fast version; save the skill again to make it ultrafast".to_string(),
                );
                row.updated_at = now_ms();
                self.repo.put_flow(row).await?;
                self.rerender(name, SkillMd::Plain).await
            }
        }
    }

    /// Brings the SKILL.md of every skill whose flow runs or is broken in line with whether
    /// ultrafast skills are on: plain steps while off, so agents never reach for a `run_skill`
    /// the server does not offer, and "Run it fast" or the repair note again once on. Skills
    /// whose flow is off, pending or none already read plain and are left as written. Flows and
    /// their rows are kept as they are.
    pub async fn sync_skill_md(&self, enabled: bool) -> AppResult<()> {
        use crate::services::flow::FlowStatus;
        for row in self.repo.all_flows().await? {
            let name = row.skill_name.as_str();
            let status = FlowStatus::parse(&row.status);
            if !status.runs() && status != FlowStatus::Broken {
                continue;
            }
            let result = if enabled {
                self.reconcile_flow_after_edit(name).await
            } else {
                self.rerender(name, SkillMd::Plain).await
            };
            if let Err(error) = result {
                tracing::warn!(skill = name, error = %error, "could not re-render SKILL.md");
            }
        }
        Ok(())
    }

    /// The directory holding the skill's SKILL.md (and flow.md beside it).
    #[must_use]
    pub fn skill_dir(&self, name: &str) -> PathBuf {
        self.skills_dir.join(name)
    }

    /// A desktop rollback changes only the generated instruction. The marker records the
    /// explicit save, so the next Playwright start can restore the line without another prompt.
    pub(crate) async fn sync_run_instructions(&self) -> AppResult<()> {
        let _guard = self.mutate.lock().await;
        for model in self.repo.all().await? {
            let mut body = self.read_body(&model.body_path).await;
            if !has_playwright_marker(&body) {
                continue;
            }
            let Some((_, steps)) = body
                .split_once("\n## Steps\n")
                .or_else(|| body.split_once("\n## Steps\r\n"))
            else {
                continue;
            };
            let name = model.name.as_str();
            let Some(previous) = steps.lines().next() else {
                continue;
            };
            if previous != skill_run_instruction(name, !self.playwright_guidance)
                && !(self.playwright_guidance && previous == catalog_recording(name))
            {
                continue;
            }
            let start = body.len() - steps.len();
            body.replace_range(
                start..start + previous.len(),
                &skill_run_instruction(name, self.playwright_guidance),
            );
            let update = UpdateSkill {
                description: None,
                site: None,
                steps: None,
                learned_notes: None,
                body: Some(body),
            };
            if let Err(error) = self.update_locked(name, update).await {
                tracing::warn!(skill = name, %error, "could not sync skill run instruction");
            }
        }
        Ok(())
    }

    pub(crate) async fn needs_playwright_resave(&self, name: &str) -> AppResult<bool> {
        let _guard = self.mutate.lock().await;
        let model = self.require(name).await?;
        let body = self.read_body(&model.body_path).await;
        Ok(!has_playwright_marker(&body))
    }

    pub async fn get(&self, name: &str) -> AppResult<SkillDetailView> {
        let model = self.require(name).await?;
        let body = self.read_body(&model.body_path).await;
        let runs = self.repo.runs_for(name).await?;
        let stats = stats_from_runs(&runs);
        let linked_agents = parse_linked_agents(&model.linked_agents_json);
        Ok(SkillDetailView {
            view: SkillView {
                model,
                linked_agents,
                stats,
            },
            body,
            runs,
        })
    }

    pub async fn list_runs(
        &self,
        name: &str,
        cursor: Option<i64>,
        limit: Option<u64>,
    ) -> AppResult<(Vec<skill_runs::Model>, Option<i64>)> {
        self.require(name).await?;
        let limit = limit.unwrap_or(DEFAULT_RUN_LIMIT).clamp(1, MAX_RUN_LIMIT);
        self.repo.list_runs(name, cursor, limit).await
    }

    /// Every recorded run across all skills, so the list handler can attach each
    /// skill's token savings without a per-skill query.
    pub async fn all_runs(&self) -> AppResult<Vec<skill_runs::Model>> {
        self.repo.all_runs().await
    }

    pub async fn create(&self, input: CreateSkill) -> AppResult<SkillView> {
        let _guard = self.mutate.lock().await;
        self.create_locked(input).await
    }

    async fn create_locked(&self, input: CreateSkill) -> AppResult<SkillView> {
        let name = normalized_skill_name(&input.name)?;
        let CreateSkill {
            name: _,
            description,
            site,
            steps,
            learned_notes,
            origin,
            source_session_id,
        } = input;
        let content = render_skill_markdown(
            &name,
            &description,
            &steps,
            &learned_notes,
            self.playwright_guidance,
        );
        let model = self.new_skill_model(&name, description, site, origin, source_session_id);
        self.try_install_new(&name, &content, model, steps.len())
            .await?
            .ok_or_else(|| AppError::conflict("a skill with this name already exists"))
    }

    /// Saves a reviewed draft as a regular skill linked to its task. A task has at most one such
    /// skill, so saving again (a double click, a retried request, another window) returns the
    /// skill already saved instead of a copy. The skill starts with no flow, which is what makes
    /// `mark_skill_run` ask the agent for one on its first run.
    pub async fn create_from_task(&self, input: CreateSkill, from: FromTask) -> AppResult<Saved> {
        let _guard = self.mutate.lock().await;
        let Some(session_id) = input.source_session_id.clone() else {
            return Err(AppError::bad_request(
                "a skill from a task needs its session",
            ));
        };
        if let Some(existing) = self.repo.history_skill_for_session(&session_id).await? {
            return self.view_of(existing).await.map(Saved::Existing);
        }
        let base = normalized_skill_name(&input.name)?;
        let CreateSkill {
            name: _,
            description,
            site,
            steps,
            learned_notes,
            origin: _,
            source_session_id,
        } = input;
        let inputs_json = (!from.inputs.is_empty())
            .then(|| serde_json::to_string(&from.inputs).ok())
            .flatten();
        // Two drafts can propose the same name, and the review sheet does not let the person
        // rename one, so a taken name moves on to the next free `-2`, `-3` form.
        for name in name_candidates(&base) {
            let content = with_task_sections(
                &render_skill_markdown(
                    &name,
                    &description,
                    &steps,
                    &learned_notes,
                    self.playwright_guidance,
                ),
                from.summary.as_deref(),
                &from.inputs,
            );
            let mut model = self.new_skill_model(
                &name,
                description.clone(),
                site.clone(),
                SkillOrigin::History,
                source_session_id.clone(),
            );
            model.inputs_json.clone_from(&inputs_json);
            match self
                .try_install_new(&name, &content, model, steps.len())
                .await
            {
                Ok(Some(view)) => return Ok(Saved::Created(view)),
                Ok(None) => {}
                // The unique index on the task lost a race with another save of the same draft.
                Err(error) => {
                    return match self.repo.history_skill_for_session(&session_id).await? {
                        Some(existing) => self.view_of(existing).await.map(Saved::Existing),
                        None => Err(error),
                    };
                }
            }
        }
        Err(AppError::conflict("a skill with this name already exists"))
    }

    /// For each of these sessions that has a skill saved from it, the newest such skill's name.
    pub async fn names_by_session(
        &self,
        session_ids: &[String],
    ) -> AppResult<HashMap<String, String>> {
        self.repo.skill_names_by_session(session_ids).await
    }

    /// How the skill came to exist, as stored (`agent`, `manual`, `directory` or `history`).
    pub async fn origin(&self, name: &str) -> AppResult<Option<String>> {
        Ok(self.repo.get(name).await?.map(|model| model.origin))
    }

    /// How many runs of the skill have been recorded.
    pub async fn run_count(&self, name: &str) -> AppResult<usize> {
        Ok(self.repo.runs_for(name).await?.len())
    }

    /// How many runs of the skill were recorded at or after `since`, or in all when it is unset.
    pub async fn runs_since(&self, name: &str, since: Option<i64>) -> AppResult<usize> {
        let runs = self.repo.runs_for(name).await?;
        Ok(match since {
            Some(since) => runs.iter().filter(|run| run.created_at >= since).count(),
            None => runs.len(),
        })
    }

    async fn view_of(&self, model: skills::Model) -> AppResult<SkillView> {
        let runs = self.repo.runs_for(&model.name).await?;
        let linked_agents = parse_linked_agents(&model.linked_agents_json);
        Ok(SkillView {
            stats: stats_from_runs(&runs),
            linked_agents,
            model,
        })
    }

    /// Reserve the name with an atomic insert, then write the canonical file and
    /// link it into the connected agents. The unique primary key arbitrates
    /// across processes, so a concurrent create of the same new name loses the
    /// insert and returns `Ok(None)` without touching any files or installs. A
    /// failure after a won reservation rolls the row and side effects back.
    async fn try_install_new(
        &self,
        name: &str,
        content: &str,
        mut model: skills::Model,
        steps: usize,
    ) -> AppResult<Option<SkillView>> {
        if !self.repo.try_insert(model.clone()).await? {
            return Ok(None);
        }
        let linked = match self.write_and_install(name, content).await {
            Ok(linked) => linked,
            Err(error) => {
                let _ = self.repo.delete(name).await;
                self.rollback_skill(name).await;
                return Err(error);
            }
        };
        model.linked_agents_json = linked_agents_json(&linked);
        self.repo.update(model.clone()).await?;
        self.analytics.capture(
            events::SKILL_SAVED,
            serde_json::json!({
                "origin": model.origin,
                "step_count_bucket": events::step_count_bucket(steps),
            }),
        );
        Ok(Some(SkillView {
            model,
            linked_agents: linked.into_iter().collect(),
            stats: RunStats::default(),
        }))
    }

    async fn write_and_install(&self, name: &str, content: &str) -> AppResult<BTreeSet<AgentId>> {
        self.write_body(name, content).await?;
        let spec = SkillSpec::new(name, content.to_string())
            .map_err(|error| AppError::bad_request(error.to_string()))?;
        self.harness.install_skill(spec).await
    }

    fn new_skill_model(
        &self,
        name: &str,
        description: String,
        site: Option<String>,
        origin: SkillOrigin,
        source_session_id: Option<String>,
    ) -> skills::Model {
        let now = now_ms();
        skills::Model {
            name: name.to_string(),
            description,
            site,
            origin: origin.as_str().to_owned(),
            source_session_id,
            version: 1,
            body_path: self.canonical_body_path(name),
            linked_agents_json: "[]".to_string(),
            inputs_json: None,
            created_at: now,
            updated_at: now,
        }
    }

    fn canonical_body_path(&self, name: &str) -> String {
        self.skills_dir
            .join(name)
            .join("SKILL.md")
            .to_string_lossy()
            .into_owned()
    }

    pub async fn update(&self, name: &str, input: UpdateSkill) -> AppResult<SkillDetailView> {
        let _guard = self.mutate.lock().await;
        self.update_locked(name, input).await
    }

    async fn update_locked(&self, name: &str, input: UpdateSkill) -> AppResult<SkillDetailView> {
        let mut model = self.require(name).await?;
        let mut relinked: Option<BTreeSet<AgentId>> = None;
        let mut previous_body: Option<String> = None;
        let body_path = model.body_path.clone();

        let UpdateSkill {
            description,
            site,
            steps,
            learned_notes,
            body,
        } = input;

        // A raw body and structured fields are two representations of the same
        // file; accepting both would silently persist one and discard the other.
        if body.is_some() && (steps.is_some() || learned_notes.is_some()) {
            return Err(AppError::bad_request(
                "provide either a raw body or structured steps/learnedNotes, not both",
            ));
        }
        // A structured edit replaces both sections at once, so both must be sent
        // together; otherwise the omitted section would be silently erased. An
        // explicit empty array clears a section.
        if steps.is_some() != learned_notes.is_some() {
            return Err(AppError::bad_request(
                "steps and learnedNotes must be provided together",
            ));
        }

        // The description that the rendered/patched frontmatter must carry: the
        // incoming value if present, otherwise the one already stored.
        let effective_description = description
            .clone()
            .unwrap_or_else(|| model.description.clone());

        // Decide what, if anything, to write to disk. A structured edit renders
        // the whole SKILL.md so its frontmatter description can never drift from
        // the stored column, keeping the sections and summary rendering does not
        // own (a task skill's `## Inputs`, anything added by hand). A raw `body`
        // is written verbatim (agent authoring or a manual override). A
        // metadata-only description change patches just the frontmatter line so
        // the file matches the new column without disturbing the rest of the body.
        let rewrite: Option<String> = if steps.is_some() || learned_notes.is_some() {
            let generated = render_skill_markdown(
                name,
                &effective_description,
                &steps.unwrap_or_default(),
                &learned_notes.unwrap_or_default(),
                self.playwright_guidance,
            );
            let current = self.read_body(&body_path).await;
            Some(keep_hand_written(name, &generated, &current))
        } else if let Some(raw) = body {
            Some(raw)
        } else if description.is_some() {
            let current = self.read_body(&body_path).await;
            Some(sync_frontmatter_description(
                name,
                &current,
                &effective_description,
            ))
        } else {
            None
        };

        if let Some(content) = rewrite {
            previous_body = Some(self.read_body(&body_path).await);
            self.write_body_at(&body_path, &content).await?;
            let spec = SkillSpec::new(name, content)
                .map_err(|error| AppError::bad_request(error.to_string()))?;
            relinked = Some(self.harness.install_skill(spec).await?);
            model.version += 1;
        }
        if let Some(description) = description {
            model.description = description;
        }
        // An empty string clears the site; a non-empty value sets it; an absent
        // value leaves it unchanged.
        if let Some(site) = site {
            model.site = (!site.is_empty()).then_some(site);
        }
        if let Some(linked) = &relinked {
            model.linked_agents_json = linked_agents_json(linked);
        }
        model.updated_at = now_ms();
        if let Err(error) = self.repo.update(model).await {
            // The durable row was not written, so restore the on-disk body and
            // relink it, keeping the file and agents consistent with the row.
            if let Some(previous) = previous_body {
                let _ = self.write_body_at(&body_path, &previous).await;
                if let Ok(spec) = SkillSpec::new(name, previous) {
                    let _ = self.harness.install_skill(spec).await;
                }
            }
            return Err(error);
        }
        self.get(name).await
    }

    /// Create the skill if its name is free, otherwise rewrite the existing
    /// skill's body from the same inputs. Idempotent on name; this is what the
    /// agent-facing MCP tool calls so re-authoring a task updates it in place.
    pub async fn upsert(&self, input: CreateSkill) -> AppResult<SkillView> {
        self.upsert_sections(
            input,
            SuppliedSections {
                steps: true,
                learned_notes: true,
            },
            || Ok(()),
        )
        .await
        .map(|detail| detail.view)
    }

    /// Return the body from this write so the save reply reflects the same steps as the file.
    pub(crate) async fn upsert_sections(
        &self,
        input: CreateSkill,
        supplied: SuppliedSections,
        before_write: impl FnOnce() -> AppResult<()>,
    ) -> AppResult<SkillDetailView> {
        let _guard = self.mutate.lock().await;
        let name = normalized_skill_name(&input.name)?;
        let content = render_skill_markdown(
            &name,
            &input.description,
            &input.steps,
            &input.learned_notes,
            self.playwright_guidance,
        );
        // Validate notes edits and conversions against the locked file before dispatch.
        let existing = if self.playwright_guidance && (supplied.learned_notes || supplied.steps) {
            self.repo.get(&name).await?
        } else {
            None
        };
        let (path, before_update) = if let Some(existing) = existing {
            (Some(existing.body_path), Some(before_write))
        } else {
            let model = self.new_skill_model(
                &name,
                input.description.clone(),
                input.site.clone(),
                input.origin,
                input.source_session_id.clone(),
            );
            // Creation still races other processes. A losing insert has already been sent.
            before_write()?;
            if let Some(view) = self
                .try_install_new(&name, &content, model, input.steps.len())
                .await?
            {
                return Ok(SkillDetailView {
                    view,
                    body: content,
                    runs: Vec::new(),
                });
            }
            let path = if self.playwright_guidance {
                Some(self.require(&name).await?.body_path)
            } else {
                None
            };
            (path, None)
        };
        let content = if let Some(path) = path {
            let current = tokio::fs::read_to_string(&path).await.with_path(&path)?;
            merge_playwright_save(&name, content, &current, &input, supplied)?
        } else {
            content
        };
        if let Some(dispatch) = before_update {
            dispatch()?;
        }
        self.update_locked(
            &name,
            UpdateSkill {
                description: Some(input.description),
                site: input.site,
                steps: None,
                learned_notes: None,
                body: Some(content),
            },
        )
        .await
    }

    pub async fn delete(&self, name: &str) -> AppResult<()> {
        let _guard = self.mutate.lock().await;
        self.delete_locked(name).await
    }

    async fn delete_locked(&self, name: &str) -> AppResult<()> {
        self.require(name).await?;
        self.harness.uninstall_skill(name).await?;
        self.repo.delete(name).await?;
        // The canonical file is now orphaned; removing it is best-effort so a
        // filesystem hiccup cannot resurrect an already-deleted skill.
        let _ = tokio::fs::remove_dir_all(self.skills_dir.join(name)).await;
        Ok(())
    }

    /// Best-effort removal of a skill's side effects (agent installs and the
    /// canonical file) after a failed create, so nothing is left without a row.
    async fn rollback_skill(&self, name: &str) {
        let _ = self.harness.uninstall_skill(name).await;
        let _ = tokio::fs::remove_dir_all(self.skills_dir.join(name)).await;
    }

    async fn require(&self, name: &str) -> AppResult<skills::Model> {
        self.repo
            .get(name)
            .await?
            .ok_or_else(|| AppError::not_found("skill not found"))
    }

    async fn write_body(&self, name: &str, content: &str) -> AppResult<String> {
        let dir = self.skills_dir.join(name);
        tokio::fs::create_dir_all(&dir).await.with_path(&dir)?;
        let path = dir.join("SKILL.md");
        tokio::fs::write(&path, content).await.with_path(&path)?;
        Ok(path.to_string_lossy().into_owned())
    }

    async fn write_body_at(&self, body_path: &str, content: &str) -> AppResult<()> {
        let path = PathBuf::from(body_path);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.with_path(parent)?;
        }
        tokio::fs::write(&path, content).await.with_path(&path)?;
        Ok(())
    }

    async fn read_body(&self, body_path: &str) -> String {
        tokio::fs::read_to_string(body_path)
            .await
            .unwrap_or_default()
    }
}

fn stats_from_runs(runs: &[skill_runs::Model]) -> RunStats {
    RunStats {
        run_count: runs.len() as i64,
        clean_run_count: runs.iter().filter(|run| run.clean).count() as i64,
        first_run_tokens: runs
            .iter()
            .min_by_key(|run| run.run_number)
            .and_then(|run| run.tokens),
        latest_run_tokens: runs
            .iter()
            .max_by_key(|run| run.run_number)
            .and_then(|run| run.tokens),
        last_run_at: runs.iter().map(|run| run.created_at).max(),
    }
}

fn parse_linked_agents(json: &str) -> Vec<AgentId> {
    serde_json::from_str::<Vec<String>>(json)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|value| AgentId::from_str(&value).ok())
        .collect()
}

fn linked_agents_json(agents: &BTreeSet<AgentId>) -> String {
    let ids = agents
        .iter()
        .map(|agent| agent.as_str())
        .collect::<Vec<_>>();
    serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_string())
}

fn is_valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Namespace a name under `neo-`. Idempotent: an already-prefixed name is
/// returned unchanged, so an agent may pass either `weather` or `neo-weather`.
pub(crate) fn neo_prefixed(name: &str) -> String {
    if name.starts_with(NEO_SKILL_PREFIX) {
        name.to_owned()
    } else {
        format!("{NEO_SKILL_PREFIX}{name}")
    }
}

/// `base`, then `base-2` up to `base-99`, then one random suffix that cannot be taken.
fn name_candidates(base: &str) -> impl Iterator<Item = String> + '_ {
    std::iter::once(base.to_string())
        .chain((2..100).map(move |suffix| format!("{base}-{suffix}")))
        .chain(std::iter::once_with(move || {
            format!("{base}-{}", uuid::Uuid::new_v4().simple())
        }))
}

/// Validate a raw skill name and return its canonical `neo-`-prefixed form.
pub(crate) fn normalized_skill_name(raw: &str) -> AppResult<String> {
    if !is_valid_skill_name(raw) {
        return Err(AppError::bad_request(
            "skill name must contain only lowercase letters, digits, and hyphens",
        ));
    }
    let name = neo_prefixed(raw);
    if name.len() <= NEO_SKILL_PREFIX.len() {
        return Err(AppError::bad_request(
            "skill name must have a slug after the neo- prefix",
        ));
    }
    if RESERVED_SKILL_NAMES.contains(&name.as_str()) {
        return Err(AppError::conflict("skill name is reserved"));
    }
    Ok(name)
}

/// Adds what a skill made from a task says beyond its steps: the summary above the first section
/// and an "## Inputs" section at the end. Rendering does not own either, so both survive every
/// later re-render as hand-written text, and the agent's first run sees the examples it needs.
fn with_task_sections(generated: &str, summary: Option<&str>, inputs: &[SkillInput]) -> String {
    let (front, rest) = split_frontmatter(generated);
    let mut out = String::from("---\n");
    for line in front {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("---\n\n");
    if let Some(summary) = summary.map(str::trim).filter(|summary| !summary.is_empty()) {
        out.push_str(summary);
        out.push_str("\n\n");
    }
    out.push_str(rest.join("\n").trim());
    out.push('\n');
    if !inputs.is_empty() {
        out.push_str(
            "\n## Inputs\nThese change between runs. Ask the user for any they did not give.\n",
        );
        for input in inputs {
            out.push_str(&format!(
                "- {{{}}}: {} ({}), for example {}\n",
                input.name, input.label, input.kind, input.example
            ));
        }
    }
    out
}

/// The sections and frontmatter keys SKILL.md rendering writes. Anything else in the file was
/// written by hand and survives a re-render.
const STEPS_HEADING: &str = "## Steps";
const NOTES_HEADING: &str = "## Learned from past runs";
const GENERATED_SECTIONS: [&str; 2] = [STEPS_HEADING, NOTES_HEADING];
const GENERATED_KEYS: [&str; 5] = ["name", "description", "tools", "ultrafast", "browseros-run"];

/// Splits a SKILL.md into its frontmatter lines (between the `---` fences) and the rest.
fn split_frontmatter(body: &str) -> (Vec<&str>, Vec<&str>) {
    let lines: Vec<&str> = body.lines().collect();
    if lines.first().map(|line| line.trim_end()) != Some("---") {
        return (Vec::new(), lines);
    }
    match lines
        .iter()
        .skip(1)
        .position(|line| line.trim_end() == "---")
    {
        Some(end) => (lines[1..=end].to_vec(), lines[end + 2..].to_vec()),
        None => (Vec::new(), lines),
    }
}

pub(crate) fn has_playwright_marker(body: &str) -> bool {
    split_frontmatter(body).0.contains(&PLAYWRIGHT_MARKER)
}

fn merge_playwright_save(
    name: &str,
    mut generated: String,
    existing: &str,
    input: &CreateSkill,
    supplied: SuppliedSections,
) -> AppResult<String> {
    use flow::prose::{learned_notes, section_lines};

    // Only an explicit save with a nonblank step converts a legacy skill. Patch the
    // metadata in place so even its recording line, continuations and line endings survive.
    let legacy = !has_playwright_marker(existing);
    if legacy && input.steps.iter().all(|step| step.trim().is_empty()) {
        let body = sync_frontmatter_description(name, existing, &input.description);
        return if supplied.learned_notes {
            sync_learned_notes(&body, &input.learned_notes)
        } else {
            Ok(body)
        };
    }
    if legacy {
        checked_sections(existing, SectionEdit::Convert)?;
    }
    if !supplied.steps {
        let mut lines = step_lines(existing).peekable();
        lines.next_if(|line| {
            let first = line.trim_end_matches(['\r', '\n']);
            is_run_instruction(name, first) || first == catalog_mark_step(name)
        });
        let steps = lines.collect::<String>();
        let steps = steps.trim_matches(['\r', '\n']);
        if !steps.is_empty() {
            let end = generated
                .find("\n## Learned from past runs\n")
                .unwrap_or(generated.len());
            generated.insert_str(end, &format!("{steps}\n"));
        }
    }
    if !supplied.learned_notes {
        let notes = section_lines(existing, NOTES_HEADING)
            .collect::<Vec<_>>()
            .join("\n");
        if !notes.is_empty() {
            generated.push_str(&format!("\n## Learned from past runs\n{notes}\n"));
        }
    }
    let saved = keep_hand_written(name, &generated, existing);
    if legacy {
        verify_conversion_steps(name, &saved, &input.steps)?;
        checked_sections(&saved, SectionEdit::Rendered)?;
        let expected = if supplied.learned_notes {
            &input.learned_notes
        } else {
            &learned_notes(existing)
        };
        verify_notes(&saved, expected)?;
    }
    Ok(saved)
}

fn step_lines(body: &str) -> impl Iterator<Item = &str> {
    body.split_inclusive('\n')
        .skip_while(|line| line.trim() != STEPS_HEADING)
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with("## "))
}

// The reader returns trimmed titles. Compare the numbered bytes separately so
// an identical example in another section cannot mask a missing continuation.
fn verify_conversion_steps(name: &str, body: &str, steps: &[String]) -> AppResult<()> {
    use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag};

    let invalid = |number| {
        AppError::conflict(format!(
            "Step {number} is ambiguous. Put it on one line or indent each continuation. Avoid blank lines, numbered entries, headings and unclosed code fences."
        ))
    };
    let mut section = step_lines(body);
    let instruction = skill_run_instruction(name, true);
    if section.next().map(str::trim_end) != Some(instruction.as_str())
        || section.next().is_none_or(|line| !line.trim().is_empty())
    {
        return Err(invalid(1));
    }
    let content = section.collect::<String>();
    let mut remaining = content.as_str();
    let mut titles = flow::prose::prose_steps(body).into_iter();
    for (i, step) in steps.iter().enumerate() {
        let number = i + 1;
        let item = format!("{number}. {step}");
        remaining = remaining
            .strip_prefix(&item)
            .and_then(|rest| {
                rest.strip_prefix("\r\n")
                    .or_else(|| rest.strip_prefix('\n'))
            })
            .ok_or_else(|| invalid(number))?;
        if step.trim().is_empty() {
            continue;
        }
        let mut lines = step.split('\n');
        if titles.next().as_deref() != lines.next().map(str::trim)
            || lines.any(|line| {
                let text = line.trim_start();
                !line.starts_with([' ', '\t'])
                    || text.is_empty()
                    || text.starts_with("## ")
                    || text
                        .split_once(". ")
                        .is_some_and(|(n, _)| n.parse::<u32>().is_ok())
            })
        {
            return Err(invalid(number));
        }
        // A closed fence ends before its line break. An implicit end consumes it.
        if item.contains("```") || item.contains("~~~") {
            let rendered = format!("{item}\n");
            if Parser::new(&rendered)
                .into_offset_iter()
                .any(|(event, range)| {
                    matches!(
                        event,
                        Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_)))
                    ) && rendered[range].ends_with('\n')
                })
            {
                return Err(invalid(number));
            }
        }
    }
    if !remaining.trim_matches(['\r', '\n']).is_empty() || titles.next().is_some() {
        return Err(invalid(steps.len()));
    }
    Ok(())
}

/// Carries what a person added to `existing` into a freshly `generated` SKILL.md: frontmatter
/// keys go before the closing fence, text above the first section stays on top, and sections
/// rendering does not own follow the generated ones.
fn keep_hand_written(name: &str, generated: &str, existing: &str) -> String {
    let (front, rest) = split_frontmatter(existing);
    let rest = without_flow_guidance(name, &rest);
    let (generated_front, generated_rest) = split_frontmatter(generated);
    let playwright = generated_front.contains(&PLAYWRIGHT_MARKER);
    let mut extra_keys = Vec::new();
    let mut keep_key = false;
    for line in front {
        let starts_key =
            line.starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '"' | '\''));
        if starts_key {
            let key = line
                .split(':')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches(['"', '\'']);
            keep_key = !GENERATED_KEYS.contains(&key);
        }
        if keep_key || (playwright && line.trim_start().starts_with('#')) {
            extra_keys.push(line);
        }
    }
    let first_section = rest
        .iter()
        .position(|line| line.trim_start().starts_with("## "))
        .unwrap_or(rest.len());
    let preamble = rest[..first_section].join("\n");
    let preamble = preamble.trim_matches('\n');
    let mut extra_sections = Vec::new();
    let mut keep_section = false;
    for line in &rest[first_section..] {
        if line.trim_start().starts_with("## ") {
            keep_section = !GENERATED_SECTIONS.contains(&line.trim());
        }
        if keep_section {
            extra_sections.push(*line);
        }
    }
    if extra_keys.is_empty() && preamble.is_empty() && extra_sections.is_empty() {
        return generated.to_string();
    }
    let mut out = String::from("---\n");
    for line in generated_front.iter().chain(&extra_keys) {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("---\n\n");
    if !preamble.is_empty() {
        out.push_str(preamble);
        out.push_str("\n\n");
    }
    let crlf = playwright && existing.contains("\r\n");
    if crlf {
        out = out.replace('\n', "\r\n");
    }
    // Generated steps can have different line endings from the old examples.
    if playwright && let Some((_, body)) = generated.split_once("\n---\n") {
        out.push_str(body.trim_matches('\n'));
    } else {
        out.push_str(generated_rest.join("\n").trim_matches('\n'));
    }
    out.push('\n');
    let newline = if crlf { "\r\n" } else { "\n" };
    let sections = extra_sections.join(newline);
    if !sections.trim().is_empty() {
        out.push('\n');
        out.push_str(sections.trim_end_matches(['\r', '\n']));
        out.push_str(newline);
    }
    out
}

/// What happened to a flow that passed verification.
#[derive(Debug, PartialEq, Eq)]
pub enum Publish {
    Saved,
    /// The skill's steps were edited while the flow was verified, so it was not saved.
    StepsChanged,
}

/// Which shape SKILL.md takes, from the skill's flow status.
pub enum SkillMd<'a> {
    /// The flow runs: "Run it fast" first, the prose as the fallback.
    Fast(&'a RunItFast),
    /// The flow is paused after site changes: the prose, plus how to repair it. It lives in
    /// SKILL.md because an agent rightly acts on the skill the user saved, not on a tool reply.
    Repair,
    /// An old flow needs a new Playwright flow, not a patch to the old sources.
    Rewrite,
    /// Plain prose, exactly as a skill without a flow.
    Plain,
}

impl SkillMd<'_> {
    fn section(&self, name: &str, playwright: bool) -> String {
        match self {
            Self::Fast(fast) => {
                let inputs = fast
                    .inputs
                    .iter()
                    .map(|(input, kind)| format!("{input}: {kind}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                fast_section(name, &inputs, playwright)
            }
            Self::Rewrite => format!(
                "## Make it fast again\nThe old flow cannot run with Playwright. Follow the intent of the steps below with `run` and report the result first. Then call `neo.saveSkill` with name `{name}`, a description and the steps you used. Include your Playwright calls. Follow the returned brief and call `neo.saveSkill` again with the same name and a new Playwright flow.\nThe rewrite is done when that second reply says `verified`."
            ),
            Self::Repair if playwright => format!(
                "## Make it fast again\nThis skill's flow is paused because the site changed. Follow the steps below and report the result first. Use the step sources in the `neo.markSkillRun` reply to repair the flow. Call `neo.saveSkill` with name `{name}` and `patch: [{{ step, fn }}, ...]` for all changed steps."
            ),
            Self::Repair => format!(
                "## Make it fast again\nThis skill's ultrafast flow is paused because the site changed. Do the task with the steps below and report the result first. Then repair the flow: the mark_skill_run reply lists its current step sources, so call the save_skill tool with name: {name} and patch [{{ step, fn }}, ...] holding every step that needs the change."
            ),
            Self::Plain => String::new(),
        }
    }
}

/// What SKILL.md says about running a skill's flow.
pub struct RunItFast {
    pub status: &'static str,
    /// Input name and type, in the order the flow declares them.
    pub inputs: Vec<(String, String)>,
}

fn fast_section(name: &str, inputs: &str, playwright: bool) -> String {
    let mut out = String::from("## Run it fast\n");
    if playwright {
        let args = if inputs.is_empty() {
            ""
        } else {
            out.push_str(&format!(
                "Set `inputs` to an object with these fields: {{ {inputs} }}.\n"
            ));
            ", inputs"
        };
        out.push_str(&format!(
            "Send `return await neo.runSkill({{ name: '{name}'{args} }})` to `run`. It records the run.\n"
        ));
    } else {
        out.push_str(&format!(
            "Call the run_skill tool with name: {name} and inputs {{ {inputs} }}. It records the run.\n"
        ));
    }
    out.push_str("- done: report its output.\n");
    out.push_str("- needs_agent: continue from the step it names, on the page it gives you, with your normal tools. If effects.committed is true, never redo that write. If it includes a repair note, follow it after you report the result.\n");
    if playwright {
        out.push_str(&format!(
            "- On unconfirmed or write_unconfirmed, check the site's records first. Only if the write did not happen, call `neo.runSkill` again with the same inputs and `afterCheck: true`. On already_done, report `confirmedBy` and stop.\n- For other refusals follow `next`. If `neo.runSkill` is unavailable, send `return await neo.markSkillRun({{ name: '{name}' }})` to `run`, then follow the steps below.\nUse `neo.saveSkill` in `run` for repairs.\n"
        ));
    } else {
        out.push_str(&format!(
            "- refused, or run_skill is not available: call the mark_skill_run tool with name: {name}, then follow the steps below.\n"
        ));
    }
    out
}

const FLOW_START: &str = "<!-- browseros:flow:start -->";
const FLOW_END: &str = "<!-- browseros:flow:end -->";

/// A boundary limits where to look, but people also edit inside it. Match the
/// renderer's own lines, including older files with no boundary or a different input list.
fn without_flow_guidance<'a>(name: &str, mut lines: &[&'a str]) -> Vec<&'a str> {
    const INPUTS: &str = "{inputs}";
    let repair = SkillMd::Repair.section(name, false);
    let templates = [
        fast_section(name, INPUTS, false),
        fast_section(name, INPUTS, true),
        fast_section(name, "", true),
        // Recognize the former blanket fallback so re-rendering removes it.
        format!(
            "- refused, or `neo.runSkill` is unavailable: send `return await neo.markSkillRun({{ name: '{name}' }})` to `run`, then follow the steps below."
        ),
        SkillMd::Rewrite.section(name, true),
        SkillMd::Repair.section(name, true),
        repair.replace("steps below", "steps above"),
        repair,
    ];
    let generated = |line: &str| {
        templates.iter().flat_map(|s| s.lines()).any(|template| {
            let Some((prefix, suffix)) = template.split_once(INPUTS) else {
                return line == template;
            };
            line.strip_prefix(prefix)
                .and_then(|fields| fields.strip_suffix(suffix))
                .is_some_and(|fields| {
                    fields.is_empty() || fields.split(", ").all(|field| field.contains(": "))
                })
        })
    };
    let mut kept = Vec::new();
    while let Some((&line, tail)) = lines.split_first() {
        lines = tail;
        if !matches!(
            line,
            FLOW_START | "## Run it fast" | "## Make it fast again"
        ) {
            kept.push(line);
            continue;
        }
        let marked = line == FLOW_START;
        let end = lines
            .iter()
            .position(|next| {
                if marked {
                    *next == FLOW_END
                } else {
                    *next == FLOW_START || next.trim_start().starts_with("## ")
                }
            })
            .unwrap_or(lines.len());
        let (section, rest) = lines.split_at(end);
        lines = rest;
        let mut notes: Vec<_> = section
            .iter()
            .copied()
            .filter(|line| !generated(line))
            .collect();
        if marked {
            lines = lines.strip_prefix(&[FLOW_END]).unwrap_or(lines);
            lines = lines.strip_prefix(&[""]).unwrap_or(lines);
        } else if notes.len() == section.len() {
            // A personal heading alone is not evidence of generated guidance.
            kept.push(line);
            kept.extend(notes);
            continue;
        } else if notes.last() == Some(&"") {
            notes.pop();
        }
        if !notes.is_empty() {
            // Older repair guidance followed the steps. Keep its notes out of
            // the sections that an explicit save can replace.
            let index = kept
                .iter()
                .position(|line| *line == "## Steps")
                .unwrap_or(kept.len());
            kept.splice(index..index, notes);
        }
    }
    kept
}

fn sync_flow_guidance(name: &str, body: &str, mode: SkillMd<'_>, playwright: bool) -> String {
    let (front, rest) = split_frontmatter(body);
    let marked = front.contains(&PLAYWRIGHT_MARKER);
    let mut out = Vec::new();
    if !front.is_empty() {
        out.push("---".to_owned());
        for line in front {
            if !line.starts_with("ultrafast:") {
                out.push(line.to_owned());
            }
        }
        if let SkillMd::Fast(fast) = mode {
            out.push(format!("ultrafast: {}", fast.status));
        }
        out.push("---".to_owned());
    }

    let mut lines = without_flow_guidance(name, &rest).into_iter().peekable();
    let mut renumber = None;
    while let Some(line) = lines.next() {
        if line.trim_start().starts_with("## ") {
            renumber = None;
        }
        if line.trim() == "## Steps" {
            let section = mode.section(name, playwright);
            if !section.is_empty() {
                out.push(FLOW_START.to_owned());
                out.extend(section.lines().map(str::to_owned));
                out.push(FLOW_END.to_owned());
                out.push(String::new());
            }
            out.push(line.to_owned());
            let catalog = catalog_mark_step(name);
            let numbered = lines.next_if_eq(&catalog.as_str()).is_some();
            if !numbered
                && lines
                    .next_if(|line| is_run_instruction(name, line))
                    .is_some()
            {
                lines.next_if(|line| line.is_empty());
            }
            // Only the original catalog template counts its recording line as step one.
            let fast = matches!(mode, SkillMd::Fast(_));
            let number_recording = !fast && !playwright && !marked;
            renumber = match (numbered, number_recording) {
                (true, false) => Some((2, 1)),
                (false, true) => Some((1, 2)),
                _ => None,
            };
            if number_recording {
                out.push(catalog);
            } else if !fast {
                out.push(if playwright {
                    skill_run_instruction(name, true)
                } else {
                    catalog_recording(name)
                });
                out.push(String::new());
            }
            continue;
        }
        if let Some((before, after)) = renumber
            && let Some(text) = line.strip_prefix(&format!("{before}. "))
        {
            out.push(format!("{after}. {text}"));
            renumber = Some((before + 1, after + 1));
        } else {
            out.push(line.to_owned());
        }
    }
    if body.ends_with('\n') {
        out.push(String::new());
    }
    out.join(if body.contains("\r\n") { "\r\n" } else { "\n" })
}

fn catalog_mark_step(name: &str) -> String {
    format!("1. Call the mark_skill_run tool with name: {name} so this run is recorded.")
}

fn is_run_instruction(name: &str, line: &str) -> bool {
    line == skill_run_instruction(name, true)
        || line == skill_run_instruction(name, false)
        || line == catalog_recording(name)
}

fn catalog_recording(name: &str) -> String {
    format!("To record this run, call `mark_skill_run` with name `{name}`.")
}

fn skill_run_instruction(name: &str, playwright: bool) -> String {
    if playwright {
        format!(
            "To record this run, send `return await neo.markSkillRun({{ name: '{name}' }})` to `run`. To update the skill, call `neo.saveSkill` with the same name, a description and the steps you used."
        )
    } else {
        format!(
            "{} To update the skill, call `save_skill` with the same name, a description and the steps you used.",
            catalog_recording(name)
        )
    }
}

fn render_skill_markdown(
    name: &str,
    description: &str,
    steps: &[String],
    learned_notes: &[String],
    playwright_guidance: bool,
) -> String {
    // JSON is a subset of YAML, so a JSON-encoded string is a valid, correctly
    // escaped YAML scalar. This keeps descriptions with newlines, colons, or
    // other YAML-sensitive characters from corrupting the frontmatter. The name
    // is already constrained to `[a-z0-9-]`, so it stays a plain scalar.
    let description = serde_json::to_string(description).unwrap_or_else(|_| "\"\"".to_string());
    let mut out = format!("---\nname: {name}\ndescription: {description}\ntools: {SKILL_TOOLS}\n");
    let first = if playwright_guidance {
        // Only numbered items become editable task steps in the cockpit.
        let instruction = skill_run_instruction(name, true);
        out.push_str(&format!(
            "{PLAYWRIGHT_MARKER}\n---\n\n## Steps\n{instruction}\n\n"
        ));
        1
    } else {
        out.push_str(&format!("---\n\n## Steps\n{}\n", catalog_mark_step(name)));
        2
    };
    for (index, step) in steps.iter().enumerate() {
        out.push_str(&format!("{}. {}\n", index + first, step));
    }
    if !learned_notes.is_empty() {
        out.push_str("\n## Learned from past runs\n");
        for note in learned_notes {
            out.push_str(&format!("- {note}\n"));
        }
    }
    out
}

/// Rewrite the `description:` line inside a SKILL.md frontmatter block so the
/// on-disk file matches the stored description, leaving the rest of the body
/// untouched. The description is JSON-encoded to stay a valid YAML scalar, the
/// same way `render_skill_markdown` emits it. A body with no `---` frontmatter
/// fence (a raw body written without one) gets a fresh frontmatter block
/// prepended so the description is always present in the file.
fn sync_frontmatter_description(name: &str, body: &str, description: &str) -> String {
    let encoded = serde_json::to_string(description).unwrap_or_else(|_| "\"\"".to_string());
    let mut lines: Vec<&str> = body.split_inclusive('\n').collect();
    let closing = lines
        .first()
        .map(|line| line.trim_end())
        .filter(|first| *first == "---")
        .and_then(|_| {
            lines
                .iter()
                .enumerate()
                .skip(1)
                .find(|(_, line)| line.trim_end() == "---")
                .map(|(index, _)| index)
        });
    let Some(closing) = closing else {
        let front =
            format!("---\nname: {name}\ndescription: {encoded}\ntools: {SKILL_TOOLS}\n---\n\n");
        return format!("{front}{body}");
    };
    let newline = if lines[0].ends_with("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let replacement = format!("description: {encoded}{newline}");
    let description_line = lines
        .iter_mut()
        .take(closing)
        .skip(1)
        .find(|line| line.starts_with("description:"));
    match description_line {
        Some(line) => *line = &replacement,
        None => lines.insert(1, &replacement),
    }
    lines.concat()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SectionEdit {
    Notes,
    Convert,
    Rendered,
}

// The reader treats any matching line as a heading. Only replace sections where
// Markdown agrees, and return the byte range for an in-place notes edit.
fn checked_sections(body: &str, edit: SectionEdit) -> AppResult<std::ops::Range<usize>> {
    use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

    let converting = edit != SectionEdit::Notes;
    let mut headings = HashMap::new();
    let mut examples = BTreeSet::new();
    let mut item_starts = BTreeSet::new();
    let mut unfinished = false;
    let mut in_steps = false;
    let mut steps_list = 0..0;
    let mut nested_end = 0;
    let mut block_end = 0;
    let parser = Parser::new_ext(body, Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);
    let mut events = parser.into_offset_iter();
    while let Some((event, range)) = events.next() {
        let Event::Start(tag) = event else { continue };
        let top_level = range.start >= block_end;
        block_end = block_end.max(range.end);
        let start = body[..range.start].rfind('\n').map_or(0, |i| i + 1);
        match tag {
            Tag::Item => {
                item_starts.insert(start);
            }
            Tag::List(Some(_)) if top_level && in_steps => steps_list = range,
            Tag::List(_) | Tag::BlockQuote(_) => {
                nested_end = nested_end.max(range.end);
                if !top_level || !matches!(tag, Tag::List(None)) {
                    examples.insert(start);
                }
            }
            Tag::CodeBlock(CodeBlockKind::Fenced(_)) => {
                examples.insert(start);
                // With no closer the final text event consumes the entire block.
                let last = events
                    .by_ref()
                    .take_while(|(event, _)| !matches!(event, Event::End(TagEnd::CodeBlock)))
                    .last();
                let closed = match last {
                    Some((_, text)) => text.end < range.end,
                    None => body[range.clone()].trim_end().contains('\n'),
                };
                unfinished |= !closed && range.end == body.len();
            }
            Tag::Heading {
                level: HeadingLevel::H1 | HeadingLevel::H2,
                ..
            }
            | Tag::CodeBlock(CodeBlockKind::Indented) => {
                let title = body[range.clone()].trim();
                // A flush-left bullet ends the numbered Steps list. It does not
                // disambiguate a heading inside a nested list or multiline code.
                let after_step = steps_list.contains(&start)
                    && start >= nested_end
                    && title == NOTES_HEADING
                    && body[range.end..]
                        .lines()
                        .find(|line| !line.trim().is_empty())
                        .is_some_and(|line| line.starts_with("- "));
                if matches!(tag, Tag::CodeBlock(_)) && !after_step {
                    examples.insert(start);
                    continue;
                }
                if top_level {
                    in_steps = title == STEPS_HEADING;
                }
                if body[start..range.start].trim().is_empty() {
                    headings.insert(start, top_level || after_step);
                }
            }
            Tag::Heading { .. } if top_level => in_steps = false,
            _ => {}
        }
    }

    let mut notes: Option<std::ops::Range<usize>> = None;
    let mut seen = BTreeSet::new();
    let mut replacing = None;
    let mut unsafe_section = None;
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let title = line.trim();
        let heading = headings.get(&start);
        let owned = title == NOTES_HEADING || (converting && title == STEPS_HEADING);
        // Conversion also splits the preamble at the first section boundary.
        let boundary = line.trim_start().starts_with("## ");
        if (owned || (converting && boundary)) && heading != Some(&true) {
            return Err(AppError::conflict(format!(
                "The save is ambiguous. {title} is indented or inside an example in SKILL.md. If it is a section heading, move it to the left margin. Do not delete the heading or turn it into plain text. If it is part of an example, first move the whole example under its own unique `## ` heading at the left margin, outside ## Steps and ## Learned from past runs. Then change the example line so it no longer starts with `## `. A save replaces everything inside those two sections."
            )));
        }
        if boundary || (!converting && heading.is_some()) {
            if let Some(section) = &mut notes {
                section.end = section.end.min(start);
            }
            replacing = owned.then_some(title);
        }
        if let Some(section) = replacing
            && !(edit == SectionEdit::Rendered && section == STEPS_HEADING)
        {
            // Markdown can start a separate list before the reader sees another heading.
            let unowned_item = item_starts.contains(&start)
                && match section {
                    NOTES_HEADING => !title.starts_with("- "),
                    _ => !line
                        .trim_start()
                        .split_once(". ")
                        .is_some_and(|(n, _)| n.parse::<u32>().is_ok()),
                };
            if unowned_item
                || examples.contains(&start)
                || (converting && heading.is_some() && !owned)
            {
                unsafe_section = Some(section);
            }
        }
        if owned && !seen.insert(title) {
            return Err(AppError::conflict(format!(
                "The save is ambiguous. Rename the extra {title} heading in SKILL.md to a unique `## ` heading at the left margin, or merge the two sections."
            )));
        }
        if title == NOTES_HEADING {
            notes = Some(start..body.len());
        }
    }
    if unfinished && (converting || notes.as_ref().is_none_or(|s| s.end == body.len())) {
        return Err(AppError::conflict(
            "The save is ambiguous. Close the unfinished code fence in SKILL.md first.",
        ));
    }
    if let Some(section) = unsafe_section {
        return Err(AppError::conflict(format!(
            "The save is ambiguous. In SKILL.md, move the text you want to keep under its own `## ` heading at the left margin, outside {section}. A save replaces everything inside {section}."
        )));
    }
    Ok(notes.unwrap_or(body.len()..body.len()))
}

fn verify_notes(body: &str, expected: &[String]) -> AppResult<()> {
    if flow::prose::learned_notes(body) != expected {
        return Err(AppError::conflict(
            "The save is ambiguous. Check ## Learned from past runs in SKILL.md. Reword each note to fit on one line.",
        ));
    }
    Ok(())
}

fn sync_learned_notes(body: &str, notes: &[String]) -> AppResult<String> {
    let section = checked_sections(body, SectionEdit::Notes)?;
    let mut out = body[..section.start].to_owned();
    if !notes.is_empty() {
        let newline = if body.contains("\r\n") { "\r\n" } else { "\n" };
        if !out.is_empty() && !out.ends_with('\n') {
            out.push_str(newline);
        }
        out.push_str(NOTES_HEADING);
        out.push_str(newline);
        for note in notes {
            out.push_str(&format!("- {note}{newline}"));
        }
    }
    out.push_str(&body[section.end..]);
    verify_notes(&out, notes)?;
    Ok(out)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{
        RunItFast, SkillMd, keep_hand_written, neo_prefixed, normalized_skill_name,
        render_skill_markdown, sync_flow_guidance,
    };
    use crate::services::flow::prose::{learned_notes, prose_steps};

    #[test]
    fn a_prose_skill_renders_exactly_as_before() {
        let steps = vec!["Open the search.".to_string(), "Add it.".to_string()];
        let notes = vec!["The grid fills late.".to_string()];
        assert_eq!(
            render_skill_markdown("neo-shop", "Add to cart", &steps, &notes, false),
            "---\nname: neo-shop\ndescription: \"Add to cart\"\ntools: browseros-neo\n---\n\n## Steps\n1. Call the mark_skill_run tool with name: neo-shop so this run is recorded.\n2. Open the search.\n3. Add it.\n\n## Learned from past runs\n- The grid fills late.\n"
        );
    }

    #[test]
    fn an_ultrafast_skill_says_how_to_run_fast_and_keeps_its_steps() {
        let steps = vec!["Open the search.".to_string(), "Add it.".to_string()];
        let notes = vec!["The grid fills late.".to_string()];
        let fast = RunItFast {
            status: "verified",
            inputs: vec![
                ("query".to_string(), "string".to_string()),
                ("match".to_string(), "string".to_string()),
            ],
        };
        let plain = render_skill_markdown("neo-shop", "Add to cart", &steps, &notes, false);
        let body = sync_flow_guidance("neo-shop", &plain, SkillMd::Fast(&fast), false);
        assert!(body.contains("ultrafast: verified\n"));
        assert!(body.contains(
            "Call the run_skill tool with name: neo-shop and inputs { query: string, match: string }."
        ));
        assert!(body.contains("call the mark_skill_run tool with name: neo-shop, then follow"));
        assert!(body.contains("## Steps\n1. Open the search.\n2. Add it.\n"));
        // Steps and notes survive a round trip, so the skill can drop back to plain prose.
        assert_eq!(prose_steps(&body), steps);
        assert_eq!(learned_notes(&body), notes);
    }

    #[test]
    fn a_re_render_keeps_what_was_written_by_hand() {
        let steps = vec!["Open the search.".to_string(), "Add it.".to_string()];
        let notes = vec!["The grid fills late.".to_string()];
        let existing = "---\nname: neo-shop\ndescription: \"Add to cart\"\ntools: browseros-neo\nlicense: MIT\nmetadata:\n  owner: shop-team\n---\n\nUse the India store.\n\n## Steps\n1. Call the mark_skill_run tool with name: neo-shop so this run is recorded.\n2. Open the search.\n3. Add it.\n\n## Before you start\n- Sign in first.\n\n## Learned from past runs\n- The grid fills late.\n";
        let fast = RunItFast {
            status: "verified",
            inputs: vec![("query".to_string(), "string".to_string())],
        };
        let original = render_skill_markdown("neo-shop", "Add to cart", &steps, &notes, false);
        let generated = sync_flow_guidance("neo-shop", &original, SkillMd::Fast(&fast), false);
        let body = keep_hand_written("neo-shop", &generated, existing);
        assert!(body.starts_with("---\nname: neo-shop\n"), "{body}");
        assert!(body.contains("ultrafast: verified\nlicense: MIT\nmetadata:\n  owner: shop-team\n---\n\nUse the India store.\n\n<!-- browseros:flow:start -->\n## Run it fast\n"), "{body}");
        assert!(
            body.ends_with("- The grid fills late.\n\n## Before you start\n- Sign in first.\n"),
            "{body}"
        );
        assert_eq!(prose_steps(&body), steps);
        assert_eq!(learned_notes(&body), notes);

        // Dropping back to plain prose removes only what rendering owns, and is stable.
        let plain = keep_hand_written(
            "neo-shop",
            &render_skill_markdown("neo-shop", "Add to cart", &steps, &notes, false),
            &body,
        );
        assert!(!plain.contains("ultrafast:"), "{plain}");
        assert!(!plain.contains("Run it fast"), "{plain}");
        assert!(plain.contains("license: MIT\n"), "{plain}");
        assert!(
            plain.contains("## Before you start\n- Sign in first.\n"),
            "{plain}"
        );
        let again = keep_hand_written(
            "neo-shop",
            &render_skill_markdown("neo-shop", "Add to cart", &steps, &notes, false),
            &plain,
        );
        assert_eq!(again, plain);

        let untouched = render_skill_markdown("neo-shop", "Add to cart", &steps, &notes, false);
        assert_eq!(
            keep_hand_written("neo-shop", &generated, &untouched),
            generated
        );

        let quoted = "---\nname: neo-shop\ndescription: \"Add to cart\"\ntools: browseros-neo\n\"license\": MIT\n'version': 2\n\"tools\": other\nbrowseros-run: playwright\n---\n\n## Steps\n1. Open the search.\n";
        let body = keep_hand_written("neo-shop", &untouched, quoted);
        assert!(
            body.contains("\"license\": MIT\n'version': 2\n---"),
            "{body}"
        );
        assert!(!body.contains("\"tools\": other"), "{body}");
        assert!(!body.contains("browseros-run:"), "{body}");
    }

    #[test]
    fn neo_prefixed_is_idempotent() {
        assert_eq!(neo_prefixed("weather"), "neo-weather");
        assert_eq!(neo_prefixed("neo-weather"), "neo-weather");
        // Only a leading prefix is collapsed; an interior "neo-" is untouched.
        assert_eq!(neo_prefixed("weather-neo-check"), "neo-weather-neo-check");
    }

    #[test]
    fn normalized_skill_name_prefixes_and_validates() {
        assert_eq!(
            normalized_skill_name("weather").ok().as_deref(),
            Some("neo-weather")
        );
        assert_eq!(
            normalized_skill_name("neo-weather").ok().as_deref(),
            Some("neo-weather")
        );
        // Charset is rejected before prefixing.
        assert!(normalized_skill_name("Bad Name").is_err());
        assert!(normalized_skill_name("").is_err());
        // A bare prefix has no slug after neo-.
        assert!(normalized_skill_name("neo-").is_err());
    }

    #[derive(Default)]
    struct RecordingAnalytics {
        events: std::sync::Mutex<Vec<(&'static str, serde_json::Value)>>,
    }

    impl crate::analytics::AnalyticsSink for RecordingAnalytics {
        fn capture(
            &self,
            event: crate::analytics::events::EventDefinition,
            properties: serde_json::Value,
        ) {
            self.events
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push((event.name(), properties));
        }
    }

    fn create(name: &str, steps: usize, origin: super::SkillOrigin) -> super::CreateSkill {
        super::CreateSkill {
            name: name.to_string(),
            description: "Find phones under a budget".to_string(),
            site: None,
            steps: (1..=steps).map(|step| format!("Step {step}.")).collect(),
            learned_notes: Vec::new(),
            origin,
            source_session_id: None,
        }
    }

    async fn skill_service(root: &std::path::Path) -> anyhow::Result<super::SkillService> {
        use crate::db::{DATABASE_FILENAME, Database, SkillsRepository};
        use std::sync::Arc;

        let db = Database::open(root.join(DATABASE_FILENAME)).await?;
        let harness = Arc::new(crate::services::harness::HarnessService::new(
            root.join("workspace"),
            root.join("home"),
        ));
        Ok(super::SkillService::new(
            SkillsRepository::new(db),
            harness,
            root.join("skills"),
        ))
    }

    #[tokio::test]
    async fn a_surface_switch_leaves_a_personal_recording_instruction_alone() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let service = skill_service(dir.path()).await?.with_playwright_run(true);
        let name = "neo-shop";
        let view = service
            .upsert(create(name, 1, super::SkillOrigin::Agent))
            .await?;
        let personal = service
            .get(name)
            .await?
            .body
            .replace("To record this run", "After checkout");
        tokio::fs::write(&view.model.body_path, &personal).await?;
        let catalog = service.with_playwright_run(false);
        catalog.sync_run_instructions().await?;
        let current = catalog.get(name).await?;
        assert_eq!(current.body, personal);
        assert_eq!(current.view.model.version, view.model.version);
        Ok(())
    }

    #[test]
    fn legacy_notes_can_be_replaced_and_cleared_when_indented() -> anyhow::Result<()> {
        let prefix = "## Steps\r\n1. Read the page.  \r\n\r\n";
        let suffix = " ## Personal\r\nKeep this.  \r\n";
        let body = format!("{prefix}  ## Learned from past runs  \r\n- Old.\r\n{suffix}");
        let saved = super::sync_learned_notes(&body, &["New.".into()])?;
        assert_eq!(learned_notes(&saved), ["New."]);
        assert_eq!(saved.matches("## Learned from past runs").count(), 1);
        assert_eq!(
            super::sync_learned_notes(&saved, &[])?,
            format!("{prefix}{suffix}")
        );
        assert_eq!(
            super::sync_learned_notes(&body, &[])?,
            format!("{prefix}{suffix}")
        );
        Ok(())
    }

    #[test]
    fn legacy_notes_after_steps_distinguish_a_nested_example() -> anyhow::Result<()> {
        let steps = "## Steps\n1. Read the page.\n\n";
        let header = "   ## Learned from past runs\n";
        let example = format!("{steps}{header}   - Example.\n");
        assert!(super::sync_learned_notes(&example, &[]).is_err());
        let body = format!("{steps}{header}- Old.\n");
        assert_eq!(super::sync_learned_notes(&body, &[])?, steps);
        Ok(())
    }

    #[test]
    fn legacy_notes_end_before_indented_steps_even_after_a_bullet() -> anyhow::Result<()> {
        for indent in [" ", "  ", "   "] {
            let steps =
                format!("{indent}## Steps\r\n1. Old call.  \r\n   More.\r\n## Personal\r\nCafé");
            let body = format!("## Learned from past runs\r\n- Old.\r\n{steps}");
            assert_eq!(super::sync_learned_notes(&body, &[])?, steps);
            let saved = super::sync_learned_notes(&body, &["New.".into()])?;
            assert!(saved.ends_with(&steps));
            assert_eq!(prose_steps(&saved), ["Old call."]);
        }
        Ok(())
    }

    #[test]
    fn legacy_notes_reject_reader_headings_in_examples() -> anyhow::Result<()> {
        for example in [
            "~~~md\n## Learned from past runs\n- Sample.\n~~~",
            "```md\n## Learned from past runs\n- Sample.\n```",
            "    ## Learned from past runs\n    - Sample.",
            "- Item\n  ## Learned from past runs\n  - Sample.",
        ] {
            for real in ["", "## Learned from past runs\n- Old.\n"] {
                let body = format!("## Examples\n\n{example}\n- Sibling.\n{real}");
                for notes in [vec![], vec!["New.".into()]] {
                    let Err(error) = super::sync_learned_notes(&body, &notes) else {
                        anyhow::bail!("Accepted a notes heading inside {example:?}");
                    };
                    let error = error.to_string();
                    for message in [
                        "## Learned from past runs",
                        "example",
                        "SKILL.md",
                        "no longer starts with",
                        "left margin",
                    ] {
                        assert!(
                            error.to_lowercase().contains(&message.to_lowercase()),
                            "{error}"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn legacy_notes_preserve_every_steps_heading_the_reader_accepts() -> anyhow::Result<()> {
        for indent in ["    ", "     ", "        ", "\t"] {
            let suffix =
                format!("{indent}## Steps\r\n1. Old call.  \r\n   More.\r\n## Personal\r\nCafé");
            for prior in ["- Old.\r\n", "- Old.\r\n\r\n", "Old.\r\n\r\n", "\r\n"] {
                let body = format!("## Learned from past runs\r\n{prior}{suffix}");
                assert_eq!(prose_steps(&body), ["Old call."]);
                assert_eq!(super::sync_learned_notes(&body, &[])?, suffix);
                let saved = super::sync_learned_notes(&body, &["New.".into()])?;
                assert_eq!(
                    saved,
                    format!("## Learned from past runs\r\n- New.\r\n{suffix}")
                );
            }
        }
        Ok(())
    }

    #[test]
    fn legacy_notes_keep_peer_and_parent_sections() -> anyhow::Result<()> {
        for heading in [
            "# My data",
            "##\tMy data",
            "My data\r\n------",
            "My data\r\n======",
            "      ## My data",
        ] {
            let suffix = format!("{heading}\r\nKeep this.\t \r\n## Steps\r\n1. Old call.");
            let body = format!("## Learned from past runs\r\n- Old.\r\n\r\n{suffix}");
            assert_eq!(super::sync_learned_notes(&body, &[])?, suffix);
        }
        let example = "## Learned from past runs\r\n- Old.\r\n~~~md\r\n    ## Example\r\n~~~\r\n";
        assert!(super::sync_learned_notes(example, &[]).is_err());
        Ok(())
    }

    #[test]
    fn legacy_notes_deep_openings_are_exact_or_explicitly_refused() -> anyhow::Result<()> {
        let steps = "## Steps\r\n1. Read the page.  \r\n   Keep this.\r\n";
        let custom = "## Personal\r\nCafé\t ";
        for indent in ["    ", "\t", "        "] {
            for (prefix, suffix) in [
                (String::new(), format!("{steps}{custom}")),
                (format!("{steps}\r\n"), custom.to_owned()),
            ] {
                for gap in ["", "\r\n"] {
                    let body = format!(
                        "{prefix}{indent}## Learned from past runs  \r\n{gap}- Old.\r\n{suffix}"
                    );
                    assert_eq!(learned_notes(&body), ["Old."]);
                    for notes in [vec![], vec!["New.".to_owned()]] {
                        let saved = match super::sync_learned_notes(&body, &notes) {
                            Ok(saved) => saved,
                            Err(error) => {
                                assert!(error.to_string().contains("ambiguous"));
                                continue;
                            }
                        };
                        assert_eq!(learned_notes(&saved), notes);
                        let section = if notes.is_empty() {
                            ""
                        } else {
                            "## Learned from past runs\r\n- New.\r\n"
                        };
                        assert_eq!(saved, format!("{prefix}{section}{suffix}"));
                        assert_eq!(super::sync_learned_notes(&saved, &notes)?, saved);
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn legacy_notes_reject_unrelated_lists_but_replace_all_dash_notes() -> anyhow::Result<()> {
        let heading = "## Learned from past runs\n";
        for notes in [vec![], vec!["New.".into()]] {
            for sample in ["* One.\n* Two.", "+ One.\n+ Two.", "1. First.\n2. Second."] {
                let body = format!("{heading}- Old.\n\n{sample}\n");
                assert!(super::sync_learned_notes(&body, &notes).is_err(), "{body}");
            }
            let body = format!("{heading}- Old.\n\n- More.\n## Personal\nKeep.");
            let saved = super::sync_learned_notes(&body, &notes)?;
            assert_eq!(learned_notes(&saved), notes);
            assert!(saved.ends_with("## Personal\nKeep."));
            assert_eq!(super::sync_learned_notes(&saved, &notes)?, saved);
        }
        Ok(())
    }

    #[test]
    fn legacy_notes_keep_preamble_and_reject_unrelated_lists() -> anyhow::Result<()> {
        let name = "neo-shop";
        let edit = create(name, 1, super::SkillOrigin::Agent);
        let preamble = "    SELECT *\n    FROM forecasts  ";
        let convert = |sample: &str| {
            let original =
                format!("{preamble}\n\n## Steps\n1. Old.\n\n{sample}## Personal\nKeep.  \n");
            let generated = render_skill_markdown(name, &edit.description, &edit.steps, &[], true);
            super::merge_playwright_save(
                name,
                generated,
                &original,
                &edit,
                super::SuppliedSections {
                    steps: true,
                    learned_notes: false,
                },
            )
        };
        let saved = convert("")?;
        assert!(
            saved.contains(&format!("\n{preamble}\n\n## Steps\n")),
            "{saved}"
        );
        assert!(saved.ends_with("## Personal\nKeep.  \n"));
        for marker in ["-", "*", "+"] {
            assert!(convert(&format!("{marker} Unrelated.\n")).is_err());
        }
        Ok(())
    }

    fn convert_legacy(
        original: &str,
        steps: &[&str],
        rendered: &[&str],
    ) -> crate::error::AppResult<String> {
        let name = "neo-shop";
        let mut edit = create(name, 0, super::SkillOrigin::Agent);
        edit.steps = steps.iter().map(|s| s.to_string()).collect();
        let body = render_skill_markdown(
            name,
            &edit.description,
            &rendered.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            &[],
            true,
        );
        super::merge_playwright_save(
            name,
            body,
            original,
            &edit,
            super::SuppliedSections {
                steps: true,
                learned_notes: false,
            },
        )
    }

    fn check_conversion_advice(
        original: &str,
        advice: &[&str],
        edited: &str,
        kept: &str,
    ) -> anyhow::Result<()> {
        let steps = ["Read the forecast.", "Report the temperature."];
        let Err(error) = convert_legacy(original, &steps, &steps) else {
            anyhow::bail!("Expected an ambiguous conversion for {original}");
        };
        let message = error.to_string().to_lowercase();
        for phrase in advice {
            assert!(message.contains(phrase), "{message}");
        }
        assert!(!message.contains("reword") && !message.contains("remove"));
        let saved = convert_legacy(edited, &steps, &steps)?;
        assert_eq!(prose_steps(&saved), steps);
        assert_eq!(learned_notes(&saved), ["Keep this note."]);
        assert!(saved.ends_with(kept), "{saved}");
        Ok(())
    }

    #[test]
    fn legacy_notes_move_an_indented_heading_to_the_left_margin() -> anyhow::Result<()> {
        let steps = "## Steps\n1. Old.\n\n";
        let notes = "## Learned from past runs\n- Keep this note.\n";
        let hand = "## Personal\nFirst line.\nSecond line.\n";
        for original in [
            format!("{steps}  {hand}{notes}"),
            format!("{steps}{notes}  {hand}"),
        ] {
            check_conversion_advice(
                &original,
                &[
                    "## personal",
                    "indented or inside an example",
                    "left margin",
                    "plain text",
                ],
                &original.replace("  ## Personal", "## Personal"),
                hand,
            )?;
        }
        Ok(())
    }

    #[test]
    fn legacy_notes_move_the_whole_example_before_changing_its_prefix() -> anyhow::Result<()> {
        let steps = "## Steps\n1. Old.\n";
        let notes = "## Learned from past runs\n- Keep this note.\n";
        for example in [
            "   ## Report title\n   Report body.\n",
            "Example template:\n    ## Report title\n    Report body.\n",
            "Example template:\n\n    ## Report title\n    Report body.\n",
        ] {
            let gap = if example.starts_with(' ') { "" } else { "\n" };
            let original = format!("{steps}{gap}{example}\n{notes}");
            let moved = format!("## Examples\n{example}");
            let halfway = format!("{steps}\n{notes}\n{moved}");
            let new_steps = ["Read the forecast."];
            if let Ok(saved) = convert_legacy(&halfway, &new_steps, &new_steps) {
                assert!(saved.ends_with(&moved), "{saved}");
            }
            check_conversion_advice(
                &original,
                &[
                    concat!(
                        "first move the whole example under its own unique `## ` heading ",
                        "at the left margin, outside ## steps and ## learned from past runs. ",
                        "then change the example line so it no longer starts with `## `."
                    ),
                    "a save replaces everything inside those two sections",
                ],
                &halfway.replace("## Report title", "### Report title"),
                &moved.replace("## Report title", "### Report title"),
            )?;
        }
        Ok(())
    }

    #[test]
    fn legacy_notes_move_examples_out_of_the_replaced_section() -> anyhow::Result<()> {
        let bullets = "- Example request\n- Example response\n";
        let original =
            format!("## Steps\n1. Old.\n\n{bullets}## Learned from past runs\n- Keep this note.\n");
        let kept = format!("## Examples\n{bullets}");
        check_conversion_advice(
            &original,
            &["## steps", "move", "own", "left margin", "replaces"],
            &original.replace(bullets, &kept),
            &kept,
        )
    }

    #[test]
    fn legacy_notes_rename_the_duplicate_heading_and_keep_its_contents() -> anyhow::Result<()> {
        let first = "## Steps\n1. Old.\n\n## Learned from past runs\n- Keep this note.\n";
        let extra = "- First line.\n- Second line.\n";
        let kept = format!("## Personal\n{extra}");
        check_conversion_advice(
            &format!("{first}## Learned from past runs\n{extra}"),
            &["rename the extra", "## learned from past runs", "merge"],
            &format!("{first}{kept}"),
            &kept,
        )
    }

    #[test]
    fn legacy_notes_conversion_keeps_examples_together_or_refuses() {
        for sample in [
            "    # Template\n    ## Example\n    Keep this.",
            "- Template\n  ## Example\n  Keep this.",
            "~~~md\n## Another title\nKeep this.\n~~~",
        ] {
            let original = format!("{sample}\n\n## Steps\n1. Old.\n");
            let steps = ["Read the page."];
            match convert_legacy(&original, &steps, &steps) {
                Ok(saved) => assert!(saved.contains(sample), "{saved}"),
                Err(error) => assert!(error.to_string().contains("SKILL.md")),
            }
        }
    }

    #[test]
    fn legacy_notes_conversion_keeps_standalone_comments() -> anyhow::Result<()> {
        for eol in ["\n", "\r\n"] {
            let original = "---\n# First.\nname: neo-shop\n# Second.\ndescription: old\n  # Third.\ntools: browseros-neo\n# Last.\nlicense: MIT\n---\n\n## Steps\n1. Old.\n\n## Personal\nKeep this.  \n".replace('\n',eol);
            let steps = ["Read the page."];
            let saved = convert_legacy(&original, &steps, &steps)?;
            let (front, _) = super::split_frontmatter(&saved);
            let comments = front
                .into_iter()
                .filter(|s| s.trim_start().starts_with('#'))
                .collect::<Vec<_>>();
            assert_eq!(comments, ["# First.", "# Second.", "  # Third.", "# Last."]);
            assert!(saved.ends_with(&format!("## Personal{eol}Keep this.  {eol}")));
        }
        Ok(())
    }

    #[test]
    fn legacy_notes_conversion_preserves_numbered_bytes_with_trimmed_titles() -> anyhow::Result<()>
    {
        let original = "## Steps\n1. Old.\n";
        let steps = [" Read.  \n   Continue.  ", "Finish.  "];
        let saved = convert_legacy(original, &steps, &steps)?;
        assert_eq!(prose_steps(&saved), ["Read.", "Finish."]);
        assert!(saved.ends_with("1.  Read.  \n   Continue.  \n2. Finish.  \n"));
        Ok(())
    }

    #[test]
    fn legacy_notes_conversion_checks_only_the_rendered_steps() {
        let original = "## Steps\n1. Old.\n\n## Example\n~~~\n1. Read.\n   Continue.\n~~~\n";
        let steps = ["Read.\n   Continue."];
        for rendered in [
            "Read.",
            "Read.\n   Changed.",
            "Read.\n   Continue.\n   Extra.",
        ] {
            assert!(convert_legacy(original, &steps, &[rendered]).is_err());
        }
    }

    #[test]
    fn legacy_notes_conversion_identifies_the_bad_input_step() {
        for step in [
            "Read.\n   3. New.",
            "Read.\n   ## Steps",
            "Read.\n   ## Example",
            "Read.\n   ~~~md",
            "Read.\n   ```\n   Text.",
            "Read.\nLeft margin.",
            "Read.\n   \n   Continue.",
        ] {
            let steps = ["Open.", step, "Finish."];
            let Err(error) = convert_legacy("## Steps\n1. Old.\n", &steps, &steps) else {
                panic!("accepted {step:?}");
            };
            let message = error.to_string();
            assert!(
                message.contains("Step 2")
                    && message.contains("one line")
                    && message.contains("indent")
                    && !message.contains("SKILL.md"),
                "{message}"
            );
        }
    }

    #[test]
    fn legacy_notes_verify_the_result_with_the_reader() -> anyhow::Result<()> {
        let name = "neo-shop";
        let original = "## Personal\nFirst.\n## Steps\n1. Old.\n## Other\nLast.\n## Learned from past runs\n- Keep.\n";
        let mut edit = create(name, 1, super::SkillOrigin::Agent);
        let convert = |edit: &super::CreateSkill, learned_notes| {
            let generated = render_skill_markdown(
                name,
                &edit.description,
                &edit.steps,
                &edit.learned_notes,
                true,
            );
            super::merge_playwright_save(
                name,
                generated,
                original,
                edit,
                super::SuppliedSections {
                    steps: true,
                    learned_notes,
                },
            )
        };
        let saved = convert(&edit, false)?;
        assert_eq!(learned_notes(&saved), ["Keep."]);
        assert_eq!(prose_steps(&saved), edit.steps);
        assert!(saved.contains("## Personal\nFirst.\n## Other\nLast."));
        edit.learned_notes = vec!["New.".into()];
        assert_eq!(learned_notes(&convert(&edit, true)?), ["New."]);
        edit.learned_notes = vec!["One.\n- Two.".into()];
        assert!(super::sync_learned_notes(original, &edit.learned_notes).is_err());
        assert!(convert(&edit, true).is_err());
        edit.learned_notes.clear();
        edit.steps = vec!["One.\n   Continue.".into()];
        let continued = convert(&edit, false)?;
        assert_eq!(prose_steps(&continued), ["One."]);
        assert!(continued.contains("1. One.\n   Continue.\n"));
        edit.steps = vec!["One.\n2. Two.".into()];
        assert!(convert(&edit, false).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn legacy_notes_reject_ambiguous_edits_before_writing() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let name = "neo-shop";
        let service = skill_service(dir.path()).await?;
        let view = service
            .upsert(create(name, 1, super::SkillOrigin::Agent))
            .await?;
        let path = &view.model.body_path;
        let original = tokio::fs::read_to_string(path).await?;
        let service = service.with_playwright_run(true);
        let ambiguous = [
            "## Learned from past runs\n- A\n## Custom\nKeep.\n## Learned from past runs\n- B\n",
            "## Learned from past runs\n- A\n~~~md\n## Steps\n1. Keep.\n",
            "    ## Learned from past runs\n\n## Personal\nKeep.\n",
            "    ## Learned from past runs\nFree text.\n- Old.\n",
            "## Learned from past runs\n- Old.\n\n* One.\n* Two.\n",
            "## Examples\n- First\n  ## Learned from past runs\n- Second\n",
            "## Examples\n\n    # Template\n    ## Learned from past runs\n- Second\n",
            "## Examples\n~~~md\n## Learned from past runs\n- Sample.\n~~~\n- Sibling.\n",
        ];
        for (steps, learned_notes) in [(false, true), (true, false), (true, true)] {
            let conversions = [
                "- Example request\n- Example response\n",
                "## Steps\n1. Duplicate.\n",
                "## Examples\n```\n## Steps\n1. Inside.\n```\n",
            ];
            for tail in ambiguous
                .into_iter()
                .chain(conversions.into_iter().filter(|_| steps))
            {
                let body = format!("{original}\n{tail}");
                tokio::fs::write(path, &body).await?;
                let modified = tokio::fs::metadata(path).await?.modified()?;
                let mut edit = create(name, usize::from(steps), super::SkillOrigin::Agent);
                edit.description = "Changed".into();
                edit.site = Some("example.com".into());
                if learned_notes {
                    edit.learned_notes = vec!["New.".into()];
                }
                let mut dispatched = false;
                let result = service
                    .upsert_sections(
                        edit,
                        super::SuppliedSections {
                            steps,
                            learned_notes,
                        },
                        || {
                            dispatched = true;
                            Ok(())
                        },
                    )
                    .await;
                assert_eq!(tokio::fs::read_to_string(path).await?, body);
                assert!(!dispatched);
                assert_eq!(tokio::fs::metadata(path).await?.modified()?, modified);
                assert_eq!(service.require(name).await?, view.model);
                assert!(result.is_err_and(|e| e.to_string().contains("ambiguous")));
            }
        }
        Ok(())
    }

    #[test]
    fn legacy_notes_reject_list_siblings_and_multiline_code() {
        for example in [
            "## Examples\n- First\n  ## Learned from past runs\n",
            "## Examples\n* First\n    ## Learned from past runs\n\n",
            "## Examples\n1. First\n   ## Learned from past runs\n",
            "## Steps\n1. Read.\n   - First\n     ## Learned from past runs\n",
            "## Examples\n\n    # Template\n    ## Learned from past runs\n",
            "## Examples\n\n\t# Template\n\n\t## Learned from past runs\n",
            "## Steps\n1. Read.\n\n       # Template\n        ## Learned from past runs\n",
        ] {
            let body = format!("{example}- Second\n## Personal\nKeep.\n").replace('\n', "\r\n");
            for notes in [vec![], vec!["New.".into()]] {
                let result = super::sync_learned_notes(&body, &notes);
                assert!(
                    result.is_err_and(|e| e.to_string().contains("ambiguous")),
                    "{example:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn only_replacement_steps_switch_an_old_skill_to_playwright() -> anyhow::Result<()> {
        use crate::services::flow::{FlowStatus, new_row};

        let dir = tempfile::tempdir()?;
        let name = "neo-shop";
        let service = skill_service(dir.path()).await?;
        let mut skill = create(name, 1, super::SkillOrigin::Agent);
        skill.steps =
            vec!["Call browser.read.\n   Keep both lines.\nbrowseros-run: playwright".into()];
        service.upsert(skill).await?;
        service
            .put_flow_row(new_row(name, FlowStatus::Broken))
            .await?;
        let original = service.get(name).await?.body;
        let service = service.with_playwright_run(true);
        service.sync_run_instructions().await?;
        service.sync_skill_md(true).await?;
        assert!(service.needs_playwright_resave(name).await?);
        assert_eq!(service.get(name).await?.body, original);

        let mut notes = create(name, 0, super::SkillOrigin::Agent);
        notes.learned_notes = vec!["Confirm the price.".into()];
        let partial = service
            .upsert_sections(
                notes,
                super::SuppliedSections {
                    steps: false,
                    learned_notes: true,
                },
                || Ok(()),
            )
            .await?;
        assert_eq!(learned_notes(&partial.body), ["Confirm the price."]);
        assert!(partial.body.starts_with(&original));
        assert!(service.needs_playwright_resave(name).await?);

        let mut blank = create(name, 0, super::SkillOrigin::Agent);
        blank.steps = vec!["   ".into()];
        service.upsert(blank).await?;
        assert_eq!(service.get(name).await?.body, original);
        assert!(service.needs_playwright_resave(name).await?);

        let mut updated = create(name, 1, super::SkillOrigin::Agent);
        updated.steps = vec!["Read the page with page.ariaSnapshot().".into()];
        service.upsert(updated).await?;
        service.sync_skill_md(false).await?;
        let saved = service.get(name).await?.body;
        assert!(saved.contains("await neo.markSkillRun({ name: 'neo-shop' })"));
        assert!(saved.contains("neo.saveSkill"));
        assert_eq!(
            prose_steps(&saved),
            ["Read the page with page.ariaSnapshot()."]
        );
        assert!(!service.needs_playwright_resave(name).await?);
        Ok(())
    }

    const OLD_FLOW: &str = "---\nname: neo-shop\nflowVersion: 1\neffects: read\ninputs: {query: string}\n---\n\n### step 1\n\n```js\nasync ({ browser }) => browser.read()\n```\n";

    #[tokio::test]
    async fn personal_lines_survive_legacy_guidance_resave_and_rollback() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let name = "neo-shop";
        let service = skill_service(dir.path()).await?;
        let view = service
            .upsert(create(name, 1, super::SkillOrigin::Agent))
            .await?;
        let path = &view.model.body_path;
        let notes = "- Check the delivery date.\n### Local store\n- Ask about pickup.";
        let legacy = format!(
            "---\nname: neo-shop\nmetadata:\n  owner: shop\nultrafast: verified\n---\n\n## Run it fast\n\
             Call the run_skill tool with name: neo-shop and inputs {{ query: string }}. It records the run.\n\
             - done: report its output.\n\
             - refused, or run_skill is not available: call the mark_skill_run tool with name: neo-shop, then follow the steps below.\n\
             {notes}\n\n## Steps\n1. Check the stock.\n"
        );
        tokio::fs::write(path, legacy).await?;
        let service = service.with_playwright_run(true);
        service.rerender(name, SkillMd::Rewrite).await?;
        let rewrite = service.get(name).await?.body;
        assert!(rewrite.contains(notes) && rewrite.contains("new Playwright flow"));
        assert!(!rewrite.contains("run_skill") && !rewrite.contains("browseros-run:"));

        let edited = rewrite.replace(
            "new Playwright flow.",
            "new Playwright flow.\n- Confirm the price.",
        );
        tokio::fs::write(path, edited).await?;
        service
            .upsert(create(name, 1, super::SkillOrigin::Agent))
            .await?;
        let fast = RunItFast {
            status: "verified",
            inputs: vec![("store".into(), "string".into())],
        };
        service.rerender(name, SkillMd::Fast(&fast)).await?;
        let saved = service.get(name).await?.body;
        let edited = saved.replace(
            "- done: report its output.",
            "- done: report its output.\n- done: keep the receipt.",
        );
        tokio::fs::write(path, edited).await?;
        let service = service.with_playwright_run(false);
        service.rerender(name, SkillMd::Plain).await?;
        let plain = service.get(name).await?.body;
        assert!(!plain.contains("neo.runSkill") && !plain.contains("store: string"));
        assert!(!plain.contains("browseros:flow") && !plain.contains("Make it fast again"));
        let service = service.with_playwright_run(true);
        service.rerender(name, SkillMd::Fast(&fast)).await?;
        let again = service.get(name).await?.body;
        assert!(again.contains("neo.runSkill") && again.contains("store: string"));
        service.rerender(name, SkillMd::Fast(&fast)).await?;
        assert_eq!(service.get(name).await?.body, again);
        for body in [plain, again] {
            for personal in [
                notes,
                "- Confirm the price.",
                "- done: keep the receipt.",
                "metadata:\n  owner: shop",
                "browseros-run: playwright",
            ] {
                assert_eq!(body.matches(personal).count(), 1, "{body}");
            }
            assert_eq!(prose_steps(&body), ["Step 1."]);
        }
        Ok(())
    }

    #[test]
    fn a_personal_heading_next_to_generated_guidance_survives_sync() {
        let original = "---\nname: neo-shop\n---\n\n## Run it fast\n- Use the express lane.\n\n## Steps\n1. Call the mark_skill_run tool with name: neo-shop so this run is recorded.\n2. Shop.\n";
        let fast = RunItFast {
            status: "verified",
            inputs: vec![],
        };
        let body = sync_flow_guidance("neo-shop", original, SkillMd::Fast(&fast), false);
        assert_eq!(
            sync_flow_guidance("neo-shop", &body, SkillMd::Fast(&fast), false),
            body
        );
        assert_eq!(
            sync_flow_guidance("neo-shop", &body, SkillMd::Plain, false),
            original
        );
    }

    #[test]
    fn legacy_repair_notes_do_not_become_part_of_replaced_steps() {
        let existing = "---\nname: neo-shop\n---\n\n## Steps\n1. Check stock.\n\n## Make it fast again\n\
            This skill's ultrafast flow is paused because the site changed. Do the task with the steps above and report the result first. Then repair the flow: the mark_skill_run reply lists its current step sources, so call the save_skill tool with name: neo-shop and patch [{ step, fn }, ...] holding every step that needs the change.\n\
            ### Before ordering\n- Ask about pickup.\n";
        let generated =
            render_skill_markdown("neo-shop", "Buy", &["Find stock.".into()], &[], true);
        let saved = keep_hand_written("neo-shop", &generated, existing);
        assert!(saved.contains("### Before ordering\n- Ask about pickup."));
        assert!(!saved.contains("mark_skill_run") && !saved.contains("Check stock."));
        assert_eq!(prose_steps(&saved), ["Find stock."]);
    }

    #[tokio::test]
    async fn an_old_flow_requests_one_explicit_rewrite_without_changing_the_skill_steps()
    -> anyhow::Result<()> {
        use crate::services::flow::{FlowStatus, new_row, store};

        let dir = tempfile::tempdir()?;
        let name = "neo-shop";
        let service = skill_service(dir.path()).await?;
        let mut skill = create(name, 1, super::SkillOrigin::Agent);
        skill.steps = vec!["Call browser.read.\n   Keep this continuation.".into()];
        service.upsert(skill).await?;
        let path = store::flow_path(&service.skill_dir(name));
        tokio::fs::write(&path, OLD_FLOW).await?;
        service
            .put_flow_row(new_row(name, FlowStatus::Verified))
            .await?;
        service.sync_skill_md(true).await?;
        let catalog = service.get(name).await?.body;
        assert!(catalog.contains("Call the run_skill tool"));

        let service = service.with_playwright_run(true);
        service.sync_run_instructions().await?;
        for status in [FlowStatus::Verified, FlowStatus::Broken] {
            service.put_flow_row(new_row(name, status)).await?;
            service.sync_skill_md(true).await?;
            let skill = service.get(name).await?;
            let body = &skill.body;
            assert!(body.contains("## Make it fast again"));
            assert!(body.contains("report the result first"));
            assert!(body.contains("neo.markSkillRun"));
            assert!(body.contains("neo.saveSkill"));
            assert!(body.contains("new Playwright flow"));
            assert!(body.contains("Call browser.read.\n   Keep this continuation."));
            assert!(!body.contains("run_skill") && !body.contains("mark_skill_run"));
            assert!(!body.contains("patch") && !body.contains("neo.runSkill"));
            assert!(service.needs_playwright_resave(name).await?);
            service.sync_skill_md(true).await?;
            assert_eq!(
                service.get(name).await?.view.model.version,
                skill.view.model.version
            );
            assert_eq!(tokio::fs::read_to_string(&path).await?, OLD_FLOW);
        }
        service
            .put_flow_row(new_row(name, FlowStatus::Verified))
            .await?;
        let service = service.with_playwright_run(false);
        service.sync_run_instructions().await?;
        service.sync_skill_md(true).await?;
        assert_eq!(service.get(name).await?.body, catalog);
        Ok(())
    }

    #[tokio::test]
    async fn playwright_flow_guidance_survives_plan_changes_and_rollback() -> anyhow::Result<()> {
        use crate::services::flow::{FlowStatus, new_row, store};

        let dir = tempfile::tempdir()?;
        let name = "neo-shop";
        let service = skill_service(dir.path()).await?.with_playwright_run(true);
        let mut skill = create(name, 1, super::SkillOrigin::Agent);
        skill.steps = vec!["Read the page.\n   Keep this continuation.".into()];
        skill.learned_notes = vec!["Take care.\n   Keep this too.".into()];
        let view = service.upsert(skill).await?;
        let original = service.get(name).await?.body.replace(
            "---\n\n## Steps",
            "metadata:\n  owner: shop\n---\n\nUse the local store.\n\n## Steps",
        ) + "\n## Inputs\n- Query\n";
        tokio::fs::write(&view.model.body_path, &original).await?;
        let mut flow = store::parse(OLD_FLOW).map_err(anyhow::Error::msg)?;
        flow.meta.dialect = store::Dialect::Playwright;
        flow.patch_step(1, "async ({ page }) => page.title()")
            .map_err(anyhow::Error::msg)?;
        store::write(&service.skill_dir(name), &flow)?;
        let mut service = service;
        for status in [FlowStatus::Verified, FlowStatus::Broken] {
            service.put_flow_row(new_row(name, status)).await?;
            service.sync_skill_md(true).await?;
            let saved = service.get(name).await?.body;
            assert!(saved.contains("neo.markSkillRun") && saved.contains("neo.saveSkill"));
            assert!(!saved.contains("mark_skill_run") && !saved.contains("save_skill"));
            assert!(saved.contains("Read the page.\n   Keep this continuation."));
            assert!(saved.contains("Take care.\n   Keep this too."));
            assert!(saved.contains("owner: shop") && saved.contains("## Inputs\n- Query"));
            if status == FlowStatus::Verified {
                assert!(saved.contains("## Run it fast"));
                assert!(saved.contains("neo.runSkill({ name: 'neo-shop', inputs })"));
                assert!(saved.contains("query: string"));
            } else {
                assert!(saved.contains("## Make it fast again") && saved.contains("patch:"));
                assert!(!saved.contains("neo.runSkill"));
            }
            service = service.with_playwright_run(false);
            service.sync_run_instructions().await?;
            service.sync_skill_md(true).await?;
            let rollback = service.get(name).await?.body;
            assert!(rollback.contains("mark_skill_run") && rollback.contains("owner: shop"));
            assert!(rollback.contains("1. Read the page.\n   Keep this continuation."));
            assert!(!rollback.contains("run_skill") && !rollback.contains("neo."));
            assert!(!rollback.contains("save_skill"));
            assert!(!rollback.contains("Make it fast again"));
            assert!(!service.needs_playwright_resave(name).await?);

            service = service.with_playwright_run(true);
            service.sync_run_instructions().await?;
            service.sync_skill_md(true).await?;
            assert_eq!(service.get(name).await?.body, saved);
            service.sync_skill_md(false).await?;
            assert_eq!(service.get(name).await?.body, original);
            assert!(!service.needs_playwright_resave(name).await?);
        }
        Ok(())
    }

    #[tokio::test]
    async fn each_new_skill_is_reported_once_and_updates_are_not() -> anyhow::Result<()> {
        use std::sync::Arc;

        let dir = tempfile::tempdir()?;
        let analytics = Arc::new(RecordingAnalytics::default());
        let service = skill_service(dir.path())
            .await?
            .with_analytics(analytics.clone());

        service
            .create(create("neo-by-hand", 2, super::SkillOrigin::Manual))
            .await?;
        service
            .upsert(create("neo-from-agent", 5, super::SkillOrigin::Agent))
            .await?;
        // The agent saving the same name again rewrites it in place: no new skill.
        service
            .upsert(create("neo-from-agent", 6, super::SkillOrigin::Agent))
            .await?;
        assert!(
            service
                .create(create("neo-by-hand", 1, super::SkillOrigin::Manual))
                .await
                .is_err()
        );

        let events = analytics
            .events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        assert_eq!(
            events,
            vec![
                (
                    crate::analytics::events::SKILL_SAVED.name(),
                    serde_json::json!({ "origin": "manual", "step_count_bucket": "1_to_3" }),
                ),
                (
                    crate::analytics::events::SKILL_SAVED.name(),
                    serde_json::json!({ "origin": "agent", "step_count_bucket": "4_to_7" }),
                ),
            ]
        );
        Ok(())
    }
}
