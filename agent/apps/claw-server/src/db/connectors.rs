//! Durable storage for connector accounts and the 24-hour change ledger.
//!
//! All `sea_orm` queries for `connector_accounts` and `connector_writes` stay inside this
//! module so `services::connectors` never crosses the `db` dependency boundary. Local account
//! rows are the source of truth for which accounts exist, their labels, and their access; the
//! write ledger guards connector changes against duplicate sends with compare-and-swap attempt
//! ids so late settles cannot overwrite newer attempts.

use super::Database;
use crate::error::{AppError, AppResult};
use sea_orm::{
    ConnectionTrait, DatabaseBackend::Sqlite, DbErr, QueryResult, Statement, TransactionTrait,
};
use ulid::Ulid;

/// Stored access level on a local connector account row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountAccess {
    Read,
    ReadAndChange,
}

impl AccountAccess {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::ReadAndChange => "read_and_change",
        }
    }

    fn parse(raw: &str) -> Result<Self, DbErr> {
        match raw {
            "read" => Ok(Self::Read),
            "read_and_change" => Ok(Self::ReadAndChange),
            other => Err(DbErr::Custom(format!(
                "invalid connector_accounts.access value: {other}"
            ))),
        }
    }
}

/// Lifecycle state of a local connector account row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountRowState {
    Active,
    Removing,
}

impl AccountRowState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Removing => "removing",
        }
    }

    fn parse(raw: &str) -> Result<Self, DbErr> {
        match raw {
            "active" => Ok(Self::Active),
            "removing" => Ok(Self::Removing),
            other => Err(DbErr::Custom(format!(
                "invalid connector_accounts.state value: {other}"
            ))),
        }
    }
}

/// One row in `connector_accounts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRow {
    pub id: String,
    pub connector: String,
    pub label: String,
    pub address: Option<String>,
    pub address_confirmed: bool,
    pub provider_account_id: String,
    pub access: AccountAccess,
    pub state: AccountRowState,
    pub needs_sign_in: bool,
    pub created_ms: i64,
}

/// State of a row in `connector_writes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteRowState {
    Sending,
    Done,
    Unknown,
}

impl WriteRowState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sending => "sending",
            Self::Done => "done",
            Self::Unknown => "unknown",
        }
    }

    fn parse(raw: &str) -> Result<Self, DbErr> {
        match raw {
            "sending" => Ok(Self::Sending),
            "done" => Ok(Self::Done),
            "unknown" => Ok(Self::Unknown),
            other => Err(DbErr::Custom(format!(
                "invalid connector_writes.state value: {other}"
            ))),
        }
    }
}

/// One row in `connector_writes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteRow {
    pub intent: String,
    pub account_id: String,
    pub connector: String,
    pub action: String,
    pub input_hash: String,
    pub attempt: String,
    pub state: WriteRowState,
    pub result: Option<String>,
    pub created_ms: i64,
    pub updated_ms: i64,
}

/// Constraint-aware errors when mutating `connector_accounts`.
#[derive(Debug, thiserror::Error)]
pub enum AccountDbError {
    #[error("an active account for this connector already uses that label")]
    DuplicateLabel,
    #[error("that provider account is already recorded locally")]
    DuplicateProviderAccount,
    #[error(transparent)]
    Db(#[from] AppError),
}

/// Parameters for claiming a change intent in `connector_writes`.
#[derive(Debug, Clone)]
pub struct ClaimWrite<'a> {
    pub intent: &'a str,
    pub account_id: &'a str,
    pub connector: &'a str,
    pub action: &'a str,
    pub input_hash: &'a str,
    pub after_check: bool,
    pub now_ms: i64,
    pub sending_stale_ms: i64,
}

/// Result of attempting to claim a change intent in one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimOutcome {
    /// Claimed as `sending` under `attempt`.
    ///
    /// When `previous_unknown_input_hash` is `Some`, this claim retried an `unknown`
    /// (or stale `sending`) row via `after_check`; releasing it must restore `unknown`
    /// with the original `first_sent_ms` and `previous_unknown_updated_ms` rather than
    /// deleting the row or extending its expiry.
    Claimed {
        attempt: String,
        previous_unknown_input_hash: Option<String>,
        previous_unknown_updated_ms: Option<i64>,
        first_sent_ms: i64,
    },
    /// Already finished with the same canonical input.
    AlreadyDone { result: Option<String>, at_ms: i64 },
    /// Already finished under the same explicit key with a different canonical input.
    KeyReusedWithDifferentInput,
    /// An earlier attempt has no certain outcome and `after_check` was false.
    WriteUnresolved { sent_at_ms: i64 },
    /// Another attempt is actively in flight (younger than the stale threshold).
    InFlight,
}

