use crate::{
    clock::now_epoch_ms,
    db::{
        Database,
        entities::{
            agent_session_ends, agent_session_starts,
            prelude::{AgentSessionEnds, AgentSessionStarts, Tasks, ToolDispatches},
            tasks, tool_dispatches,
        },
        pursue_runs::{PursueRun, pursue_outcome, pursue_run, pursue_step_share},
        session_efficiency_stats::ELIGIBLE_TOKEN_ESTIMATOR_VERSION,
        ultrafast_runs::{
            UltrafastRunStats, finished_without_agent, pursue_reads, ultrafast_run_stats,
            ultrafast_runs,
        },
    },
    error::AppResult,
    ids::DispatchId,
};
use browseros_mcp::token_estimate::estimate_tool_output_tokens;
use rmcp::model::ContentBlock;
use sea_orm::{
    ActiveValue::{NotSet, Set},
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, FromQueryResult, PaginatorTrait,
    QueryFilter, QueryOrder, QuerySelect, Statement, TransactionTrait,
    sea_query::{Condition, Expr, ExprTrait, Func, OnConflict, Query, SelectStatement},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use url::Url;

pub use crate::db::entities::tool_dispatches::Model as ToolDispatchRow;

/// A session where ultrafast did work: what it counts toward the savings totals, what neo
/// measured, what it did with pursue, and when its last row was recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UltrafastSession {
    pub session_id: String,
    /// The measured stats plus the time of pursue calls recorded before pages were counted.
    pub totals: UltrafastRunStats,
    pub measured: Option<UltrafastRunStats>,
    pub pursue: Option<PursueRun>,
    /// How long each ultrafast run in the session took.
    pub run_durations: Vec<i64>,
    /// neo's browser steps during pursue and every browser step in the session, when neo took any.
    pub pursue_step_share: Option<(i64, i64)>,
    /// When neo's first and last ultrafast runs in the session started, not the agent's calls.
    pub first_run_at: i64,
    pub last_run_at: i64,
    /// The site the task ran on, as the task list shows it.
    pub site: Option<String>,
}

const ARGS_JSON_MAX: usize = 4096;
const RESULT_META_MAX: usize = 4096;
const RESULT_STRUCTURED_KEY_MAX: usize = 128;
const RESULT_STRUCTURED_KEYS_MAX: usize = 16;
const RESULT_JSON_STRING_MAX: usize = 192;
const SUSTAINED_ERROR_TAIL: usize = 3;
const OPERATOR_CANCELLATION_REASON: &str = "Operation cancelled by the User";
pub(crate) const SDK_RUN_ID_KEY: &str = "sdkRunId";

#[derive(Clone)]
pub struct AuditLog {
    db: Database,
}

/// Pre-scrubbed page facts for one dispatch, stored in the private sidecar table and read
/// only when building a skill-draft digest. Kept non-serializable so it stays off wire DTOs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DispatchPageFact {
    pub host: String,
    pub path: String,
    pub title: Option<String>,
    pub search_term: Option<String>,
}

/// Private local sidecars persisted atomically alongside one dispatch row.
#[derive(Default)]
pub(crate) struct AuditSidecar {
    pub(crate) run_source: Option<String>,
    pub(crate) page_fact: Option<DispatchPageFact>,
}

