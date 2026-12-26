use sea_orm_migration::prelude::*;

/// Applies the shared BrowserClaw database schema migrations.
pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m0001_baseline::Migration),
            Box::new(m0002_add_recordings_and_claims::Migration),
            Box::new(m0003_document_recordings_and_tab_ownership::Migration),
            Box::new(m0004_atomic_recording_payloads::Migration),
            Box::new(m0005_reclassify_task_status::Migration),
            Box::new(m0006_add_tool_token_estimates::Migration),
            Box::new(m0007_add_session_efficiency_stats::Migration),
            Box::new(m0008_add_task_token_estimates::Migration),
            Box::new(m0009_rebase_screenshot_baseline::Migration),
            Box::new(m0010_sum_session_efficiency_durations::Migration),
            Box::new(m0011_use_session_durations_for_efficiency::Migration),
            Box::new(m0012_recording_payload_files::Migration),
            Box::new(m0013_add_parent_dispatch_id::Migration),
            Box::new(m0014_add_skills_and_runs::Migration),
            Box::new(m0015_add_skill_run_marks::Migration),
            Box::new(m0016_add_task_summary::Migration),
            Box::new(m0017_add_run_error_budget::Migration),
            Box::new(m0018_add_feedback_invite::Migration),
            Box::new(m0019_add_feedback_invite_dismissal::Migration),
            Box::new(m0020_add_feedback_invite_snooze::Migration),
            Box::new(m0021_add_skill_flows::Migration),
            Box::new(m0022_add_mode_to_skill_runs::Migration),
            Box::new(m0023_add_tool_calls_daily::Migration),
            Box::new(m0024_add_write_consent_to_skill_flows::Migration),
            Box::new(m0025_add_ultrafast_sessions::Migration),
            Box::new(m0026_add_site_and_outcome_to_ultrafast_sessions::Migration),
            Box::new(m0027_backfill_task_active_duration::Migration),
            Box::new(m0028_align_efficiency_active_duration::Migration),
            Box::new(m0029_add_skill_drafts::Migration),
            Box::new(m0030_add_inputs_json_to_skills::Migration),
            Box::new(m0031_index_source_session_id_on_skills::Migration),
            Box::new(m0032_local_run_sources::Migration),
            Box::new(m0033_local_dispatch_page_facts::Migration),
            Box::new(m0035_open_skill_writes::Migration),
            Box::new(m0036_pursue_open_writes::Migration),
            Box::new(m0037_write_owner_deadlines::Migration),
            Box::new(m0038_connectors::Migration),
        ]
    }
}

mod m0027_backfill_task_active_duration {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0027_backfill_task_active_duration"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // tasks.duration_ms is only rewritten when a session recomputes, so rows projected under
            // the old wall-clock formula keep the idle tail (session end minus start). Rewrite every
            // row to the active span: first activity to the last tool finishing.
            // Child steps inside a script stamp their write (completion) time, so created_at is
            // already their end; adding duration would double-count a slow child. Top-level rows
            // stamp the tool start, so their end is created_at + duration.
            manager
                .get_connection()
                .execute_unprepared(
                    r#"
                    UPDATE tasks
                    SET duration_ms = MAX(0,
                      COALESCE(
                        (SELECT MAX(CASE WHEN d.parent_dispatch_id IS NOT NULL THEN d.created_at ELSE d.created_at + COALESCE(d.duration_ms, 0) END) FROM tool_dispatches d WHERE d.session_id = tasks.session_id),
                        started_at
                      ) - started_at)
                    "#,
                )
                .await?;
            Ok(())
        }

        async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
            // Retained audit history cannot reconstruct the old wall-clock span.
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use sea_orm_migration::sea_orm::{
            ConnectionTrait, Database as SeaDatabase, DbBackend, Statement,
        };

        #[tokio::test]
        async fn backfill_rewrites_tasks_to_active_span() -> anyhow::Result<()> {
            let connection = SeaDatabase::connect("sqlite::memory:").await?;
            super::super::Migrator::up(&connection, Some(26)).await?;
            for statement in [
                // Idle tail: end at 9000 but last tool finishes at 1000 + 200 = 1200.
                "INSERT INTO tasks (session_id, agent_id, slug, agent_label, title, started_at, ended_at, duration_ms, dispatch_count, tool_sequence_json, status, error_count, cursor_id, has_screenshots, updated_at) VALUES ('tail', 'agent', 'agent', 'Agent', 'Session', 100, 9000, 8900, 2, '[]', 'done', 0, 0, 0, 0)",
                // No dispatches: falls back to started_at, so duration collapses to 0.
                "INSERT INTO tasks (session_id, agent_id, slug, agent_label, title, started_at, ended_at, duration_ms, dispatch_count, tool_sequence_json, status, error_count, cursor_id, has_screenshots, updated_at) VALUES ('empty', 'agent', 'agent', 'Agent', 'Session', 500, 4000, 3500, 0, '[]', 'done', 0, 0, 0, 0)",
                // Slow completion-stamped child: top-level script ends at 1000 + 200 = 1200; the
                // child stamps its created_at (1150) at completion and carries a 30s duration, so a
                // naive created_at + duration would overshoot to 31150. The active span must use the
                // top-level end: 1200 - 200 = 1000.
                "INSERT INTO tasks (session_id, agent_id, slug, agent_label, title, started_at, ended_at, duration_ms, dispatch_count, tool_sequence_json, status, error_count, cursor_id, has_screenshots, updated_at) VALUES ('child', 'agent', 'agent', 'Agent', 'Session', 200, 9000, 8800, 2, '[]', 'done', 0, 0, 0, 0)",
                "INSERT INTO tool_dispatches (created_at, agent_id, slug, agent_label, session_id, tool_name, duration_ms, has_screenshot) VALUES (300, 'agent', 'agent', 'Agent', 'tail', 'navigate', 100, 0), (1000, 'agent', 'agent', 'Agent', 'tail', 'click', 200, 0)",
                // Top-level script row (parent_dispatch_id NULL): end is created_at + duration.
                "INSERT INTO tool_dispatches (created_at, agent_id, slug, agent_label, session_id, tool_name, duration_ms, has_screenshot) VALUES (1000, 'agent', 'agent', 'Agent', 'child', 'run', 200, 0)",
                // Slow child row stamped at completion (parent_dispatch_id set): end is created_at.
                "INSERT INTO tool_dispatches (created_at, agent_id, slug, agent_label, session_id, tool_name, duration_ms, has_screenshot, parent_dispatch_id) VALUES (1150, 'agent', 'agent', 'Agent', 'child', 'wait', 30000, 0, 'child-parent')",
            ] {
                connection.execute_unprepared(statement).await?;
            }
            super::super::Migrator::up(&connection, None).await?;
            let rows = connection
                .query_all(Statement::from_string(
                    DbBackend::Sqlite,
                    "SELECT session_id, duration_ms FROM tasks ORDER BY session_id",
                ))
                .await?;
            assert_eq!(
                rows.into_iter()
                    .map(|row| Ok((
                        row.try_get::<String>("", "session_id")?,
                        row.try_get::<i64>("", "duration_ms")?,
                    )))
                    .collect::<Result<Vec<_>, DbErr>>()?,
                [
                    ("child".to_owned(), 1000),
                    ("empty".to_owned(), 0),
                    ("tail".to_owned(), 1100)
                ]
            );
            Ok(())
        }
    }
}

mod m0028_align_efficiency_active_duration {
    use super::*;
    use sea_orm_migration::sea_orm::{DbBackend, Statement};

    const SOURCE_EFFICIENCY_ESTIMATOR_VERSION: i64 = 4;
    const EFFICIENCY_ESTIMATOR_VERSION: i64 = 5;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0028_align_efficiency_active_duration"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // active_duration_ms mirrored the old wall-clock task duration (session end minus
            // start). m0027 rewrote tasks.duration_ms to the active span, so re-point matching
            // projections at it. Retained projections can outlive tasks and session ids can be
            // reused, so the end timestamp and dispatch count identify the same materialized task.
            manager
                .get_connection()
                .execute(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    r#"
                    UPDATE session_efficiency_stats
                    SET active_duration_ms = MAX((
                            SELECT task.duration_ms
                            FROM tasks AS task
                            WHERE task.session_id = session_efficiency_stats.session_id
                                AND task.ended_at = session_efficiency_stats.ended_at
                                AND task.dispatch_count = session_efficiency_stats.dispatch_count
                        ), 0),
                        efficiency_estimator_version = ?
                    WHERE efficiency_estimator_version = ?
                        AND EXISTS (
                            SELECT 1
                            FROM tasks AS task
                            WHERE task.session_id = session_efficiency_stats.session_id
                                AND task.ended_at = session_efficiency_stats.ended_at
                                AND task.dispatch_count = session_efficiency_stats.dispatch_count
                        )
                    "#,
                    [
                        EFFICIENCY_ESTIMATOR_VERSION.into(),
                        SOURCE_EFFICIENCY_ESTIMATOR_VERSION.into(),
                    ],
                ))
                .await?;
            Ok(())
        }

        async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
            // Retained audit history cannot reconstruct the old wall-clock span.
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use sea_orm_migration::sea_orm::{
            ConnectionTrait, Database as SeaDatabase, DatabaseConnection, DbBackend, Statement,
        };

        async fn insert_projection(
            connection: &DatabaseConnection,
            session_id: &str,
            ended_at: i64,
            dispatch_count: i64,
        ) -> Result<(), DbErr> {
            connection
                .execute_unprepared(&format!(
                    "INSERT INTO session_efficiency_stats VALUES ('{session_id}', {ended_at}, {dispatch_count}, 900, 0, 0, 0, 4, 0)"
                ))
                .await?;
            Ok(())
        }

        async fn insert_task(
            connection: &DatabaseConnection,
            session_id: &str,
            ended_at: i64,
            dispatch_count: i64,
            duration_ms: i64,
        ) -> Result<(), DbErr> {
            connection
                .execute_unprepared(&format!(
                    "INSERT INTO tasks (session_id, agent_id, slug, agent_label, title, started_at, ended_at, duration_ms, dispatch_count, tool_sequence_json, status, error_count, cursor_id, has_screenshots, updated_at) VALUES ('{session_id}', 'agent', 'agent', 'Agent', 'Session', 0, {ended_at}, {duration_ms}, {dispatch_count}, '[]', 'done', 0, 0, 0, 0)"
                ))
                .await?;
            Ok(())
        }

        async fn projection(
            connection: &DatabaseConnection,
            session_id: &str,
        ) -> Result<(i64, i64), DbErr> {
            let row = connection
                .query_one(Statement::from_string(
                    DbBackend::Sqlite,
                    format!(
                        "SELECT active_duration_ms, efficiency_estimator_version FROM session_efficiency_stats WHERE session_id = '{session_id}'"
                    ),
                ))
                .await?
                .ok_or_else(|| DbErr::RecordNotFound(session_id.to_owned()))?;
            Ok((
                row.try_get("", "active_duration_ms")?,
                row.try_get("", "efficiency_estimator_version")?,
            ))
        }

        #[tokio::test]
        async fn upgrade_repoints_matching_projections_at_active_span() -> anyhow::Result<()> {
            let connection = SeaDatabase::connect("sqlite::memory:").await?;
            super::super::Migrator::up(&connection, Some(27)).await?;

            insert_projection(&connection, "matching", 10, 2).await?;
            insert_task(&connection, "matching", 10, 2, 1_234).await?;

            insert_projection(&connection, "negative", 20, 1).await?;
            insert_task(&connection, "negative", 20, 1, -5).await?;

            insert_projection(&connection, "end-mismatch", 30, 1).await?;
            insert_task(&connection, "end-mismatch", 31, 1, 300).await?;

            insert_projection(&connection, "absent-task", 50, 1).await?;

            super::super::Migrator::up(&connection, None).await?;

            assert_eq!(projection(&connection, "matching").await?, (1_234, 5));
            assert_eq!(projection(&connection, "negative").await?, (0, 5));
            assert_eq!(projection(&connection, "end-mismatch").await?, (900, 4));
            assert_eq!(projection(&connection, "absent-task").await?, (900, 4));
            Ok(())
        }
    }
}

