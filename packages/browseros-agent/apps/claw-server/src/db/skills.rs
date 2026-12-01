use crate::{
    db::{
        Database,
        entities::{
            prelude::{SkillDrafts, SkillFlows, SkillRunMarks, SkillRuns, Skills, ToolDispatches},
            skill_drafts, skill_flows, skill_run_marks, skill_runs, skills, tool_dispatches,
        },
    },
    error::AppResult,
};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect, TransactionTrait, sea_query::OnConflict,
};

/// Database boundary for user skills and their run history.
#[derive(Clone)]
pub struct SkillsRepository {
    db: Database,
}

impl SkillsRepository {
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn all(&self) -> AppResult<Vec<skills::Model>> {
        Ok(Skills::find()
            .order_by_desc(skills::Column::UpdatedAt)
            .all(self.db.connection())
            .await?)
    }

    pub async fn get(&self, name: &str) -> AppResult<Option<skills::Model>> {
        Ok(Skills::find_by_id(name.to_owned())
            .one(self.db.connection())
            .await?)
    }

    /// The skill made from this finished task in the app, if one was saved.
    pub async fn history_skill_for_session(
        &self,
        session_id: &str,
    ) -> AppResult<Option<skills::Model>> {
        Ok(Skills::find()
            .filter(skills::Column::SourceSessionId.eq(session_id))
            .filter(skills::Column::Origin.eq("history"))
            .one(self.db.connection())
            .await?)
    }