#[derive(Debug, Clone)]
pub struct RecordToolDispatchInput {
    pub agent_id: String,
    pub slug: String,
    pub agent_label: String,
    pub session_id: String,
    pub tool_name: String,
    pub page_id: Option<i64>,
    pub tab_id: Option<i64>,
    pub target_id: Option<String>,
    pub url: Option<String>,
    pub title: Option<String>,
    pub args_json: String,
    pub result_meta: String,
    pub duration_ms: i64,
    /// When the dispatch started, so a long-running script tool sorts before the
    /// child primitives it recorded while executing. `None` falls back to the
    /// write time (fine for fast granular tools and child rows).
    pub created_at: Option<i64>,
    pub dispatch_id: DispatchId,
    /// Parent script dispatch when this row is a primitive executed inside a
    /// `run`/`execute` script; `None` for ordinary top-level tool dispatches.
    pub parent_dispatch_id: Option<DispatchId>,
    /// Approximate semantic traffic into BrowserClaw: tool name plus compact arguments.
    pub tool_input_token_estimate: i64,
    /// Approximate semantic content returned by BrowserClaw after result effects.
    pub tool_output_token_estimate: i64,
    /// Formula identity; version 0 is reserved for legacy or otherwise unmeasured rows.
    pub token_estimator_version: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListDispatchesResult {
    pub rows: Vec<ToolDispatchRow>,
    pub next_cursor: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct ListDispatchesQuery {
    pub agent_id: Option<String>,
    pub session_id: Option<String>,
    pub cursor: Option<i64>,
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionScreenshotRow {
    pub screenshot_id: i64,
    pub captured_at: i64,
    pub tool_name: String,
}

/// Status derived from persisted dispatches and the session end event. Active and cancelled
/// sessions keep lifecycle precedence; completed browser work fails only after three consecutive
/// final tool errors. Sessions without browser work retain their explicit end status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Live,
    Done,
    Failed,
    Cancelled,
}

impl TaskStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn from_db(value: String) -> Self {
        match value.as_str() {
            "done" => Self::Done,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => Self::Live,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSummary {
    pub session_id: String,
    pub agent_id: String,
    pub slug: String,
    pub agent_label: String,
    pub title: String,
    pub site: Option<String>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub duration_ms: i64,
    pub dispatch_count: i64,
    pub tool_sequence: Vec<String>,
    pub status: TaskStatus,
    pub error_count: i64,
    pub last_screenshot_dispatch_id: Option<i64>,
    pub cursor_id: i64,
    pub has_screenshots: bool,
    /// Session totals of the per-dispatch semantic token estimates, trustworthy only when
    /// `tokens_measured`. `tokens_measured` is true iff the session has dispatches and every one
    /// carries token-estimator v1; legacy/unmeasured sessions leave it false and the sums at 0.
    pub tool_input_token_estimate: i64,
    pub tool_output_token_estimate: i64,
    pub tokens_measured: bool,
    /// Agent-declared, PII-scrubbed summary of the task; None when never declared.
    pub task_summary: Option<String>,
}

impl From<tasks::Model> for TaskSummary {
    fn from(model: tasks::Model) -> Self {
        let tool_sequence =
            serde_json::from_str::<Vec<String>>(&model.tool_sequence_json).unwrap_or_default();
        Self {
            session_id: model.session_id,
            agent_id: model.agent_id,
            slug: model.slug,
            agent_label: model.agent_label,
            title: model.title,
            site: model.site,
            started_at: model.started_at,
            ended_at: model.ended_at,
            duration_ms: model.duration_ms,
            dispatch_count: model.dispatch_count,
            tool_sequence,
            status: TaskStatus::from_db(model.status),
            error_count: model.error_count,
            last_screenshot_dispatch_id: model.last_screenshot_dispatch_id,
            cursor_id: model.cursor_id,
            has_screenshots: model.has_screenshots,
            tool_input_token_estimate: model.tool_input_token_estimate,
            tool_output_token_estimate: model.tool_output_token_estimate,
            tokens_measured: model.tokens_measured,
            task_summary: model.task_summary,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDetail {
    #[serde(flatten)]
    pub summary: TaskSummary,
    pub dispatches: Vec<ToolDispatchRow>,
    pub screenshot_dispatch_ids: Vec<i64>,
    pub start_event: Option<SessionStartEvent>,
    pub end_event: Option<SessionEndEvent>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStartEvent {
    pub created_at: i64,
    pub client_name: String,
    pub client_version: String,
}

impl From<agent_session_starts::Model> for SessionStartEvent {
    fn from(model: agent_session_starts::Model) -> Self {
        Self {
            created_at: model.created_at,
            client_name: model.client_name,
            client_version: model.client_version,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEndEvent {
    pub created_at: i64,
    pub kind: String,
    pub reason: Option<String>,
}

impl From<agent_session_ends::Model> for SessionEndEvent {
    fn from(model: agent_session_ends::Model) -> Self {
        Self {
            created_at: model.created_at,
            kind: model.kind,
            reason: model.reason,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, FromQueryResult)]
pub struct AuditAgentSummary {
    pub slug: String,
    pub label: String,
    pub task_count: i64,
    pub last_started_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListTasksResult {
    pub tasks: Vec<TaskSummary>,
    pub next_cursor: Option<i64>,
}

/// How many times a session id was opened and closed. A session can still gain rows while any
/// start lacks its end: teardown writes the end only after the session's in-flight calls have
/// drained and been recorded, and a reused id (legacy transport) opens a second life after the
/// first one ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionLifecycle {
    pub starts: u64,
    pub ends: u64,
    /// When the latest end was recorded.
    pub last_end_at: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct ListTasksQuery {
    pub agent_id: Option<String>,
    pub slug: Option<String>,
    /// Exact `clientInfo.name` a session's start recorded. Unlike `slug`, which follows a
    /// declared `agentName` when there is one, this is what the client reported itself as.
    pub client_name: Option<String>,
    pub status: Option<TaskStatus>,
    /// Only tasks that failed or were stopped, the ones worth a second look.
    pub needs_attention: bool,
    pub site: Option<String>,
    pub search: Option<String>,
    pub since: Option<i64>,
    /// Inclusive upper bound on `started_at`, the mirror of `since`.
    pub until: Option<i64>,
    pub cursor: Option<i64>,
    pub limit: Option<i64>,
}

impl AuditLog {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    /// Convenience path for callers that need an immediately refreshed task projection.
    pub async fn record_tool_dispatch(&self, input: RecordToolDispatchInput) -> AppResult<i64> {
        let session_id = input.session_id.clone();
        let row_id = self.append_tool_dispatch(input).await?;
        self.refresh_task(&session_id).await?;
        Ok(row_id)
    }

    /// Appends one persistence-ready dispatch without recomputing its session projection.
    pub async fn append_tool_dispatch(&self, input: RecordToolDispatchInput) -> AppResult<i64> {
        self.append_with_source(input, None).await
    }

    /// Publish a run and its local source together. The cockpit can expand the row
    /// as soon as it appears, while every ordinary audit reader sees only scrubbed args.
    pub(crate) async fn append_with_source(
        &self,
        input: RecordToolDispatchInput,
        source: Option<String>,
    ) -> AppResult<i64> {
        self.append_with_sidecar(
            input,
            AuditSidecar {
                run_source: source,
                page_fact: None,
            },
        )
        .await
    }

    /// Publish a dispatch and any private desktop sidecar rows atomically in one transaction,
    /// avoiding a transaction altogether when neither sidecar is present.
    pub(crate) async fn append_with_sidecar(
        &self,
        input: RecordToolDispatchInput,
        sidecar: AuditSidecar,
    ) -> AppResult<i64> {
        let insert = ToolDispatches::insert(tool_dispatches::ActiveModel {
            id: NotSet,
            created_at: Set(input.created_at.unwrap_or_else(now_epoch_ms)),
            agent_id: Set(input.agent_id),
            slug: Set(input.slug),
            agent_label: Set(input.agent_label),
            session_id: Set(input.session_id),
            tool_name: Set(input.tool_name),
            page_id: Set(input.page_id),
            tab_id: Set(input.tab_id),
            target_id: Set(input.target_id),
            url: Set(input.url),
            title: Set(input.title),
            args_json: Set(Some(input.args_json)),
            result_meta: Set(Some(input.result_meta)),
            duration_ms: Set(Some(input.duration_ms)),
            tool_input_token_estimate: Set(input.tool_input_token_estimate.max(0)),
            tool_output_token_estimate: Set(input.tool_output_token_estimate.max(0)),
            token_estimator_version: Set(input.token_estimator_version.max(0)),
            dispatch_id: Set(Some(input.dispatch_id.into_inner())),
            parent_dispatch_id: Set(input.parent_dispatch_id.map(DispatchId::into_inner)),
            has_screenshot: Set(false),
        });
        if sidecar.run_source.is_none() && sidecar.page_fact.is_none() {
            return Ok(insert.exec(self.db.connection()).await?.last_insert_id);
        }
        let txn = self.db.connection().begin().await?;
        let id = insert.exec(&txn).await?.last_insert_id;
        if let Some(code) = sidecar.run_source {
            txn.execute(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT INTO local_run_sources (dispatch_id, code) VALUES (?, ?)",
                [id.into(), code.into()],
            ))
            .await?;
        }
        if let Some(fact) = sidecar.page_fact {
            txn.execute(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT INTO local_dispatch_page_facts (dispatch_id, host, path, title, search_term) VALUES (?, ?, ?, ?, ?)",
                [
                    id.into(),
                    fact.host.into(),
                    fact.path.into(),
                    fact.title.into(),
                    fact.search_term.into(),
                ],
            ))
            .await?;
        }
        txn.commit().await?;
        Ok(id)
    }

    /// Reads pre-scrubbed per-dispatch page facts for one session, keyed by dispatch row id.
    /// Used only by skill-draft digest construction so `get_task` and session APIs stay unchanged.
    pub async fn local_dispatch_page_facts(
        &self,
        session_id: &str,
    ) -> AppResult<HashMap<i64, DispatchPageFact>> {
        let statement = Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT p.dispatch_id, p.host, p.path, p.title, p.search_term
             FROM local_dispatch_page_facts p
             JOIN tool_dispatches d ON d.id = p.dispatch_id
             WHERE d.session_id = ?",
            [session_id.into()],
        );
        let rows = self.db.connection().query_all(statement).await?;
        let mut facts = HashMap::with_capacity(rows.len());
        for row in rows {
            let dispatch_id: i64 = row.try_get("", "dispatch_id")?;
            let host: String = row.try_get("", "host")?;
            let path: String = row.try_get("", "path")?;
            let title: Option<String> = row.try_get("", "title")?;
            let search_term: Option<String> = row.try_get("", "search_term")?;
            facts.insert(
                dispatch_id,
                DispatchPageFact {
                    host,
                    path,
                    title,
                    search_term,
                },
            );
        }
        Ok(facts)
    }

    /// Only the desktop step log reads source. Check ownership against the parent
    /// dispatch rather than treating an incrementing row id as a session handle.
    pub(crate) async fn local_run_source(
        &self,
        session_id: &str,
        dispatch_id: i64,
    ) -> AppResult<Option<String>> {
        let statement = Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT s.code FROM local_run_sources s JOIN tool_dispatches d ON d.id = s.dispatch_id
             WHERE d.session_id = ? AND d.id = ? AND d.tool_name = 'run' AND d.parent_dispatch_id IS NULL",
            [session_id.into(), dispatch_id.into()],
        );
        let row = self.db.connection().query_one(statement).await?;
        Ok(row.map(|row| row.try_get("", "code")).transpose()?)
    }

    pub async fn refresh_task(&self, session_id: &str) -> AppResult<()> {
        let txn = self.db.connection().begin().await?;
        recompute_task(&txn, session_id).await?;
        txn.commit().await?;
        Ok(())
    }

    /// Reconciles the recorded outcome when Stop wins after the audit effect ran.
    pub async fn mark_dispatch_operator_cancelled(
        &self,
        dispatch_id: &DispatchId,
    ) -> AppResult<bool> {
        let txn = self.db.connection().begin().await?;
        let Some(dispatch) = ToolDispatches::find()
            .filter(tool_dispatches::Column::DispatchId.eq(dispatch_id.as_str()))
            .one(&txn)
            .await?
        else {
            txn.commit().await?;
            return Ok(false);
        };
        let structured_content = json!({
            "cancellationReason": OPERATOR_CANCELLATION_REASON,
            "cancellationKind": "cockpit.operator-cancelled",
        });
        let mut cancelled_meta: serde_json::Value =
            serde_json::from_str(&result_meta(true, true, &structured_content, 1))?;
        // Stop replaces the outcome. Keep the host label and run marker so
        // readers can still recognize the parent and its recorded operations.
        if let Some(name) = declared_task_name(std::slice::from_ref(&dispatch)) {
            cancelled_meta["taskName"] = json!(name);
        }
        if let Some(marker) = sdk_run_marker(&dispatch) {
            cancelled_meta[SDK_RUN_ID_KEY] = marker;
        }
        let output_token_estimate =
            estimate_tool_output_tokens(&[ContentBlock::text(OPERATOR_CANCELLATION_REASON)]);
        ToolDispatches::update_many()
            .col_expr(
                tool_dispatches::Column::ResultMeta,
                Expr::value(Some(cancelled_meta.to_string())),
            )
            .col_expr(
                tool_dispatches::Column::ToolOutputTokenEstimate,
                Expr::value(output_token_estimate),
            )
            .filter(tool_dispatches::Column::Id.eq(dispatch.id))
            .exec(&txn)
            .await?;
        recompute_task(&txn, &dispatch.session_id).await?;
        txn.commit().await?;
        Ok(true)
    }

    /// Marks a dispatch screenshot and refreshes its task summary when present.
    pub async fn mark_screenshot(&self, dispatch_id: i64) -> AppResult<()> {
        let txn = self.db.connection().begin().await?;
        if let Some(dispatch) = ToolDispatches::find_by_id(dispatch_id).one(&txn).await? {
            mark_screenshot(&txn, dispatch_id).await?;
            recompute_task(&txn, &dispatch.session_id).await?;
        }
        txn.commit().await?;
        Ok(())
    }

    /// A late camera result must still belong to a live session. Start with
    /// the conditional write so a concurrent audit insert cannot stale a read.
    pub(crate) async fn mark_session_screenshot(&self, session: &str, id: i64) -> AppResult<bool> {
        let txn = self.db.connection().begin().await?;
        let updated = ToolDispatches::update_many()
            .col_expr(tool_dispatches::Column::HasScreenshot, Expr::value(true))
            .filter(tool_dispatches::Column::SessionId.eq(session))
            .filter(tool_dispatches::Column::Id.eq(id))
            .exec(&txn)
            .await?;
        if updated.rows_affected > 0 {
            recompute_task(&txn, session).await?;
        }
        txn.commit().await?;
        Ok(updated.rows_affected > 0)
    }

    pub async fn mark_screenshot_without_projection(&self, dispatch_id: i64) -> AppResult<()> {
        mark_screenshot(self.db.connection(), dispatch_id).await
    }

    /// Reads the child primitives recorded inside a script dispatch, in run
    /// order, so the self-healing distiller can replay the sequence.
    pub async fn dispatches_with_parent(
        &self,
        parent_dispatch_id: &str,
    ) -> AppResult<Vec<ToolDispatchRow>> {
        Ok(ToolDispatches::find()
            .filter(tool_dispatches::Column::ParentDispatchId.eq(parent_dispatch_id))
            .order_by_asc(tool_dispatches::Column::CreatedAt)
            .order_by_asc(tool_dispatches::Column::Id)
            .all(self.db.connection())
            .await?)
    }

    /// Records a session start and refreshes its task summary atomically.
    pub async fn record_session_start(
        &self,
        session_id: &str,
        agent_id: &str,
        slug: &str,
        agent_label: &str,
        client_name: &str,
        client_version: &str,
    ) -> AppResult<()> {
        let txn = self.db.connection().begin().await?;
        AgentSessionStarts::insert(agent_session_starts::ActiveModel {
            id: NotSet,
            created_at: Set(now_epoch_ms()),
            session_id: Set(session_id.to_owned()),
            agent_id: Set(agent_id.to_owned()),
            slug: Set(slug.to_owned()),
            agent_label: Set(agent_label.to_owned()),
            client_name: Set(client_name.to_owned()),
            client_version: Set(client_version.to_owned()),
        })
        .exec(&txn)
        .await?;
        recompute_task(&txn, session_id).await?;
        txn.commit().await?;
        Ok(())
    }

    /// Hold the test database's single connection until the guard is dropped.
    #[cfg(test)]
    pub(crate) async fn hold_writes(&self) -> AppResult<impl Drop> {
        Ok(self.db.connection().begin().await?)
    }

    /// Stores the agent-declared, already-scrubbed task summary and refreshes the
    /// FTS5 search index for the session. Last write wins.
    pub async fn set_task_summary(&self, session_id: &str, summary: &str) -> AppResult<()> {
        let txn = self.db.connection().begin().await?;
        txn.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE tasks SET task_summary = ? WHERE session_id = ?",
            [summary.to_owned().into(), session_id.to_owned().into()],
        ))
        .await?;
        txn.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "DELETE FROM task_search WHERE session_id = ?",
            [session_id.to_owned().into()],
        ))
        .await?;
        txn.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO task_search(session_id, summary) VALUES (?, ?)",
            [session_id.to_owned().into(), summary.to_owned().into()],
        ))
        .await?;
        txn.commit().await?;
        Ok(())
    }

    /// Records a session end and refreshes its task summary atomically.
    pub async fn record_session_end(
        &self,
        session_id: &str,
        kind: &str,
        reason: Option<&str>,
    ) -> AppResult<()> {
        let txn = self.db.connection().begin().await?;
        AgentSessionEnds::insert(agent_session_ends::ActiveModel {
            id: NotSet,
            created_at: Set(now_epoch_ms()),
            session_id: Set(session_id.to_owned()),
            kind: Set(kind.to_owned()),
            reason: Set(reason.map(str::to_owned)),
        })
        .exec(&txn)
        .await?;
        recompute_task(&txn, session_id).await?;
        txn.commit().await?;
        Ok(())
    }

    /// Closes sessions left open by a process that is no longer running.
    ///
    /// A start row with no end row is indistinguishable from an ongoing session, and the
    /// idle sweeper only walks the in-memory map, so a session whose process died is
    /// unreachable by every closing path the server has and reads as `live` forever. Twelve
    /// had accumulated that way before this existed, four of them days old.
    ///
    /// **Call this at boot and nowhere else.** The query it runs matches a live session
    /// just as readily as a dead one; it is only unambiguous before anything can mint a
    /// session, when the live map is empty by construction. Called later it would close
    /// sessions that are actively working.
    ///
    /// Returns how many were closed. `SessionTabLedger::release_all_open` does the same job
    /// for tab claims and runs beside this one.
    pub async fn close_sessions_open_from_previous_run(&self) -> AppResult<usize> {
        // Counting rather than asking "has this id ever ended". A session id can be
        // presented again after its session ended, on the legacy transport where the id
        // comes from the client's `mcp-session-id` header, and that writes a second start
        // row. An existence check would see the first end and skip the second start, so the
        // reused session would stay `live` forever, which is the exact state being repaired.
        //
        // The end is stamped at `created_at + duration_ms`, not `created_at`. A top-level
        // dispatch row records when its tool *started*, so a session killed part way through
        // a ninety second `run` would otherwise have its end backdated to before that run
        // began. Steps inside a script stamp write time instead, where adding the duration
        // overshoots by a few milliseconds; an upper bound on the last evidence of life is
        // the right direction to err.
        let statement = Statement::from_sql_and_values(
            DbBackend::Sqlite,
            r"
            SELECT s.session_id AS session_id,
                   COUNT(*) - (
                       SELECT COUNT(*) FROM agent_session_ends e
                       WHERE e.session_id = s.session_id
                   ) AS unclosed,
                   MAX(s.created_at) AS latest_start,
                   COALESCE(
                       (
                           SELECT MAX(d.created_at + d.duration_ms) FROM tool_dispatches d
                           WHERE d.session_id = s.session_id
                       ),
                       0
                   ) AS latest_dispatch
            FROM agent_session_starts s
            GROUP BY s.session_id
            HAVING unclosed > 0
            ",
            [],
        );
        let txn = self.db.connection().begin().await?;
        let stranded = StrandedSessionRow::find_by_statement(statement)
            .all(&txn)
            .await?;
        let mut closed = 0;
        for session in stranded {
            // The later of the two, never just the dispatch. Dispatches are looked up by
            // session id, so for a reused id they span every life that id has had. A second
            // life that exited before dispatching anything would otherwise be stamped with
            // the first life's last dispatch, putting its end before its own start and
            // corrupting the chronology permanently.
            let last_activity = session.latest_start.max(session.latest_dispatch);
            // One end per unmatched start, so the counts balance in a single pass and a
            // second boot finds nothing left to do.
            for _ in 0..session.unclosed.max(0) {
                AgentSessionEnds::insert(agent_session_ends::ActiveModel {
                    id: NotSet,
                    created_at: Set(last_activity),
                    session_id: Set(session.session_id.clone()),
                    kind: Set("closed".to_owned()),
                    // The only thing actually known. Whether the process was killed, crashed
                    // or restarted by a watcher is recorded nowhere, and naming a cause we
                    // did not observe would put a guess in the audit trail.
                    reason: Set(Some("server exited".to_owned())),
                })
                .exec(&txn)
                .await?;
                closed += 1;
            }
            recompute_task(&txn, &session.session_id).await?;
        }
        txn.commit().await?;
        Ok(closed)
    }

    /// Lists dispatches using stable descending-id cursor pagination.
    pub async fn list_dispatches(
        &self,
        query: ListDispatchesQuery,
    ) -> AppResult<ListDispatchesResult> {
        let limit = query.limit.unwrap_or(100).clamp(1, 500);
        let page_size = usize::try_from(limit).unwrap_or(500);
        let condition = Condition::all()
            .add_option(
                query
                    .agent_id
                    .map(|value| tool_dispatches::Column::AgentId.eq(value)),
            )
            .add_option(
                query
                    .session_id
                    .map(|value| tool_dispatches::Column::SessionId.eq(value)),
            )
            .add_option(
                query
                    .cursor
                    .map(|value| tool_dispatches::Column::Id.lt(value)),
            );
        let mut rows = ToolDispatches::find()
            .filter(condition)
            .order_by_desc(tool_dispatches::Column::Id)
            .limit(u64::try_from(limit + 1).unwrap_or(501))
            .all(self.db.connection())
            .await?;
        let next_cursor = if rows.len() > page_size {
            rows.truncate(page_size);
            rows.last().map(|row| row.id)
        } else {
            None
        };
        Ok(ListDispatchesResult { rows, next_cursor })
    }

    /// Lists task summaries using composable filters and cursor pagination.
    pub async fn list_tasks(&self, query: ListTasksQuery) -> AppResult<ListTasksResult> {
        let limit = query.limit.unwrap_or(25).clamp(1, 100);
        let page_size = usize::try_from(limit).unwrap_or(100);
        // Full-text hits over the task summary, resolved to the session_ids the FTS5
        // index matched, so the summary participates in the same OR filter as the fields.
        let summary_matches = match query.search.as_deref() {
            Some(search) => fts_search_session_ids(self.db.connection(), search).await?,
            None => Vec::new(),
        };
        let search_condition = query.search.map(|search| {
            let pattern = format!("%{}%", search.to_ascii_lowercase());
            let mut any = Condition::any()
                .add(Func::lower(Expr::col(tasks::Column::Title)).like(pattern.clone()))
                .add(Func::lower(Expr::col(tasks::Column::AgentLabel)).like(pattern.clone()))
                .add(
                    Func::lower(Func::coalesce([
                        Expr::col(tasks::Column::Site).into(),
                        Expr::value(""),
                    ]))
                    .like(pattern.clone()),
                );
            if !summary_matches.is_empty() {
                any = any.add(tasks::Column::SessionId.is_in(summary_matches));
            }
            // The label above prefers `clientInfo.title`, so the reported name is matched
            // through the session's start rows.
            any.add(tasks::Column::SessionId.in_subquery(sessions_started_by(
                Func::lower(Expr::col(agent_session_starts::Column::ClientName)).like(pattern),
            )))
        });
        let condition = Condition::all()
            .add(tasks::Column::DispatchCount.gt(0))
            .add_option(query.agent_id.map(|value| tasks::Column::AgentId.eq(value)))
            .add_option(query.slug.map(|value| tasks::Column::Slug.eq(value)))
            .add_option(query.client_name.map(|value| {
                tasks::Column::SessionId.in_subquery(sessions_started_by(
                    agent_session_starts::Column::ClientName.eq(value),
                ))
            }))
            .add_option(
                query
                    .status
                    .map(|value| tasks::Column::Status.eq(value.as_str())),
            )
            .add_option(query.needs_attention.then(|| {
                tasks::Column::Status
                    .is_in([TaskStatus::Failed.as_str(), TaskStatus::Cancelled.as_str()])
            }))
            .add_option(query.site.map(|value| tasks::Column::Site.eq(value)))
            .add_option(query.since.map(|value| tasks::Column::StartedAt.gte(value)))
            .add_option(query.until.map(|value| tasks::Column::StartedAt.lte(value)))
            .add_option(search_condition)
            .add_option(query.cursor.map(|value| tasks::Column::CursorId.lt(value)));
        let mut tasks = Tasks::find()
            .filter(condition)
            .order_by_desc(tasks::Column::CursorId)
            .order_by_desc(tasks::Column::StartedAt)
            .limit(u64::try_from(limit + 1).unwrap_or(101))
            .all(self.db.connection())
            .await?
            .into_iter()
            .map(TaskSummary::from)
            .collect::<Vec<_>>();
        let next_cursor = if tasks.len() > page_size {
            tasks.truncate(page_size);
            tasks.last().map(|task| task.cursor_id)
        } else {
            None
        };
        Ok(ListTasksResult { tasks, next_cursor })
    }

    /// Every agent with a listable task, most tasks first. Covers the whole history rather than a
    /// page, so History can offer all of them as filters.
    pub async fn list_agents(&self) -> AppResult<Vec<AuditAgentSummary>> {
        // SQLite fills a bare column in a MAX() aggregate from the row holding the maximum, so
        // `label` is the one from the agent's most recent task.
        let statement = Statement::from_sql_and_values(
            DbBackend::Sqlite,
            r"
            SELECT slug,
                   agent_label AS label,
                   COUNT(*) AS task_count,
                   MAX(started_at) AS last_started_at
            FROM tasks
            WHERE dispatch_count > 0
            GROUP BY slug
            ORDER BY task_count DESC, last_started_at DESC
            ",
            [],
        );
        Ok(AuditAgentSummary::find_by_statement(statement)
            .all(self.db.connection())
            .await?)
    }

    pub async fn session_lifecycle(&self, session_id: &str) -> AppResult<SessionLifecycle> {
        let conn = self.db.connection();
        let starts = AgentSessionStarts::find()
            .filter(agent_session_starts::Column::SessionId.eq(session_id))
            .count(conn)
            .await?;
        let ends = AgentSessionEnds::find()
            .filter(agent_session_ends::Column::SessionId.eq(session_id))
            .count(conn)
            .await?;
        let last_end_at = AgentSessionEnds::find()
            .filter(agent_session_ends::Column::SessionId.eq(session_id))
            .order_by_desc(agent_session_ends::Column::CreatedAt)
            .one(conn)
            .await?
            .map(|end| end.created_at);
        Ok(SessionLifecycle {
            starts,
            ends,
            last_end_at,
        })
    }

    /// The `clientInfo.name` each session's first start recorded, keyed by session id.
    /// Dispatch rows carry a display label instead, which prefers `clientInfo.title`; sessions
    /// with no start row are missing from the map.
    pub async fn client_names(&self, session_ids: &[String]) -> AppResult<HashMap<String, String>> {
        let mut names = HashMap::with_capacity(session_ids.len());
        if session_ids.is_empty() {
            return Ok(names);
        }
        let starts = AgentSessionStarts::find()
            .filter(agent_session_starts::Column::SessionId.is_in(session_ids.iter().cloned()))
            .order_by_asc(agent_session_starts::Column::Id)
            .all(self.db.connection())
            .await?;
        for start in starts {
            names.entry(start.session_id).or_insert(start.client_name);
        }
        Ok(names)
    }

    /// Returns the audit summary for one session without loading its dispatch history.
    pub async fn get_task_summary(&self, session_id: &str) -> AppResult<Option<TaskSummary>> {
        Ok(Tasks::find_by_id(session_id.to_owned())
            .one(self.db.connection())
            .await?
            .map(TaskSummary::from))
    }

    /// Returns a task summary with its ordered events and dispatches.
    pub async fn get_task(&self, session_id: &str) -> AppResult<Option<TaskDetail>> {
        let Some(summary) = Tasks::find_by_id(session_id.to_owned())
            .filter(tasks::Column::DispatchCount.gt(0))
            .one(self.db.connection())
            .await?
            .map(TaskSummary::from)
        else {
            return Ok(None);
        };
        let dispatches = query_dispatches_for_session(self.db.connection(), session_id).await?;
        let screenshot_dispatch_ids = dispatches
            .iter()
            .filter(|row| row.has_screenshot)
            .map(|row| row.id)
            .collect();
        let start_event = query_start(self.db.connection(), session_id)
            .await?
            .map(SessionStartEvent::from);
        let end_event = query_end(self.db.connection(), session_id)
            .await?
            .map(SessionEndEvent::from);
        Ok(Some(TaskDetail {
            summary,
            dispatches,
            screenshot_dispatch_ids,
            start_event,
            end_event,
        }))
    }

    /// Ultrafast stats for each listed session that had an ultrafast run (a skill run without the
    /// agent, or a pursue that read the page); sessions without one are missing from the map.
    pub async fn ultrafast_run_stats(
        &self,
        session_ids: &[String],
    ) -> AppResult<HashMap<String, UltrafastRunStats>> {
        if session_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let candidates = ToolDispatches::find()
            .filter(tool_dispatches::Column::SessionId.is_in(session_ids.iter().cloned()))
            .filter(tool_dispatches::Column::ToolName.is_in(["run_skill", "pursue"]))
            .all(self.db.connection())
            .await?;
        Ok(self
            .ultrafast_sessions(candidates)
            .await?
            .into_iter()
            .filter_map(|session| session.measured.map(|stats| (session.session_id, stats)))
            .collect())
    }

    /// What neo did with pursue in each listed session that had a pursue call finish or hand
    /// back; sessions without one are missing from the map.
    pub async fn pursue_runs(
        &self,
        session_ids: &[String],
    ) -> AppResult<HashMap<String, PursueRun>> {
        if session_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let conn = self.db.connection();
        let with_pursue = ToolDispatches::find()
            .filter(tool_dispatches::Column::SessionId.is_in(session_ids.iter().cloned()))
            .filter(tool_dispatches::Column::ToolName.eq("pursue"))
            .all(conn)
            .await?
            .into_iter()
            .filter(|row| pursue_outcome(row).is_some())
            .map(|row| row.session_id)
            .collect::<std::collections::HashSet<_>>();
        if with_pursue.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = ToolDispatches::find()
            .filter(tool_dispatches::Column::SessionId.is_in(with_pursue))
            .filter(tool_dispatches::Column::ToolName.is_in(["pursue", "act", "navigate"]))
            .order_by_asc(tool_dispatches::Column::CreatedAt)
            .order_by_asc(tool_dispatches::Column::Id)
            .all(conn)
            .await?;
        let mut grouped: HashMap<String, Vec<ToolDispatchRow>> = HashMap::new();
        for row in rows {
            grouped.entry(row.session_id.clone()).or_default().push(row);
        }
        Ok(grouped
            .into_iter()
            .filter_map(|(session_id, rows)| pursue_run(&rows).map(|run| (session_id, run)))
            .collect())
    }

    /// Every session where ultrafast did work (a skill that ran without the agent, or a pursue
    /// that finished or handed back), newest run first.
    pub async fn all_ultrafast_sessions(&self) -> AppResult<Vec<UltrafastSession>> {
        let candidates = ToolDispatches::find()
            .filter(tool_dispatches::Column::ToolName.is_in(["run_skill", "pursue"]))
            .all(self.db.connection())
            .await?;
        let mut sessions = self.ultrafast_sessions(candidates).await?;
        sessions.sort_by(|a, b| {
            b.last_run_at
                .cmp(&a.last_run_at)
                .then_with(|| b.session_id.cmp(&a.session_id))
        });
        Ok(sessions)
    }

    /// The listed sessions where ultrafast did work, such as the ones about to be deleted.
    pub async fn ultrafast_sessions_in(
        &self,
        session_ids: &[String],
    ) -> AppResult<Vec<UltrafastSession>> {
        if session_ids.is_empty() {
            return Ok(Vec::new());
        }
        let candidates = ToolDispatches::find()
            .filter(tool_dispatches::Column::SessionId.is_in(session_ids.iter().cloned()))
            .filter(tool_dispatches::Column::ToolName.is_in(["run_skill", "pursue"]))
            .all(self.db.connection())
            .await?;
        self.ultrafast_sessions(candidates).await
    }

    /// Loads the sessions whose `run_skill` or `pursue` rows show ultrafast did work and derives
    /// each one's stats and pursue steps from all of its rows.
    async fn ultrafast_sessions(
        &self,
        candidates: Vec<ToolDispatchRow>,
    ) -> AppResult<Vec<UltrafastSession>> {
        let mut sessions = Vec::new();
        let with_runs = candidates
            .into_iter()
            .filter(|row| {
                (row.tool_name == "run_skill" && finished_without_agent(row))
                    || pursue_reads(row).is_some()
                    || pursue_outcome(row).is_some()
            })
            .map(|row| row.session_id)
            .collect::<std::collections::HashSet<_>>();
        if with_runs.is_empty() {
            return Ok(sessions);
        }
        let conn = self.db.connection();
        let sites = Tasks::find()
            .filter(tasks::Column::SessionId.is_in(with_runs.iter().cloned()))
            .all(conn)
            .await?
            .into_iter()
            .filter_map(|task| Some((task.session_id, task.site?)))
            .collect::<HashMap<_, _>>();
        let rows = ToolDispatches::find()
            .filter(tool_dispatches::Column::SessionId.is_in(with_runs))
            .order_by_asc(tool_dispatches::Column::CreatedAt)
            .order_by_asc(tool_dispatches::Column::Id)
            .all(conn)
            .await?;
        let mut grouped: HashMap<String, Vec<ToolDispatchRow>> = HashMap::new();
        for row in rows {
            grouped.entry(row.session_id.clone()).or_default().push(row);
        }
        for (session_id, dispatches) in grouped {
            let measured = ultrafast_run_stats(&dispatches);
            let pursue = pursue_run(&dispatches);
            if measured.is_none() && pursue.is_none() {
                continue;
            }
            // Pursue calls from before pages were counted still add the time neo worked.
            let unmeasured_ms = dispatches
                .iter()
                .filter(|row| pursue_outcome(row).is_some() && pursue_reads(row).is_none())
                .map(|row| row.duration_ms.unwrap_or(0).max(0))
                .fold(0_i64, i64::saturating_add);
            let mut totals = measured.unwrap_or_default();
            totals.duration_ms = totals.duration_ms.saturating_add(unmeasured_ms);
            let runs = ultrafast_runs(&dispatches);
            let first_run_at = runs.iter().map(|run| run.at).min().unwrap_or(0);
            let last_run_at = runs.iter().map(|run| run.at).max().unwrap_or(0);
            sessions.push(UltrafastSession {
                site: sites.get(&session_id).cloned(),
                session_id,
                totals,
                measured,
                pursue,
                run_durations: runs.iter().map(|run| run.duration_ms).collect(),
                pursue_step_share: pursue_step_share(&dispatches),
                first_run_at,
                last_run_at,
            });
        }
        Ok(sessions)
    }

    pub async fn list_session_screenshots(
        &self,
        session_id: &str,
    ) -> AppResult<Option<Vec<SessionScreenshotRow>>> {
        if Tasks::find_by_id(session_id.to_owned())
            .one(self.db.connection())
            .await?
            .is_none()
        {
            return Ok(None);
        }
        let rows = ToolDispatches::find()
            .filter(tool_dispatches::Column::SessionId.eq(session_id))
            .filter(tool_dispatches::Column::HasScreenshot.eq(true))
            .order_by_asc(tool_dispatches::Column::CreatedAt)
            .order_by_asc(tool_dispatches::Column::Id)
            .all(self.db.connection())
            .await?
            .into_iter()
            .map(|row| SessionScreenshotRow {
                screenshot_id: row.id,
                captured_at: row.created_at,
                tool_name: row.tool_name,
            })
            .collect();
        Ok(Some(rows))
    }

    pub async fn session_owns_screenshot(
        &self,
        session_id: &str,
        screenshot_id: i64,
    ) -> AppResult<bool> {
        Ok(ToolDispatches::find_by_id(screenshot_id)
            .filter(tool_dispatches::Column::SessionId.eq(session_id))
            .filter(tool_dispatches::Column::HasScreenshot.eq(true))
            .one(self.db.connection())
            .await?
            .is_some())
    }
}

async fn mark_screenshot<C: ConnectionTrait>(conn: &C, dispatch_id: i64) -> AppResult<()> {
    ToolDispatches::update_many()
        .col_expr(tool_dispatches::Column::HasScreenshot, Expr::value(true))
        .filter(tool_dispatches::Column::Id.eq(dispatch_id))
        .exec(conn)
        .await?;
    Ok(())
}

/// Turns raw user search text into a safe FTS5 query: each whitespace token that
/// carries a letter or digit becomes a quoted prefix term (`"token"*`), joined by
/// spaces (implicit AND). Quoting neutralizes FTS5 operators in user input; the
/// trailing `*` gives search-as-you-type prefix matching. Empty when nothing usable.
fn build_fts_query(search: &str) -> String {
    search
        .split_whitespace()
        .filter(|token| token.chars().any(char::is_alphanumeric))
        .map(|token| format!("\"{}\"*", token.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Resolves a user search string against the `task_search` FTS5 index to the set of
/// matching `session_id`s. Empty (no query) yields no matches rather than erroring.
async fn fts_search_session_ids<C: ConnectionTrait>(
    conn: &C,
    search: &str,
) -> AppResult<Vec<String>> {
    let fts_query = build_fts_query(search);
    if fts_query.is_empty() {
        return Ok(Vec::new());
    }
    let rows = conn
        .query_all(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT session_id FROM task_search WHERE task_search MATCH ?",
            [fts_query.into()],
        ))
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| row.try_get::<String>("", "session_id").ok())
        .collect())
}

async fn recompute_task<C: ConnectionTrait>(conn: &C, session_id: &str) -> AppResult<()> {
    let dispatches = query_dispatches_for_session(conn, session_id).await?;
    let start = query_start(conn, session_id).await?;
    let end = query_end(conn, session_id).await?;
    if dispatches.is_empty() && start.is_none() {
        return Ok(());
    }
    let first_dispatch = dispatches.first();
    let last_dispatch = dispatches.last();
    let started_at = start
        .as_ref()
        .map(|event| event.created_at)
        .or_else(|| first_dispatch.map(|row| row.created_at))
        .unwrap_or_else(now_epoch_ms);
    let ended_at = end.as_ref().map(|event| event.created_at);
    let agent_id = first_dispatch
        .map(|row| row.agent_id.clone())
        .or_else(|| start.as_ref().map(|event| event.agent_id.clone()))
        .unwrap_or_default();
    let slug = first_dispatch
        .map(|row| row.slug.clone())
        .or_else(|| start.as_ref().map(|event| event.slug.clone()))
        .unwrap_or_default();
    let agent_label = first_dispatch
        .map(|row| row.agent_label.clone())
        .or_else(|| start.as_ref().map(|event| event.agent_label.clone()))
        .unwrap_or_else(|| "agent".to_string());
    let site = first_site_of(&dispatches);
    let title = declared_task_name(&dispatches)
        .or_else(|| site.as_ref().map(|site| format!("Browsed {site}")))
        .unwrap_or_else(|| format!("Session on {agent_label}"));
    let cursor_id = last_dispatch.map(|row| row.id).unwrap_or(0);
    let last_at = last_dispatch
        .map(|row| row.created_at)
        .unwrap_or(started_at);
    // Active span: first activity to the last tool finishing. The session-end timestamp is the
    // retirement moment (idle sweep / stop), not when work stopped, so it must not inflate the
    // duration with the idle tail before teardown.
    // Child steps inside a script stamp their write (completion) time, so created_at is already
    // their end; adding duration would double-count a slow child (e.g. a long wait inside a run).
    // Top-level rows stamp the tool start, so their end is created_at + duration.
    let last_activity_end = dispatches
        .iter()
        .map(|row| {
            if row.parent_dispatch_id.is_some() {
                row.created_at
            } else {
                row.created_at + row.duration_ms.unwrap_or(0)
            }
        })
        .max()
        .unwrap_or(last_at);
    let duration_ms = last_activity_end.saturating_sub(started_at).max(0);
    let error_count = dispatches
        .iter()
        .filter(|row| result_is_error(row.result_meta.as_deref()))
        .count() as i64;
    let end_event = end.clone().map(SessionEndEvent::from);
    let status = derive_status(&dispatches, end_event.as_ref());
    let tool_sequence: Vec<String> = dispatches.iter().map(|row| row.tool_name.clone()).collect();
    let screenshot_ids: Vec<i64> = dispatches
        .iter()
        .filter(|row| row.has_screenshot)
        .map(|row| row.id)
        .collect();
    let last_screenshot_dispatch_id = screenshot_ids.last().copied();
    // Materialize the live-updating token totals so the audit surfaces read one field instead of
    // re-summing dispatches. `tokens_measured` matches the efficiency projection's eligibility, so a
    // legacy/unmeasured session reports absent rather than a misleading zero downstream.
    let tokens_measured = !dispatches.is_empty()
        && dispatches
            .iter()
            .all(|row| row.token_estimator_version == ELIGIBLE_TOKEN_ESTIMATOR_VERSION);
    let tool_input_token_estimate = dispatches.iter().fold(0i64, |total, row| {
        total.saturating_add(row.tool_input_token_estimate.max(0))
    });
    let tool_output_token_estimate = dispatches.iter().fold(0i64, |total, row| {
        total.saturating_add(row.tool_output_token_estimate.max(0))
    });
    Tasks::insert(tasks::ActiveModel {
        session_id: Set(session_id.to_owned()),
        agent_id: Set(agent_id),
        slug: Set(slug),
        agent_label: Set(agent_label),
        title: Set(title),
        site: Set(site),
        started_at: Set(started_at),
        ended_at: Set(ended_at),
        duration_ms: Set(duration_ms),
        dispatch_count: Set(i64::try_from(dispatches.len()).unwrap_or(i64::MAX)),
        tool_sequence_json: Set(serde_json::to_string(&tool_sequence)?),
        status: Set(status.as_str().to_owned()),
        error_count: Set(error_count),
        last_screenshot_dispatch_id: Set(last_screenshot_dispatch_id),
        cursor_id: Set(cursor_id),
        has_screenshots: Set(!screenshot_ids.is_empty()),
        tool_input_token_estimate: Set(tool_input_token_estimate),
        tool_output_token_estimate: Set(tool_output_token_estimate),
        tokens_measured: Set(tokens_measured),
        updated_at: Set(now_epoch_ms()),
        // Owned by name_session via set_task_summary, not by the recompute projection:
        // NULL on first insert, and deliberately absent from update_columns below so a
        // later recompute never clobbers a declared summary.
        task_summary: Set(None),
    })
    .on_conflict(
        OnConflict::column(tasks::Column::SessionId)
            .update_columns([
                tasks::Column::AgentId,
                tasks::Column::Slug,
                tasks::Column::AgentLabel,
                tasks::Column::Title,
                tasks::Column::Site,
                tasks::Column::StartedAt,
                tasks::Column::EndedAt,
                tasks::Column::DurationMs,
                tasks::Column::DispatchCount,
                tasks::Column::ToolSequenceJson,
                tasks::Column::Status,
                tasks::Column::ErrorCount,
                tasks::Column::LastScreenshotDispatchId,
                tasks::Column::CursorId,
                tasks::Column::HasScreenshots,
                tasks::Column::ToolInputTokenEstimate,
                tasks::Column::ToolOutputTokenEstimate,
                tasks::Column::TokensMeasured,
                tasks::Column::UpdatedAt,
            ])
            .to_owned(),
    )
    .exec_without_returning(conn)
    .await?;
    Ok(())
}

async fn query_dispatches_for_session<C: ConnectionTrait>(
    conn: &C,
    session_id: &str,
) -> AppResult<Vec<ToolDispatchRow>> {
    Ok(ToolDispatches::find()
        .filter(tool_dispatches::Column::SessionId.eq(session_id))
        // created_at first so a script tool (stamped with its start) sorts
        // before the child primitives it recorded while executing; id breaks
        // ties for rows written in the same millisecond.
        .order_by_asc(tool_dispatches::Column::CreatedAt)
        .order_by_asc(tool_dispatches::Column::Id)
        .all(conn)
        .await?)
}

/// `SELECT session_id FROM agent_session_starts WHERE <condition>`, for filtering tasks by
/// what their start rows recorded.
fn sessions_started_by(condition: impl sea_orm::sea_query::IntoCondition) -> SelectStatement {
    Query::select()
        .column(agent_session_starts::Column::SessionId)
        .from(AgentSessionStarts)
        .cond_where(condition)
        .to_owned()
}

async fn query_start<C: ConnectionTrait>(
    conn: &C,
    session_id: &str,
) -> AppResult<Option<agent_session_starts::Model>> {
    Ok(AgentSessionStarts::find()
        .filter(agent_session_starts::Column::SessionId.eq(session_id))
        .order_by_asc(agent_session_starts::Column::Id)
        .one(conn)
        .await?)
}

async fn query_end<C: ConnectionTrait>(
    conn: &C,
    session_id: &str,
) -> AppResult<Option<agent_session_ends::Model>> {
    Ok(AgentSessionEnds::find()
        .filter(agent_session_ends::Column::SessionId.eq(session_id))
        .order_by_asc(agent_session_ends::Column::Id)
        .one(conn)
        .await?)
}

/// The SDK writer leaves the marker present even if it never received an engine run ID.
fn sdk_run_marker(row: &ToolDispatchRow) -> Option<serde_json::Value> {
    if row.tool_name != "run" || row.parent_dispatch_id.is_some() {
        return None;
    }
    let mut meta: serde_json::Value = serde_json::from_str(row.result_meta.as_deref()?).ok()?;
    meta.as_object_mut()?.remove(SDK_RUN_ID_KEY)
}

fn derive_status(dispatches: &[ToolDispatchRow], end: Option<&SessionEndEvent>) -> TaskStatus {
    let Some(end) = end else {
        return TaskStatus::Live;
    };
    // Catalog script children count toward the error tail. The SDK parent
    // records the outcome of the whole run, so exclude only its correlated
    // operations.
    let sdk_parents: HashSet<&str> = dispatches
        .iter()
        .filter_map(|row| {
            sdk_run_marker(row)?;
            row.dispatch_id.as_deref()
        })
        .collect();
    let tail = dispatches
        .iter()
        .rev()
        .filter(|row| {
            !row.parent_dispatch_id
                .as_deref()
                .is_some_and(|parent| sdk_parents.contains(parent))
        })
        .take(SUSTAINED_ERROR_TAIL)
        .collect::<Vec<_>>();
    match end.kind.as_str() {
        "cancelled" => TaskStatus::Cancelled,
        "errored" if tail.is_empty() => TaskStatus::Failed,
        "closed" if tail.is_empty() => TaskStatus::Done,
        "closed" | "errored"
            if tail.len() == SUSTAINED_ERROR_TAIL
                && tail
                    .iter()
                    .all(|row| result_is_error(row.result_meta.as_deref())) =>
        {
            TaskStatus::Failed
        }
        "closed" | "errored" => TaskStatus::Done,
        _ => TaskStatus::Live,
    }
}

/// Audit rows sort by run start. Use the recorded completion time for overlapping
/// declarations; row identity breaks equal-millisecond ties in audit arrival order.
fn declared_task_name(dispatches: &[ToolDispatchRow]) -> Option<String> {
    dispatches
        .iter()
        .filter(|row| row.tool_name == "run" && row.parent_dispatch_id.is_none())
        .filter_map(|row| {
            let meta =
                serde_json::from_str::<serde_json::Value>(row.result_meta.as_deref()?).ok()?;
            let name = meta
                .get("taskName")
                .and_then(serde_json::Value::as_str)
                .filter(|name| !name.is_empty())?
                .to_owned();
            Some((row, name))
        })
        .max_by_key(|(row, _)| {
            (
                row.created_at
                    .saturating_add(row.duration_ms.unwrap_or(0).max(0)),
                row.id,
            )
        })
        .map(|(_, name)| name)
}

fn first_site_of(dispatches: &[ToolDispatchRow]) -> Option<String> {
    for row in dispatches {
        if let Some(url) = row.url.as_deref().and_then(hostname_of) {
            return Some(url);
        }
        // SDK rows have no URL. Their host-only metadata keeps skill drafts
        // working without persisting page values or changing first-site order.
        if let Some(host) = row.result_meta.as_deref().and_then(|raw| {
            let meta: serde_json::Value = serde_json::from_str(raw).ok()?;
            meta.get("siteHost")?.as_str().map(str::to_owned)
        }) {
            return Some(host);
        }
    }
    for row in dispatches {
        if let Some(url) = row
            .args_json
            .as_deref()
            .and_then(url_from_args)
            .and_then(|url| hostname_of(&url))
        {
            return Some(url);
        }
    }
    None
}

fn hostname_of(raw: &str) -> Option<String> {
    Url::parse(raw)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
}

fn url_from_args(raw: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|value| {
            value
                .get("url")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
}

fn result_is_error(result_meta: Option<&str>) -> bool {
    result_meta
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .is_some_and(|value| {
            value.get("isError").and_then(serde_json::Value::as_bool) == Some(true)
                && value.get("cancelled").and_then(serde_json::Value::as_bool) != Some(true)
        })
}

fn safe_stringify(value: &serde_json::Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"<unserialisable>\"".to_string())
}

pub fn bounded_args_json(value: &serde_json::Value) -> String {
    truncate_utf8(&safe_stringify(value), ARGS_JSON_MAX)
}

/// Replaces a redacted secret with this fixed marker. The original length is
/// dropped on purpose so the ledger leaks neither the value nor its size.
const REDACTED_MARKER: &str = "[redacted]";

/// Scrubs explicit password fields even without runtime hints, before bounding.
/// Hints additionally redact selected field values or all values/script source.
/// Typed credential metadata remains readable; raw CDP strings use the separate
/// context-aware script boundary below, including when their JSON is malformed.
pub fn redacted_args_json(
    value: &serde_json::Value,
    hints: Option<&browseros_mcp::AuditHints>,
) -> String {
    // Explicit password fields are sensitive even when admission/cancellation
    // prevented the handler from supplying runtime hints. Scrub before bounding,
    // since truncation can otherwise persist a prefix of the secret.
    let mut redacted = value.clone();
    redact_secret_fields(&mut redacted);
    if let Some(hints) = hints {
        redact_args(&mut redacted, hints);
    }
    bounded_args_json(&redacted)
}

/// Script CDP parameters can be malformed, so parsing cannot authorize keeping
/// their bytes. Password and card params are omitted wholesale at this string
/// boundary; typed tool options keep metadata and scrub password and card fields.
pub fn redacted_script_args(method: &str, args: &serde_json::Value) -> String {
    let mut sanitized = args.clone();
    if let Some(values) = sanitized.as_array_mut()
        && browseros_mcp::tools::sensitive::is_sensitive_primitive(method, values)
    {
        let parameter = match method {
            "cdp" => Some(1),
            "cdpJsonForPage" => Some(2),
            _ => None,
        };
        if let Some(parameter) = parameter.and_then(|index| values.get_mut(index)) {
            *parameter = json!(REDACTED_MARKER);
        }
    }
    redacted_args_json(&sanitized, None)
}

fn redact_secret_fields(value: &mut serde_json::Value) -> bool {
    let mut changed = false;
    match value {
        serde_json::Value::Object(object) => {
            for (key, value) in object {
                // `card` holds a card number and security code.
                if key == "password" || key == "card" {
                    *value = json!(REDACTED_MARKER);
                    changed = true;
                } else {
                    changed |= redact_secret_fields(value);
                }
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                changed |= redact_secret_fields(value);
            }
        }
        serde_json::Value::String(text) => {
            // Raw CDP paramsJson crosses as a serialized object in an argument
            // array. Preserve other strings byte-for-byte, including JSON whose
            // formatting the script might rely on. Parent source uses its hint.
            if let Ok(mut nested) = serde_json::from_str::<serde_json::Value>(text)
                && (nested.is_object() || nested.is_array())
                && redact_secret_fields(&mut nested)
                && let Ok(scrubbed) = serde_json::to_string(&nested)
            {
                *text = scrubbed;
                changed = true;
            }
        }
        _ => {}
    }
    changed
}

fn redact_args(value: &mut serde_json::Value, hints: &browseros_mcp::AuditHints) {
    let serde_json::Value::Object(object) = value else {
        return;
    };
    let redact_top = hints.redact_all_values
        || object
            .get("ref")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|ref_id| hints.sensitive_refs.iter().any(|r| r == ref_id));
    if redact_top {
        for key in ["value", "text", "code"] {
            if object.contains_key(key) {
                object.insert(key.to_string(), json!(REDACTED_MARKER));
            }
        }
    }
    if let Some(serde_json::Value::Array(fields)) = object.get_mut("fields") {
        for field in fields {
            let serde_json::Value::Object(entry) = field else {
                continue;
            };
            let matches = hints.redact_all_values
                || entry
                    .get("ref")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|ref_id| hints.sensitive_refs.iter().any(|r| r == ref_id));
            if matches && entry.contains_key("value") {
                entry.insert("value".to_string(), json!(REDACTED_MARKER));
            }
        }
    }
}

pub fn result_meta(
    is_error: bool,
    cancelled: bool,
    structured_content: &serde_json::Value,
    content_block_count: usize,
) -> String {
    let structured_keys: Vec<String> = structured_content
        .as_object()
        .map(|obj| {
            obj.keys()
                .take(RESULT_STRUCTURED_KEYS_MAX)
                .map(|key| bounded_json_string(key))
                .collect()
        })
        .unwrap_or_default();
    let mut summary = json!({
        "isError": is_error,
        "cancelled": cancelled,
        "contentSummary": format!("{content_block_count} block(s)"),
        "structuredKeys": structured_keys,
    });
    if let Some(cancellation_kind) = structured_content
        .get("cancellationKind")
        .and_then(serde_json::Value::as_str)
    {
        summary["cancellationKind"] = json!(bounded_json_string(cancellation_kind));
    }
    // Preserve only the interruption marker, never filesystem paths or chooser node ids.
    // The extension renders selection as a separate step from opening the chooser.
    if structured_content
        .get("fileChooserOpen")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        summary["fileChooserOpen"] = json!(true);
    }
    // pursue's ending, so the task timeline can tell a hand back from a finish.
    if let Some(outcome) = structured_content
        .get("outcome")
        .and_then(serde_json::Value::as_str)
        .filter(|outcome| matches!(*outcome, "completed" | "handed_back" | "cancelled"))
    {
        summary["outcome"] = json!(outcome);
        // What neo read itself during the run, for the session's ultrafast numbers.
        for key in ["pagesRead", "pageTokens"] {
            if let Some(count) = structured_content
                .get(key)
                .and_then(serde_json::Value::as_u64)
            {
                summary[key] = json!(count);
            }
        }
    }
    let serialized = summary.to_string();
    debug_assert!(serialized.len() <= RESULT_META_MAX);
    serialized
}

