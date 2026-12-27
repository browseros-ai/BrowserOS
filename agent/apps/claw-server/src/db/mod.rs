pub mod audit_log;
pub mod connectors;
pub mod entities;
pub mod feedback_invite;
mod migration;
pub(crate) mod open_writes;
pub(crate) mod profile_marks;
pub mod pursue_runs;
pub(crate) mod pursue_writes;
pub mod recording_index;
pub mod run_error_budget;
pub mod session_efficiency_stats;
pub mod session_tabs;
pub mod skills;
pub mod tool_calls_daily;
pub mod ultrafast_ledger;
pub mod ultrafast_runs;

pub use audit_log::AuditLog;
pub use recording_index::{
    AppendDocumentBatch, LegacyClaimRow, LegacyRecordingRow, RecordingIndex, RecordingStreamRow,
    SessionTabWindow, StreamMatchRow,
};
pub use session_efficiency_stats::SessionEfficiencyStatsRepository;
pub use session_tabs::SessionTabLedger;
pub use skills::SkillsRepository;

use crate::error::{AppError, AppResult, IoPath};
use migration::Migrator;
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbErr, RuntimeErr, SqlxSqliteConnector, Statement,
    sqlx::sqlite::{
        SqliteConnectOptions, SqliteError, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous,
    },
};
use sea_orm_migration::MigratorTrait;
use std::{
    collections::HashSet,
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

pub const DATABASE_FILENAME: &str = "browserclaw.sqlite";

/// How the on-disk schema relates to this binary's known migrations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationOutcome {
    /// The binary was in step with the database, or it applied the pending migrations.
    UpToDate,
    /// The database carries migrations this build does not know: it was written by a newer
    /// BrowserOS neo. The server starts read-forward on the superset schema instead of crashing.
    DatabaseAhead { unknown: Vec<String> },
}

#[derive(Clone)]
pub struct Database {
    connection: DatabaseConnection,
    migration: MigrationOutcome,
}

impl Database {
    /// Opens and migrates BrowserClaw's shared durable state database.
    pub async fn open(path: impl AsRef<Path>) -> AppResult<Self> {
        let (connection, migration) = open_and_migrate::<Migrator>(path.as_ref()).await?;
        if let MigrationOutcome::DatabaseAhead { unknown } = &migration {
            tracing::warn!(
                unknown = unknown.join(", "),
                "database was migrated by a newer BrowserOS neo; starting read-forward. Update BrowserOS neo so the server matches its data."
            );
        }
        Ok(Self {
            connection,
            migration,
        })
    }

    pub(in crate::db) fn connection(&self) -> &DatabaseConnection {
        &self.connection
    }

    /// How the on-disk schema compares to this binary, for the health surface.
    #[must_use]
    pub fn migration_outcome(&self) -> &MigrationOutcome {
        &self.migration
    }

    #[cfg(test)]
    async fn close(self) -> Result<(), DbErr> {
        self.connection.close().await
    }
}

impl From<DbErr> for AppError {
    fn from(source: DbErr) -> Self {
        Self::Db(Box::new(source))
    }
}

const SQLITE_CORRUPT: i32 = 11;
const SQLITE_NOTADB: i32 = 26;
const SQLITE_PRIMARY_RESULT_CODE_MASK: i32 = 0xff;

/// Opens and migrates SQLite, recovering corrupt or invalid database files once.
async fn open_and_migrate<M: MigratorTrait>(
    path: &Path,
) -> AppResult<(DatabaseConnection, MigrationOutcome)> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await.with_path(parent)?;
    }

    match connect_and_migrate::<M>(path).await {
        Ok(result) => Ok(result),
        Err(error) if is_recoverable_sqlite_error(&error) => {
            tracing::warn!(
                path = %path.display(),
                error = %error,
                "SQLite database is corrupt or invalid; backing up and recreating"
            );
            back_up_database(path).await?;
            connect_and_migrate::<M>(path).await.map_err(AppError::from)
        }
        Err(error) => Err(AppError::from(error)),
    }
}

fn is_recoverable_sqlite_error(error: &DbErr) -> bool {
    let runtime_error = match error {
        DbErr::Conn(error) | DbErr::Exec(error) | DbErr::Query(error) => error,
        _ => return false,
    };
    let RuntimeErr::SqlxError(error) = runtime_error else {
        return false;
    };
    let Some(database_error) = error.as_database_error() else {
        return false;
    };
    if database_error.try_downcast_ref::<SqliteError>().is_none() {
        return false;
    }
    let Some(code) = database_error
        .code()
        .and_then(|code| code.parse::<i32>().ok())
    else {
        return false;
    };
    is_recoverable_sqlite_result_code(code)
}