mod m0026_add_site_and_outcome_to_ultrafast_sessions {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0026_add_site_and_outcome_to_ultrafast_sessions"
        }
    }

    /// The site each ultrafast task ran on and how its pursue ended, for the savings by site and
    /// the site tasks neo finished on its own.
    const COLUMNS: [&str; 2] = ["site", "pursue_outcome"];

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            for column in COLUMNS {
                if manager.has_column("ultrafast_sessions", column).await? {
                    continue;
                }
                manager
                    .alter_table(
                        Table::alter()
                            .table(Alias::new("ultrafast_sessions"))
                            .add_column(ColumnDef::new(Alias::new(column)).string().null())
                            .to_owned(),
                    )
                    .await?;
            }
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            for column in COLUMNS {
                manager
                    .alter_table(
                        Table::alter()
                            .table(Alias::new("ultrafast_sessions"))
                            .drop_column(Alias::new(column))
                            .to_owned(),
                    )
                    .await?;
            }
            Ok(())
        }
    }
}

mod m0025_add_ultrafast_sessions {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0025_add_ultrafast_sessions"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // What ultrafast did in each task, kept after the task's audit rows are deleted so the
            // Home meter never loses savings to the retention sweep.
            let count = |column: UltrafastSessions| {
                ColumnDef::new(column)
                    .big_integer()
                    .not_null()
                    .default(0)
                    .to_owned()
            };
            manager
                .create_table(
                    Table::create()
                        .table(UltrafastSessions::Table)
                        .if_not_exists()
                        .col(
                            ColumnDef::new(UltrafastSessions::SessionId)
                                .string()
                                .not_null()
                                .primary_key(),
                        )
                        .col(count(UltrafastSessions::DurationMs))
                        .col(count(UltrafastSessions::PagesRead))
                        .col(count(UltrafastSessions::TokensSaved))
                        .col(
                            ColumnDef::new(UltrafastSessions::FastestRunMs)
                                .big_integer()
                                .null(),
                        )
                        .col(
                            ColumnDef::new(UltrafastSessions::NeoSteps)
                                .big_integer()
                                .null(),
                        )
                        .col(
                            ColumnDef::new(UltrafastSessions::BrowserSteps)
                                .big_integer()
                                .null(),
                        )
                        .col(count(UltrafastSessions::FirstRunAt))
                        .col(count(UltrafastSessions::LastRunAt))
                        .to_owned(),
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .drop_table(Table::drop().table(UltrafastSessions::Table).to_owned())
                .await?;
            Ok(())
        }
    }

    #[derive(DeriveIden)]
    enum UltrafastSessions {
        Table,
        SessionId,
        DurationMs,
        PagesRead,
        TokensSaved,
        FastestRunMs,
        NeoSteps,
        BrowserSteps,
        FirstRunAt,
        LastRunAt,
    }
}

mod m0024_add_write_consent_to_skill_flows {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0024_add_write_consent_to_skill_flows"
        }
    }

    /// The user's answer to "with your agent or without", and the one click it covers.
    const COLUMNS: [(&str, bool); 6] = [
        ("approved_commit", false),
        ("approved_via", false),
        ("approved_at", true),
        ("approved_answer", false),
        ("approved_client", false),
        ("with_agent_commit", false),
    ];

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            for (column, integer) in COLUMNS {
                if manager.has_column("skill_flows", column).await? {
                    continue;
                }
                let mut definition = ColumnDef::new(Alias::new(column));
                if integer {
                    definition.big_integer();
                } else {
                    definition.string();
                }
                manager
                    .alter_table(
                        Table::alter()
                            .table(Alias::new("skill_flows"))
                            .add_column(definition.null())
                            .to_owned(),
                    )
                    .await?;
            }
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            for (column, _) in COLUMNS {
                manager
                    .alter_table(
                        Table::alter()
                            .table(Alias::new("skill_flows"))
                            .drop_column(Alias::new(column))
                            .to_owned(),
                    )
                    .await?;
            }
            Ok(())
        }
    }
}

mod m0023_add_tool_calls_daily {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0023_add_tool_calls_daily"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // Tool call counts per UTC day, tool and client, waiting to be reported once the
            // day is over. A day's rows are deleted once it is sent.
            manager
                .create_table(
                    Table::create()
                        .table(ToolCallsDaily::Table)
                        .if_not_exists()
                        .col(ColumnDef::new(ToolCallsDaily::Day).string().not_null())
                        .col(ColumnDef::new(ToolCallsDaily::ToolName).string().not_null())
                        .col(
                            ColumnDef::new(ToolCallsDaily::ClientName)
                                .string()
                                .not_null(),
                        )
                        .col(
                            ColumnDef::new(ToolCallsDaily::Calls)
                                .big_integer()
                                .not_null()
                                .default(0),
                        )
                        .col(
                            ColumnDef::new(ToolCallsDaily::ErrorCalls)
                                .big_integer()
                                .not_null()
                                .default(0),
                        )
                        .primary_key(
                            Index::create()
                                .col(ToolCallsDaily::Day)
                                .col(ToolCallsDaily::ToolName)
                                .col(ToolCallsDaily::ClientName),
                        )
                        .to_owned(),
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .drop_table(Table::drop().table(ToolCallsDaily::Table).to_owned())
                .await?;
            Ok(())
        }
    }

    #[derive(DeriveIden)]
    enum ToolCallsDaily {
        Table,
        Day,
        ToolName,
        ClientName,
        Calls,
        ErrorCalls,
    }
}

mod m0022_add_mode_to_skill_runs {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0022_add_mode_to_skill_runs"
        }
    }

    const TABLES: [&str; 2] = ["skill_runs", "skill_run_marks"];

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // The mark carries the mode until the session ends, then the run row keeps it.
            for table in TABLES {
                if !manager.has_column(table, "mode").await? {
                    manager
                        .alter_table(
                            Table::alter()
                                .table(Alias::new(table))
                                .add_column(
                                    ColumnDef::new(Alias::new("mode"))
                                        .string()
                                        .not_null()
                                        .default("agent"),
                                )
                                .to_owned(),
                        )
                        .await?;
                }
                if !manager.has_column(table, "handover_step").await? {
                    manager
                        .alter_table(
                            Table::alter()
                                .table(Alias::new(table))
                                .add_column(
                                    ColumnDef::new(Alias::new("handover_step"))
                                        .big_integer()
                                        .null(),
                                )
                                .to_owned(),
                        )
                        .await?;
                }
                if !manager.has_column(table, "handover_cause").await? {
                    manager
                        .alter_table(
                            Table::alter()
                                .table(Alias::new(table))
                                .add_column(
                                    ColumnDef::new(Alias::new("handover_cause")).string().null(),
                                )
                                .to_owned(),
                        )
                        .await?;
                }
            }
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            for table in TABLES {
                for column in ["handover_cause", "handover_step", "mode"] {
                    manager
                        .alter_table(
                            Table::alter()
                                .table(Alias::new(table))
                                .drop_column(Alias::new(column))
                                .to_owned(),
                        )
                        .await?;
                }
            }
            Ok(())
        }
    }
}

mod m0021_add_skill_flows {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0021_add_skill_flows"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // One row per skill that has entered the ultrafast lifecycle. Kept apart from
            // `skills` so a skill saved with the flag off never carries flow state.
            manager
                .create_table(
                    Table::create()
                        .table(SkillFlows::Table)
                        .if_not_exists()
                        .col(
                            ColumnDef::new(SkillFlows::SkillName)
                                .string()
                                .not_null()
                                .primary_key(),
                        )
                        .col(ColumnDef::new(SkillFlows::Status).string().not_null())
                        .col(ColumnDef::new(SkillFlows::StatusReason).string().null())
                        .col(
                            ColumnDef::new(SkillFlows::FlowVersion)
                                .big_integer()
                                .not_null()
                                .default(0),
                        )
                        .col(
                            ColumnDef::new(SkillFlows::Attempts)
                                .big_integer()
                                .not_null()
                                .default(0),
                        )
                        .col(
                            ColumnDef::new(SkillFlows::SiteFailures)
                                .big_integer()
                                .not_null()
                                .default(0),
                        )
                        .col(ColumnDef::new(SkillFlows::Effects).string().null())
                        .col(
                            ColumnDef::new(SkillFlows::WriteApproved)
                                .boolean()
                                .not_null()
                                .default(false),
                        )
                        .col(ColumnDef::new(SkillFlows::P50Ms).big_integer().null())
                        .col(ColumnDef::new(SkillFlows::SourceSessionId).string().null())
                        .col(ColumnDef::new(SkillFlows::VerifiedAt).big_integer().null())
                        .col(ColumnDef::new(SkillFlows::RepairedAt).big_integer().null())
                        .col(
                            ColumnDef::new(SkillFlows::UpdatedAt)
                                .big_integer()
                                .not_null(),
                        )
                        .to_owned(),
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .drop_table(
                    Table::drop()
                        .table(SkillFlows::Table)
                        .if_exists()
                        .to_owned(),
                )
                .await?;
            Ok(())
        }
    }

    #[derive(DeriveIden)]
    enum SkillFlows {
        Table,
        SkillName,
        Status,
        StatusReason,
        FlowVersion,
        Attempts,
        SiteFailures,
        Effects,
        WriteApproved,
        P50Ms,
        SourceSessionId,
        VerifiedAt,
        RepairedAt,
        UpdatedAt,
    }
}

mod m0016_add_task_summary {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0016_add_task_summary"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // Canonical, PII-scrubbed summary shown in the audit UI. Nullable: existing
            // rows and sessions that never declared one stay NULL.
            if !manager.has_column("tasks", "task_summary").await? {
                manager
                    .alter_table(
                        Table::alter()
                            .table(Alias::new("tasks"))
                            .add_column(ColumnDef::new(Alias::new("task_summary")).text())
                            .to_owned(),
                    )
                    .await?;
            }
            // Full-text search index over the summary, kept in sync by AuditLog::set_task_summary.
            // Standalone (not external-content) because tasks is keyed by a String session_id;
            // session_id is stored UNINDEXED only to map a MATCH hit back to its task.
            manager
                .get_connection()
                .execute_unprepared(
                    "CREATE VIRTUAL TABLE IF NOT EXISTS task_search USING fts5(\
                        session_id UNINDEXED, summary, tokenize = 'porter unicode61')",
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .get_connection()
                .execute_unprepared("DROP TABLE IF EXISTS task_search")
                .await?;
            if manager.has_column("tasks", "task_summary").await? {
                manager
                    .alter_table(
                        Table::alter()
                            .table(Alias::new("tasks"))
                            .drop_column(Alias::new("task_summary"))
                            .to_owned(),
                    )
                    .await?;
            }
            Ok(())
        }
    }
}

mod m0015_add_skill_run_marks {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0015_add_skill_run_marks"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .create_table(
                    Table::create()
                        .table(SkillRunMarks::Table)
                        .if_not_exists()
                        .col(
                            ColumnDef::new(SkillRunMarks::SessionId)
                                .string()
                                .not_null()
                                .primary_key(),
                        )
                        .col(ColumnDef::new(SkillRunMarks::SkillName).string().not_null())
                        .col(
                            ColumnDef::new(SkillRunMarks::CreatedAt)
                                .big_integer()
                                .not_null(),
                        )
                        .to_owned(),
                )
                .await?;
            // A session records at most one skill run, so make the session
            // lookup unique. That lets run projection insert idempotently with
            // ON CONFLICT, matching how session efficiency projects once.
            manager
                .drop_index(
                    Index::drop()
                        .name("skill_runs_session_idx")
                        .table(SkillRuns::Table)
                        .to_owned(),
                )
                .await?;
            manager
                .create_index(
                    Index::create()
                        .unique()
                        .name("skill_runs_session_idx")
                        .table(SkillRuns::Table)
                        .col(SkillRuns::SessionId)
                        .if_not_exists()
                        .to_owned(),
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .drop_index(
                    Index::drop()
                        .name("skill_runs_session_idx")
                        .table(SkillRuns::Table)
                        .to_owned(),
                )
                .await?;
            manager
                .create_index(
                    Index::create()
                        .name("skill_runs_session_idx")
                        .table(SkillRuns::Table)
                        .col(SkillRuns::SessionId)
                        .if_not_exists()
                        .to_owned(),
                )
                .await?;
            manager
                .drop_table(
                    Table::drop()
                        .table(SkillRunMarks::Table)
                        .if_exists()
                        .to_owned(),
                )
                .await?;
            Ok(())
        }
    }

    #[derive(DeriveIden)]
    enum SkillRunMarks {
        Table,
        SessionId,
        SkillName,
        CreatedAt,
    }

    #[derive(DeriveIden)]
    enum SkillRuns {
        Table,
        SessionId,
    }
}