    /// For each session that has a skill saved from it (by the app or the agent), the newest
    /// such skill's name, so task rows can link to it.
    pub async fn skill_names_by_session(
        &self,
        session_ids: &[String],
    ) -> AppResult<std::collections::HashMap<String, String>> {
        if session_ids.is_empty() {
            return Ok(std::collections::HashMap::new());
        }
        let rows = Skills::find()
            .filter(skills::Column::SourceSessionId.is_in(session_ids.iter().cloned()))
            .order_by_asc(skills::Column::CreatedAt)
            .all(self.db.connection())
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|row| row.source_session_id.map(|session| (session, row.name)))
            .collect())
    }

    pub async fn get_draft(&self, session_id: &str) -> AppResult<Option<skill_drafts::Model>> {
        Ok(SkillDrafts::find_by_id(session_id.to_owned())
            .one(self.db.connection())
            .await?)
    }

    pub async fn put_draft(&self, model: skill_drafts::Model) -> AppResult<()> {
        let active = skill_drafts::ActiveModel {
            session_id: Set(model.session_id),
            status: Set(model.status),
            request_id: Set(model.request_id),
            draft_json: Set(model.draft_json),
            failure_json: Set(model.failure_json),
            created_at: Set(model.created_at),
            updated_at: Set(model.updated_at),
        };
        SkillDrafts::insert(active)
            .on_conflict(
                OnConflict::column(skill_drafts::Column::SessionId)
                    .update_columns([
                        skill_drafts::Column::Status,
                        skill_drafts::Column::RequestId,
                        skill_drafts::Column::DraftJson,
                        skill_drafts::Column::FailureJson,
                        skill_drafts::Column::CreatedAt,
                        skill_drafts::Column::UpdatedAt,
                    ])
                    .to_owned(),
            )
            .exec_without_returning(self.db.connection())
            .await?;
        Ok(())
    }

    /// Insert a skill only if its name is free. Returns `true` when the row was
    /// created and `false` when the name was already taken. The unique primary
    /// key makes this an atomic reservation, including across processes sharing
    /// the database.
    pub async fn try_insert(&self, model: skills::Model) -> AppResult<bool> {
        let inserted = Skills::insert(into_active(model))
            .on_conflict(
                OnConflict::column(skills::Column::Name)
                    .do_nothing()
                    .to_owned(),
            )
            .exec_without_returning(self.db.connection())
            .await?;
        Ok(inserted == 1)
    }

    pub async fn update(&self, model: skills::Model) -> AppResult<()> {
        into_active(model).update(self.db.connection()).await?;
        Ok(())
    }

    /// Deletes a skill and everything keyed to its name: its run history and any
    /// pending run marks. Otherwise a task recreated with the same name would
    /// inherit the deleted task's runs, counts, token history, and run
    /// numbering, contradicting the delete dialog's "run history is discarded".
    /// Atomic so a partial failure cannot orphan runs without their skill.
    pub async fn delete(&self, name: &str) -> AppResult<u64> {
        let txn = self.db.connection().begin().await?;
        let result = Skills::delete_by_id(name.to_owned()).exec(&txn).await?;
        SkillRuns::delete_many()
            .filter(skill_runs::Column::SkillName.eq(name))
            .exec(&txn)
            .await?;
        SkillRunMarks::delete_many()
            .filter(skill_run_marks::Column::SkillName.eq(name))
            .exec(&txn)
            .await?;
        SkillFlows::delete_by_id(name.to_owned()).exec(&txn).await?;
        txn.commit().await?;
        Ok(result.rows_affected)
    }

    /// A cursor-paginated page of a skill's runs, newest run first. `cursor` is
    /// an exclusive upper bound on `run_number`; `next_cursor` is the last
    /// returned run number when the page is full.
    pub async fn list_runs(
        &self,
        name: &str,
        cursor: Option<i64>,
        limit: u64,
    ) -> AppResult<(Vec<skill_runs::Model>, Option<i64>)> {
        let mut query = SkillRuns::find()
            .filter(skill_runs::Column::SkillName.eq(name))
            .order_by_desc(skill_runs::Column::RunNumber);
        if let Some(cursor) = cursor {
            query = query.filter(skill_runs::Column::RunNumber.lt(cursor));
        }
        let rows = query.limit(limit).all(self.db.connection()).await?;
        let next_cursor = (rows.len() as u64 == limit)
            .then(|| rows.last().map(|row| row.run_number))
            .flatten();
        Ok((rows, next_cursor))
    }

    /// Every run across all skills, used to project per-skill list stats.
    pub async fn all_runs(&self) -> AppResult<Vec<skill_runs::Model>> {
        Ok(SkillRuns::find()
            .order_by_asc(skill_runs::Column::RunNumber)
            .all(self.db.connection())
            .await?)
    }

    pub async fn runs_for(&self, name: &str) -> AppResult<Vec<skill_runs::Model>> {
        Ok(SkillRuns::find()
            .filter(skill_runs::Column::SkillName.eq(name))
            .order_by_asc(skill_runs::Column::RunNumber)
            .all(self.db.connection())
            .await?)
    }

    pub async fn max_run_number(&self, name: &str) -> AppResult<Option<i64>> {
        Ok(SkillRuns::find()
            .filter(skill_runs::Column::SkillName.eq(name))
            .order_by_desc(skill_runs::Column::RunNumber)
            .one(self.db.connection())
            .await?
            .map(|row| row.run_number))
    }

    /// Insert a run row unless the session already recorded one. The unique
    /// session index makes this idempotent; returns whether this call inserted.
    pub async fn insert_run_if_absent(&self, model: skill_runs::Model) -> AppResult<bool> {
        let inserted = SkillRuns::insert(skill_runs::ActiveModel {
            id: Set(model.id),
            skill_name: Set(model.skill_name),
            session_id: Set(model.session_id),
            run_number: Set(model.run_number),
            agent_id: Set(model.agent_id),
            tokens: Set(model.tokens),
            duration_ms: Set(model.duration_ms),
            tool_count: Set(model.tool_count),
            clean: Set(model.clean),
            errored_tool: Set(model.errored_tool),
            created_at: Set(model.created_at),
            mode: Set(model.mode),
            handover_step: Set(model.handover_step),
            handover_cause: Set(model.handover_cause),
            engine: Set(model.engine),
            port: Set(model.port),
        })
        .on_conflict(
            OnConflict::column(skill_runs::Column::SessionId)
                .do_nothing()
                .to_owned(),
        )
        .exec_without_returning(self.db.connection())
        .await?;
        Ok(inserted == 1)
    }

    /// The first tool in a session whose dispatch recorded an error (used for a
    /// not-clean run's `errored_tool`).
    pub async fn first_errored_tool(&self, session_id: &str) -> AppResult<Option<String>> {
        let rows = ToolDispatches::find()
            .filter(tool_dispatches::Column::SessionId.eq(session_id))
            .order_by_asc(tool_dispatches::Column::Id)
            .all(self.db.connection())
            .await?;
        Ok(rows
            .into_iter()
            .find(|row| dispatch_is_error(row.result_meta.as_deref()))
            .map(|row| row.tool_name))
    }

    /// Whether any call in the session was cut off before it returned.
    pub async fn has_cancelled_dispatch(&self, session_id: &str) -> AppResult<bool> {
        let rows = ToolDispatches::find()
            .filter(tool_dispatches::Column::SessionId.eq(session_id))
            .all(self.db.connection())
            .await?;
        Ok(rows
            .iter()
            .any(|row| dispatch_was_cancelled(row.result_meta.as_deref())))
    }

    pub async fn upsert_mark(&self, session_id: &str, skill_name: &str, now: i64) -> AppResult<()> {
        self.upsert_mark_as(session_id, skill_name, now, &RunMode::agent())
            .await
    }

    pub async fn upsert_mark_as(
        &self,
        session_id: &str,
        skill_name: &str,
        now: i64,
        mode: &RunMode,
    ) -> AppResult<()> {
        SkillRunMarks::insert(skill_run_marks::ActiveModel {
            session_id: Set(session_id.to_owned()),
            skill_name: Set(skill_name.to_owned()),
            created_at: Set(now),
            mode: Set(mode.mode.clone()),
            handover_step: Set(mode.handover_step),
            handover_cause: Set(mode.handover_cause.clone()),
            engine: Set(mode.engine.clone()),
            port: Set(mode.port.clone()),
        })
        .on_conflict(
            OnConflict::column(skill_run_marks::Column::SessionId)
                .update_columns([
                    skill_run_marks::Column::SkillName,
                    skill_run_marks::Column::Mode,
                    skill_run_marks::Column::HandoverStep,
                    skill_run_marks::Column::HandoverCause,
                    skill_run_marks::Column::Engine,
                    skill_run_marks::Column::Port,
                ])
                .to_owned(),
        )
        .exec_without_returning(self.db.connection())
        .await?;
        Ok(())
    }

    pub async fn get_mark(&self, session_id: &str) -> AppResult<Option<skill_run_marks::Model>> {
        Ok(SkillRunMarks::find_by_id(session_id.to_owned())
            .one(self.db.connection())
            .await?)
    }

    pub async fn all_marks(&self) -> AppResult<Vec<skill_run_marks::Model>> {
        Ok(SkillRunMarks::find().all(self.db.connection()).await?)
    }

    pub async fn delete_mark(&self, session_id: &str) -> AppResult<()> {
        SkillRunMarks::delete_by_id(session_id.to_owned())
            .exec(self.db.connection())
            .await?;
        Ok(())
    }

    pub async fn get_flow(&self, name: &str) -> AppResult<Option<skill_flows::Model>> {
        Ok(SkillFlows::find_by_id(name.to_owned())
            .one(self.db.connection())
            .await?)
    }

    pub async fn all_flows(&self) -> AppResult<Vec<skill_flows::Model>> {
        Ok(SkillFlows::find().all(self.db.connection()).await?)
    }

    /// Writes the whole flow row, creating it on first use.
    pub async fn put_flow(&self, model: skill_flows::Model) -> AppResult<()> {
        let active = skill_flows::ActiveModel {
            skill_name: Set(model.skill_name),
            status: Set(model.status),
            status_reason: Set(model.status_reason),
            flow_version: Set(model.flow_version),
            attempts: Set(model.attempts),
            site_failures: Set(model.site_failures),
            effects: Set(model.effects),
            write_approved: Set(model.write_approved),
            approved_commit: Set(model.approved_commit),
            approved_via: Set(model.approved_via),
            approved_at: Set(model.approved_at),
            approved_answer: Set(model.approved_answer),
            approved_client: Set(model.approved_client),
            with_agent_commit: Set(model.with_agent_commit),
            p50_ms: Set(model.p50_ms),
            source_session_id: Set(model.source_session_id),
            verified_at: Set(model.verified_at),
            repaired_at: Set(model.repaired_at),
            updated_at: Set(model.updated_at),
            port_offered_at: Set(model.port_offered_at),
            port_attempts: Set(model.port_attempts),
            ported_at: Set(model.ported_at),
        };
        SkillFlows::insert(active)
            .on_conflict(
                OnConflict::column(skill_flows::Column::SkillName)
                    .update_columns([
                        skill_flows::Column::Status,
                        skill_flows::Column::StatusReason,
                        skill_flows::Column::FlowVersion,
                        skill_flows::Column::Attempts,
                        skill_flows::Column::SiteFailures,
                        skill_flows::Column::Effects,
                        skill_flows::Column::WriteApproved,
                        skill_flows::Column::ApprovedCommit,
                        skill_flows::Column::ApprovedVia,
                        skill_flows::Column::ApprovedAt,
                        skill_flows::Column::ApprovedAnswer,
                        skill_flows::Column::ApprovedClient,
                        skill_flows::Column::WithAgentCommit,
                        skill_flows::Column::P50Ms,
                        skill_flows::Column::SourceSessionId,
                        skill_flows::Column::VerifiedAt,
                        skill_flows::Column::RepairedAt,
                        skill_flows::Column::UpdatedAt,
                        skill_flows::Column::PortOfferedAt,
                        skill_flows::Column::PortAttempts,
                        skill_flows::Column::PortedAt,
                    ])
                    .to_owned(),
            )
            .exec_without_returning(self.db.connection())
            .await?;
        Ok(())
    }
}

