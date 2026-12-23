//! A saved write outlives its task. Keep the pre-click evidence in SQLite and
//! exclude concurrent attempts in the server, even while reading the baseline.
use super::Database;
use crate::{clock::now_epoch_ms, error::AppResult};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, sync::Mutex};

const TTL_MS: i64 = 24 * 60 * 60 * 1000;

pub(crate) struct OpenWrites {
    db: Database,
    active: Mutex<HashSet<String>>,
}

/// The in-process reservation ends on cancellation too. The persistent row
/// only goes away on explicit resolution or expiry, never in Drop.
pub(crate) struct Attempt<'a> {
    store: &'a OpenWrites,
    key: String,
    baseline: Option<HashSet<String>>,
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
        }
    }

    /// None means the caller must stop before any browser invocation. Even
    /// afterCheck cannot race a still-running write or another recheck.
    pub(crate) async fn try_begin(
        &self,
        name: &str,
        inputs: &Map<String, Value>,
        after_check: bool,
    ) -> AppResult<Option<Attempt<'_>>> {
        let mut canonical = Value::Object(inputs.clone());
        canonical.sort_all_objects();
        let key = digest(serde_json::to_vec(&(name, canonical))?);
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
        };
        let db = self.db.connection();
        db.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "DELETE FROM open_skill_writes WHERE opened_at_ms <= ?",
            [(now_epoch_ms() - TTL_MS).into()],
        ))
        .await?;
        if let Some(row) = db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT baseline_json FROM open_skill_writes WHERE write_key = ?",
                [attempt.key.clone().into()],
            ))
            .await?
        {
            if !after_check {
                return Ok(None);
            }
            attempt.baseline = Some(serde_json::from_str(
                &row.try_get::<String>("", "baseline_json")?,
            )?);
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
        self.store
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT INTO open_skill_writes (write_key, baseline_json, opened_at_ms)
                 VALUES (?, ?, ?)
                 ON CONFLICT(write_key) DO UPDATE SET
                     baseline_json = excluded.baseline_json, opened_at_ms = excluded.opened_at_ms",
                [
                    self.key.clone().into(),
                    serde_json::to_string(&baseline)?.into(),
                    now_epoch_ms().into(),
                ],
            ))
            .await?;
        Ok(())
    }

    pub(crate) async fn resolve(&self) -> AppResult<()> {
        self.store
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "DELETE FROM open_skill_writes WHERE write_key = ?",
                [self.key.clone().into()],
            ))
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