mod m0014_add_skills_and_runs {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0014_add_skills_and_runs"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .create_table(
                    Table::create()
                        .table(Skills::Table)
                        .if_not_exists()
                        .col(
                            ColumnDef::new(Skills::Name)
                                .string()
                                .not_null()
                                .primary_key(),
                        )
                        .col(ColumnDef::new(Skills::Description).string().not_null())
                        .col(ColumnDef::new(Skills::Site).string())
                        .col(ColumnDef::new(Skills::Origin).string().not_null())
                        .col(ColumnDef::new(Skills::SourceSessionId).string())
                        .col(ColumnDef::new(Skills::Version).big_integer().not_null())
                        .col(ColumnDef::new(Skills::BodyPath).string().not_null())
                        .col(ColumnDef::new(Skills::LinkedAgentsJson).string().not_null())
                        .col(ColumnDef::new(Skills::CreatedAt).big_integer().not_null())
                        .col(ColumnDef::new(Skills::UpdatedAt).big_integer().not_null())
                        .to_owned(),
                )
                .await?;
            manager
                .create_table(
                    Table::create()
                        .table(SkillRuns::Table)
                        .if_not_exists()
                        .col(
                            ColumnDef::new(SkillRuns::Id)
                                .string()
                                .not_null()
                                .primary_key(),
                        )
                        .col(ColumnDef::new(SkillRuns::SkillName).string().not_null())
                        .col(ColumnDef::new(SkillRuns::SessionId).string().not_null())
                        .col(
                            ColumnDef::new(SkillRuns::RunNumber)
                                .big_integer()
                                .not_null(),
                        )
                        .col(ColumnDef::new(SkillRuns::AgentId).string().not_null())
                        .col(ColumnDef::new(SkillRuns::Tokens).big_integer())
                        .col(ColumnDef::new(SkillRuns::DurationMs).big_integer())
                        .col(ColumnDef::new(SkillRuns::ToolCount).big_integer())
                        .col(ColumnDef::new(SkillRuns::Clean).boolean().not_null())
                        .col(ColumnDef::new(SkillRuns::ErroredTool).string())
                        .col(
                            ColumnDef::new(SkillRuns::CreatedAt)
                                .big_integer()
                                .not_null(),
                        )
                        .to_owned(),
                )
                .await?;
            manager
                .create_index(
                    Index::create()
                        .name("skill_runs_skill_name_idx")
                        .table(SkillRuns::Table)
                        .col(SkillRuns::SkillName)
                        .if_not_exists()
                        .to_owned(),
                )
                .await?;
            manager
                .create_index(
                    Index::create()
                        .name("skill_runs_session_idx")
                        .table(SkillRuns::Table)
                        .col(SkillRuns::SessionId)
                        .if_not_exists()
                        .to_owned(),
                )
                .await?;
            manager
                .create_index(
                    Index::create()
                        .name("skill_runs_skill_run_number_idx")
                        .table(SkillRuns::Table)
                        .col(SkillRuns::SkillName)
                        .col(SkillRuns::RunNumber)
                        .if_not_exists()
                        .to_owned(),
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .drop_table(Table::drop().table(SkillRuns::Table).if_exists().to_owned())
                .await?;
            manager
                .drop_table(Table::drop().table(Skills::Table).if_exists().to_owned())
                .await?;
            Ok(())
        }
    }

    #[derive(DeriveIden)]
    enum Skills {
        Table,
        Name,
        Description,
        Site,
        Origin,
        SourceSessionId,
        Version,
        BodyPath,
        LinkedAgentsJson,
        CreatedAt,
        UpdatedAt,
    }

    #[derive(DeriveIden)]
    enum SkillRuns {
        Table,
        Id,
        SkillName,
        SessionId,
        RunNumber,
        AgentId,
        Tokens,
        DurationMs,
        ToolCount,
        Clean,
        ErroredTool,
        CreatedAt,
    }
}

mod m0012_recording_payload_files {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0012_recording_payload_files"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // Committed length of each recording's on-disk replay file. 0 for
            // existing rows, whose payload still lives in recording_payloads
            // until the background migration extracts it to a file.
            manager
                .get_connection()
                .execute_unprepared(
                    "ALTER TABLE recording_streams ADD COLUMN payload_bytes INTEGER NOT NULL DEFAULT 0",
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .get_connection()
                .execute_unprepared("ALTER TABLE recording_streams DROP COLUMN payload_bytes")
                .await?;
            Ok(())
        }
    }
}

mod m0013_add_parent_dispatch_id {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0013_add_parent_dispatch_id"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // Nullable: only primitives run inside a `run`/`execute` script carry a parent.
            if !manager
                .has_column("tool_dispatches", "parent_dispatch_id")
                .await?
            {
                manager
                    .alter_table(
                        Table::alter()
                            .table(Alias::new("tool_dispatches"))
                            .add_column(ColumnDef::new(Alias::new("parent_dispatch_id")).string())
                            .to_owned(),
                    )
                    .await?;
            }
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            if manager
                .has_column("tool_dispatches", "parent_dispatch_id")
                .await?
            {
                manager
                    .alter_table(
                        Table::alter()
                            .table(Alias::new("tool_dispatches"))
                            .drop_column(Alias::new("parent_dispatch_id"))
                            .to_owned(),
                    )
                    .await?;
            }
            Ok(())
        }
    }
}

mod m0009_rebase_screenshot_baseline {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0009_rebase_screenshot_baseline"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // These formula versions and token baselines are frozen migration values, not
            // mutable runtime constants. The cap mirrors the projection's saturating multiply.
            manager
                .get_connection()
                .execute_unprepared(
                    r#"
                    UPDATE session_efficiency_stats SET
                        screenshot_baseline_token_estimate = CASE
                            WHEN dispatch_count <= 0 THEN 0
                            WHEN dispatch_count > 3074457345618258 THEN 9223372036854775807
                            ELSE dispatch_count * 3000
                        END,
                        efficiency_estimator_version = 2
                    WHERE efficiency_estimator_version = 1
                    "#,
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .get_connection()
                .execute_unprepared(
                    r#"
                    UPDATE session_efficiency_stats SET
                        screenshot_baseline_token_estimate = CASE
                            WHEN dispatch_count <= 0 THEN 0
                            WHEN dispatch_count > 6004799503160661 THEN 9223372036854775807
                            ELSE dispatch_count * 1536
                        END,
                        efficiency_estimator_version = 1
                    WHERE efficiency_estimator_version = 2
                    "#,
                )
                .await?;
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use sea_orm_migration::sea_orm::{
            ConnectionTrait, Database as SeaDatabase, DbBackend, Statement,
        };

        struct PreviousMigrator;

        #[async_trait::async_trait]
        impl MigratorTrait for PreviousMigrator {
            fn migrations() -> Vec<Box<dyn MigrationTrait>> {
                super::super::Migrator::migrations()
                    .into_iter()
                    .take(8)
                    .collect()
            }
        }

        async fn insert_projection(
            connection: &sea_orm_migration::sea_orm::DatabaseConnection,
            session_id: &str,
            dispatch_count: i64,
            screenshot_tokens: i64,
            version: i64,
        ) -> Result<(), DbErr> {
            connection
                .execute_unprepared(&format!(
                    "INSERT INTO session_efficiency_stats (session_id, ended_at, dispatch_count, active_duration_ms, tool_input_token_estimate, tool_output_token_estimate, screenshot_baseline_token_estimate, efficiency_estimator_version, computed_at) VALUES ('{session_id}', 1, {dispatch_count}, 1, 1, 1, {screenshot_tokens}, {version}, 1)"
                ))
                .await?;
            Ok(())
        }

        async fn projection(
            connection: &sea_orm_migration::sea_orm::DatabaseConnection,
            session_id: &str,
        ) -> Result<(i64, i64), DbErr> {
            let row = connection
                .query_one(Statement::from_string(
                    DbBackend::Sqlite,
                    format!(
                        "SELECT screenshot_baseline_token_estimate, efficiency_estimator_version FROM session_efficiency_stats WHERE session_id = '{session_id}'"
                    ),
                ))
                .await?
                .ok_or_else(|| DbErr::RecordNotFound(session_id.to_owned()))?;
            Ok((
                row.try_get("", "screenshot_baseline_token_estimate")?,
                row.try_get("", "efficiency_estimator_version")?,
            ))
        }

        #[tokio::test]
        async fn backfill_rebases_only_v1_projections_and_saturates() -> anyhow::Result<()> {
            let connection = SeaDatabase::connect("sqlite::memory:").await?;
            PreviousMigrator::up(&connection, None).await?;
            insert_projection(&connection, "v1", 2, 3_072, 1).await?;
            insert_projection(&connection, "v2", 2, 6_000, 2).await?;
            insert_projection(&connection, "saturated", i64::MAX, i64::MAX, 1).await?;

            super::super::Migrator::up(&connection, None).await?;

            assert_eq!(projection(&connection, "v1").await?, (6_000, 2));
            assert_eq!(projection(&connection, "v2").await?, (6_000, 2));
            assert_eq!(projection(&connection, "saturated").await?, (i64::MAX, 2));
            Ok(())
        }
    }
}

mod m0010_sum_session_efficiency_durations {
    use super::*;
    use sea_orm_migration::sea_orm::{DbBackend, Statement};
    use std::collections::BTreeMap;