fn is_recoverable_sqlite_result_code(code: i32) -> bool {
    // SQLite extended result codes retain the primary result code in the low byte.
    matches!(
        code & SQLITE_PRIMARY_RESULT_CODE_MASK,
        SQLITE_CORRUPT | SQLITE_NOTADB
    )
}

async fn connect_and_migrate<M: MigratorTrait>(
    path: &Path,
) -> Result<(DatabaseConnection, MigrationOutcome), DbErr> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        // Freshly created databases stick in incremental auto-vacuum, so
        // `PRAGMA incremental_vacuum` can return freed pages to the OS after an
        // audit-retention sweep. Existing databases are converted on first reclaim.
        .pragma("auto_vacuum", "incremental")
        .busy_timeout(Duration::from_secs(5));
    // A single connection preserves the old mutex-serialized write behavior and avoids SQLite write-upgrade contention.
    // A blocking task prevents paused Tokio clocks from expiring SQLx's acquire timeout before its SQLite worker responds.
    let runtime = tokio::runtime::Handle::current();
    let pool = tokio::task::spawn_blocking(move || {
        runtime.block_on(
            SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(options),
        )
    })
    .await
    .map_err(|error| DbErr::Custom(format!("SQLite connection task failed: {error}")))?
    .map_err(|error| DbErr::Conn(RuntimeErr::SqlxError(error)))?;
    let conn = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool);
    match migrate_forward_compatible::<M>(&conn).await {
        Ok(outcome) => Ok((conn, outcome)),
        Err(error) => {
            conn.close().await?;
            Err(error)
        }
    }
}

/// Runs migrations while tolerating a database that is newer than this binary.
///
/// `sea_orm`'s `Migrator::up` aborts when the database records a migration this build does not
/// contain (the "migration file is missing" error), which turns a routine version skew (a newer
/// BrowserOS neo migrated the data, then an older sidecar runs) into a crash before the server can
/// bind. When the database only holds EXTRA newer migrations and every migration this build knows
/// is already applied, the schema is an additive superset and the older server can run on it, so
/// we skip `up()` and start read-forward. We only run `up()` when there is nothing unknown to
/// reconcile, and we refuse clearly when the two have genuinely diverged.
async fn migrate_forward_compatible<M: MigratorTrait>(
    conn: &DatabaseConnection,
) -> Result<MigrationOutcome, DbErr> {
    let known: Vec<String> = M::migrations()
        .iter()
        .map(|migration| migration.name().to_string())
        .collect();
    let known_set: HashSet<&str> = known.iter().map(String::as_str).collect();
    let applied = applied_migration_versions(conn).await?;
    let applied_set: HashSet<&str> = applied.iter().map(String::as_str).collect();

    let has_pending_known = known
        .iter()
        .any(|name| !applied_set.contains(name.as_str()));
    let unknown: Vec<String> = applied
        .into_iter()
        .filter(|name| !known_set.contains(name.as_str()))
        .collect();

    match (unknown.is_empty(), has_pending_known) {
        // Nothing the binary does not know: in step, or the binary is ahead and applies its pending
        // migrations. This is the normal path and matches the previous behavior.
        (true, _) => {
            M::up(conn, None).await?;
            Ok(MigrationOutcome::UpToDate)
        }
        // The database is strictly ahead: every known migration is applied plus extra newer ones.
        // Calling up() here would abort on the unknown rows, so start read-forward instead.
        (false, false) => Ok(MigrationOutcome::DatabaseAhead { unknown }),
        // Diverged: the binary has unapplied migrations AND the database has migrations the binary
        // does not know. We cannot reconcile that; fail with a clear, actionable message rather
        // than the opaque sea-orm error.
        (false, true) => Err(DbErr::Custom(format!(
            "database schema is incompatible with this BrowserOS neo build: it has migrations this \
             build does not know ({}) and this build has unapplied migrations. Update BrowserOS neo \
             so the server matches its data.",
            unknown.join(", ")
        ))),
    }
}