fn bounded_json_string(value: &str) -> String {
    let value = truncate_utf8(value, RESULT_STRUCTURED_KEY_MAX);
    if serde_json::to_string(&value).map_or(usize::MAX, |encoded| encoded.len())
        <= RESULT_JSON_STRING_MAX
    {
        return value;
    }
    let mut end = value.len().saturating_sub(1);
    loop {
        while !value.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        let candidate = format!("{}~", &value[..end]);
        if serde_json::to_string(&candidate).map_or(usize::MAX, |encoded| encoded.len())
            <= RESULT_JSON_STRING_MAX
        {
            return candidate;
        }
        end = end.saturating_sub(1);
    }
}

fn truncate_utf8(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let mut end = max_bytes.saturating_sub(1);
    while !value.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    format!("{}~", &value[..end])
}

#[cfg(test)]
mod tests {
    use super::{
        AuditLog, AuditSidecar, DispatchPageFact, ListTasksQuery, RecordToolDispatchInput,
        SDK_RUN_ID_KEY, TaskStatus, bounded_args_json, redacted_args_json, result_meta,
    };
    use crate::db::{DATABASE_FILENAME, Database};
    use browseros_mcp::AuditHints;
    use browseros_mcp::token_estimate::estimate_tool_output_tokens;
    use rmcp::model::ContentBlock;
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};

    /// When a session started, so a fixture dispatch can be placed inside it. A dispatch
    /// timestamped before its own session start is not a state the server can produce, and
    /// a test that fakes one stops testing anything real.
    async fn started_at(audit: &AuditLog, session_id: &str) -> anyhow::Result<i64> {
        Ok(super::query_start(audit.db.connection(), session_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("start missing"))?
            .created_at)
    }
    use serde_json::json;
    use tempfile::tempdir;

    fn parse(json_text: &str) -> serde_json::Value {
        serde_json::from_str(json_text)
            .unwrap_or_else(|err| panic!("args_json is valid JSON: {err}"))
    }

    #[test]
    fn malformed_credential_cdp_parameters_are_redacted_before_parsing() {
        let args = json!([
            1,
            "Passwords.fillCredential",
            "{\"password\":\"synthetic-malformed-secret\",}"
        ]);
        let out = super::redacted_script_args("cdpJsonForPage", &args);
        assert!(!out.contains("synthetic-malformed-secret"));
        assert!(out.contains("Passwords.fillCredential"));
        assert!(out.contains("[redacted]"));
    }

    #[test]
    fn malformed_card_cdp_parameters_are_redacted_before_parsing() {
        for method in ["Payments.fillCard", "Autofill.trigger"] {
            let args = json!([1, method, "{\"card\":{\"number\":\"4111111111111111\",}"]);
            let out = super::redacted_script_args("cdpJsonForPage", &args);
            assert!(!out.contains("4111111111111111"));
            assert!(out.contains(method));
            assert!(out.contains("[redacted]"));
        }
    }

    #[test]
    fn redacts_card_objects_in_tool_options() {
        let args = json!({
            "action": "fill",
            "page": 1,
            "card": {"number": "4111111111111111", "expiryMonth": 12, "expiryYear": 2030, "cvc": "987"}
        });
        let output = redacted_args_json(&args, None);
        assert!(!output.contains("4111111111111111"));
        assert!(!output.contains("987"));
        assert!(output.contains("\"action\":\"fill\""));
        assert!(output.contains("[redacted]"));
    }

    #[test]
    fn redacts_passwords_in_script_arrays_and_serialized_cdp_parameters() {
        let args = json!([
            1,
            "Passwords.fillCredential",
            json!({"username":"synthetic-user", "password":"synthetic-cdp-secret"}).to_string()
        ]);
        let output = redacted_args_json(&args, None);
        assert!(!output.contains("synthetic-cdp-secret"));
        assert!(output.contains("synthetic-user"));
        assert!(output.contains("[redacted]"));
    }

    #[test]
    fn redacted_args_json_passes_through_without_hints() {
        // No hints behaves exactly like bounded_args_json, byte for byte.
        let args = json!({ "kind": "fill", "ref": "e1", "value": "secret" });
        assert_eq!(redacted_args_json(&args, None), bounded_args_json(&args));
        let empty = AuditHints::default();
        assert_eq!(
            redacted_args_json(&args, Some(&empty)),
            bounded_args_json(&args)
        );
    }

    #[test]
    fn redacted_args_json_redacts_a_single_ref_fill() {
        let args = json!({ "kind": "fill", "ref": "e1", "value": "hunter2" });
        let hints = AuditHints {
            sensitive_refs: vec!["e1".to_string()],
            ..AuditHints::default()
        };
        let out = parse(&redacted_args_json(&args, Some(&hints)));
        assert_eq!(out["value"], json!("[redacted]"));
        // A ref the tool did not flag is untouched.
        let other = AuditHints {
            sensitive_refs: vec!["e2".to_string()],
            ..AuditHints::default()
        };
        assert_eq!(
            parse(&redacted_args_json(&args, Some(&other)))["value"],
            json!("hunter2")
        );
    }

    #[test]
    fn redacted_args_json_redacts_only_the_flagged_field_entry() {
        // A login form: the password ref is flagged, the username next to it is not.
        let args = json!({
            "kind": "fill",
            "fields": [
                { "ref": "e1", "value": "alice" },
                { "ref": "e2", "value": "hunter2" },
            ],
        });
        let hints = AuditHints {
            sensitive_refs: vec!["e2".to_string()],
            ..AuditHints::default()
        };
        let out = parse(&redacted_args_json(&args, Some(&hints)));
        assert_eq!(out["fields"][0]["value"], json!("alice"));
        assert_eq!(out["fields"][1]["value"], json!("[redacted]"));
    }

    #[test]
    fn redacted_args_json_redact_all_covers_value_text_and_every_field() {
        let args = json!({
            "kind": "fill",
            "value": "cvv-123",
            "text": "typed-secret",
            "fields": [
                { "ref": "e1", "value": "card" },
                { "ref": "e2", "value": "exp" },
            ],
        });
        let hints = AuditHints {
            redact_all_values: true,
            ..AuditHints::default()
        };
        let out = parse(&redacted_args_json(&args, Some(&hints)));
        assert_eq!(out["value"], json!("[redacted]"));
        assert_eq!(out["text"], json!("[redacted]"));
        assert_eq!(out["fields"][0]["value"], json!("[redacted]"));
        assert_eq!(out["fields"][1]["value"], json!("[redacted]"));
    }

    fn dispatch(session_id: &str, url: &str, is_error: bool) -> RecordToolDispatchInput {
        RecordToolDispatchInput {
            agent_id: if session_id.starts_with("a") {
                "agent-a"
            } else {
                "agent-b"
            }
            .to_string(),
            slug: "agent".to_string(),
            agent_label: "Agent".to_string(),
            session_id: session_id.to_string(),
            tool_name: "navigate".to_string(),
            page_id: Some(1),
            tab_id: Some(11),
            target_id: Some("target".to_string()),
            url: Some(url.to_string()),
            title: None,
            args_json: bounded_args_json(&json!({ "url": url })),
            result_meta: result_meta(is_error, false, &json!({ "page": 1 }), 1),
            duration_ms: 10,
            dispatch_id: crate::ids::DispatchId::new(),
            created_at: None,
            parent_dispatch_id: None,
            tool_input_token_estimate: 11,
            tool_output_token_estimate: 22,
            token_estimator_version: 1,
        }
    }

    #[test]
    fn result_metadata_bounds_json_escaped_strings() -> anyhow::Result<()> {
        let mut structured = serde_json::Map::new();
        for index in 0..16 {
            structured.insert(
                format!("{}-{index:02}", "\0".repeat(124)),
                serde_json::Value::Null,
            );
        }
        structured.insert(
            "cancellationKind".to_string(),
            serde_json::Value::String("\0".repeat(1024)),
        );

        let meta = result_meta(false, false, &serde_json::Value::Object(structured), 1);

        assert!(meta.len() <= 4096);
        serde_json::from_str::<serde_json::Value>(&meta)?;
        Ok(())
    }

    #[tokio::test]
    async fn local_run_source_survives_reopen_and_expires_with_its_dispatch() -> anyhow::Result<()>
    {
        use sea_orm::{ConnectionTrait, DbBackend, Statement};
        let dir = tempdir()?;
        let path = dir.path().join(DATABASE_FILENAME);
        let audit = AuditLog::new(Database::open(&path).await?);
        let mut row = dispatch("session", "", false);
        row.tool_name = "run".into();
        row.args_json = json!({"code": "[redacted]"}).to_string();
        let legacy = audit.append_tool_dispatch(row.clone()).await?;
        row.dispatch_id = crate::ids::DispatchId::new();
        let id = audit
            .append_with_source(row, Some("return 42".into()))
            .await?;
        audit.db.close().await?;

        let audit = AuditLog::new(Database::open(&path).await?);
        assert_eq!(audit.local_run_source("session", legacy).await?, None);
        assert_eq!(
            audit.local_run_source("session", id).await?.as_deref(),
            Some("return 42")
        );
        audit.delete_sessions(&["session".into()]).await?;
        // Check the table directly. The ownership join alone would hide an orphan.
        let retained = audit
            .db
            .connection()
            .query_one(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT 1 FROM local_run_sources".to_string(),
            ))
            .await?;
        assert!(retained.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn local_dispatch_page_facts_survive_reopen_and_expire_with_their_dispatch()
    -> anyhow::Result<()> {
        use sea_orm::{ConnectionTrait, DbBackend, Statement};
        let dir = tempdir()?;
        let path = dir.path().join(DATABASE_FILENAME);
        let audit = AuditLog::new(Database::open(&path).await?);

        let mut plain = dispatch("session", "", false);
        plain.url = None;
        plain.title = None;
        let legacy = audit.append_tool_dispatch(plain.clone()).await?;

        let fact = DispatchPageFact {
            host: "127.0.0.1".to_string(),
            path: "/catalog/search".to_string(),
            title: Some("Search Results".to_string()),
            search_term: Some("Navigation".to_string()),
        };
        plain.dispatch_id = crate::ids::DispatchId::new();
        let id = audit
            .append_with_sidecar(
                plain,
                AuditSidecar {
                    run_source: None,
                    page_fact: Some(fact.clone()),
                },
            )
            .await?;

        let mut other = dispatch("other-session", "", false);
        other.url = None;
        other.title = None;
        let other_fact = DispatchPageFact {
            host: "shop.example.com".to_string(),
            path: "/items/{id}".to_string(),
            title: None,
            search_term: None,
        };
        let other_id = audit
            .append_with_sidecar(
                other,
                AuditSidecar {
                    run_source: None,
                    page_fact: Some(other_fact.clone()),
                },
            )
            .await?;
        audit.db.close().await?;

        let audit = AuditLog::new(Database::open(&path).await?);
        let session_facts = audit.local_dispatch_page_facts("session").await?;
        assert_eq!(session_facts.len(), 1);
        assert!(!session_facts.contains_key(&legacy));
        assert!(!session_facts.contains_key(&other_id));
        assert_eq!(session_facts.get(&id), Some(&fact));

        let other_facts = audit.local_dispatch_page_facts("other-session").await?;
        assert_eq!(other_facts.len(), 1);
        assert_eq!(other_facts.get(&other_id), Some(&other_fact));

        audit.delete_sessions(&["session".into()]).await?;
        let retained_for_session = audit
            .db
            .connection()
            .query_one(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT 1 FROM local_dispatch_page_facts WHERE dispatch_id = ?",
                [id.into()],
            ))
            .await?;
        assert!(retained_for_session.is_none());

        audit.delete_sessions(&["other-session".into()]).await?;
        let retained_any = audit
            .db
            .connection()
            .query_one(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT 1 FROM local_dispatch_page_facts".to_string(),
            ))
            .await?;
        assert!(retained_any.is_none());
        Ok(())
    }

    #[test]
    fn result_metadata_keeps_only_a_known_pursue_outcome() -> anyhow::Result<()> {
        let handed_back = result_meta(false, false, &json!({ "outcome": "handed_back" }), 1);
        let free_text = result_meta(false, false, &json!({ "outcome": "anything else" }), 1);

        let handed_back: serde_json::Value = serde_json::from_str(&handed_back)?;
        let free_text: serde_json::Value = serde_json::from_str(&free_text)?;
        assert_eq!(handed_back["outcome"], "handed_back");
        assert!(free_text.get("outcome").is_none());
        Ok(())
    }

    #[test]
    fn result_metadata_keeps_what_pursue_read() -> anyhow::Result<()> {
        let pursued = result_meta(
            false,
            false,
            &json!({ "outcome": "completed", "pagesRead": 5, "pageTokens": 18_204 }),
            1,
        );
        let other_tool = result_meta(false, false, &json!({ "pagesRead": 5 }), 1);

        let pursued: serde_json::Value = serde_json::from_str(&pursued)?;
        let other_tool: serde_json::Value = serde_json::from_str(&other_tool)?;
        assert_eq!(pursued["pagesRead"], 5);
        assert_eq!(pursued["pageTokens"], 18_204);
        assert!(other_tool.get("pagesRead").is_none());
        Ok(())
    }

    /// The state a restart leaves behind: a start row with no end, unreachable by the idle
    /// sweeper because the map that held it died with its process, and reading as `live`
    /// forever because status is inferred from the missing end.
    #[tokio::test]
    async fn a_session_stranded_by_a_restart_is_closed_on_the_way_back_up() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        audit
            .record_session_start("a1", "agent-a", "agent", "Agent", "claude-code", "1.0")
            .await?;
        audit
            .record_tool_dispatch(dispatch("a1", "https://one.example.com", false))
            .await?;
        assert_eq!(
            audit.get_task("a1").await?.map(|task| task.summary.status),
            Some(TaskStatus::Live),
            "a session with no end row reads as live, which is the bug"
        );

        assert_eq!(audit.close_sessions_open_from_previous_run().await?, 1);
        let task = audit
            .get_task("a1")
            .await?
            .ok_or_else(|| anyhow::anyhow!("task missing"))?;
        assert_ne!(
            task.summary.status,
            TaskStatus::Live,
            "still live after reconciling"
        );
        Ok(())
    }

    /// A session id can be presented again after its session ended, on the legacy transport
    /// where the id comes from the client's own header, and that writes a second start row.
    /// Asking "has this id ever ended" would see the first end and skip the second start,
    /// leaving the reused session `live` forever, which is the state being repaired.
    #[tokio::test]
    async fn a_reused_session_id_is_closed_for_its_second_life_too() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);

        // First life: started, worked, ended cleanly.
        audit
            .record_session_start("a1", "agent-a", "agent", "Agent", "claude-code", "1.0")
            .await?;
        audit
            .record_tool_dispatch(dispatch("a1", "https://one.example.com", false))
            .await?;
        audit
            .record_session_end("a1", "closed", Some("transport closed"))
            .await?;

        // Second life under the same id, stranded by a restart.
        audit
            .record_session_start("a1", "agent-a", "agent", "Agent", "claude-code", "1.0")
            .await?;
        audit
            .record_tool_dispatch(dispatch("a1", "https://two.example.com", false))
            .await?;

        assert_eq!(
            audit.close_sessions_open_from_previous_run().await?,
            1,
            "the second life was skipped because the first had ended"
        );
        // Balanced in one pass: two starts, two ends, nothing left for the next boot.
        assert_eq!(audit.close_sessions_open_from_previous_run().await?, 0);
        Ok(())
    }

    /// Dispatches are looked up by session id, so for a reused id they span every life that
    /// id has had. A second life that exited before dispatching anything must not inherit
    /// the first life's last dispatch, which sits before it even started.
    #[tokio::test]
    async fn a_reused_id_is_never_ended_before_it_started() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);

        // First life: worked, then ended cleanly.
        audit
            .record_session_start("a1", "agent-a", "agent", "Agent", "claude-code", "1.0")
            .await?;
        let mut early = dispatch("a1", "https://one.example.com", false);
        early.created_at = Some(1_700_000_000_000);
        audit.record_tool_dispatch(early).await?;
        audit
            .record_session_end("a1", "closed", Some("transport closed"))
            .await?;

        // Second life under the same id, stranded before it dispatched anything.
        audit
            .record_session_start("a1", "agent-a", "agent", "Agent", "claude-code", "1.0")
            .await?;

        assert_eq!(audit.close_sessions_open_from_previous_run().await?, 1);

        let conn = audit.db.connection();
        let ends = super::AgentSessionEnds::find()
            .filter(super::agent_session_ends::Column::SessionId.eq("a1"))
            .order_by_asc(super::agent_session_ends::Column::Id)
            .all(conn)
            .await?;
        let starts = super::AgentSessionStarts::find()
            .filter(super::agent_session_starts::Column::SessionId.eq("a1"))
            .order_by_asc(super::agent_session_starts::Column::Id)
            .all(conn)
            .await?;
        assert_eq!(starts.len(), 2);
        assert_eq!(ends.len(), 2);
        let second_start = starts[1].created_at;
        let reconciled = ends[1].created_at;
        assert!(
            reconciled >= second_start,
            "ended at {reconciled} before it started at {second_start}"
        );
        Ok(())
    }

    /// A dispatch row records when its tool *started*, so ending a session at the last
    /// dispatch would backdate it to before that tool ran. A session killed part way
    /// through a long `run` would lose the whole run from its duration.
    #[tokio::test]
    async fn the_end_covers_the_final_tool_rather_than_starting_it() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        audit
            .record_session_start("a1", "agent-a", "agent", "Agent", "claude-code", "1.0")
            .await?;
        let began = started_at(&audit, "a1").await?;
        let mut long_run = dispatch("a1", "https://one.example.com", false);
        long_run.created_at = Some(began + 1_000);
        long_run.duration_ms = 90_000;
        audit.record_tool_dispatch(long_run).await?;

        assert_eq!(audit.close_sessions_open_from_previous_run().await?, 1);
        let task = audit
            .get_task("a1")
            .await?
            .ok_or_else(|| anyhow::anyhow!("task missing"))?;
        assert_eq!(
            task.summary.ended_at,
            Some(began + 1_000 + 90_000),
            "the ninety second run must be inside the session, not after its end"
        );
        Ok(())
    }

    /// The end time is the last moment there is evidence the session was alive, not the
    /// moment we noticed. Stamping `now()` would report the downtime as part of the
    /// session, so a short task reconciled the next morning would read as an overnight one.
    #[tokio::test]
    async fn the_recorded_end_is_the_last_activity_not_the_reconciliation_time()
    -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        audit
            .record_session_start("a1", "agent-a", "agent", "Agent", "claude-code", "1.0")
            .await?;
        let began = started_at(&audit, "a1").await?;
        let mut worked = dispatch("a1", "https://one.example.com", false);
        worked.created_at = Some(began + 1_000);
        audit.record_tool_dispatch(worked).await?;

        // A session that never dispatched has nothing but its start to go on. It is read
        // back from the end row rather than the task projection, which hides zero-dispatch
        // sessions from the cockpit on purpose.
        audit
            .record_session_start("b1", "agent-b", "agent", "Agent", "claude-code", "1.0")
            .await?;

        assert_eq!(audit.close_sessions_open_from_previous_run().await?, 2);

        let worked = audit
            .get_task("a1")
            .await?
            .ok_or_else(|| anyhow::anyhow!("task missing"))?;
        assert_eq!(
            worked.summary.ended_at,
            // The fixture dispatch runs for 10ms, and the end covers it.
            Some(began + 1_000 + 10),
            "the end must sit at the end of the last dispatch, not at the reconciliation"
        );

        let conn = audit.db.connection();
        let idle_start = super::query_start(conn, "b1")
            .await?
            .ok_or_else(|| anyhow::anyhow!("start missing"))?;
        let idle_end = super::query_end(conn, "b1")
            .await?
            .ok_or_else(|| anyhow::anyhow!("end missing"))?;
        assert_eq!(
            idle_end.created_at, idle_start.created_at,
            "a session that never dispatched ends where it started"
        );
        assert_eq!(idle_end.reason.as_deref(), Some("server exited"));
        Ok(())
    }

    /// Reconciliation must not rewrite history. A session that already ended keeps the
    /// reason it ended for, and a second boot finds nothing left to do.
    #[tokio::test]
    async fn sessions_that_already_ended_are_left_alone_and_reconciling_is_idempotent()
    -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        audit
            .record_session_start("a1", "agent-a", "agent", "Agent", "claude-code", "1.0")
            .await?;
        audit
            .record_tool_dispatch(dispatch("a1", "https://one.example.com", false))
            .await?;
        audit
            .record_session_end("a1", "cancelled", Some("operator requested stop"))
            .await?;
        let before = audit.get_task("a1").await?.map(|task| task.summary.status);

        assert_eq!(audit.close_sessions_open_from_previous_run().await?, 0);
        assert_eq!(
            audit.get_task("a1").await?.map(|task| task.summary.status),
            before
        );

        // And a second pass over a database it already reconciled.
        audit
            .record_session_start("b1", "agent-b", "agent", "Agent", "claude-code", "1.0")
            .await?;
        assert_eq!(audit.close_sessions_open_from_previous_run().await?, 1);
        assert_eq!(audit.close_sessions_open_from_previous_run().await?, 0);
        Ok(())
    }

    #[tokio::test]
    async fn dispatch_token_estimates_persist_and_sum_by_session() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        let mut first = dispatch("a1", "https://one.example.com", false);
        first.tool_input_token_estimate = 12;
        first.tool_output_token_estimate = 34;
        audit.record_tool_dispatch(first).await?;
        let mut second = dispatch("a1", "https://two.example.com", false);
        second.tool_input_token_estimate = 56;
        second.tool_output_token_estimate = 78;
        audit.record_tool_dispatch(second).await?;

        let rows = audit
            .list_dispatches(super::ListDispatchesQuery {
                session_id: Some("a1".to_string()),
                ..Default::default()
            })
            .await?
            .rows;
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.token_estimator_version == 1));
        assert_eq!(
            rows.iter()
                .map(|row| row.tool_input_token_estimate)
                .sum::<i64>(),
            68
        );
        assert_eq!(
            rows.iter()
                .map(|row| row.tool_output_token_estimate)
                .sum::<i64>(),
            112
        );

        let task = audit
            .get_task_summary("a1")
            .await?
            .ok_or_else(|| anyhow::anyhow!("task missing"))?;
        assert_eq!(task.dispatch_count, 2);
        assert!(task.tokens_measured);
        assert_eq!(task.tool_input_token_estimate, 68);
        assert_eq!(task.tool_output_token_estimate, 112);
        Ok(())
    }

    /// Duration measures the active span (first activity to the last tool finishing), not the
    /// wall-clock to teardown. Idle auto-complete stamps the session-end event minutes after the
    /// last tool, so that idle tail must not inflate the reported duration.
    #[tokio::test]
    async fn duration_excludes_the_idle_tail_before_teardown() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);

        // No session start row, so the span is anchored on the first dispatch. Both dispatches are
        // stamped in the past; the end event below is stamped at now(), the idle tail.
        const BASE: i64 = 1_700_000_000_000;
        let mut first = dispatch("idle", "https://one.example.com", false);
        first.created_at = Some(BASE);
        first.duration_ms = 10;
        audit.record_tool_dispatch(first).await?;
        let mut last = dispatch("idle", "https://two.example.com", false);
        last.created_at = Some(BASE + 5_000);
        last.duration_ms = 200;
        audit.record_tool_dispatch(last).await?;

        audit
            .record_session_end("idle", "closed", Some("idle auto-complete"))
            .await?;

        let task = audit
            .get_task("idle")
            .await?
            .ok_or_else(|| anyhow::anyhow!("task missing"))?;
        // Active span: (last dispatch created_at + its duration) - first dispatch created_at.
        assert_eq!(
            task.summary.duration_ms, 5_200,
            "duration must be the active span, not the wall-clock including the idle tail"
        );
        let ended_at = task
            .summary
            .ended_at
            .ok_or_else(|| anyhow::anyhow!("end missing"))?;
        assert!(
            ended_at > BASE + 5_200,
            "the late end event ({ended_at}) is the retirement moment, well past the active span"
        );
        Ok(())
    }

    #[tokio::test]
    async fn duration_excludes_a_slow_completion_stamped_child() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);

        // A top-level script stamps its tool START, so its end is created_at + duration. A child
        // step inside the script stamps its WRITE (completion) time, so its created_at is already
        // its end; adding its duration would double-count it. Here a 30s child inside a 2s script
        // must not inflate the active span.
        const BASE: i64 = 1_700_000_000_000;
        let mut script = dispatch("slow-child", "https://script.example.com", false);
        script.created_at = Some(BASE);
        script.duration_ms = 2_000;
        let script_id = script.dispatch_id.clone();
        audit.record_tool_dispatch(script).await?;

        let mut child = dispatch("slow-child", "https://child.example.com", false);
        child.created_at = Some(BASE + 1_900);
        child.duration_ms = 30_000;
        child.parent_dispatch_id = Some(script_id);
        audit.record_tool_dispatch(child).await?;

        let task = audit
            .get_task("slow-child")
            .await?
            .ok_or_else(|| anyhow::anyhow!("task missing"))?;
        // Active span is the top-level script's end (BASE + 2_000) minus its start (BASE), not the
        // child overshoot (BASE + 1_900 + 30_000 - BASE = 31_900).
        assert_eq!(
            task.summary.duration_ms, 2_000,
            "a slow completion-stamped child must not inflate the active span"
        );
        Ok(())
    }

    #[tokio::test]
    async fn task_summary_reports_unmeasured_for_any_legacy_dispatch() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        // One v1 dispatch alone measures cleanly.
        audit
            .record_tool_dispatch(dispatch("solo-v1", "https://one.example.com", false))
            .await?;
        let measured = audit
            .get_task_summary("solo-v1")
            .await?
            .ok_or_else(|| anyhow::anyhow!("task missing"))?;
        assert!(measured.tokens_measured);
        assert_eq!(measured.tool_input_token_estimate, 11);
        assert_eq!(measured.tool_output_token_estimate, 22);

        // A single unmeasured (v0) dispatch taints the whole session, and a negative per-dispatch
        // estimate never drags the materialized total below zero.
        audit
            .record_tool_dispatch(dispatch("mixed", "https://one.example.com", false))
            .await?;
        let mut legacy = dispatch("mixed", "https://two.example.com", false);
        legacy.token_estimator_version = 0;
        legacy.tool_input_token_estimate = -5;
        legacy.tool_output_token_estimate = 7;
        audit.record_tool_dispatch(legacy).await?;
        let mixed = audit
            .get_task_summary("mixed")
            .await?
            .ok_or_else(|| anyhow::anyhow!("mixed task missing"))?;
        assert!(!mixed.tokens_measured);
        assert_eq!(mixed.tool_input_token_estimate, 11);
        assert_eq!(mixed.tool_output_token_estimate, 29);
        Ok(())
    }

    #[tokio::test]
    async fn dispatch_token_estimates_are_clamped_non_negative() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        let mut input = dispatch("a1", "https://example.com", false);
        input.tool_input_token_estimate = -1;
        input.tool_output_token_estimate = -2;
        input.token_estimator_version = -3;
        audit.record_tool_dispatch(input).await?;

        let row = audit
            .list_dispatches(Default::default())
            .await?
            .rows
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("dispatch missing"))?;
        assert_eq!(row.tool_input_token_estimate, 0);
        assert_eq!(row.tool_output_token_estimate, 0);
        assert_eq!(row.token_estimator_version, 0);
        Ok(())
    }

    #[tokio::test]
    async fn operator_cancellation_replaces_only_the_output_estimate() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        let mut input = dispatch("a1", "https://example.com", false);
        input.tool_input_token_estimate = 123;
        input.tool_output_token_estimate = 456;
        let dispatch_id = input.dispatch_id.clone();
        audit.record_tool_dispatch(input).await?;

        assert!(audit.mark_dispatch_operator_cancelled(&dispatch_id).await?);

        let row = audit
            .list_dispatches(Default::default())
            .await?
            .rows
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("dispatch missing"))?;
        assert_eq!(row.tool_input_token_estimate, 123);
        assert_eq!(row.token_estimator_version, 1);
        assert_eq!(
            row.tool_output_token_estimate,
            estimate_tool_output_tokens(&[ContentBlock::text("Operation cancelled by the User")])
        );
        Ok(())
    }

    #[tokio::test]
    async fn operator_cancellation_preserves_the_sdk_marker_and_task_name() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        for (session_id, end_kind, expected_status, marker) in [
            (
                "named-closed",
                "closed",
                TaskStatus::Done,
                Some(json!("sdk-1")),
            ),
            (
                "named-cancelled",
                "cancelled",
                TaskStatus::Cancelled,
                Some(json!(null)),
            ),
            ("named-catalog", "closed", TaskStatus::Done, None),
        ] {
            let mut run = dispatch(session_id, "https://example.com", false);
            run.tool_name = "run".to_string();
            let mut meta = json!({
                "isError": false,
                "taskName": "submit-local-request",
                "unrelatedResult": "must not survive cancellation",
            });
            if let Some(marker) = &marker {
                meta[SDK_RUN_ID_KEY] = marker.clone();
            }
            run.result_meta = meta.to_string();
            let dispatch_id = run.dispatch_id.clone();
            audit.record_tool_dispatch(run).await?;
            audit.record_session_end(session_id, end_kind, None).await?;

            for _ in 0..2 {
                assert!(audit.mark_dispatch_operator_cancelled(&dispatch_id).await?);
                let summary = audit
                    .get_task_summary(session_id)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("named task missing"))?;
                assert_eq!(summary.title, "submit-local-request");
                assert_eq!(summary.status, expected_status);
                let rows = audit.list_dispatches(Default::default()).await?.rows;
                let row = rows
                    .iter()
                    .find(|row| row.dispatch_id.as_deref() == Some(dispatch_id.as_str()))
                    .ok_or_else(|| anyhow::anyhow!("cancelled dispatch missing"))?;
                let meta = parse(row.result_meta.as_deref().unwrap_or("null"));
                assert_eq!(meta["taskName"], "submit-local-request");
                assert_eq!(meta.get(SDK_RUN_ID_KEY), marker.as_ref());
                assert_eq!(meta["isError"], true);
                assert_eq!(meta["cancelled"], true);
                assert_eq!(meta["cancellationKind"], "cockpit.operator-cancelled");
                assert!(meta.get("unrelatedResult").is_none());
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn migrations_and_dispatch_pagination_work() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        assert!(
            audit
                .list_dispatches(Default::default())
                .await?
                .rows
                .is_empty()
        );
        for idx in 0..5 {
            let url = format!("https://example{idx}.com");
            audit
                .record_tool_dispatch(dispatch("a1", &url, false))
                .await?;
        }
        let first = audit
            .list_dispatches(super::ListDispatchesQuery {
                limit: Some(2),
                ..Default::default()
            })
            .await?;
        assert_eq!(first.rows.len(), 2);
        assert!(first.next_cursor.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn task_filters_compose_before_pagination() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        audit
            .record_tool_dispatch(dispatch("a1", "https://alpha.example.com", false))
            .await?;
        audit.record_session_end("a1", "closed", None).await?;
        for _ in 0..3 {
            audit
                .record_tool_dispatch(dispatch("b1", "https://beta.example.com", true))
                .await?;
        }
        audit.record_session_end("b1", "closed", None).await?;
        let done = audit
            .list_tasks(ListTasksQuery {
                status: Some(TaskStatus::Done),
                search: Some("alpha".to_string()),
                limit: Some(1),
                ..Default::default()
            })
            .await?;
        assert_eq!(done.tasks.len(), 1);
        assert_eq!(done.tasks[0].session_id, "a1");
        assert_eq!(done.next_cursor, None);
        let failed = audit
            .list_tasks(ListTasksQuery {
                status: Some(TaskStatus::Failed),
                site: Some("beta.example.com".to_string()),
                ..Default::default()
            })
            .await?;
        assert_eq!(failed.tasks.len(), 1);
        assert_eq!(failed.tasks[0].session_id, "b1");
        Ok(())
    }

    #[tokio::test]
    async fn agents_cover_the_whole_history_with_their_latest_label() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        for (session, slug, label, at) in [
            ("c1", "claude-code", "Claude", 1_000),
            ("x1", "codex", "Codex", 2_000),
            ("c2", "claude-code", "Claude Code", 3_000),
        ] {
            audit
                .record_tool_dispatch(RecordToolDispatchInput {
                    slug: slug.to_string(),
                    agent_label: label.to_string(),
                    created_at: Some(at),
                    ..dispatch(session, "https://example.com", false)
                })
                .await?;
        }
        // A session that never dispatched has no task in History, so its agent is left out.
        audit
            .record_session_start("z1", "agent-z", "zed", "Zed", "zed", "1.0")
            .await?;

        let agents = audit.list_agents().await?;
        let rows = agents
            .iter()
            .map(|agent| {
                (
                    agent.slug.as_str(),
                    agent.label.as_str(),
                    agent.task_count,
                    agent.last_started_at,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [
                ("claude-code", "Claude Code", 2, 3_000),
                ("codex", "Codex", 1, 2_000),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn needs_attention_pages_only_failed_and_stopped_tasks() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        // f1 failed (three errors), d1 finished, f2 was stopped, d2 finished.
        for _ in 0..3 {
            audit
                .record_tool_dispatch(dispatch("f1", "https://example.com", true))
                .await?;
        }
        audit.record_session_end("f1", "closed", None).await?;
        for (session, end) in [("d1", "closed"), ("f2", "cancelled"), ("d2", "closed")] {
            audit
                .record_tool_dispatch(dispatch(session, "https://example.com", false))
                .await?;
            audit.record_session_end(session, end, None).await?;
        }
        let first = audit
            .list_tasks(ListTasksQuery {
                needs_attention: true,
                limit: Some(1),
                ..Default::default()
            })
            .await?;
        assert_eq!(first.tasks.len(), 1);
        assert_eq!(first.tasks[0].session_id, "f2");
        let second = audit
            .list_tasks(ListTasksQuery {
                needs_attention: true,
                cursor: first.next_cursor,
                limit: Some(1),
                ..Default::default()
            })
            .await?;
        assert_eq!(second.tasks.len(), 1);
        assert_eq!(second.tasks[0].session_id, "f1");
        assert_eq!(second.next_cursor, None);
        Ok(())
    }

    #[tokio::test]
    async fn task_summary_is_searchable_survives_recompute_and_is_purged() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        // A dispatch materializes the listable task row; the summary is set out-of-band.
        audit
            .record_tool_dispatch(dispatch("s1", "https://shop.example.com", false))
            .await?;
        audit
            .set_task_summary("s1", "Reconciled the quarterly wholesale invoices")
            .await?;

        // FTS5 search over the summary finds the session (title/site do not contain the term),
        // and the summary round-trips on the returned task.
        let hit = audit
            .list_tasks(ListTasksQuery {
                search: Some("wholesale".to_string()),
                ..Default::default()
            })
            .await?;
        assert_eq!(hit.tasks.len(), 1);
        assert_eq!(hit.tasks[0].session_id, "s1");
        assert_eq!(
            hit.tasks[0].task_summary.as_deref(),
            Some("Reconciled the quarterly wholesale invoices")
        );

        // A later recompute (session end) must not clobber the declared summary.
        audit.record_session_end("s1", "closed", None).await?;
        let after = audit
            .list_tasks(ListTasksQuery {
                search: Some("reconciled".to_string()),
                ..Default::default()
            })
            .await?;
        assert_eq!(after.tasks.len(), 1);
        assert_eq!(
            after.tasks[0].task_summary.as_deref(),
            Some("Reconciled the quarterly wholesale invoices")
        );

        // A non-matching query returns nothing.
        let miss = audit
            .list_tasks(ListTasksQuery {
                search: Some("zzznotthere".to_string()),
                ..Default::default()
            })
            .await?;
        assert!(miss.tasks.is_empty());

        // Retention purges the task and its search-index rows.
        audit.delete_sessions(&["s1".to_string()]).await?;
        let purged = audit
            .list_tasks(ListTasksQuery {
                search: Some("wholesale".to_string()),
                ..Default::default()
            })
            .await?;
        assert!(purged.tasks.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn completed_session_recovers_after_tool_error() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        audit
            .record_tool_dispatch(dispatch("recovered", "https://example.com", true))
            .await?;
        audit
            .record_tool_dispatch(dispatch("recovered", "https://example.com", false))
            .await?;
        audit
            .record_session_end("recovered", "errored", None)
            .await?;

        let summary = audit
            .get_task_summary("recovered")
            .await?
            .ok_or_else(|| anyhow::anyhow!("recovered task missing"))?;
        assert_eq!(summary.status, TaskStatus::Done);
        assert_eq!(summary.error_count, 1);
        Ok(())
    }

    #[tokio::test]
    async fn sdk_site_metadata_survives_without_page_values() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        let mut run = dispatch("sdk-site", "https://unused.example.com/private", false);
        run.tool_name = "run".to_string();
        run.url = None;
        run.title = None;
        run.args_json = json!({"code": "[redacted]"}).to_string();
        run.result_meta = json!({"isError": false}).to_string();
        let parent = run.dispatch_id.clone();
        audit.record_tool_dispatch(run.clone()).await?;
        run.dispatch_id = crate::ids::DispatchId::new();
        run.parent_dispatch_id = Some(parent);
        run.tool_name = "nav.goto".to_string();
        run.result_meta = json!({"isError": false, "siteHost": "shop.example.com"}).to_string();
        audit.record_tool_dispatch(run).await?;
        audit.record_session_end("sdk-site", "closed", None).await?;
        let task = audit
            .get_task("sdk-site")
            .await?
            .ok_or_else(|| anyhow::anyhow!("task missing"))?;
        assert_eq!(task.summary.site.as_deref(), Some("shop.example.com"));
        assert!(
            task.dispatches
                .iter()
                .all(|row| row.url.is_none() && row.title.is_none())
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_last_declared_sdk_task_name_survives_later_rows_and_closure() -> anyhow::Result<()>
    {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        for (index, name, is_error) in [
            (0, Some("first-task"), false),
            (1, Some("failed-task"), true),
            (2, None, false),
        ] {
            let mut run = dispatch("named-sdk", "https://example.com", is_error);
            run.tool_name = "run".to_string();
            run.created_at = Some(1000 + index * 10);
            run.result_meta = json!({ "taskName": name, "isError": is_error }).to_string();
            let parent = run.dispatch_id.clone();
            audit.record_tool_dispatch(run).await?;

            let mut child = dispatch("named-sdk", "https://example.com", false);
            child.tool_name = "run".to_string();
            child.created_at = Some(1001 + index * 10);
            child.parent_dispatch_id = Some(parent);
            child.result_meta = json!({ "taskName": "child-name" }).to_string();
            audit.record_tool_dispatch(child).await?;
        }
        audit
            .set_task_summary("named-sdk", "A separate searchable summary")
            .await?;
        audit
            .record_session_end("named-sdk", "closed", None)
            .await?;

        let summary = audit
            .get_task_summary("named-sdk")
            .await?
            .ok_or_else(|| anyhow::anyhow!("named SDK task missing"))?;
        assert_eq!(summary.title, "failed-task");
        assert_eq!(
            summary.task_summary.as_deref(),
            Some("A separate searchable summary")
        );
        Ok(())
    }

    #[tokio::test]
    async fn task_names_follow_run_completion_instead_of_start_order() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        for (started_at, duration_ms, name) in
            [(2000, 100, "finishes-first"), (1000, 2000, "finishes-last")]
        {
            let mut run = dispatch("overlapping-names", "https://example.com", false);
            run.tool_name = "run".to_string();
            run.created_at = Some(started_at);
            run.duration_ms = duration_ms;
            run.result_meta = json!({ "taskName": name }).to_string();
            audit.record_tool_dispatch(run).await?;
        }
        audit
            .record_session_end("overlapping-names", "closed", None)
            .await?;
        let summary = audit
            .get_task_summary("overlapping-names")
            .await?
            .ok_or_else(|| anyhow::anyhow!("overlapping task missing"))?;
        assert_eq!(summary.title, "finishes-last");
        Ok(())
    }

    #[tokio::test]
    async fn legacy_names_and_summaries_keep_the_site_client_title_fallback() -> anyhow::Result<()>
    {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        for (session_id, url, expected) in [
            ("legacy-site", "https://example.com", "Browsed example.com"),
            ("legacy-client", "about:blank", "Session on Agent"),
        ] {
            let mut legacy = dispatch(session_id, url, false);
            legacy.tool_name = "name_session".to_string();
            legacy.args_json = json!({ "name": "legacy-name" }).to_string();
            legacy.result_meta = json!({ "taskName": "non-run-name" }).to_string();
            audit.record_tool_dispatch(legacy).await?;
            audit
                .set_task_summary(session_id, "An existing prose summary")
                .await?;
            audit.record_session_end(session_id, "closed", None).await?;

            let summary = audit
                .get_task_summary(session_id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("legacy task missing"))?;
            assert_eq!(summary.title, expected);
        }
        Ok(())
    }

    #[tokio::test]
    async fn completed_session_failure_requires_three_error_tail() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        for (session_id, error_tail) in [("two-errors", 2), ("three-errors", 3)] {
            audit
                .record_tool_dispatch(dispatch(session_id, "https://example.com", false))
                .await?;
            for _ in 0..error_tail {
                audit
                    .record_tool_dispatch(dispatch(session_id, "https://example.com", true))
                    .await?;
            }
            audit.record_session_end(session_id, "closed", None).await?;
        }

        let two_errors = audit
            .get_task_summary("two-errors")
            .await?
            .ok_or_else(|| anyhow::anyhow!("two-error task missing"))?;
        assert_eq!(two_errors.status, TaskStatus::Done);
        assert_eq!(two_errors.error_count, 2);

        let three_errors = audit
            .get_task_summary("three-errors")
            .await?
            .ok_or_else(|| anyhow::anyhow!("three-error task missing"))?;
        assert_eq!(three_errors.status, TaskStatus::Failed);
        assert_eq!(three_errors.error_count, 3);
        Ok(())
    }

    #[tokio::test]
    async fn only_sdk_children_are_excluded_from_the_run_error_tail() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        for (case, outcomes, expected) in [
            ("two", vec![false, true, true], TaskStatus::Done),
            ("three", vec![false, true, true, true], TaskStatus::Failed),
            ("recovered", vec![true, true, true, false], TaskStatus::Done),
        ] {
            for (recording, sdk_run, children, expected) in [
                ("standalone", false, false, expected),
                ("sdk", true, true, expected),
                ("catalog", false, true, TaskStatus::Done),
            ] {
                let session_id = format!("{case}-{recording}");
                for (index, is_error) in outcomes.iter().enumerate() {
                    let mut run = dispatch(&session_id, "https://example.com", *is_error);
                    run.tool_name = "run".to_string();
                    run.created_at = Some(1000 + i64::try_from(index)? * 10);
                    if sdk_run {
                        run.result_meta = json!({
                            "isError": is_error,
                            (SDK_RUN_ID_KEY): format!("sdk-{index}"),
                        })
                        .to_string();
                    }
                    let parent = run.dispatch_id.clone();
                    audit.record_tool_dispatch(run).await?;
                    if children {
                        // The same successful child breaks a catalog error tail
                        // and leaves an SDK error tail intact.
                        for (offset, child_error) in [(1, true), (2, false)] {
                            let mut step =
                                dispatch(&session_id, "https://example.com", child_error);
                            step.tool_name = "read".to_string();
                            step.created_at = Some(1000 + i64::try_from(index)? * 10 + offset);
                            step.parent_dispatch_id = Some(parent.clone());
                            audit.record_tool_dispatch(step).await?;
                        }
                    }
                }
                audit
                    .record_session_end(&session_id, "closed", None)
                    .await?;
                let summary = audit
                    .get_task_summary(&session_id)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("task missing"))?;
                assert_eq!(summary.status, expected, "{session_id}");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn catalog_child_errors_count_when_sdk_operations_interleave() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        let session_id = "mixed-children";
        let mut catalog = dispatch(session_id, "https://example.com", false);
        catalog.tool_name = "run".to_string();
        catalog.created_at = Some(1000);
        let mut sdk = dispatch(session_id, "https://example.com", false);
        sdk.tool_name = "run".to_string();
        sdk.created_at = Some(1001);
        sdk.result_meta = json!({ "isError": false, (SDK_RUN_ID_KEY): "sdk-1" }).to_string();
        let catalog_key = catalog.dispatch_id.clone();
        let sdk_key = sdk.dispatch_id.clone();
        audit.record_tool_dispatch(catalog).await?;
        audit.record_tool_dispatch(sdk).await?;
        for offset in 0..3 {
            let mut catalog_step = dispatch(session_id, "https://example.com", true);
            catalog_step.parent_dispatch_id = Some(catalog_key.clone());
            catalog_step.created_at = Some(1010 + offset * 2);
            audit.record_tool_dispatch(catalog_step).await?;
            let mut sdk_step = dispatch(session_id, "https://example.com", false);
            sdk_step.parent_dispatch_id = Some(sdk_key.clone());
            sdk_step.created_at = Some(1011 + offset * 2);
            audit.record_tool_dispatch(sdk_step).await?;
        }
        audit.record_session_end(session_id, "closed", None).await?;
        let summary = audit
            .get_task_summary(session_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("task missing"))?;
        assert_eq!(summary.status, TaskStatus::Failed);
        Ok(())
    }

    #[tokio::test]
    async fn active_session_stays_live_after_three_error_tail() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        for _ in 0..3 {
            audit
                .record_tool_dispatch(dispatch("active", "https://example.com", true))
                .await?;
        }

        let summary = audit
            .get_task_summary("active")
            .await?
            .ok_or_else(|| anyhow::anyhow!("active task missing"))?;
        assert_eq!(summary.status, TaskStatus::Live);
        assert_eq!(summary.error_count, 3);
        Ok(())
    }

    #[tokio::test]
    async fn zero_dispatch_tasks_keep_end_event_status() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        for (session_id, kind) in [("empty-closed", "closed"), ("empty-errored", "errored")] {
            audit
                .record_session_start(session_id, "agent", "agent", "Agent", "client", "1")
                .await?;
            audit.record_session_end(session_id, kind, None).await?;
        }

        let closed = audit
            .get_task_summary("empty-closed")
            .await?
            .ok_or_else(|| anyhow::anyhow!("empty closed task missing"))?;
        assert_eq!(closed.status, TaskStatus::Done);

        let errored = audit
            .get_task_summary("empty-errored")
            .await?
            .ok_or_else(|| anyhow::anyhow!("empty errored task missing"))?;
        assert_eq!(errored.status, TaskStatus::Failed);
        Ok(())
    }

    #[tokio::test]
    async fn cancelled_end_is_terminal_even_when_dispatches_include_errors() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join("audit.sqlite")).await?);
        audit
            .record_session_start("cancelled-1", "agent", "codex", "Codex", "Codex", "1")
            .await?;
        audit
            .record_tool_dispatch(dispatch("cancelled-1", "https://example.com", true))
            .await?;
        audit
            .record_session_end("cancelled-1", "cancelled", Some("operator requested stop"))
            .await?;

        let summary = audit
            .get_task_summary("cancelled-1")
            .await?
            .ok_or_else(|| anyhow::anyhow!("cancelled task missing"))?;
        assert_eq!(summary.status, TaskStatus::Cancelled);
        assert_eq!(summary.error_count, 1);
        Ok(())
    }

    #[tokio::test]
    async fn zero_dispatch_tasks_are_excluded_before_pagination() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        for session_id in ["handshake-1", "handshake-2"] {
            audit
                .record_session_start(session_id, "agent", "agent", "Agent", "client", "1")
                .await?;
        }
        audit
            .record_tool_dispatch(dispatch("a1", "https://alpha.example.com", false))
            .await?;
        audit
            .record_tool_dispatch(dispatch("b1", "https://beta.example.com", false))
            .await?;

        let page = audit
            .list_tasks(ListTasksQuery {
                limit: Some(2),
                ..Default::default()
            })
            .await?;

        assert_eq!(
            page.tasks
                .iter()
                .map(|task| task.session_id.as_str())
                .collect::<Vec<_>>(),
            vec!["b1", "a1"]
        );
        assert_eq!(page.next_cursor, None);
        assert!(
            audit
                .get_task_summary("handshake-1")
                .await?
                .is_some_and(|task| task.dispatch_count == 0)
        );
        assert!(audit.get_task("handshake-1").await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn retention_queries_select_and_delete_sessions() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        let first = audit
            .record_tool_dispatch(dispatch("a1", "https://one.example.com", false))
            .await?;
        audit
            .record_tool_dispatch(dispatch("a1", "https://two.example.com", false))
            .await?;
        audit
            .record_tool_dispatch(dispatch("b2", "https://three.example.com", false))
            .await?;
        audit.mark_screenshot(first).await?;

        // A cutoff in the future makes every session "older than" it.
        let future = crate::clock::now_epoch_ms() + 1_000_000;
        let mut older = audit.sessions_older_than(future).await?;
        older.sort();
        assert_eq!(older, vec!["a1".to_string(), "b2".to_string()]);
        assert!(audit.sessions_older_than(0).await?.is_empty());

        let shots = audit
            .screenshot_dispatches_for_sessions(&["a1".to_string()])
            .await?;
        assert_eq!(shots, vec![("a1".to_string(), first)]);
        assert!(
            audit
                .screenshot_dispatches_for_sessions(&[])
                .await?
                .is_empty()
        );

        let counts = audit.delete_sessions(&["a1".to_string()]).await?;
        assert_eq!(counts.dispatches, 2);
        assert_eq!(counts.tasks, 1);
        assert!(audit.get_task_summary("a1").await?.is_none());
        assert_eq!(
            audit.sessions_older_than(future).await?,
            vec!["b2".to_string()]
        );

        audit.reclaim_disk().await?;
        Ok(())
    }

    #[tokio::test]
    async fn retention_includes_sessions_without_dispatches() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let audit = AuditLog::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
        audit
            .record_session_start("c3", "agent-c", "agent", "Agent", "cli", "1.0")
            .await?;

        let future = crate::clock::now_epoch_ms() + 1_000_000;
        assert_eq!(
            audit.sessions_older_than(future).await?,
            vec!["c3".to_string()]
        );

        let counts = audit.delete_sessions(&["c3".to_string()]).await?;
        assert_eq!(counts.session_starts, 1);
        assert!(audit.get_task_summary("c3").await?.is_none());
        assert!(audit.sessions_older_than(future).await?.is_empty());
        Ok(())
    }
}