    const SOURCE_EFFICIENCY_ESTIMATOR_VERSION: i64 = 2;
    const EFFICIENCY_ESTIMATOR_VERSION: i64 = 3;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0010_sum_session_efficiency_durations"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            let connection = manager.get_connection();
            let source_rows = connection
                .query_all(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    r#"
                    SELECT stats.session_id, dispatch.duration_ms
                    FROM session_efficiency_stats AS stats
                    JOIN tool_dispatches AS dispatch
                        ON dispatch.session_id = stats.session_id
                        AND dispatch.created_at <= stats.ended_at
                    WHERE stats.efficiency_estimator_version = ?
                        AND stats.dispatch_count = (
                            SELECT COUNT(*)
                            FROM tool_dispatches AS retained
                            WHERE retained.session_id = stats.session_id
                                AND retained.created_at <= stats.ended_at
                        )
                    "#,
                    [SOURCE_EFFICIENCY_ESTIMATOR_VERSION.into()],
                ))
                .await?;
            let mut duration_sums = BTreeMap::<String, i64>::new();
            for row in source_rows {
                let session_id = row.try_get("", "session_id")?;
                let duration_ms = row
                    .try_get::<Option<i64>>("", "duration_ms")?
                    .unwrap_or_default()
                    .max(0);
                let sum = duration_sums.entry(session_id).or_default();
                *sum = sum.saturating_add(duration_ms);
            }

            // Retention can remove a v2 source, and session IDs can be reused after it ends.
            // Reproject only when the complete dispatch set from the original session remains.
            for (session_id, active_duration_ms) in duration_sums {
                connection
                    .execute(Statement::from_sql_and_values(
                        DbBackend::Sqlite,
                        "UPDATE session_efficiency_stats SET active_duration_ms = ?, efficiency_estimator_version = ? WHERE session_id = ? AND efficiency_estimator_version = ?",
                        [
                            active_duration_ms.into(),
                            EFFICIENCY_ESTIMATOR_VERSION.into(),
                            session_id.into(),
                            SOURCE_EFFICIENCY_ESTIMATOR_VERSION.into(),
                        ],
                    ))
                    .await?;
            }
            Ok(())
        }

        async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
            // Audit retention makes the original wall-clock span irrecoverable.
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use sea_orm_migration::sea_orm::{
            ConnectionTrait, Database as SeaDatabase, DbBackend, Statement,
        };

        #[tokio::test]
        async fn upgrade_rewrites_v2_spans_as_saturating_duration_sums() -> anyhow::Result<()> {
            let connection = SeaDatabase::connect("sqlite::memory:").await?;
            super::super::Migrator::up(&connection, Some(8)).await?;
            for statement in [
                "INSERT INTO session_efficiency_stats VALUES ('gap', 10, 2, 100, 0, 0, 0, 1, 0)",
                "INSERT INTO session_efficiency_stats VALUES ('overlap', 10, 2, 700, 0, 0, 0, 1, 0)",
                "INSERT INTO session_efficiency_stats VALUES ('partial', 10, 2, 300, 0, 0, 0, 1, 0)",
                "INSERT INTO session_efficiency_stats VALUES ('precise', 10, 2, 1, 0, 0, 0, 1, 0)",
                "INSERT INTO session_efficiency_stats VALUES ('retained', 10, 1, 250, 0, 0, 0, 1, 0)",
                "INSERT INTO session_efficiency_stats VALUES ('reused', 10, 2, 600, 0, 0, 0, 1, 0)",
                "INSERT INTO session_efficiency_stats VALUES ('saturated', 10, 2, 1, 0, 0, 0, 1, 0)",
                "INSERT INTO tool_dispatches (created_at, agent_id, slug, agent_label, session_id, tool_name, duration_ms, has_screenshot) VALUES (0, 'agent', 'agent', 'Agent', 'gap', 'navigate', NULL, 0), (1, 'agent', 'agent', 'Agent', 'gap', 'click', -10, 0)",
                "INSERT INTO tool_dispatches (created_at, agent_id, slug, agent_label, session_id, tool_name, duration_ms, has_screenshot) VALUES (0, 'agent', 'agent', 'Agent', 'overlap', 'navigate', 500, 0), (1, 'agent', 'agent', 'Agent', 'overlap', 'click', 400, 0)",
                "INSERT INTO tool_dispatches (created_at, agent_id, slug, agent_label, session_id, tool_name, duration_ms, has_screenshot) VALUES (0, 'agent', 'agent', 'Agent', 'partial', 'navigate', 10, 0)",
                "INSERT INTO tool_dispatches (created_at, agent_id, slug, agent_label, session_id, tool_name, duration_ms, has_screenshot) VALUES (0, 'agent', 'agent', 'Agent', 'precise', 'navigate', 9007199254740992, 0), (1, 'agent', 'agent', 'Agent', 'precise', 'click', 1, 0)",
                "INSERT INTO tool_dispatches (created_at, agent_id, slug, agent_label, session_id, tool_name, duration_ms, has_screenshot) VALUES (20, 'agent', 'agent', 'Agent', 'reused', 'navigate', 10, 0), (21, 'agent', 'agent', 'Agent', 'reused', 'click', 20, 0)",
                "INSERT INTO tool_dispatches (created_at, agent_id, slug, agent_label, session_id, tool_name, duration_ms, has_screenshot) VALUES (0, 'agent', 'agent', 'Agent', 'saturated', 'navigate', 9223372036854775807, 0), (1, 'agent', 'agent', 'Agent', 'saturated', 'click', 1, 0)",
            ] {
                connection.execute_unprepared(statement).await?;
            }
            super::super::Migrator::up(&connection, None).await?;
            let rows = connection
                .query_all(Statement::from_string(
                    DbBackend::Sqlite,
                    "SELECT session_id, active_duration_ms, efficiency_estimator_version FROM session_efficiency_stats ORDER BY session_id",
                ))
                .await?;
            assert_eq!(
                rows.into_iter()
                    .map(|row| Ok((
                        row.try_get::<String>("", "session_id")?,
                        row.try_get::<i64>("", "active_duration_ms")?,
                        row.try_get::<i64>("", "efficiency_estimator_version")?,
                    )))
                    .collect::<Result<Vec<_>, DbErr>>()?,
                [
                    ("gap".to_owned(), 0, 3),
                    ("overlap".to_owned(), 900, 3),
                    ("partial".to_owned(), 300, 2),
                    ("precise".to_owned(), 9_007_199_254_740_993, 3),
                    ("retained".to_owned(), 250, 2),
                    ("reused".to_owned(), 600, 2),
                    ("saturated".to_owned(), i64::MAX, 3)
                ]
            );
            Ok(())
        }
    }
}

mod m0011_use_session_durations_for_efficiency {
    use super::*;
    use sea_orm_migration::sea_orm::{DbBackend, Statement};

    const SOURCE_EFFICIENCY_ESTIMATOR_VERSION: i64 = 3;
    const EFFICIENCY_ESTIMATOR_VERSION: i64 = 4;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0011_use_session_durations_for_efficiency"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // Retained projections can outlive tasks, and session IDs can be reused. The end
            // timestamp and dispatch count identify the task materialized from the same audit rows.
            manager
                .get_connection()
                .execute(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    r#"
                    UPDATE session_efficiency_stats
                    SET active_duration_ms = MAX((
                            SELECT task.duration_ms
                            FROM tasks AS task
                            WHERE task.session_id = session_efficiency_stats.session_id
                                AND task.ended_at = session_efficiency_stats.ended_at
                                AND task.dispatch_count = session_efficiency_stats.dispatch_count
                        ), 0),
                        efficiency_estimator_version = ?
                    WHERE efficiency_estimator_version = ?
                        AND EXISTS (
                            SELECT 1
                            FROM tasks AS task
                            WHERE task.session_id = session_efficiency_stats.session_id
                                AND task.ended_at = session_efficiency_stats.ended_at
                                AND task.dispatch_count = session_efficiency_stats.dispatch_count
                        )
                    "#,
                    [
                        EFFICIENCY_ESTIMATOR_VERSION.into(),
                        SOURCE_EFFICIENCY_ESTIMATOR_VERSION.into(),
                    ],
                ))
                .await?;
            Ok(())
        }

        async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
            // Retained audit history cannot reconstruct the old summed-tool duration.
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use sea_orm_migration::sea_orm::{
            ConnectionTrait, Database as SeaDatabase, DatabaseConnection, DbBackend, Statement,
        };

        async fn insert_projection(
            connection: &DatabaseConnection,
            session_id: &str,
            ended_at: i64,
            dispatch_count: i64,
        ) -> Result<(), DbErr> {
            connection
                .execute_unprepared(&format!(
                    "INSERT INTO session_efficiency_stats VALUES ('{session_id}', {ended_at}, {dispatch_count}, 900, 0, 0, 0, 3, 0)"
                ))
                .await?;
            Ok(())
        }

        async fn insert_task(
            connection: &DatabaseConnection,
            session_id: &str,
            ended_at: i64,
            dispatch_count: i64,
            duration_ms: i64,
        ) -> Result<(), DbErr> {
            connection
                .execute_unprepared(&format!(
                    "INSERT INTO tasks (session_id, agent_id, slug, agent_label, title, started_at, ended_at, duration_ms, dispatch_count, tool_sequence_json, status, error_count, cursor_id, has_screenshots, updated_at) VALUES ('{session_id}', 'agent', 'agent', 'Agent', 'Session', 0, {ended_at}, {duration_ms}, {dispatch_count}, '[]', 'done', 0, 0, 0, 0)"
                ))
                .await?;
            Ok(())
        }

        async fn projection(
            connection: &DatabaseConnection,
            session_id: &str,
        ) -> Result<(i64, i64), DbErr> {
            let row = connection
                .query_one(Statement::from_string(
                    DbBackend::Sqlite,
                    format!(
                        "SELECT active_duration_ms, efficiency_estimator_version FROM session_efficiency_stats WHERE session_id = '{session_id}'"
                    ),
                ))
                .await?
                .ok_or_else(|| DbErr::RecordNotFound(session_id.to_owned()))?;
            Ok((
                row.try_get("", "active_duration_ms")?,
                row.try_get("", "efficiency_estimator_version")?,
            ))
        }

        #[tokio::test]
        async fn upgrade_uses_only_matching_task_durations() -> anyhow::Result<()> {
            let connection = SeaDatabase::connect("sqlite::memory:").await?;
            super::super::Migrator::up(&connection, Some(10)).await?;

            insert_projection(&connection, "matching", 10, 2).await?;
            insert_task(&connection, "matching", 10, 2, 1_234).await?;

            insert_projection(&connection, "negative", 20, 1).await?;
            insert_task(&connection, "negative", 20, 1, -5).await?;

            insert_projection(&connection, "end-mismatch", 30, 1).await?;
            insert_task(&connection, "end-mismatch", 31, 1, 300).await?;

            insert_projection(&connection, "count-mismatch", 40, 2).await?;
            insert_task(&connection, "count-mismatch", 40, 1, 400).await?;

            insert_projection(&connection, "absent-task", 50, 1).await?;

            // Apply only m0011 (the next pending after the 10 above); a later migration that
            // also re-points these projections would otherwise run under `None` and bump them on.
            super::super::Migrator::up(&connection, Some(1)).await?;

            assert_eq!(projection(&connection, "matching").await?, (1_234, 4));
            assert_eq!(projection(&connection, "negative").await?, (0, 4));
            assert_eq!(projection(&connection, "end-mismatch").await?, (900, 3));
            assert_eq!(projection(&connection, "count-mismatch").await?, (900, 3));
            assert_eq!(projection(&connection, "absent-task").await?, (900, 3));
            Ok(())
        }
    }
}