/// Migration versions recorded as applied, or an empty list when the database is fresh (the
/// `seaql_migrations` table does not exist yet).
async fn applied_migration_versions(conn: &DatabaseConnection) -> Result<Vec<String>, DbErr> {
    let statement = Statement::from_string(
        conn.get_database_backend(),
        "SELECT version FROM seaql_migrations ORDER BY version",
    );
    match conn.query_all(statement).await {
        Ok(rows) => rows
            .iter()
            .map(|row| row.try_get::<String>("", "version"))
            .collect(),
        // A fresh database has no migrations table yet; everything is pending.
        Err(error) if is_missing_migrations_table(&error) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

fn is_missing_migrations_table(error: &DbErr) -> bool {
    // The only non-error reason this read fails is a fresh database with no migrations table yet,
    // which SQLite reports verbatim. Any other failure that merely mentions the table (a malformed
    // or unreadable table) must surface rather than be mistaken for "no migrations applied".
    error
        .to_string()
        .contains("no such table: seaql_migrations")
}

async fn back_up_database(path: &Path) -> AppResult<()> {
    for (source_suffix, backup_suffix) in [("", ".bak"), ("-wal", ".bak-wal"), ("-shm", ".bak-shm")]
    {
        let source = append_suffix(path, source_suffix);
        let backup = append_suffix(path, backup_suffix);
        match tokio::fs::rename(&source, &backup).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(AppError::Io {
                    path: Some(source),
                    source: error,
                });
            }
        }
    }
    Ok(())
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = OsString::from(path.as_os_str());
    value.push(suffix);
    value.into()
}

#[cfg(test)]
mod tests {
    use super::{
        AuditLog, DATABASE_FILENAME, Database, MigrationOutcome, SQLITE_CORRUPT, SQLITE_NOTADB,
        append_suffix, audit_log::ListDispatchesQuery, back_up_database, connect_and_migrate,
        is_missing_migrations_table, is_recoverable_sqlite_error,
        is_recoverable_sqlite_result_code, migration::Migrator, open_and_migrate,
    };
    use sea_orm::{
        ConnectionTrait, DbBackend, DbErr, Statement,
        sqlx::{
            self, Connection, Row,
            sqlite::{SqliteConnectOptions, SqliteConnection},
        },
    };
    use sea_orm_migration::{MigrationTrait, MigratorTrait, async_trait};
    use std::{collections::HashSet, path::Path};
    use tempfile::tempdir;

    // Frozen migrations from the retired TypeScript server prove existing
    // installations still upgrade into the Rust-owned baseline schema.
    const TS_0000: &str =
        include_str!("../../tests/fixtures/legacy-drizzle/0000_add_tool_dispatches.sql");
    const TS_0001: &str =
        include_str!("../../tests/fixtures/legacy-drizzle/0001_add_agent_session_events.sql");
    const TS_0002: &str =
        include_str!("../../tests/fixtures/legacy-drizzle/0002_default_created_at_in_js.sql");