/// Row counts removed by an audit-retention delete.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AuditDeleteCounts {
    pub dispatches: u64,
    pub session_starts: u64,
    pub session_ends: u64,
    pub tasks: u64,
}

#[derive(FromQueryResult)]
struct SessionIdRow {
    session_id: String,
}

#[derive(FromQueryResult)]
struct StrandedSessionRow {
    session_id: String,
    unclosed: i64,
    latest_start: i64,
    latest_dispatch: i64,
}

impl AuditLog {
    /// Session ids whose most recent activity is older than `cutoff` (unix
    /// millis). "Activity" spans dispatches AND lifecycle events, so a session
    /// that only started/ended without any tool dispatch is still swept once it
    /// ages out. The UNION-then-GROUP BY has no query-builder form, so it uses a
    /// bound raw statement (as the recording-stream join does).
    pub async fn sessions_older_than(&self, cutoff: i64) -> AppResult<Vec<String>> {
        let statement = Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT session_id FROM (\
               SELECT session_id, created_at FROM tool_dispatches \
               UNION ALL SELECT session_id, created_at FROM agent_session_starts \
               UNION ALL SELECT session_id, created_at FROM agent_session_ends\
             ) GROUP BY session_id HAVING max(created_at) < ?",
            [cutoff.into()],
        );
        Ok(SessionIdRow::find_by_statement(statement)
            .all(self.db.connection())
            .await?
            .into_iter()
            .map(|row| row.session_id)
            .collect())
    }

    /// `(session_id, dispatch_id)` for every dispatch in `session_ids` carrying
    /// a screenshot. The dispatch id is the screenshot id on disk.
    pub async fn screenshot_dispatches_for_sessions(
        &self,
        session_ids: &[String],
    ) -> AppResult<Vec<(String, i64)>> {
        if session_ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(ToolDispatches::find()
            .filter(tool_dispatches::Column::SessionId.is_in(session_ids.iter().cloned()))
            .filter(tool_dispatches::Column::HasScreenshot.eq(true))
            .all(self.db.connection())
            .await?
            .into_iter()
            .map(|row| (row.session_id, row.id))
            .collect())
    }

    /// Deletes every audit row for `session_ids` (including local sources by cascade) in
    /// one transaction. `tasks` is included so the derived summary never shows a
    /// phantom session.
    pub async fn delete_sessions(&self, session_ids: &[String]) -> AppResult<AuditDeleteCounts> {
        if session_ids.is_empty() {
            return Ok(AuditDeleteCounts::default());
        }
        let txn = self.db.connection().begin().await?;
        let dispatches = ToolDispatches::delete_many()
            .filter(tool_dispatches::Column::SessionId.is_in(session_ids.iter().cloned()))
            .exec(&txn)
            .await?
            .rows_affected;
        let session_starts = AgentSessionStarts::delete_many()
            .filter(agent_session_starts::Column::SessionId.is_in(session_ids.iter().cloned()))
            .exec(&txn)
            .await?
            .rows_affected;
        let session_ends = AgentSessionEnds::delete_many()
            .filter(agent_session_ends::Column::SessionId.is_in(session_ids.iter().cloned()))
            .exec(&txn)
            .await?
            .rows_affected;
        let tasks = Tasks::delete_many()
            .filter(tasks::Column::SessionId.is_in(session_ids.iter().cloned()))
            .exec(&txn)
            .await?
            .rows_affected;
        // task_search is an FTS5 virtual table (not a SeaORM entity); purge its rows for
        // the same sessions so the search index does not retain deleted summaries.
        let placeholders = session_ids
            .iter()
            .map(|_| "?")
            .collect::<Vec<_>>()
            .join(", ");
        let delete_index = format!("DELETE FROM task_search WHERE session_id IN ({placeholders})");
        txn.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            &delete_index,
            session_ids.iter().map(|id| id.clone().into()),
        ))
        .await?;
        txn.commit().await?;
        Ok(AuditDeleteCounts {
            dispatches,
            session_starts,
            session_ends,
            tasks,
        })
    }

    /// Every dispatch id that currently owns a screenshot on disk. The orphan
    /// sweep treats any screenshot file whose id is absent here as removable.
    pub async fn screenshot_dispatch_ids(&self) -> AppResult<Vec<i64>> {
        Ok(ToolDispatches::find()
            .select_only()
            .column(tool_dispatches::Column::Id)
            .filter(tool_dispatches::Column::HasScreenshot.eq(true))
            .into_tuple::<i64>()
            .all(self.db.connection())
            .await?)
    }

    /// Returns freed database pages to the OS. New databases open in incremental
    /// auto-vacuum mode, where this is a cheap `incremental_vacuum`. Legacy
    /// databases are converted once (set incremental + full `VACUUM`) so later
    /// reclaims are cheap.
    pub async fn reclaim_disk(&self) -> AppResult<()> {
        let conn = self.db.connection();
        let mode = conn
            .query_one(Statement::from_string(
                DbBackend::Sqlite,
                "PRAGMA auto_vacuum",
            ))
            .await?
            .map(|row| row.try_get::<i64>("", "auto_vacuum"))
            .transpose()?
            .unwrap_or(0);
        if mode == 2 {
            conn.execute(Statement::from_string(
                DbBackend::Sqlite,
                "PRAGMA incremental_vacuum",
            ))
            .await?;
        } else {
            conn.execute(Statement::from_string(
                DbBackend::Sqlite,
                "PRAGMA auto_vacuum = INCREMENTAL",
            ))
            .await?;
            conn.execute(Statement::from_string(DbBackend::Sqlite, "VACUUM"))
                .await?;
        }
        Ok(())
    }
}