mod m0008_add_task_token_estimates {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0008_add_task_token_estimates"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // Zero/false defaults preserve existing rows; the backfill below refines them.
            for column in ["tool_input_token_estimate", "tool_output_token_estimate"] {
                if !manager.has_column("tasks", column).await? {
                    manager
                        .alter_table(
                            Table::alter()
                                .table(Alias::new("tasks"))
                                .add_column(
                                    ColumnDef::new(Alias::new(column))
                                        .big_integer()
                                        .not_null()
                                        .default(0),
                                )
                                .to_owned(),
                        )
                        .await?;
                }
            }
            if !manager.has_column("tasks", "tokens_measured").await? {
                manager
                    .alter_table(
                        Table::alter()
                            .table(Alias::new("tasks"))
                            .add_column(
                                ColumnDef::new(Alias::new("tokens_measured"))
                                    .boolean()
                                    .not_null()
                                    .default(false),
                            )
                            .to_owned(),
                    )
                    .await?;
            }
            // Backfill the materialized per-session totals from the source dispatches. `tokens_measured`
            // mirrors the efficiency projection's eligibility: a session counts only when it has
            // dispatches and every one carries token-estimator v1 (0 is legacy/unmeasured). The version
            // literal is the value frozen at this migration, not a runtime constant.
            manager
                .get_connection()
                .execute_unprepared(
                    r#"
                    UPDATE tasks SET
                        tool_input_token_estimate = COALESCE((
                            SELECT SUM(MAX(d.tool_input_token_estimate, 0))
                            FROM tool_dispatches d
                            WHERE d.session_id = tasks.session_id
                        ), 0),
                        tool_output_token_estimate = COALESCE((
                            SELECT SUM(MAX(d.tool_output_token_estimate, 0))
                            FROM tool_dispatches d
                            WHERE d.session_id = tasks.session_id
                        ), 0),
                        tokens_measured = CASE
                            WHEN EXISTS (
                                SELECT 1 FROM tool_dispatches d
                                WHERE d.session_id = tasks.session_id
                            )
                            AND NOT EXISTS (
                                SELECT 1 FROM tool_dispatches d
                                WHERE d.session_id = tasks.session_id
                                  AND d.token_estimator_version != 1
                            )
                            THEN 1 ELSE 0 END
                    "#,
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            for column in [
                "tokens_measured",
                "tool_output_token_estimate",
                "tool_input_token_estimate",
            ] {
                if manager.has_column("tasks", column).await? {
                    manager
                        .alter_table(
                            Table::alter()
                                .table(Alias::new("tasks"))
                                .drop_column(Alias::new(column))
                                .to_owned(),
                        )
                        .await?;
                }
            }
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use sea_orm_migration::sea_orm::{
            ConnectionTrait, Database as SeaDatabase, DatabaseConnection, DbBackend, Statement,
        };

        struct PreviousMigrator;

        #[async_trait::async_trait]
        impl MigratorTrait for PreviousMigrator {
            fn migrations() -> Vec<Box<dyn MigrationTrait>> {
                vec![
                    Box::new(super::super::m0001_baseline::Migration),
                    Box::new(super::super::m0002_add_recordings_and_claims::Migration),
                    Box::new(super::super::m0003_document_recordings_and_tab_ownership::Migration),
                    Box::new(super::super::m0004_atomic_recording_payloads::Migration),
                    Box::new(super::super::m0005_reclassify_task_status::Migration),
                    Box::new(super::super::m0006_add_tool_token_estimates::Migration),
                    Box::new(super::super::m0007_add_session_efficiency_stats::Migration),
                ]
            }
        }

        async fn insert_dispatch(
            conn: &DatabaseConnection,
            session_id: &str,
            input_tokens: i64,
            output_tokens: i64,
            version: i64,
        ) -> Result<(), DbErr> {
            conn.execute_unprepared(&format!(
                "INSERT INTO tool_dispatches (created_at, agent_id, slug, agent_label, session_id, tool_name, has_screenshot, tool_input_token_estimate, tool_output_token_estimate, token_estimator_version) VALUES (0, 'agent', 'agent', 'Agent', '{session_id}', 'navigate', 0, {input_tokens}, {output_tokens}, {version})"
            ))
            .await?;
            Ok(())
        }

        async fn insert_task(
            conn: &DatabaseConnection,
            session_id: &str,
            dispatch_count: i64,
        ) -> Result<(), DbErr> {
            conn.execute_unprepared(&format!(
                "INSERT INTO tasks (session_id, agent_id, slug, agent_label, title, started_at, duration_ms, dispatch_count, tool_sequence_json, status, error_count, cursor_id, has_screenshots, updated_at) VALUES ('{session_id}', 'agent', 'agent', 'Agent', 'Session', 0, 0, {dispatch_count}, '[]', 'done', 0, 0, 0, 0)"
            ))
            .await?;
            Ok(())
        }

        async fn token_row(
            conn: &DatabaseConnection,
            session_id: &str,
        ) -> Result<(i64, i64, bool), DbErr> {
            let row = conn
                .query_one(Statement::from_string(
                    DbBackend::Sqlite,
                    format!(
                        "SELECT tool_input_token_estimate, tool_output_token_estimate, tokens_measured FROM tasks WHERE session_id = '{session_id}'"
                    ),
                ))
                .await?
                .ok_or_else(|| DbErr::RecordNotFound(session_id.to_string()))?;
            Ok((
                row.try_get("", "tool_input_token_estimate")?,
                row.try_get("", "tool_output_token_estimate")?,
                row.try_get("", "tokens_measured")?,
            ))
        }

        #[tokio::test]
        async fn backfill_sums_tokens_and_marks_only_all_v1_sessions() -> anyhow::Result<()> {
            let conn = SeaDatabase::connect("sqlite::memory:").await?;
            PreviousMigrator::up(&conn, None).await?;

            insert_task(&conn, "measured", 2).await?;
            insert_dispatch(&conn, "measured", 10, 100, 1).await?;
            insert_dispatch(&conn, "measured", 20, 200, 1).await?;

            insert_task(&conn, "legacy", 1).await?;
            insert_dispatch(&conn, "legacy", 0, 0, 0).await?;

            // One legacy dispatch taints the session, but the sums still count every dispatch.
            insert_task(&conn, "mixed", 2).await?;
            insert_dispatch(&conn, "mixed", 5, 5, 1).await?;
            insert_dispatch(&conn, "mixed", 5, 5, 0).await?;

            insert_task(&conn, "empty", 0).await?;

            super::super::Migrator::up(&conn, None).await?;

            assert_eq!(token_row(&conn, "measured").await?, (30, 300, true));
            assert_eq!(token_row(&conn, "legacy").await?, (0, 0, false));
            assert_eq!(token_row(&conn, "mixed").await?, (10, 10, false));
            assert_eq!(token_row(&conn, "empty").await?, (0, 0, false));
            Ok(())
        }
    }
}

mod m0007_add_session_efficiency_stats {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0007_add_session_efficiency_stats"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .create_table(
                    Table::create()
                        .table(SessionEfficiencyStats::Table)
                        .if_not_exists()
                        .col(
                            ColumnDef::new(SessionEfficiencyStats::SessionId)
                                .string()
                                .not_null()
                                .primary_key(),
                        )
                        .col(
                            ColumnDef::new(SessionEfficiencyStats::EndedAt)
                                .big_integer()
                                .not_null(),
                        )
                        .col(
                            ColumnDef::new(SessionEfficiencyStats::DispatchCount)
                                .big_integer()
                                .not_null(),
                        )
                        .col(
                            ColumnDef::new(SessionEfficiencyStats::ActiveDurationMs)
                                .big_integer()
                                .not_null(),
                        )
                        .col(
                            ColumnDef::new(SessionEfficiencyStats::ToolInputTokenEstimate)
                                .big_integer()
                                .not_null(),
                        )
                        .col(
                            ColumnDef::new(SessionEfficiencyStats::ToolOutputTokenEstimate)
                                .big_integer()
                                .not_null(),
                        )
                        .col(
                            ColumnDef::new(SessionEfficiencyStats::ScreenshotBaselineTokenEstimate)
                                .big_integer()
                                .not_null(),
                        )
                        .col(
                            ColumnDef::new(SessionEfficiencyStats::EfficiencyEstimatorVersion)
                                .big_integer()
                                .not_null(),
                        )
                        .col(
                            ColumnDef::new(SessionEfficiencyStats::ComputedAt)
                                .big_integer()
                                .not_null(),
                        )
                        .to_owned(),
                )
                .await?;
            manager
                .create_index(
                    Index::create()
                        .name("session_efficiency_stats_ended_at_idx")
                        .table(SessionEfficiencyStats::Table)
                        .col(SessionEfficiencyStats::EndedAt)
                        .if_not_exists()
                        .to_owned(),
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .drop_table(
                    Table::drop()
                        .table(SessionEfficiencyStats::Table)
                        .if_exists()
                        .to_owned(),
                )
                .await?;
            Ok(())
        }
    }

    #[derive(DeriveIden)]
    enum SessionEfficiencyStats {
        Table,
        SessionId,
        EndedAt,
        DispatchCount,
        ActiveDurationMs,
        ToolInputTokenEstimate,
        ToolOutputTokenEstimate,
        ScreenshotBaselineTokenEstimate,
        EfficiencyEstimatorVersion,
        ComputedAt,
    }
}

mod m0006_add_tool_token_estimates {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0006_add_tool_token_estimates"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // Zero defaults preserve existing rows while reserving version 0 for unmeasured data.
            for column in [
                "tool_input_token_estimate",
                "tool_output_token_estimate",
                "token_estimator_version",
            ] {
                if !manager.has_column("tool_dispatches", column).await? {
                    manager
                        .alter_table(
                            Table::alter()
                                .table(Alias::new("tool_dispatches"))
                                .add_column(
                                    ColumnDef::new(Alias::new(column))
                                        .big_integer()
                                        .not_null()
                                        .default(0),
                                )
                                .to_owned(),
                        )
                        .await?;
                }
            }
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            for column in [
                "token_estimator_version",
                "tool_output_token_estimate",
                "tool_input_token_estimate",
            ] {
                if manager.has_column("tool_dispatches", column).await? {
                    manager
                        .alter_table(
                            Table::alter()
                                .table(Alias::new("tool_dispatches"))
                                .drop_column(Alias::new(column))
                                .to_owned(),
                        )
                        .await?;
                }
            }
            Ok(())
        }
    }
}