/// How a skill run was carried out, carried from the session mark into the run row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunMode {
    pub mode: String,
    pub handover_step: Option<i64>,
    pub handover_cause: Option<String>,
    /// The engine a flow ran on; `None` when the agent ran the skill itself.
    pub engine: Option<String>,
    /// `offered` when this run's reply asked the agent to move the flow to the Playwright run.
    pub port: Option<String>,
}

impl RunMode {
    #[must_use]
    pub fn agent() -> Self {
        Self::plain("agent")
    }

    #[must_use]
    pub fn ultrafast() -> Self {
        Self::plain("ultrafast")
    }

    #[must_use]
    pub fn handed_back(step: i64, cause: &str) -> Self {
        Self {
            mode: "handed_back".to_owned(),
            handover_step: Some(step),
            handover_cause: Some(cause.to_owned()),
            engine: None,
            port: None,
        }
    }

    fn plain(mode: &str) -> Self {
        Self {
            mode: mode.to_owned(),
            handover_step: None,
            handover_cause: None,
            engine: None,
            port: None,
        }
    }

    /// The same mode, for a flow that ran on `engine`.
    #[must_use]
    pub fn on(mut self, engine: &str) -> Self {
        self.engine = Some(engine.to_owned());
        self
    }

    /// The same mode, for a run whose reply offered to move its flow to the Playwright run.
    #[must_use]
    pub fn port_offered(mut self) -> Self {
        self.port = Some("offered".to_owned());
        self
    }
}

fn dispatch_was_cancelled(result_meta: Option<&str>) -> bool {
    result_meta
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .is_some_and(|value| {
            value.get("cancelled").and_then(serde_json::Value::as_bool) == Some(true)
        })
}

fn dispatch_is_error(result_meta: Option<&str>) -> bool {
    result_meta
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .is_some_and(|value| {
            value.get("isError").and_then(serde_json::Value::as_bool) == Some(true)
                && value.get("cancelled").and_then(serde_json::Value::as_bool) != Some(true)
        })
}

fn into_active(model: skills::Model) -> skills::ActiveModel {
    skills::ActiveModel {
        name: Set(model.name),
        description: Set(model.description),
        site: Set(model.site),
        origin: Set(model.origin),
        source_session_id: Set(model.source_session_id),
        version: Set(model.version),
        body_path: Set(model.body_path),
        linked_agents_json: Set(model.linked_agents_json),
        inputs_json: Set(model.inputs_json),
        created_at: Set(model.created_at),
        updated_at: Set(model.updated_at),
    }
}