/// Repository for `connector_accounts` and `connector_writes`.
#[derive(Clone)]
pub struct ConnectorsDb {
    db: Database,
}

impl ConnectorsDb {
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn insert_account(&self, row: &AccountRow) -> Result<(), AccountDbError> {
        let result = self
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "INSERT INTO connector_accounts (
                    id, connector, label, address, address_confirmed,
                    provider_account_id, access, state, needs_sign_in, created_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                [
                    row.id.clone().into(),
                    row.connector.clone().into(),
                    row.label.clone().into(),
                    row.address.clone().into(),
                    i64::from(row.address_confirmed).into(),
                    row.provider_account_id.clone().into(),
                    row.access.as_str().into(),
                    row.state.as_str().into(),
                    i64::from(row.needs_sign_in).into(),
                    row.created_ms.into(),
                ],
            ))
            .await;
        match result {
            Ok(_) => Ok(()),
            Err(err) => Err(classify_account_write_error(err)),
        }
    }

    pub async fn list_accounts(&self) -> AppResult<Vec<AccountRow>> {
        let rows = self
            .db
            .connection()
            .query_all(Statement::from_string(
                Sqlite,
                "SELECT id, connector, label, address, address_confirmed,
                        provider_account_id, access, state, needs_sign_in, created_ms
                 FROM connector_accounts
                 ORDER BY created_ms ASC, id ASC",
            ))
            .await?;
        rows.into_iter()
            .map(|row| parse_account_row(&row).map_err(AppError::from))
            .collect()
    }

    pub async fn list_active_accounts(&self) -> AppResult<Vec<AccountRow>> {
        let rows = self
            .db
            .connection()
            .query_all(Statement::from_string(
                Sqlite,
                "SELECT id, connector, label, address, address_confirmed,
                        provider_account_id, access, state, needs_sign_in, created_ms
                 FROM connector_accounts
                 WHERE state = 'active'
                 ORDER BY created_ms ASC, id ASC",
            ))
            .await?;
        rows.into_iter()
            .map(|row| parse_account_row(&row).map_err(AppError::from))
            .collect()
    }

    pub async fn list_removing_accounts(&self) -> AppResult<Vec<AccountRow>> {
        let rows = self
            .db
            .connection()
            .query_all(Statement::from_string(
                Sqlite,
                "SELECT id, connector, label, address, address_confirmed,
                        provider_account_id, access, state, needs_sign_in, created_ms
                 FROM connector_accounts
                 WHERE state = 'removing'
                 ORDER BY created_ms ASC, id ASC",
            ))
            .await?;
        rows.into_iter()
            .map(|row| parse_account_row(&row).map_err(AppError::from))
            .collect()
    }

    pub async fn find_account_by_id(&self, id: &str) -> AppResult<Option<AccountRow>> {
        let row = self
            .db
            .connection()
            .query_one(Statement::from_sql_and_values(
                Sqlite,
                "SELECT id, connector, label, address, address_confirmed,
                        provider_account_id, access, state, needs_sign_in, created_ms
                 FROM connector_accounts
                 WHERE id = ?",
                [id.into()],
            ))
            .await?;
        row.map(|r| parse_account_row(&r).map_err(AppError::from))
            .transpose()
    }

    pub async fn find_active_by_connector_label(
        &self,
        connector: &str,
        label: &str,
    ) -> AppResult<Option<AccountRow>> {
        let row = self
            .db
            .connection()
            .query_one(Statement::from_sql_and_values(
                Sqlite,
                "SELECT id, connector, label, address, address_confirmed,
                        provider_account_id, access, state, needs_sign_in, created_ms
                 FROM connector_accounts
                 WHERE connector = ? AND label = ? AND state = 'active'",
                [connector.into(), label.into()],
            ))
            .await?;
        row.map(|r| parse_account_row(&r).map_err(AppError::from))
            .transpose()
    }

    pub async fn set_access(&self, id: &str, access: AccountAccess) -> AppResult<bool> {
        let updated = self
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "UPDATE connector_accounts SET access = ? WHERE id = ? AND state = 'active'",
                [access.as_str().into(), id.into()],
            ))
            .await?;
        Ok(updated.rows_affected() == 1)
    }

    pub async fn set_needs_sign_in(&self, id: &str, needs_sign_in: bool) -> AppResult<bool> {
        let updated = self
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "UPDATE connector_accounts SET needs_sign_in = ? WHERE id = ? AND state = 'active'",
                [i64::from(needs_sign_in).into(), id.into()],
            ))
            .await?;
        Ok(updated.rows_affected() == 1)
    }

    pub async fn rename_account(&self, id: &str, label: &str) -> Result<bool, AccountDbError> {
        let result = self
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "UPDATE connector_accounts SET label = ? WHERE id = ? AND state = 'active'",
                [label.into(), id.into()],
            ))
            .await;
        match result {
            Ok(updated) => Ok(updated.rows_affected() == 1),
            Err(err) => Err(classify_account_write_error(err)),
        }
    }

    pub async fn set_account_state(&self, id: &str, state: AccountRowState) -> AppResult<bool> {
        let updated = self
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "UPDATE connector_accounts SET state = ? WHERE id = ?",
                [state.as_str().into(), id.into()],
            ))
            .await?;
        Ok(updated.rows_affected() == 1)
    }

    pub async fn update_account_address(
        &self,
        id: &str,
        address: Option<&str>,
        confirmed: bool,
    ) -> AppResult<bool> {
        let updated = self
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "UPDATE connector_accounts
                 SET address = ?, address_confirmed = ?
                 WHERE id = ? AND state = 'active'",
                [
                    address.map(str::to_string).into(),
                    i64::from(confirmed).into(),
                    id.into(),
                ],
            ))
            .await?;
        Ok(updated.rows_affected() == 1)
    }

    /// Rebinds an existing active local row to a new provider account id after a confirmed
    /// same-account reconnect, clearing `needs_sign_in` and applying the freshly confirmed access.
    pub async fn swap_provider_account(
        &self,
        id: &str,
        new_provider_account_id: &str,
        access: AccountAccess,
        address: Option<&str>,
        confirmed: bool,
    ) -> Result<bool, AccountDbError> {
        let result = self
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "UPDATE connector_accounts
                 SET provider_account_id = ?, access = ?, address = ?,
                     address_confirmed = ?, needs_sign_in = 0
                 WHERE id = ? AND state = 'active'",
                [
                    new_provider_account_id.into(),
                    access.as_str().into(),
                    address.map(str::to_string).into(),
                    i64::from(confirmed).into(),
                    id.into(),
                ],
            ))
            .await;
        match result {
            Ok(updated) => Ok(updated.rows_affected() == 1),
            Err(err) => Err(classify_account_write_error(err)),
        }
    }

    pub async fn delete_account(&self, id: &str) -> AppResult<bool> {
        let txn = self.db.connection().begin().await?;
        txn.execute(Statement::from_sql_and_values(
            Sqlite,
            "DELETE FROM connector_writes WHERE account_id = ?",
            [id.into()],
        ))
        .await?;
        let deleted = txn
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "DELETE FROM connector_accounts WHERE id = ?",
                [id.into()],
            ))
            .await?;
        txn.commit().await?;
        Ok(deleted.rows_affected() == 1)
    }

    /// Atomically replaces `old_id` (and deletes its change ledger rows) with `new_row` under the
    /// same `(connector, label)` when the person answers "a different account" during reconnect.
    pub async fn replace_account_with_new(
        &self,
        old_id: &str,
        new_row: &AccountRow,
    ) -> Result<bool, AccountDbError> {
        let txn = self
            .db
            .connection()
            .begin()
            .await
            .map_err(|err| AccountDbError::Db(AppError::from(err)))?;
        txn.execute(Statement::from_sql_and_values(
            Sqlite,
            "DELETE FROM connector_writes WHERE account_id = ?",
            [old_id.into()],
        ))
        .await
        .map_err(|err| AccountDbError::Db(AppError::from(err)))?;
        let deleted = txn
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "DELETE FROM connector_accounts WHERE id = ? AND state = 'active'",
                [old_id.into()],
            ))
            .await
            .map_err(|err| AccountDbError::Db(AppError::from(err)))?;
        if deleted.rows_affected() != 1 {
            return Ok(false);
        }
        let inserted = txn
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "INSERT INTO connector_accounts (
                    id, connector, label, address, address_confirmed,
                    provider_account_id, access, state, needs_sign_in, created_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                [
                    new_row.id.clone().into(),
                    new_row.connector.clone().into(),
                    new_row.label.clone().into(),
                    new_row.address.clone().into(),
                    i64::from(new_row.address_confirmed).into(),
                    new_row.provider_account_id.clone().into(),
                    new_row.access.as_str().into(),
                    new_row.state.as_str().into(),
                    i64::from(new_row.needs_sign_in).into(),
                    new_row.created_ms.into(),
                ],
            ))
            .await;
        match inserted {
            Ok(_) => {
                txn.commit()
                    .await
                    .map_err(|err| AccountDbError::Db(AppError::from(err)))?;
                Ok(true)
            }
            Err(err) => Err(classify_account_write_error(err)),
        }
    }

    /// Counts change ledger rows recorded for `account_id` at or after `since_ms` (used for
    /// `recentChanges` wording in `confirm_identity`; never skips the prompt).
    pub async fn count_recent_writes_for_account(
        &self,
        account_id: &str,
        since_ms: i64,
    ) -> AppResult<i32> {
        let row = self
            .db
            .connection()
            .query_one(Statement::from_sql_and_values(
                Sqlite,
                "SELECT COUNT(*) AS cnt
                 FROM connector_writes
                 WHERE account_id = ? AND updated_ms >= ?",
                [account_id.into(), since_ms.into()],
            ))
            .await?;
        let count: i64 = match row {
            Some(r) => r.try_get("", "cnt").map_err(AppError::from)?,
            None => 0,
        };
        Ok(i32::try_from(count).unwrap_or(i32::MAX))
    }

    /// Claims a change intent in one SQLite transaction before `before_send` and `Provider::run`.
    pub async fn claim_write(&self, claim: ClaimWrite<'_>) -> AppResult<ClaimOutcome> {
        let txn = self.db.connection().begin().await?;
        let existing = txn
            .query_one(Statement::from_sql_and_values(
                Sqlite,
                "SELECT intent, account_id, connector, action, input_hash, attempt,
                        state, result, created_ms, updated_ms
                 FROM connector_writes
                 WHERE intent = ?",
                [claim.intent.into()],
            ))
            .await?;

        let Some(row) = existing else {
            let attempt = Ulid::new().to_string();
            txn.execute(Statement::from_sql_and_values(
                Sqlite,
                "INSERT INTO connector_writes (
                    intent, account_id, connector, action, input_hash, attempt,
                    state, result, created_ms, updated_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, 'sending', NULL, ?, ?)",
                [
                    claim.intent.into(),
                    claim.account_id.into(),
                    claim.connector.into(),
                    claim.action.into(),
                    claim.input_hash.into(),
                    attempt.clone().into(),
                    claim.now_ms.into(),
                    claim.now_ms.into(),
                ],
            ))
            .await?;
            txn.commit().await?;
            return Ok(ClaimOutcome::Claimed {
                attempt,
                previous_unknown_input_hash: None,
                previous_unknown_updated_ms: None,
                first_sent_ms: claim.now_ms,
            });
        };

        let existing = parse_write_row(&row)?;
        let outcome = match existing.state {
            WriteRowState::Done => {
                if existing.input_hash == claim.input_hash {
                    ClaimOutcome::AlreadyDone {
                        result: existing.result,
                        at_ms: existing.updated_ms,
                    }
                } else {
                    ClaimOutcome::KeyReusedWithDifferentInput
                }
            }
            WriteRowState::Sending
                if claim.now_ms.saturating_sub(existing.updated_ms) < claim.sending_stale_ms =>
            {
                ClaimOutcome::InFlight
            }
            WriteRowState::Sending | WriteRowState::Unknown => {
                if !claim.after_check {
                    ClaimOutcome::WriteUnresolved {
                        sent_at_ms: existing.created_ms,
                    }
                } else {
                    // Keep `created_ms` as the original first send time so any release
                    // back to `unknown` preserves it, while bumping `updated_ms` so the
                    // new attempt gets a full 90 s in-flight window.
                    let attempt = Ulid::new().to_string();
                    let updated = txn
                        .execute(Statement::from_sql_and_values(
                            Sqlite,
                            "UPDATE connector_writes
                             SET input_hash = ?, attempt = ?, state = 'sending', updated_ms = ?
                             WHERE intent = ? AND attempt = ?",
                            [
                                claim.input_hash.into(),
                                attempt.clone().into(),
                                claim.now_ms.into(),
                                claim.intent.into(),
                                existing.attempt.into(),
                            ],
                        ))
                        .await?;
                    if updated.rows_affected() == 1 {
                        ClaimOutcome::Claimed {
                            attempt,
                            previous_unknown_input_hash: Some(existing.input_hash),
                            previous_unknown_updated_ms: Some(existing.updated_ms),
                            first_sent_ms: existing.created_ms,
                        }
                    } else {
                        ClaimOutcome::InFlight
                    }
                }
            }
        };

        txn.commit().await?;
        Ok(outcome)
    }

    /// Marks an in-flight attempt `done` only if its attempt id still owns the `sending` row.
    pub async fn settle_done(
        &self,
        intent: &str,
        attempt: &str,
        result_json: Option<&str>,
        now_ms: i64,
    ) -> AppResult<bool> {
        let updated = self
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "UPDATE connector_writes
                 SET state = 'done', result = ?, updated_ms = ?
                 WHERE intent = ? AND attempt = ? AND state = 'sending'",
                [
                    result_json.map(str::to_string).into(),
                    now_ms.into(),
                    intent.into(),
                    attempt.into(),
                ],
            ))
            .await?;
        Ok(updated.rows_affected() == 1)
    }

    /// Marks an in-flight attempt `unknown` only if its attempt id still owns the `sending` row.
    pub async fn settle_unknown(
        &self,
        intent: &str,
        attempt: &str,
        now_ms: i64,
    ) -> AppResult<bool> {
        let updated = self
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "UPDATE connector_writes
                 SET state = 'unknown', updated_ms = ?
                 WHERE intent = ? AND attempt = ? AND state = 'sending'",
                [now_ms.into(), intent.into(), attempt.into()],
            ))
            .await?;
        Ok(updated.rows_affected() == 1)
    }

    /// Releases a claimed attempt that did not execute: deletes the row on a first attempt, or
    /// restores `unknown` (preserving the original `created_ms`, `input_hash`, and `updated_ms`)
    /// on a second attempt made with `after_check`.
    pub async fn release_attempt(
        &self,
        intent: &str,
        attempt: &str,
        restore_unknown: Option<(&str, i64)>,
    ) -> AppResult<bool> {
        let rows = match restore_unknown {
            None => self
                .db
                .connection()
                .execute(Statement::from_sql_and_values(
                    Sqlite,
                    "DELETE FROM connector_writes
                         WHERE intent = ? AND attempt = ? AND state = 'sending'",
                    [intent.into(), attempt.into()],
                ))
                .await?
                .rows_affected(),
            Some((previous_input_hash, previous_updated_ms)) => self
                .db
                .connection()
                .execute(Statement::from_sql_and_values(
                    Sqlite,
                    "UPDATE connector_writes
                         SET state = 'unknown', input_hash = ?, updated_ms = ?
                         WHERE intent = ? AND attempt = ? AND state = 'sending'",
                    [
                        previous_input_hash.into(),
                        previous_updated_ms.into(),
                        intent.into(),
                        attempt.into(),
                    ],
                ))
                .await?
                .rows_affected(),
        };
        Ok(rows == 1)
    }

    /// Removes ledger rows whose latest attempt or settlement (`updated_ms`) is older than
    /// `cutoff_ms`, sparing any attempt that is still actively sending (updated after
    /// `stale_sending_cutoff_ms`).
    pub async fn purge_expired_writes(
        &self,
        cutoff_ms: i64,
        stale_sending_cutoff_ms: i64,
    ) -> AppResult<u64> {
        let deleted = self
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "DELETE FROM connector_writes
                 WHERE updated_ms <= ?
                   AND NOT (state = 'sending' AND updated_ms > ?)",
                [cutoff_ms.into(), stale_sending_cutoff_ms.into()],
            ))
            .await?;
        Ok(deleted.rows_affected())
    }

    pub async fn find_write_by_intent(&self, intent: &str) -> AppResult<Option<WriteRow>> {
        let row = self
            .db
            .connection()
            .query_one(Statement::from_sql_and_values(
                Sqlite,
                "SELECT intent, account_id, connector, action, input_hash, attempt,
                        state, result, created_ms, updated_ms
                 FROM connector_writes
                 WHERE intent = ?",
                [intent.into()],
            ))
            .await?;
        row.map(|r| parse_write_row(&r).map_err(AppError::from))
            .transpose()
    }

    pub async fn list_writes(&self) -> AppResult<Vec<WriteRow>> {
        let rows = self
            .db
            .connection()
            .query_all(Statement::from_string(
                Sqlite,
                "SELECT intent, account_id, connector, action, input_hash, attempt,
                        state, result, created_ms, updated_ms
                 FROM connector_writes
                 ORDER BY created_ms ASC, intent ASC",
            ))
            .await?;
        rows.into_iter()
            .map(|r| parse_write_row(&r).map_err(AppError::from))
            .collect()
    }

    /// Shifts all `connector_writes` timestamps backward by `delta_ms` so tests can simulate
    /// 90-second stale sends and 24-hour ledger expiry without waiting real time.
    #[cfg(any(test, debug_assertions))]
    pub async fn age_writes_by_ms(&self, delta_ms: i64) -> AppResult<u64> {
        let updated = self
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "UPDATE connector_writes
                 SET created_ms = created_ms - ?, updated_ms = updated_ms - ?",
                [delta_ms.into(), delta_ms.into()],
            ))
            .await?;
        Ok(updated.rows_affected())
    }

    /// Drops the connector tables so tests can prove a refusal happened without touching SQLite.
    #[cfg(any(test, debug_assertions))]
    pub async fn drop_tables_for_test(&self) -> AppResult<()> {
        let conn = self.db.connection();
        conn.execute_unprepared("DROP TABLE IF EXISTS connector_writes")
            .await?;
        conn.execute_unprepared("DROP TABLE IF EXISTS connector_accounts")
            .await?;
        Ok(())
    }
}