mod m0005_reclassify_task_status {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0005_reclassify_task_status"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // Task status is a persisted projection, so completed rows must be reclassified when
            // its semantics change instead of waiting for another dispatch that will never arrive.
            manager
                .get_connection()
                .execute_unprepared(
                    r#"
                    WITH first_ends AS (
                        SELECT session_id, kind
                        FROM (
                            SELECT
                                session_id,
                                kind,
                                ROW_NUMBER() OVER (
                                    PARTITION BY session_id
                                    ORDER BY id ASC
                                ) AS position
                            FROM agent_session_ends
                        )
                        WHERE position = 1
                    ),
                    dispatch_tails AS (
                        SELECT
                            session_id,
                            COUNT(*) AS dispatch_count,
                            SUM(
                                CASE WHEN json_valid(result_meta) THEN
                                    CASE WHEN
                                        json_extract(result_meta, '$.isError') = 1
                                        AND COALESCE(
                                            json_extract(result_meta, '$.cancelled'),
                                            0
                                        ) != 1
                                    THEN 1 ELSE 0 END
                                ELSE 0 END
                            ) AS error_count
                        FROM (
                            SELECT
                                session_id,
                                result_meta,
                                ROW_NUMBER() OVER (
                                    PARTITION BY session_id
                                    ORDER BY id DESC
                                ) AS position
                            FROM tool_dispatches
                        )
                        WHERE position <= 3
                        GROUP BY session_id
                    )
                    UPDATE tasks
                    SET status = CASE
                        WHEN NOT EXISTS (
                            SELECT 1 FROM first_ends
                            WHERE first_ends.session_id = tasks.session_id
                        ) THEN 'live'
                        WHEN (
                            SELECT kind FROM first_ends
                            WHERE first_ends.session_id = tasks.session_id
                        ) = 'cancelled' THEN 'cancelled'
                        WHEN dispatch_count = 0 AND (
                            SELECT kind FROM first_ends
                            WHERE first_ends.session_id = tasks.session_id
                        ) = 'errored' THEN 'failed'
                        WHEN dispatch_count = 0 AND (
                            SELECT kind FROM first_ends
                            WHERE first_ends.session_id = tasks.session_id
                        ) = 'closed' THEN 'done'
                        WHEN (
                            SELECT kind FROM first_ends
                            WHERE first_ends.session_id = tasks.session_id
                        ) IN ('closed', 'errored') AND EXISTS (
                            SELECT 1 FROM dispatch_tails
                            WHERE dispatch_tails.session_id = tasks.session_id
                                AND dispatch_tails.dispatch_count = 3
                                AND dispatch_tails.error_count = 3
                        ) THEN 'failed'
                        WHEN (
                            SELECT kind FROM first_ends
                            WHERE first_ends.session_id = tasks.session_id
                        ) IN ('closed', 'errored') THEN 'done'
                        ELSE 'live'
                    END
                    "#,
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .get_connection()
                .execute_unprepared(
                    r#"
                    WITH first_ends AS (
                        SELECT session_id, kind
                        FROM (
                            SELECT
                                session_id,
                                kind,
                                ROW_NUMBER() OVER (
                                    PARTITION BY session_id
                                    ORDER BY id ASC
                                ) AS position
                            FROM agent_session_ends
                        )
                        WHERE position = 1
                    )
                    UPDATE tasks
                    SET status = CASE
                        WHEN (
                            SELECT kind FROM first_ends
                            WHERE first_ends.session_id = tasks.session_id
                        ) = 'cancelled' THEN 'cancelled'
                        WHEN (
                            SELECT kind FROM first_ends
                            WHERE first_ends.session_id = tasks.session_id
                        ) = 'errored' THEN 'failed'
                        WHEN (
                            SELECT kind FROM first_ends
                            WHERE first_ends.session_id = tasks.session_id
                        ) = 'closed' AND error_count = 0 THEN 'done'
                        WHEN error_count > 0 THEN 'failed'
                        ELSE 'live'
                    END
                    "#,
                )
                .await?;
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use sea_orm_migration::sea_orm::{
            ConnectionTrait, Database as SeaDatabase, DatabaseConnection, DbBackend, Statement,
        };

        struct PreviousMigrator;

        #[async_trait::async_trait]
        impl MigratorTrait for PreviousMigrator {
            fn migrations() -> Vec<Box<dyn MigrationTrait>> {
                vec![
                    Box::new(super::super::m0001_baseline::Migration),
                    Box::new(super::super::m0002_add_recordings_and_claims::Migration),
                    Box::new(super::super::m0003_document_recordings_and_tab_ownership::Migration),
                    Box::new(super::super::m0004_atomic_recording_payloads::Migration),
                ]
            }
        }

        async fn insert_legacy_task(
            connection: &DatabaseConnection,
            session_id: &str,
            results: &[bool],
            end_kind: Option<&str>,
        ) -> Result<(), DbErr> {
            for (index, is_error) in results.iter().enumerate() {
                let result_meta = format!(
                    r#"{{"isError":{},"cancelled":false}}"#,
                    if *is_error { "true" } else { "false" }
                );
                connection
                    .execute_unprepared(&format!(
                        "INSERT INTO tool_dispatches (created_at, agent_id, slug, agent_label, session_id, tool_name, result_meta, has_screenshot) VALUES ({index}, 'agent', 'agent', 'Agent', '{session_id}', 'navigate', '{result_meta}', 0)"
                    ))
                    .await?;
            }
            if let Some(kind) = end_kind {
                connection
                    .execute_unprepared(&format!(
                        "INSERT INTO agent_session_ends (created_at, session_id, kind) VALUES (100, '{session_id}', '{kind}')"
                    ))
                    .await?;
            }
            let error_count = results.iter().filter(|is_error| **is_error).count();
            let old_status = match end_kind {
                Some("cancelled") => "cancelled",
                Some("errored") => "failed",
                Some("closed") if error_count == 0 => "done",
                _ if error_count > 0 => "failed",
                _ => "live",
            };
            let ended_at = end_kind.map_or_else(|| "NULL".to_string(), |_| "100".to_string());
            connection
                .execute_unprepared(&format!(
                    "INSERT INTO tasks (session_id, agent_id, slug, agent_label, title, started_at, ended_at, duration_ms, dispatch_count, tool_sequence_json, status, error_count, cursor_id, has_screenshots, updated_at) VALUES ('{session_id}', 'agent', 'agent', 'Agent', 'Session', 0, {ended_at}, 100, {}, '[]', '{old_status}', {error_count}, {}, 0, 100)",
                    results.len(),
                    results.len()
                ))
                .await?;
            Ok(())
        }

        async fn status_of(
            connection: &DatabaseConnection,
            session_id: &str,
        ) -> Result<String, DbErr> {
            connection
                .query_one(Statement::from_string(
                    DbBackend::Sqlite,
                    format!("SELECT status FROM tasks WHERE session_id = '{session_id}'"),
                ))
                .await?
                .ok_or_else(|| DbErr::RecordNotFound(session_id.to_string()))?
                .try_get("", "status")
        }

        #[tokio::test]
        async fn upgrade_reclassifies_existing_task_statuses() -> anyhow::Result<()> {
            let connection = SeaDatabase::connect("sqlite::memory:").await?;
            PreviousMigrator::up(&connection, None).await?;
            for (session_id, results, end_kind) in [
                ("recovered", vec![true, false], Some("errored")),
                ("two-errors", vec![false, true, true], Some("closed")),
                (
                    "three-errors",
                    vec![false, true, true, true],
                    Some("closed"),
                ),
                ("active", vec![true, true, true], None),
                ("empty-closed", vec![], Some("closed")),
                ("empty-errored", vec![], Some("errored")),
                ("cancelled", vec![true, true, true], Some("cancelled")),
            ] {
                insert_legacy_task(&connection, session_id, &results, end_kind).await?;
            }

            assert_eq!(status_of(&connection, "recovered").await?, "failed");
            assert_eq!(status_of(&connection, "two-errors").await?, "failed");
            assert_eq!(status_of(&connection, "active").await?, "failed");

            super::super::Migrator::up(&connection, None).await?;

            for (session_id, status) in [
                ("recovered", "done"),
                ("two-errors", "done"),
                ("three-errors", "failed"),
                ("active", "live"),
                ("empty-closed", "done"),
                ("empty-errored", "failed"),
                ("cancelled", "cancelled"),
            ] {
                assert_eq!(status_of(&connection, session_id).await?, status);
            }
            Ok(())
        }
    }
}

mod m0003_document_recordings_and_tab_ownership {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0003_document_recordings_and_tab_ownership"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            let connection = manager.get_connection();
            for statement in [
                "CREATE TABLE IF NOT EXISTS session_tabs (id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL, session_id TEXT NOT NULL, agent_id TEXT NOT NULL, tab_id INTEGER NOT NULL, opened_target_id TEXT, claimed_at INTEGER NOT NULL, released_at INTEGER)",
                "CREATE INDEX IF NOT EXISTS session_tabs_session_idx ON session_tabs(session_id, claimed_at)",
                "CREATE INDEX IF NOT EXISTS session_tabs_tab_window_idx ON session_tabs(tab_id, claimed_at, released_at)",
                "CREATE UNIQUE INDEX IF NOT EXISTS session_tabs_one_live_owner_idx ON session_tabs(tab_id) WHERE released_at IS NULL",
                "CREATE TABLE IF NOT EXISTS recording_streams (document_id TEXT PRIMARY KEY NOT NULL, tab_id INTEGER NOT NULL, target_id TEXT, first_event_at INTEGER NOT NULL, last_event_at INTEGER NOT NULL, size_bytes INTEGER NOT NULL, event_count INTEGER NOT NULL, has_gap INTEGER NOT NULL DEFAULT 0)",
                "CREATE INDEX IF NOT EXISTS recording_streams_tab_time_idx ON recording_streams(tab_id, first_event_at, last_event_at)",
                "CREATE INDEX IF NOT EXISTS recording_streams_retention_idx ON recording_streams(last_event_at)",
                "CREATE TABLE IF NOT EXISTS recording_batches (document_id TEXT NOT NULL REFERENCES recording_streams(document_id) ON DELETE CASCADE, batch_id TEXT NOT NULL, accepted_at INTEGER NOT NULL, PRIMARY KEY(document_id, batch_id))",
            ] {
                connection.execute_unprepared(statement).await?;
            }
            if !manager.has_column("tool_dispatches", "tab_id").await? {
                manager
                    .alter_table(
                        Table::alter()
                            .table(Alias::new("tool_dispatches"))
                            .add_column(ColumnDef::new(Alias::new("tab_id")).big_integer())
                            .to_owned(),
                    )
                    .await?;
            }
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            for table in ["recording_batches", "recording_streams", "session_tabs"] {
                manager
                    .drop_table(
                        Table::drop()
                            .table(Alias::new(table))
                            .if_exists()
                            .to_owned(),
                    )
                    .await?;
            }
            Ok(())
        }
    }
}

mod m0004_atomic_recording_payloads {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0004_atomic_recording_payloads"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .get_connection()
                .execute_unprepared(
                    "CREATE TABLE IF NOT EXISTS recording_payloads (document_id TEXT PRIMARY KEY NOT NULL REFERENCES recording_streams(document_id) ON DELETE CASCADE, events_ndjson TEXT NOT NULL)",
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .drop_table(
                    Table::drop()
                        .table(Alias::new("recording_payloads"))
                        .if_exists()
                        .to_owned(),
                )
                .await?;
            Ok(())
        }
    }
}

mod m0002_add_recordings_and_claims {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0002_add_recordings_and_claims"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .create_table(
                    Table::create()
                        .table(TabRecordings::Table)
                        .if_not_exists()
                        .col(
                            ColumnDef::new(TabRecordings::TargetId)
                                .string()
                                .not_null()
                                .primary_key(),
                        )
                        .col(
                            ColumnDef::new(TabRecordings::TabId)
                                .big_integer()
                                .not_null(),
                        )
                        .col(
                            ColumnDef::new(TabRecordings::FirstEventAt)
                                .big_integer()
                                .not_null(),
                        )
                        .col(
                            ColumnDef::new(TabRecordings::LastEventAt)
                                .big_integer()
                                .not_null(),
                        )
                        .col(
                            ColumnDef::new(TabRecordings::SizeBytes)
                                .big_integer()
                                .not_null(),
                        )
                        .col(
                            ColumnDef::new(TabRecordings::EventCount)
                                .big_integer()
                                .not_null(),
                        )
                        .to_owned(),
                )
                .await?;
            manager
                .create_index(
                    Index::create()
                        .name("tab_recordings_last_event_idx")
                        .table(TabRecordings::Table)
                        .col(TabRecordings::LastEventAt)
                        .if_not_exists()
                        .to_owned(),
                )
                .await?;
            manager
                .create_table(
                    Table::create()
                        .table(TabClaims::Table)
                        .if_not_exists()
                        .col(
                            ColumnDef::new(TabClaims::Id)
                                .big_integer()
                                .not_null()
                                .auto_increment()
                                .primary_key(),
                        )
                        .col(ColumnDef::new(TabClaims::TargetId).string().not_null())
                        .col(ColumnDef::new(TabClaims::SessionId).string().not_null())
                        .col(ColumnDef::new(TabClaims::AgentId).string().not_null())
                        .col(
                            ColumnDef::new(TabClaims::ClaimedAt)
                                .big_integer()
                                .not_null(),
                        )
                        .col(ColumnDef::new(TabClaims::ReleasedAt).big_integer())
                        .to_owned(),
                )
                .await?;
            manager
                .create_index(
                    Index::create()
                        .name("tab_claims_target_idx")
                        .table(TabClaims::Table)
                        .col(TabClaims::TargetId)
                        .col(TabClaims::ClaimedAt)
                        .if_not_exists()
                        .to_owned(),
                )
                .await?;
            manager
                .create_index(
                    Index::create()
                        .name("tab_claims_session_idx")
                        .table(TabClaims::Table)
                        .col(TabClaims::SessionId)
                        .if_not_exists()
                        .to_owned(),
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .drop_table(Table::drop().table(TabClaims::Table).if_exists().to_owned())
                .await?;
            manager
                .drop_table(
                    Table::drop()
                        .table(TabRecordings::Table)
                        .if_exists()
                        .to_owned(),
                )
                .await?;
            Ok(())
        }
    }

    #[derive(DeriveIden)]
    enum TabRecordings {
        Table,
        TargetId,
        TabId,
        FirstEventAt,
        LastEventAt,
        SizeBytes,
        EventCount,
    }

    #[derive(DeriveIden)]
    enum TabClaims {
        Table,
        Id,
        TargetId,
        SessionId,
        AgentId,
        ClaimedAt,
        ReleasedAt,
    }
}