    #[tokio::test]
    async fn fresh_file_has_the_complete_baseline_schema() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let db = Database::open(dir.path().join(DATABASE_FILENAME)).await?;
        let objects = db
            .connection()
            .query_all(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT name FROM sqlite_master WHERE type IN ('table', 'index')".to_string(),
            ))
            .await?;
        let names = objects
            .into_iter()
            .map(|row| row.try_get::<String>("", "name"))
            .collect::<Result<HashSet<_>, _>>()?;

        for table in [
            "tool_dispatches",
            "local_run_sources",
            "local_dispatch_page_facts",
            "pursue_open_writes",
            "agent_session_starts",
            "agent_session_ends",
            "tasks",
            "tab_recordings",
            "tab_claims",
            "session_tabs",
            "recording_streams",
            "recording_payloads",
            "recording_batches",
            "session_efficiency_stats",
            "skills",
            "skill_runs",
            "skill_run_marks",
            "skill_flows",
            "open_skill_writes",
            "task_search",
            "seaql_migrations",
        ] {
            assert!(names.contains(table), "missing table {table}");
        }
        for index in [
            "tool_dispatches_created_at_idx",
            "tool_dispatches_agent_created_idx",
            "tool_dispatches_session_idx",
            "agent_session_starts_session_idx",
            "agent_session_starts_created_at_idx",
            "agent_session_ends_session_idx",
            "agent_session_ends_created_at_idx",
            "tasks_cursor_idx",
            "tasks_agent_cursor_idx",
            "tasks_status_cursor_idx",
            "tasks_site_cursor_idx",
            "tasks_started_idx",
            "tab_recordings_last_event_idx",
            "tab_claims_target_idx",
            "tab_claims_session_idx",
            "session_tabs_session_idx",
            "session_tabs_tab_window_idx",
            "session_tabs_one_live_owner_idx",
            "recording_streams_tab_time_idx",
            "recording_streams_retention_idx",
            "session_efficiency_stats_ended_at_idx",
            "skill_runs_skill_name_idx",
            "skill_runs_session_idx",
            "skill_runs_skill_run_number_idx",
        ] {
            assert!(names.contains(index), "missing index {index}");
        }

        let efficiency_columns = db
            .connection()
            .query_all(Statement::from_string(
                DbBackend::Sqlite,
                "PRAGMA table_info(session_efficiency_stats)".to_string(),
            ))
            .await?
            .into_iter()
            .map(|row| {
                Ok((
                    row.try_get::<String>("", "name")?,
                    row.try_get::<i64>("", "pk")?,
                ))
            })
            .collect::<Result<Vec<_>, sea_orm::DbErr>>()?;
        assert_eq!(
            efficiency_columns
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<HashSet<_>>(),
            HashSet::from([
                "session_id",
                "ended_at",
                "dispatch_count",
                "active_duration_ms",
                "tool_input_token_estimate",
                "tool_output_token_estimate",
                "screenshot_baseline_token_estimate",
                "efficiency_estimator_version",
                "computed_at",
            ])
        );
        assert_eq!(
            efficiency_columns
                .iter()
                .find(|(name, _)| name == "session_id")
                .map(|(_, primary_key)| *primary_key),
            Some(1)
        );

        let task_columns = db
            .connection()
            .query_all(Statement::from_string(
                DbBackend::Sqlite,
                "PRAGMA table_info(tasks)".to_string(),
            ))
            .await?
            .into_iter()
            .map(|row| row.try_get::<String>("", "name"))
            .collect::<Result<HashSet<_>, sea_orm::DbErr>>()?;
        for column in [
            "tool_input_token_estimate",
            "tool_output_token_estimate",
            "tokens_measured",
            "task_summary",
        ] {
            assert!(
                task_columns.contains(column),
                "missing tasks column {column}"
            );
        }

        let migrations = db
            .connection()
            .query_all(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT version FROM seaql_migrations".to_string(),
            ))
            .await?;
        assert_eq!(migrations.len(), Migrator::migrations().len());
        for name in [
            "m0035_open_skill_writes",
            "m0036_pursue_open_writes",
            "m0037_write_owner_deadlines",
        ] {
            assert!(
                migrations.iter().any(|row| {
                    row.try_get::<String>("", "version")
                        .is_ok_and(|v| v == name)
                }),
                "missing migration {name}"
            );
        }
        assert_eq!(
            migrations[0].try_get::<String>("", "version")?,
            "m0001_baseline"
        );
        assert_eq!(
            migrations[1].try_get::<String>("", "version")?,
            "m0002_add_recordings_and_claims"
        );
        assert_eq!(
            migrations[2].try_get::<String>("", "version")?,
            "m0003_document_recordings_and_tab_ownership"
        );
        assert_eq!(
            migrations[3].try_get::<String>("", "version")?,
            "m0004_atomic_recording_payloads"
        );
        assert_eq!(
            migrations[4].try_get::<String>("", "version")?,
            "m0005_reclassify_task_status"
        );
        assert_eq!(
            migrations[5].try_get::<String>("", "version")?,
            "m0006_add_tool_token_estimates"
        );
        assert_eq!(
            migrations[6].try_get::<String>("", "version")?,
            "m0007_add_session_efficiency_stats"
        );
        assert_eq!(
            migrations[7].try_get::<String>("", "version")?,
            "m0008_add_task_token_estimates"
        );
        assert_eq!(
            migrations[8].try_get::<String>("", "version")?,
            "m0009_rebase_screenshot_baseline"
        );
        assert_eq!(
            migrations[9].try_get::<String>("", "version")?,
            "m0010_sum_session_efficiency_durations"
        );
        assert_eq!(
            migrations[10].try_get::<String>("", "version")?,
            "m0011_use_session_durations_for_efficiency"
        );
        assert_eq!(
            migrations[11].try_get::<String>("", "version")?,
            "m0012_recording_payload_files"
        );
        assert_eq!(
            migrations[12].try_get::<String>("", "version")?,
            "m0013_add_parent_dispatch_id"
        );
        assert_eq!(
            migrations[13].try_get::<String>("", "version")?,
            "m0014_add_skills_and_runs"
        );
        assert_eq!(
            migrations[14].try_get::<String>("", "version")?,
            "m0015_add_skill_run_marks"
        );
        assert_eq!(
            migrations[15].try_get::<String>("", "version")?,
            "m0016_add_task_summary"
        );
        assert_eq!(
            migrations[16].try_get::<String>("", "version")?,
            "m0017_add_run_error_budget"
        );
        assert_eq!(
            migrations[17].try_get::<String>("", "version")?,
            "m0018_add_feedback_invite"
        );
        assert_eq!(
            migrations[18].try_get::<String>("", "version")?,
            "m0019_add_feedback_invite_dismissal"
        );
        assert_eq!(
            migrations[19].try_get::<String>("", "version")?,
            "m0020_add_feedback_invite_snooze"
        );
        assert_eq!(
            migrations[20].try_get::<String>("", "version")?,
            "m0021_add_skill_flows"
        );
        assert_eq!(
            migrations[21].try_get::<String>("", "version")?,
            "m0022_add_mode_to_skill_runs"
        );
        assert_eq!(
            migrations[22].try_get::<String>("", "version")?,
            "m0023_add_tool_calls_daily"
        );
        Ok(())
    }

    struct MigratorThrough18;

    #[async_trait::async_trait]
    impl MigratorTrait for MigratorThrough18 {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            Migrator::migrations().into_iter().take(18).collect()
        }
    }

    /// Installations that dismissed the card under the old rule, where dismissal lived only
    /// in `outcome`, must stay dismissed. Getting this wrong starts nagging people who
    /// already said no.
    #[tokio::test]
    async fn the_dismissal_gate_is_backfilled_from_older_rows() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join(DATABASE_FILENAME);

        let (through_18, _) = open_and_migrate::<MigratorThrough18>(&path).await?;
        through_18
            .execute_unprepared(
                "INSERT INTO feedback_invite (install_id, shown_at_ms, outcome, settled_at_ms) \
                 VALUES ('dismissed-before', 1000, 'dismissed', 2000), \
                        ('clicked-before', 1000, 'clicked', 3000), \
                        ('shown-before', 1000, 'shown', NULL)",
            )
            .await?;
        through_18.close().await?;

        let upgraded = Database::open(&path).await?;
        let gate = |install_id: &'static str| {
            let db = upgraded.clone();
            async move {
                use crate::db::entities::prelude::FeedbackInvite;
                use sea_orm::EntityTrait;
                anyhow::Ok(
                    FeedbackInvite::find_by_id(install_id.to_owned())
                        .one(db.connection())
                        .await?
                        .is_some_and(|row| row.dismissed_at_ms.is_some()),
                )
            }
        };
        assert!(
            gate("dismissed-before").await?,
            "a dismissal recorded before the gate existed must carry across"
        );
        // Deliberate, and lossy in one direction: a reader who booked and then closed the
        // card is stored as `clicked`, because a click outranks a later dismissal, and is
        // indistinguishable here from one who booked and never dismissed. Carrying every
        // `clicked` row across as a dismissal would permanently silence the most engaged
        // group, so the gap is accepted and costs at most one more appearance.
        assert!(!gate("clicked-before").await?);
        assert!(!gate("shown-before").await?);
        Ok(())
    }

    struct MigratorThrough19;

    #[async_trait::async_trait]
    impl MigratorTrait for MigratorThrough19 {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            Migrator::migrations().into_iter().take(19).collect()
        }
    }

    /// Answers recorded before the snooze existed start it from when they were given, so a
    /// reader who booked or declined more than a snooze ago is offered the card again.
    #[tokio::test]
    async fn the_snooze_is_backfilled_from_older_answers() -> anyhow::Result<()> {
        use crate::db::feedback_invite::{FeedbackInviteRepository, SNOOZE_MS};

        let dir = tempdir()?;
        let path = dir.path().join(DATABASE_FILENAME);

        let (through_19, _) = open_and_migrate::<MigratorThrough19>(&path).await?;
        through_19
            .execute_unprepared(
                "INSERT INTO feedback_invite \
                 (install_id, shown_at_ms, outcome, settled_at_ms, dismissed_at_ms) \
                 VALUES ('dismissed', 1000, 'dismissed', 2000, 2000), \
                        ('clicked', 1000, 'clicked', 3000, NULL), \
                        ('clicked-then-dismissed', 1000, 'clicked', 3000, 5000), \
                        ('shown', 1000, 'shown', NULL, NULL)",
            )
            .await?;
        through_19.close().await?;

        let repo = FeedbackInviteRepository::new(Database::open(&path).await?);
        for (install_id, answered_at) in [
            ("dismissed", 2_000),
            ("clicked", 3_000),
            ("clicked-then-dismissed", 5_000),
        ] {
            assert!(repo.is_snoozed(install_id, answered_at).await?);
            assert!(!repo.is_snoozed(install_id, answered_at + SNOOZE_MS).await?);
        }
        assert!(!repo.is_snoozed("shown", 1_000).await?);
        Ok(())
    }

    struct MigratorThrough6;

    #[async_trait::async_trait]
    impl MigratorTrait for MigratorThrough6 {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            Migrator::migrations().into_iter().take(6).collect()
        }
    }

    #[tokio::test]
    async fn an_older_binary_starts_read_forward_on_a_newer_database() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join(DATABASE_FILENAME);
        // A current build creates the database at the full schema.
        let (current, _) = connect_and_migrate::<Migrator>(&path).await?;
        current.close().await?;

        // An older build that only knows the first six migrations opens the newer database. It must
        // start read-forward (report it as ahead), never crash and never treat it as corrupt.
        let (conn, outcome) = connect_and_migrate::<MigratorThrough6>(&path).await?;
        let MigrationOutcome::DatabaseAhead { unknown } = outcome else {
            conn.close().await?;
            anyhow::bail!("expected the newer database to be reported as ahead");
        };
        assert!(unknown.contains(&"m0007_add_session_efficiency_stats".to_string()));
        assert!(unknown.contains(&"m0020_add_feedback_invite_snooze".to_string()));
        assert!(unknown.contains(&"m0022_add_mode_to_skill_runs".to_string()));
        assert!(unknown.contains(&"m0035_open_skill_writes".to_string()));
        assert!(unknown.contains(&"m0036_pursue_open_writes".to_string()));
        assert!(unknown.contains(&"m0037_write_owner_deadlines".to_string()));
        conn.close().await?;

        // The database is left intact: no backup was made and it still carries every migration.
        assert!(!append_suffix(&path, ".bak").exists());
        let mut conn = SqliteConnection::connect_with(&sqlite_options(&path)).await?;
        let migration_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM seaql_migrations")
            .fetch_one(&mut conn)
            .await?;
        assert_eq!(migration_count, Migrator::migrations().len() as i64);
        conn.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn a_diverged_database_fails_with_a_clear_message() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join(DATABASE_FILENAME);
        // The database is at the first six migrations, plus a migration from a future build that no
        // known migrator contains.
        let (conn, _) = connect_and_migrate::<MigratorThrough6>(&path).await?;
        conn.execute_unprepared(
            "INSERT INTO seaql_migrations (version, applied_at) VALUES ('m9999_from_the_future', 0)",
        )
        .await?;
        conn.close().await?;

        // A build that still has pending known migrations cannot reconcile the unknown row: it must
        // refuse with an actionable error rather than the opaque sea-orm one.
        let error = match connect_and_migrate::<Migrator>(&path).await {
            Ok((conn, _)) => {
                conn.close().await?;
                anyhow::bail!("a diverged database should not open");
            }
            Err(error) => error,
        };
        let message = error.to_string();
        assert!(message.contains("incompatible"), "unexpected: {message}");
        assert!(
            message.contains("m9999_from_the_future"),
            "unexpected: {message}"
        );
        Ok(())
    }

    #[test]
    fn only_a_missing_migrations_table_is_treated_as_a_fresh_database() {
        assert!(is_missing_migrations_table(&DbErr::Custom(
            "no such table: seaql_migrations".to_string()
        )));
        // Errors that merely mention the table must propagate, not be read as a fresh database.
        assert!(!is_missing_migrations_table(&DbErr::Custom(
            "malformed database schema (seaql_migrations)".to_string()
        )));
        assert!(!is_missing_migrations_table(&DbErr::Custom(
            "no such table: sessions".to_string()
        )));
    }

    #[test]
    fn sqlite_result_code_classifier_is_corruption_specific() {
        for code in [
            SQLITE_CORRUPT,
            SQLITE_NOTADB,
            SQLITE_CORRUPT | (1 << 8),
            SQLITE_CORRUPT | (2 << 8),
            SQLITE_CORRUPT | (3 << 8),
        ] {
            assert!(
                is_recoverable_sqlite_result_code(code),
                "code {code} should be recoverable"
            );
        }
        for (name, code) in [
            ("SQLITE_BUSY", 5),
            ("SQLITE_READONLY", 8),
            ("SQLITE_IOERR", 10),
            ("SQLITE_CANTOPEN", 14),
        ] {
            assert!(
                !is_recoverable_sqlite_result_code(code),
                "{name} ({code}) should fail closed"
            );
        }
        assert!(!is_recoverable_sqlite_error(&DbErr::Custom(
            "migration mismatch".to_string()
        )));
    }

    #[tokio::test]
    async fn migration_7_upgrades_a_version_6_database_once() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join(DATABASE_FILENAME);
        let (version_6, _) = connect_and_migrate::<MigratorThrough6>(&path).await?;
        version_6.close().await?;

        let upgraded = Database::open(&path).await?;
        let objects = upgraded
            .connection()
            .query_all(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT name FROM sqlite_master WHERE type IN ('table', 'index')".to_string(),
            ))
            .await?;
        let names = objects
            .into_iter()
            .map(|row| row.try_get::<String>("", "name"))
            .collect::<Result<HashSet<_>, _>>()?;
        assert!(names.contains("session_efficiency_stats"));
        assert!(names.contains("session_efficiency_stats_ended_at_idx"));

        let migrations = upgraded
            .connection()
            .query_all(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT version FROM seaql_migrations ORDER BY version".to_string(),
            ))
            .await?;
        assert_eq!(migrations.len(), Migrator::migrations().len());
        assert_eq!(
            migrations
                .iter()
                .filter(|row| {
                    row.try_get::<String>("", "version").as_deref()
                        == Ok("m0007_add_session_efficiency_stats")
                })
                .count(),
            1
        );
        upgraded.close().await?;

        let reopened = Database::open(&path).await?;
        let migration_count = reopened
            .connection()
            .query_one(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT COUNT(*) AS count FROM seaql_migrations".to_string(),
            ))
            .await?
            .ok_or_else(|| anyhow::anyhow!("migration count missing"))?
            .try_get::<i64>("", "count")?;
        assert_eq!(migration_count, Migrator::migrations().len() as i64);
        Ok(())
    }

    #[tokio::test]
    async fn ts_snapshot_upgrades_in_place_and_preserves_dispatches() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join(DATABASE_FILENAME);
        let options = sqlite_options(&path);
        let mut conn = SqliteConnection::connect_with(&options).await?;
        for migration in [TS_0000, TS_0001, TS_0002] {
            sqlx::raw_sql(migration).execute(&mut conn).await?;
        }
        sqlx::raw_sql(
            r#"CREATE TABLE "__drizzle_migrations" (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                hash TEXT NOT NULL,
                created_at NUMERIC
            )"#,
        )
        .execute(&mut conn)
        .await?;
        sqlx::query(
            "INSERT INTO tool_dispatches
                (created_at, agent_id, slug, agent_label, session_id, tool_name)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(123_i64)
        .bind("agent-id")
        .bind("agent")
        .bind("Agent")
        .bind("session-id")
        .bind("navigate")
        .execute(&mut conn)
        .await?;
        conn.close().await?;

        let audit = AuditLog::new(Database::open(&path).await?);
        let rows = audit
            .list_dispatches(ListDispatchesQuery {
                session_id: Some("session-id".to_string()),
                ..Default::default()
            })
            .await?
            .rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].created_at, 123);
        assert_eq!(rows[0].tool_name, "navigate");
        assert_eq!(rows[0].dispatch_id, None);
        assert!(!rows[0].has_screenshot);
        assert_eq!(rows[0].tool_input_token_estimate, 0);
        assert_eq!(rows[0].tool_output_token_estimate, 0);
        assert_eq!(rows[0].token_estimator_version, 0);

        let mut conn = SqliteConnection::connect_with(&options).await?;
        let columns = sqlx::query("PRAGMA table_info(tool_dispatches)")
            .fetch_all(&mut conn)
            .await?
            .into_iter()
            .map(|row| row.try_get::<String, _>("name"))
            .collect::<Result<HashSet<_>, _>>()?;
        assert!(columns.contains("dispatch_id"));
        assert!(columns.contains("has_screenshot"));
        assert!(columns.contains("tab_id"));
        assert!(columns.contains("tool_input_token_estimate"));
        assert!(columns.contains("tool_output_token_estimate"));
        assert!(columns.contains("token_estimator_version"));
        let drizzle_ledger: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '__drizzle_migrations'",
        )
        .fetch_optional(&mut conn)
        .await?;
        assert_eq!(drizzle_ledger, None);
        conn.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn garbage_file_is_backed_up_and_recreated() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join(DATABASE_FILENAME);
        let backup = path.with_extension("sqlite.bak");
        tokio::fs::write(&path, b"not a sqlite database").await?;

        let audit = AuditLog::new(Database::open(&path).await?);
        assert_eq!(tokio::fs::read(&backup).await?, b"not a sqlite database");
        audit
            .record_session_start("session-id", "agent-id", "agent", "Agent", "test", "1")
            .await?;
        assert!(audit.get_task_summary("session-id").await?.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn database_backups_include_wal_and_shm_sidecars() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join(DATABASE_FILENAME);
        for (source_suffix, contents) in [
            ("", b"database".as_slice()),
            ("-wal", b"wal".as_slice()),
            ("-shm", b"shm".as_slice()),
        ] {
            tokio::fs::write(append_suffix(&path, source_suffix), contents).await?;
        }

        back_up_database(&path).await?;

        for (source_suffix, backup_suffix, contents) in [
            ("", ".bak", b"database".as_slice()),
            ("-wal", ".bak-wal", b"wal".as_slice()),
            ("-shm", ".bak-shm", b"shm".as_slice()),
        ] {
            assert!(!append_suffix(&path, source_suffix).exists());
            assert_eq!(
                tokio::fs::read(append_suffix(&path, backup_suffix)).await?,
                contents
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn double_open_does_not_duplicate_migration_records() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join(DATABASE_FILENAME);
        let first = Database::open(&path).await?;
        first.close().await?;

        let second = Database::open(&path).await?;
        let migrations = second
            .connection()
            .query_all(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT version FROM seaql_migrations".to_string(),
            ))
            .await?;
        assert_eq!(migrations.len(), Migrator::migrations().len());
        Ok(())
    }

    /// The Linux pre-flight doctor prunes `seaql_migrations` rows based on the
    /// packaged binary, even when a newer self-updated server wrote them. The
    /// schema and user data are still present, so startup must tolerate DDL that
    /// is already applied, re-record the migrations, and preserve those rows.
    #[tokio::test]
    async fn repeated_doctor_ledger_pruning_keeps_startup_recoverable() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("missing").join(DATABASE_FILENAME);
        let Some(parent) = path.parent() else {
            anyhow::bail!("database path has no parent");
        };
        assert!(!parent.exists());

        let first = Database::open(&path).await?;
        first
            .connection()
            .execute_unprepared(
                "INSERT INTO feedback_invite \
                    (install_id, shown_at_ms, outcome, settled_at_ms, dismissed_at_ms) \
                 VALUES ('install-1', 1000, 'dismissed', 2000, 1500)",
            )
            .await?;
        first
            .connection()
            .execute_unprepared(
                "INSERT INTO run_error_budget (day, sent, suppressed) \
                 VALUES ('2026-09-30', 7, 3)",
            )
            .await?;
        first.close().await?;

        for attempt in 1..=2 {
            let mut conn = SqliteConnection::connect_with(&sqlite_options(&path)).await?;
            let deleted = sqlx::query("DELETE FROM seaql_migrations WHERE version IN (?, ?, ?, ?)")
                .bind("m0017_add_run_error_budget")
                .bind("m0018_add_feedback_invite")
                .bind("m0019_add_feedback_invite_dismissal")
                .bind("m0020_add_feedback_invite_snooze")
                .execute(&mut conn)
                .await?
                .rows_affected();
            assert_eq!(deleted, 4, "doctor pass {attempt} should prune four rows");
            conn.close().await?;

            let reopened = Database::open(&path).await?;
            let migrations = reopened
                .connection()
                .query_all(Statement::from_string(
                    DbBackend::Sqlite,
                    "SELECT version FROM seaql_migrations".to_string(),
                ))
                .await?;
            assert_eq!(
                migrations.len(),
                Migrator::migrations().len(),
                "doctor pass {attempt} was not repaired"
            );

            let feedback = reopened
                .connection()
                .query_one(Statement::from_string(
                    DbBackend::Sqlite,
                    "SELECT dismissed_at_ms FROM feedback_invite WHERE install_id = 'install-1'"
                        .to_string(),
                ))
                .await?
                .ok_or_else(|| anyhow::anyhow!("feedback invite row should survive"))?;
            assert_eq!(
                feedback.try_get::<Option<i64>>("", "dismissed_at_ms")?,
                Some(1500)
            );

            let budget = reopened
                .connection()
                .query_one(Statement::from_string(
                    DbBackend::Sqlite,
                    "SELECT sent, suppressed FROM run_error_budget WHERE day = '2026-09-30'"
                        .to_string(),
                ))
                .await?
                .ok_or_else(|| anyhow::anyhow!("run-error budget row should survive"))?;
            assert_eq!(budget.try_get::<i64>("", "sent")?, 7);
            assert_eq!(budget.try_get::<i64>("", "suppressed")?, 3);
            reopened.close().await?;
        }

        assert!(!append_suffix(&path, ".bak").exists());
        Ok(())
    }

    fn sqlite_options(path: &Path) -> SqliteConnectOptions {
        SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
    }
}
