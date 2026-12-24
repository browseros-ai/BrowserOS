//! A saved write outlives its task. Keep the pre-click evidence in SQLite and
//! exclude concurrent attempts in the server, even while reading the baseline.
use super::Database;
use crate::{clock::now_epoch_ms, error::AppResult};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, sync::Mutex, time::Duration};

const TTL_MS: i64 = 24 * 60 * 60 * 1000;

pub(crate) struct OpenWrites {
    db: Database,
    active: Mutex<HashSet<String>>,
    owner_id: String,
}

/// The in-process reservation ends on cancellation too. The persistent row
/// only goes away on explicit resolution or expiry, never in Drop.
pub(crate) struct Attempt<'a> {
    store: &'a OpenWrites,
    key: String,
    baseline: Option<HashSet<String>>,
    owner_deadline_ms: i64,
    created: bool,
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        self.store
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

// Equality is all the guard needs. Keep raw inputs and page text out of this table.
fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

impl OpenWrites {
    pub(crate) fn new(db: Database) -> Self {
        Self {
            db,
            active: Mutex::default(),
            owner_id: uuid::Uuid::new_v4().to_string(),
        }
    }

    #[cfg(test)]
    pub(crate) async fn age_owner_deadlines(&self) -> AppResult<u64> {
        Ok(self
            .db
            .connection()
            .execute(Statement::from_string(
                DbBackend::Sqlite,
                format!(
                    "UPDATE open_skill_writes SET owner_deadline_ms={}",
                    now_epoch_ms() - 1
                ),
            ))
            .await?
            .rows_affected())
    }

    /// None means the caller must stop before any browser invocation. The
    /// profile directory is part of the reservation identity. Even afterCheck
    /// cannot race a still-running write or another recheck.
    #[cfg(test)]
    pub(crate) async fn try_begin(
        &self,
        name: &str,
        profile: &str,
        inputs: &Map<String, Value>,
        after_check: bool,
    ) -> AppResult<Option<Attempt<'_>>> {
        self.try_begin_with_window(name, profile, inputs, after_check, Duration::from_secs(60))
            .await
    }

    pub(crate) async fn try_begin_with_window(
        &self,
        name: &str,
        profile: &str,
        inputs: &Map<String, Value>,
        after_check: bool,
        owner_window: Duration,
    ) -> AppResult<Option<Attempt<'_>>> {
        let mut canonical = Value::Object(inputs.clone());
        canonical.sort_all_objects();
        let key = digest(serde_json::to_vec(&(profile, name, &canonical))?);
        let legacy_key = digest(serde_json::to_vec(&(name, canonical))?);
        if !self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone())
        {
            return Ok(None);
        }
        let mut attempt = Attempt {
            store: self,
            key,
            baseline: None,
            owner_deadline_ms: now_epoch_ms()
                .saturating_add(i64::try_from(owner_window.as_millis()).unwrap_or(i64::MAX)),
            created: false,
        };
        let db = self.db.connection();
        db.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "DELETE FROM open_skill_writes WHERE opened_at_ms <= ?",
            [(now_epoch_ms() - TTL_MS).into()],
        ))
        .await?;
        // Pre-profile rows cannot be assigned safely to a browser profile. Keep
        // them blocking until expiry rather than letting any profile consume a
        // reservation created by the older global key.
        if legacy_key != attempt.key
            && db
                .query_one(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "SELECT write_key FROM open_skill_writes WHERE write_key = ?",
                    [legacy_key.into()],
                ))
                .await?
                .is_some()
        {
            return Ok(None);
        }
        if let Some(row) = db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT baseline_json, owner_id, owner_deadline_ms FROM open_skill_writes WHERE write_key = ?",
                [attempt.key.clone().into()],
            ))
            .await?
        {
            if !after_check {
                return Ok(None);
            }
            let owner: String = row.try_get("", "owner_id")?;
            let deadline: i64 = row.try_get("", "owner_deadline_ms")?;
            if owner != self.owner_id {
                if deadline > now_epoch_ms() {
                    return Ok(None);
                }
                let claimed = db
                    .execute(Statement::from_sql_and_values(
                        DbBackend::Sqlite,
                        "UPDATE open_skill_writes SET owner_id=?, owner_deadline_ms=?, opened_at_ms=?
                         WHERE write_key=? AND owner_deadline_ms<=?",
                        [
                            self.owner_id.clone().into(),
                            attempt.owner_deadline_ms.into(),
                            now_epoch_ms().into(),
                            attempt.key.clone().into(),
                            now_epoch_ms().into(),
                        ],
                    ))
                    .await?;
                if claimed.rows_affected() != 1 {
                    return Ok(None);
                }
            }
            attempt.baseline = Some(serde_json::from_str(
                &row.try_get::<String>("", "baseline_json")?,
            )?);
        } else {
            let inserted = db
                .execute(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT INTO open_skill_writes (write_key, baseline_json, opened_at_ms, owner_id, owner_deadline_ms)
                     VALUES (?, '[]', ?, ?, ?) ON CONFLICT(write_key) DO NOTHING",
                    [
                        attempt.key.clone().into(),
                        now_epoch_ms().into(),
                        self.owner_id.clone().into(),
                        attempt.owner_deadline_ms.into(),
                    ],
                ))
                .await?;
            if inserted.rows_affected() != 1 {
                return Ok(None);
            }
            attempt.created = true;
        }
        Ok(Some(attempt))
    }
}

impl Attempt<'_> {
    pub(crate) fn is_recheck(&self) -> bool {
        self.baseline.is_some()
    }

    pub(crate) fn new_records(&self, records: &[String]) -> Vec<String> {
        let Some(baseline) = &self.baseline else {
            return Vec::new();
        };
        records
            .iter()
            .filter(|line| !baseline.contains(&digest(line)))
            .cloned()
            .collect()
    }

    /// Replace the earlier baseline in one statement, with no unguarded
    /// interval between a negative recheck and its authorized retry.
    pub(crate) async fn open(&self, records: &[String]) -> AppResult<()> {
        let baseline: HashSet<_> = records.iter().map(digest).collect();
        let updated = if self.created {
            self.store
                .db
                .connection()
                .execute(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "UPDATE open_skill_writes SET baseline_json=?, opened_at_ms=?, owner_deadline_ms=?
                     WHERE write_key=? AND owner_id=?",
                    [
                        serde_json::to_string(&baseline)?.into(),
                        now_epoch_ms().into(),
                        self.owner_deadline_ms.into(),
                        self.key.clone().into(),
                        self.store.owner_id.clone().into(),
                    ],
                ))
                .await?
        } else {
            // A recheck inherits the earlier baseline. Replacing it here would
            // let a later pre-send handback erase evidence from the first run.
            self.store
                .db
                .connection()
                .execute(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "UPDATE open_skill_writes SET owner_deadline_ms=? WHERE write_key=? AND owner_id=?",
                    [
                        self.owner_deadline_ms.into(),
                        self.key.clone().into(),
                        self.store.owner_id.clone().into(),
                    ],
                ))
                .await?
        };
        if updated.rows_affected() != 1 {
            return Err(crate::error::AppError::Internal(
                "write reservation ownership was lost before dispatch".into(),
            ));
        }
        Ok(())
    }

    pub(crate) async fn resolve(&self) -> AppResult<()> {
        self.store
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "DELETE FROM open_skill_writes WHERE write_key = ? AND owner_id = ?",
                [self.key.clone().into(), self.store.owner_id.clone().into()],
            ))
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