mod m0001_baseline {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0001_baseline"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            create_tables(manager).await?;
            add_rust_columns(manager).await?;
            create_indexes(manager).await?;
            manager
                .get_connection()
                .execute_unprepared("DROP TABLE IF EXISTS __drizzle_migrations")
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            for table in [
                "tasks",
                "agent_session_ends",
                "agent_session_starts",
                "tool_dispatches",
            ] {
                manager
                    .drop_table(
                        Table::drop()
                            .table(Alias::new(table))
                            .if_exists()
                            .to_owned(),
                    )
                    .await?;
            }
            Ok(())
        }
    }

    async fn create_tables(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(ToolDispatches::Table)
                    .if_not_exists()
                    .col(
                        ColumnDef::new(ToolDispatches::Id)
                            .big_integer()
                            .not_null()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(ToolDispatches::CreatedAt)
                            .big_integer()
                            .not_null(),
                    )
                    .col(ColumnDef::new(ToolDispatches::AgentId).string().not_null())
                    .col(ColumnDef::new(ToolDispatches::Slug).string().not_null())
                    .col(
                        ColumnDef::new(ToolDispatches::AgentLabel)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(ToolDispatches::SessionId)
                            .string()
                            .not_null(),
                    )
                    .col(ColumnDef::new(ToolDispatches::ToolName).string().not_null())
                    .col(ColumnDef::new(ToolDispatches::PageId).big_integer())
                    .col(ColumnDef::new(ToolDispatches::TargetId).string())
                    .col(ColumnDef::new(ToolDispatches::Url).string())
                    .col(ColumnDef::new(ToolDispatches::Title).string())
                    .col(ColumnDef::new(ToolDispatches::ArgsJson).text())
                    .col(ColumnDef::new(ToolDispatches::ResultMeta).text())
                    .col(ColumnDef::new(ToolDispatches::DurationMs).big_integer())
                    .col(ColumnDef::new(ToolDispatches::DispatchId).string())
                    .col(
                        ColumnDef::new(ToolDispatches::HasScreenshot)
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table(AgentSessionStarts::Table)
                    .if_not_exists()
                    .col(
                        ColumnDef::new(AgentSessionStarts::Id)
                            .big_integer()
                            .not_null()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(AgentSessionStarts::CreatedAt)
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(AgentSessionStarts::SessionId)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(AgentSessionStarts::AgentId)
                            .string()
                            .not_null(),
                    )
                    .col(ColumnDef::new(AgentSessionStarts::Slug).string().not_null())
                    .col(
                        ColumnDef::new(AgentSessionStarts::AgentLabel)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(AgentSessionStarts::ClientName)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(AgentSessionStarts::ClientVersion)
                            .string()
                            .not_null(),
                    )
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table(AgentSessionEnds::Table)
                    .if_not_exists()
                    .col(
                        ColumnDef::new(AgentSessionEnds::Id)
                            .big_integer()
                            .not_null()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(AgentSessionEnds::CreatedAt)
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(AgentSessionEnds::SessionId)
                            .string()
                            .not_null(),
                    )
                    .col(ColumnDef::new(AgentSessionEnds::Kind).string().not_null())
                    .col(ColumnDef::new(AgentSessionEnds::Reason).string())
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table(Tasks::Table)
                    .if_not_exists()
                    .col(
                        ColumnDef::new(Tasks::SessionId)
                            .string()
                            .not_null()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(Tasks::AgentId).string().not_null())
                    .col(ColumnDef::new(Tasks::Slug).string().not_null())
                    .col(ColumnDef::new(Tasks::AgentLabel).string().not_null())
                    .col(ColumnDef::new(Tasks::Title).string().not_null())
                    .col(ColumnDef::new(Tasks::Site).string())
                    .col(ColumnDef::new(Tasks::StartedAt).big_integer().not_null())
                    .col(ColumnDef::new(Tasks::EndedAt).big_integer())
                    .col(ColumnDef::new(Tasks::DurationMs).big_integer().not_null())
                    .col(
                        ColumnDef::new(Tasks::DispatchCount)
                            .big_integer()
                            .not_null(),
                    )
                    .col(ColumnDef::new(Tasks::ToolSequenceJson).text().not_null())
                    .col(ColumnDef::new(Tasks::Status).string().not_null())
                    .col(ColumnDef::new(Tasks::ErrorCount).big_integer().not_null())
                    .col(ColumnDef::new(Tasks::LastScreenshotDispatchId).big_integer())
                    .col(ColumnDef::new(Tasks::CursorId).big_integer().not_null())
                    .col(
                        ColumnDef::new(Tasks::HasScreenshots)
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .col(ColumnDef::new(Tasks::UpdatedAt).big_integer().not_null())
                    .to_owned(),
            )
            .await?;
        Ok(())
    }

    async fn add_rust_columns(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
        if !manager.has_column("tool_dispatches", "dispatch_id").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(ToolDispatches::Table)
                        .add_column(ColumnDef::new(ToolDispatches::DispatchId).string())
                        .to_owned(),
                )
                .await?;
        }
        if !manager
            .has_column("tool_dispatches", "has_screenshot")
            .await?
        {
            manager
                .alter_table(
                    Table::alter()
                        .table(ToolDispatches::Table)
                        .add_column(
                            ColumnDef::new(ToolDispatches::HasScreenshot)
                                .boolean()
                                .not_null()
                                .default(false),
                        )
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn create_indexes(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
        for index in [
            Index::create()
                .name("tool_dispatches_created_at_idx")
                .table(ToolDispatches::Table)
                .col(ToolDispatches::CreatedAt)
                .if_not_exists()
                .to_owned(),
            Index::create()
                .name("tool_dispatches_agent_created_idx")
                .table(ToolDispatches::Table)
                .col(ToolDispatches::AgentId)
                .col(ToolDispatches::CreatedAt)
                .if_not_exists()
                .to_owned(),
            Index::create()
                .name("tool_dispatches_session_idx")
                .table(ToolDispatches::Table)
                .col(ToolDispatches::SessionId)
                .if_not_exists()
                .to_owned(),
            Index::create()
                .name("agent_session_starts_session_idx")
                .table(AgentSessionStarts::Table)
                .col(AgentSessionStarts::SessionId)
                .if_not_exists()
                .to_owned(),
            Index::create()
                .name("agent_session_starts_created_at_idx")
                .table(AgentSessionStarts::Table)
                .col(AgentSessionStarts::CreatedAt)
                .if_not_exists()
                .to_owned(),
            Index::create()
                .name("agent_session_ends_session_idx")
                .table(AgentSessionEnds::Table)
                .col(AgentSessionEnds::SessionId)
                .if_not_exists()
                .to_owned(),
            Index::create()
                .name("agent_session_ends_created_at_idx")
                .table(AgentSessionEnds::Table)
                .col(AgentSessionEnds::CreatedAt)
                .if_not_exists()
                .to_owned(),
            Index::create()
                .name("tasks_cursor_idx")
                .table(Tasks::Table)
                .col((Tasks::CursorId, IndexOrder::Desc))
                .if_not_exists()
                .to_owned(),
            Index::create()
                .name("tasks_agent_cursor_idx")
                .table(Tasks::Table)
                .col(Tasks::AgentId)
                .col((Tasks::CursorId, IndexOrder::Desc))
                .if_not_exists()
                .to_owned(),
            Index::create()
                .name("tasks_status_cursor_idx")
                .table(Tasks::Table)
                .col(Tasks::Status)
                .col((Tasks::CursorId, IndexOrder::Desc))
                .if_not_exists()
                .to_owned(),
            Index::create()
                .name("tasks_site_cursor_idx")
                .table(Tasks::Table)
                .col(Tasks::Site)
                .col((Tasks::CursorId, IndexOrder::Desc))
                .if_not_exists()
                .to_owned(),
            Index::create()
                .name("tasks_started_idx")
                .table(Tasks::Table)
                .col(Tasks::StartedAt)
                .if_not_exists()
                .to_owned(),
        ] {
            manager.create_index(index).await?;
        }
        Ok(())
    }

    #[derive(DeriveIden)]
    enum ToolDispatches {
        Table,
        Id,
        CreatedAt,
        AgentId,
        Slug,
        AgentLabel,
        SessionId,
        ToolName,
        PageId,
        TargetId,
        Url,
        Title,
        ArgsJson,
        ResultMeta,
        DurationMs,
        DispatchId,
        HasScreenshot,
    }

    #[derive(DeriveIden)]
    enum AgentSessionStarts {
        Table,
        Id,
        CreatedAt,
        SessionId,
        AgentId,
        Slug,
        AgentLabel,
        ClientName,
        ClientVersion,
    }

    #[derive(DeriveIden)]
    enum AgentSessionEnds {
        Table,
        Id,
        CreatedAt,
        SessionId,
        Kind,
        Reason,
    }

    #[derive(DeriveIden)]
    enum Tasks {
        Table,
        SessionId,
        AgentId,
        Slug,
        AgentLabel,
        Title,
        Site,
        StartedAt,
        EndedAt,
        DurationMs,
        DispatchCount,
        ToolSequenceJson,
        Status,
        ErrorCount,
        LastScreenshotDispatchId,
        CursorId,
        HasScreenshots,
        UpdatedAt,
    }
}

mod m0017_add_run_error_budget {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0017_add_run_error_budget"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // Caps how many run failures this install forwards per day. Keyed by UTC day
            // alone: the database is already per-install, so the per-user dimension is
            // implicit and needs no identifier stored here.
            manager
                .create_table(
                    Table::create()
                        .table(RunErrorBudget::Table)
                        .if_not_exists()
                        .col(
                            ColumnDef::new(RunErrorBudget::Day)
                                .string()
                                .not_null()
                                .primary_key(),
                        )
                        .col(
                            ColumnDef::new(RunErrorBudget::Sent)
                                .big_integer()
                                .not_null()
                                .default(0),
                        )
                        .col(
                            ColumnDef::new(RunErrorBudget::Suppressed)
                                .big_integer()
                                .not_null()
                                .default(0),
                        )
                        .to_owned(),
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .drop_table(Table::drop().table(RunErrorBudget::Table).to_owned())
                .await?;
            Ok(())
        }
    }

    #[derive(DeriveIden)]
    enum RunErrorBudget {
        Table,
        Day,
        Sent,
        Suppressed,
    }
}

mod m0018_add_feedback_invite {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0018_add_feedback_invite"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // The install id is the primary key rather than a column, so at most one
            // invitation per installation is enforced by the schema instead of by a
            // condition someone has to keep correct: two cockpit tabs, a retried request
            // and a restart mid-flight all converge on one row.
            manager
                .create_table(
                    Table::create()
                        .table(FeedbackInvite::Table)
                        .if_not_exists()
                        .col(
                            ColumnDef::new(FeedbackInvite::InstallId)
                                .string()
                                .not_null()
                                .primary_key(),
                        )
                        .col(
                            ColumnDef::new(FeedbackInvite::ShownAtMs)
                                .big_integer()
                                .not_null(),
                        )
                        .col(ColumnDef::new(FeedbackInvite::Outcome).string().not_null())
                        // Null until the reader acts. An invitation that is only ever
                        // ignored keeps the impression and never gains a settled time.
                        .col(
                            ColumnDef::new(FeedbackInvite::SettledAtMs)
                                .big_integer()
                                .null(),
                        )
                        .to_owned(),
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .drop_table(Table::drop().table(FeedbackInvite::Table).to_owned())
                .await?;
            Ok(())
        }
    }

    #[derive(DeriveIden)]
    enum FeedbackInvite {
        Table,
        InstallId,
        ShownAtMs,
        Outcome,
        SettledAtMs,
    }
}

mod m0019_add_feedback_invite_dismissal {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0019_add_feedback_invite_dismissal"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // Dismissal gets its own column rather than being read off `outcome`, because
            // the two answer different questions. `outcome` is the funnel's strongest claim
            // about what the reader did, where a click outranks a later dismissal; this is
            // the reader's instruction to stop showing the card, which nothing outranks.
            // SQLite does not support `ADD COLUMN IF NOT EXISTS`. Guard with
            // `PRAGMA table_info` so a lost migration row remains recoverable
            // when the column already exists (for example after a pre-flight
            // doctor prunes a newer migration ledger entry).
            if !manager
                .has_column("feedback_invite", "dismissed_at_ms")
                .await?
            {
                manager
                    .alter_table(
                        Table::alter()
                            .table(FeedbackInvite::Table)
                            .add_column(
                                ColumnDef::new(FeedbackInvite::DismissedAtMs)
                                    .big_integer()
                                    .null(),
                            )
                            .to_owned(),
                    )
                    .await?;
            }
            // Installations already recorded as dismissed asked to stop under the previous
            // rule. Carry that across rather than showing them the card again.
            //
            // Rows recorded as `clicked` are deliberately left alone, and that choice is
            // lossy in one direction. A click outranks a later dismissal in `outcome`, so a
            // reader who booked and then closed the card is stored as `clicked` and is
            // indistinguishable here from one who booked and never dismissed. The old
            // schema cannot separate them.
            //
            // Of the two available policies this is the better loss. Treating every
            // `clicked` row as a dismissal would permanently silence everyone who booked
            // and never asked it to stop, which is the most engaged group and the one the
            // card exists to reach. Leaving them alone costs at most one more appearance,
            // after which their answer is recorded in the column properly.
            manager
                .get_connection()
                .execute_unprepared(
                    "UPDATE feedback_invite SET dismissed_at_ms = COALESCE(settled_at_ms, shown_at_ms) \
                     WHERE outcome = 'dismissed' AND dismissed_at_ms IS NULL",
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .alter_table(
                    Table::alter()
                        .table(FeedbackInvite::Table)
                        .drop_column(FeedbackInvite::DismissedAtMs)
                        .to_owned(),
                )
                .await?;
            Ok(())
        }
    }

    #[derive(DeriveIden)]
    enum FeedbackInvite {
        Table,
        DismissedAtMs,
    }
}