fn classify_account_write_error(err: DbErr) -> AccountDbError {
    let text = err.to_string();
    if text.contains("UNIQUE constraint failed") {
        if text.contains("provider_account_id") {
            return AccountDbError::DuplicateProviderAccount;
        }
        if text.contains("connector_accounts.connector, connector_accounts.label")
            || text.contains("idx_connector_accounts_active_label")
        {
            return AccountDbError::DuplicateLabel;
        }
    }
    AccountDbError::Db(AppError::from(err))
}

fn parse_account_row(row: &QueryResult) -> Result<AccountRow, DbErr> {
    let access_raw: String = row.try_get("", "access")?;
    let state_raw: String = row.try_get("", "state")?;
    let address_confirmed: i64 = row.try_get("", "address_confirmed")?;
    let needs_sign_in: i64 = row.try_get("", "needs_sign_in")?;
    Ok(AccountRow {
        id: row.try_get("", "id")?,
        connector: row.try_get("", "connector")?,
        label: row.try_get("", "label")?,
        address: row.try_get("", "address")?,
        address_confirmed: address_confirmed != 0,
        provider_account_id: row.try_get("", "provider_account_id")?,
        access: AccountAccess::parse(&access_raw)?,
        state: AccountRowState::parse(&state_raw)?,
        needs_sign_in: needs_sign_in != 0,
        created_ms: row.try_get("", "created_ms")?,
    })
}

fn parse_write_row(row: &QueryResult) -> Result<WriteRow, DbErr> {
    let state_raw: String = row.try_get("", "state")?;
    Ok(WriteRow {
        intent: row.try_get("", "intent")?,
        account_id: row.try_get("", "account_id")?,
        connector: row.try_get("", "connector")?,
        action: row.try_get("", "action")?,
        input_hash: row.try_get("", "input_hash")?,
        attempt: row.try_get("", "attempt")?,
        state: WriteRowState::parse(&state_raw)?,
        result: row.try_get("", "result")?,
        created_ms: row.try_get("", "created_ms")?,
        updated_ms: row.try_get("", "updated_ms")?,
    })
}