mod m0020_add_feedback_invite_snooze {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0020_add_feedback_invite_snooze"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // Booking and declining no longer end the invitation; each puts the card away
            // for a few days from the latest answer. `dismissed_at_ms` keeps the first
            // decline, so the moving time needs its own column.
            if !manager
                .has_column("feedback_invite", "snoozed_at_ms")
                .await?
            {
                manager
                    .alter_table(
                        Table::alter()
                            .table(FeedbackInvite::Table)
                            .add_column(
                                ColumnDef::new(FeedbackInvite::SnoozedAtMs)
                                    .big_integer()
                                    .null(),
                            )
                            .to_owned(),
                    )
                    .await?;
            }
            // Earlier answers start their snooze from when they were given, so a reader
            // who declined or booked more than a snooze ago sees the card again.
            manager
                .get_connection()
                .execute_unprepared(
                    "UPDATE feedback_invite SET snoozed_at_ms = \
                       MAX(COALESCE(dismissed_at_ms, settled_at_ms), COALESCE(settled_at_ms, dismissed_at_ms)) \
                     WHERE snoozed_at_ms IS NULL",
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .alter_table(
                    Table::alter()
                        .table(FeedbackInvite::Table)
                        .drop_column(FeedbackInvite::SnoozedAtMs)
                        .to_owned(),
                )
                .await?;
            Ok(())
        }
    }

    #[derive(DeriveIden)]
    enum FeedbackInvite {
        Table,
        SnoozedAtMs,
    }
}

mod m0029_add_skill_drafts {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0029_add_skill_drafts"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // One skill draft per finished task, written by the decisions worker from a redacted
            // digest. Keeping it lets a closed review sheet reopen without a second paid draft,
            // and keeps the worker request id so a retry is never counted twice.
            manager
                .create_table(
                    Table::create()
                        .table(SkillDrafts::Table)
                        .if_not_exists()
                        .col(
                            ColumnDef::new(SkillDrafts::SessionId)
                                .string()
                                .not_null()
                                .primary_key(),
                        )
                        .col(ColumnDef::new(SkillDrafts::Status).string().not_null())
                        .col(ColumnDef::new(SkillDrafts::RequestId).string().not_null())
                        .col(ColumnDef::new(SkillDrafts::DraftJson).text().null())
                        .col(ColumnDef::new(SkillDrafts::FailureJson).text().null())
                        .col(
                            ColumnDef::new(SkillDrafts::CreatedAt)
                                .big_integer()
                                .not_null(),
                        )
                        .col(
                            ColumnDef::new(SkillDrafts::UpdatedAt)
                                .big_integer()
                                .not_null(),
                        )
                        .to_owned(),
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .drop_table(
                    Table::drop()
                        .table(SkillDrafts::Table)
                        .if_exists()
                        .to_owned(),
                )
                .await?;
            Ok(())
        }
    }

    #[derive(DeriveIden)]
    enum SkillDrafts {
        Table,
        SessionId,
        Status,
        RequestId,
        DraftJson,
        FailureJson,
        CreatedAt,
        UpdatedAt,
    }
}

mod m0030_add_inputs_json_to_skills {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0030_add_inputs_json_to_skills"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // The parts of a skill that change between runs, with an example each, saved when a
            // skill is made from a finished task. Null for every other skill.
            if !manager.has_column("skills", "inputs_json").await? {
                manager
                    .alter_table(
                        Table::alter()
                            .table(Skills::Table)
                            .add_column(ColumnDef::new(Skills::InputsJson).text().null())
                            .to_owned(),
                    )
                    .await?;
            }
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .alter_table(
                    Table::alter()
                        .table(Skills::Table)
                        .drop_column(Skills::InputsJson)
                        .to_owned(),
                )
                .await?;
            Ok(())
        }
    }

    #[derive(DeriveIden)]
    enum Skills {
        Table,
        InputsJson,
    }
}

mod m0031_index_source_session_id_on_skills {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0031_index_source_session_id_on_skills"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // At most one skill made from each finished task, so a replayed save cannot make a
            // second copy. Partial on purpose: an agent may still save several skills from one
            // session, and those rows predate this index.
            manager
                .get_connection()
                .execute_unprepared(
                    "CREATE UNIQUE INDEX IF NOT EXISTS idx_skills_history_source_session \
                     ON skills (source_session_id) \
                     WHERE origin = 'history' AND source_session_id IS NOT NULL",
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .get_connection()
                .execute_unprepared("DROP INDEX IF EXISTS idx_skills_history_source_session")
                .await?;
            Ok(())
        }
    }
}

mod m0032_local_run_sources {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0032_local_run_sources"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // Keep source out of the serializable dispatch model. Deleting audit history
            // must also delete the private copy, even on a client unaware of this table.
            manager
                .get_connection()
                .execute_unprepared(
                    "CREATE TABLE IF NOT EXISTS local_run_sources (
                        dispatch_id INTEGER PRIMARY KEY REFERENCES tool_dispatches(id) ON DELETE CASCADE,
                        code TEXT NOT NULL
                    )",
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .get_connection()
                .execute_unprepared("DROP TABLE IF EXISTS local_run_sources")
                .await?;
            Ok(())
        }
    }
}

mod m0033_local_dispatch_page_facts {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0033_local_dispatch_page_facts"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // Keep pre-scrubbed Playwright page facts off the serializable dispatch model.
            // Deleting audit history cascades here even on a client unaware of this table.
            manager
                .get_connection()
                .execute_unprepared(
                    "CREATE TABLE IF NOT EXISTS local_dispatch_page_facts (
                        dispatch_id INTEGER PRIMARY KEY REFERENCES tool_dispatches(id) ON DELETE CASCADE,
                        host TEXT NOT NULL,
                        path TEXT NOT NULL,
                        title TEXT,
                        search_term TEXT
                    )",
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .get_connection()
                .execute_unprepared("DROP TABLE IF EXISTS local_dispatch_page_facts")
                .await?;
            Ok(())
        }
    }
}

mod m0035_open_skill_writes {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0035_open_skill_writes"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            // A repair or a new session must not erase an unresolved write.
            manager
                .get_connection()
                .execute_unprepared(
                    "CREATE TABLE IF NOT EXISTS open_skill_writes (
                        write_key TEXT PRIMARY KEY NOT NULL,
                        baseline_json TEXT NOT NULL,
                        opened_at_ms INTEGER NOT NULL
                    )",
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .get_connection()
                .execute_unprepared("DROP TABLE IF EXISTS open_skill_writes")
                .await?;
            Ok(())
        }
    }
}

mod m0036_pursue_open_writes {
    use super::*;
    pub struct Migration;
    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0036_pursue_open_writes"
        }
    }
    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .get_connection()
                .execute_unprepared(
                    "CREATE TABLE IF NOT EXISTS pursue_open_writes (
                    profile TEXT NOT NULL,
                    origin TEXT NOT NULL,
                    run_id TEXT NOT NULL,
                    created_at INTEGER NOT NULL,
                    proof_json TEXT NOT NULL,
                    PRIMARY KEY (profile, origin)
                )",
                )
                .await?;
            Ok(())
        }
        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .get_connection()
                .execute_unprepared("DROP TABLE IF EXISTS pursue_open_writes")
                .await?;
            Ok(())
        }
    }
}

mod m0037_write_owner_deadlines {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0037_write_owner_deadlines"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            for (table, column, definition) in [
                ("open_skill_writes", "owner_id", "TEXT NOT NULL DEFAULT ''"),
                (
                    "open_skill_writes",
                    "owner_deadline_ms",
                    "INTEGER NOT NULL DEFAULT 0",
                ),
                ("pursue_open_writes", "owner_id", "TEXT NOT NULL DEFAULT ''"),
                (
                    "pursue_open_writes",
                    "owner_deadline",
                    "INTEGER NOT NULL DEFAULT 0",
                ),
            ] {
                if !manager.has_column(table, column).await? {
                    manager
                        .get_connection()
                        .execute_unprepared(&format!(
                            "ALTER TABLE {table} ADD COLUMN {column} {definition}"
                        ))
                        .await?;
                }
            }
            // Unknown pre-migration owner windows remain blocked until the
            // existing one-day expiry removes their rows.
            manager
                .get_connection()
                .execute_unprepared(
                    "UPDATE open_skill_writes SET owner_deadline_ms=opened_at_ms+86400000 WHERE owner_deadline_ms=0",
                )
                .await?;
            manager
                .get_connection()
                .execute_unprepared(
                    "UPDATE pursue_open_writes SET owner_deadline=created_at+86400 WHERE owner_deadline=0",
                )
                .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            for (table, column) in [
                ("open_skill_writes", "owner_id"),
                ("open_skill_writes", "owner_deadline_ms"),
                ("pursue_open_writes", "owner_id"),
                ("pursue_open_writes", "owner_deadline"),
            ] {
                if manager.has_column(table, column).await? {
                    manager
                        .get_connection()
                        .execute_unprepared(&format!("ALTER TABLE {table} DROP COLUMN {column}"))
                        .await?;
                }
            }
            Ok(())
        }
    }
}

mod m0038_connectors {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m0038_connectors"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            let conn = manager.get_connection();
            conn.execute_unprepared(
                "CREATE TABLE IF NOT EXISTS connector_accounts (
                    id TEXT PRIMARY KEY,
                    connector TEXT NOT NULL,
                    label TEXT NOT NULL,
                    address TEXT,
                    address_confirmed INTEGER NOT NULL DEFAULT 0,
                    provider_account_id TEXT NOT NULL UNIQUE,
                    access TEXT NOT NULL CHECK (access IN ('read', 'read_and_change')),
                    state TEXT NOT NULL CHECK (state IN ('active', 'removing')),
                    needs_sign_in INTEGER NOT NULL DEFAULT 0,
                    created_ms INTEGER NOT NULL
                )",
            )
            .await?;
            // A label is unique per connector across active rows only, so a person can
            // reconnect or add a fresh row under the same label while an old row is still
            // waiting on provider deletion (`removing`).
            conn.execute_unprepared(
                "CREATE UNIQUE INDEX IF NOT EXISTS idx_connector_accounts_active_label
                 ON connector_accounts (connector, label)
                 WHERE state = 'active'",
            )
            .await?;
            conn.execute_unprepared(
                "CREATE TABLE IF NOT EXISTS connector_writes (
                    intent TEXT PRIMARY KEY,
                    account_id TEXT NOT NULL REFERENCES connector_accounts(id) ON DELETE CASCADE,
                    connector TEXT NOT NULL,
                    action TEXT NOT NULL,
                    input_hash TEXT NOT NULL,
                    attempt TEXT NOT NULL,
                    state TEXT NOT NULL CHECK (state IN ('sending', 'done', 'unknown')),
                    result TEXT,
                    created_ms INTEGER NOT NULL,
                    updated_ms INTEGER NOT NULL
                )",
            )
            .await?;
            conn.execute_unprepared(
                "CREATE INDEX IF NOT EXISTS idx_connector_writes_account_id
                 ON connector_writes (account_id)",
            )
            .await?;
            conn.execute_unprepared(
                "CREATE INDEX IF NOT EXISTS idx_connector_writes_created_ms
                 ON connector_writes (created_ms)",
            )
            .await?;
            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            let conn = manager.get_connection();
            conn.execute_unprepared("DROP TABLE IF EXISTS connector_writes")
                .await?;
            conn.execute_unprepared("DROP TABLE IF EXISTS connector_accounts")
                .await?;
            Ok(())
        }
    }
}
