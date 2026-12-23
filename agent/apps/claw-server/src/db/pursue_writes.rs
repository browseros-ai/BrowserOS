//! One unresolved write per browser profile and origin. The SQLite insert
//! is the last durable barrier before the driver may send input.
use crate::{db::Database, error::AppResult};
use browseros_decide::{
    gate::Handback,
    proof::{Journal, OpenWrite},
};
use sea_orm::{ConnectionTrait, DatabaseBackend::Sqlite, Statement};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

type Site = (String, String);

pub(crate) struct Store {
    db: Database,
    // Do not let a concurrent afterCheck release a write still in flight.
    active: Mutex<HashMap<Site, String>>,
}

pub(crate) struct Reservation {
    store: Arc<Store>,
    site: Site,
    run: String,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Ok(mut active) = self.store.active.lock()
            && active.get(&self.site) == Some(&self.run)
        {
            active.remove(&self.site);
        }
    }
}

impl Store {
    pub fn new(db: Database) -> Self {
        Self {
            db,
            active: Mutex::default(),
        }
    }

    pub fn site(self: &Arc<Self>, profile: String, origin: String) -> Reservation {
        Reservation {
            store: self.clone(),
            site: (profile, origin),
            run: Uuid::new_v4().to_string(),
        }
    }
}

impl Reservation {
    // A read needs exclusive access only when it finds a pending record.
    // Hold the claim through reconciliation and any subsequent write.
    pub fn claim(&self) -> bool {
        let Ok(mut active) = self.store.active.lock() else {
            return false;
        };
        active
            .entry(self.site.clone())
            .or_insert_with(|| self.run.clone())
            == &self.run
    }

    pub async fn previous(&self) -> AppResult<Option<(String, OpenWrite)>> {
        let db = self.store.db.connection();
        db.execute_unprepared(
            "DELETE FROM pursue_open_writes WHERE created_at <= unixepoch() - 86400",
        )
        .await?;
        let row = db
            .query_one(Statement::from_sql_and_values(
                Sqlite,
                "SELECT run_id,proof_json FROM pursue_open_writes WHERE profile=? AND origin=?",
                [self.site.0.clone().into(), self.site.1.clone().into()],
            ))
            .await?;
        row.map(|row| {
            let value: String = row.try_get("", "proof_json")?;
            Ok((row.try_get("", "run_id")?, serde_json::from_str(&value)?))
        })
        .transpose()
    }

    #[cfg(test)]
    pub(crate) async fn age_past_expiry(&self) -> AppResult<u64> {
        Ok(self.store.db.connection().execute(Statement::from_sql_and_values(
            Sqlite,
            "UPDATE pursue_open_writes SET created_at=unixepoch()-86401 WHERE profile=? AND origin=?",
            [self.site.0.clone().into(), self.site.1.clone().into()],
        )).await?.rows_affected())
    }

    /// Match the run too, so a late cleanup cannot delete a newer claim.
    pub async fn clear(&self, run: &str) -> AppResult<bool> {
        Ok(self
            .store
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "DELETE FROM pursue_open_writes WHERE profile=? AND origin=? AND run_id=?",
                [
                    self.site.0.clone().into(),
                    self.site.1.clone().into(),
                    run.into(),
                ],
            ))
            .await?
            .rows_affected()
            == 1)
    }
    pub async fn confirmed(&self) -> AppResult<()> {
        self.clear(&self.run).await?;
        Ok(())
    }
}

impl Journal for Reservation {
    async fn begin(&self, write: &OpenWrite) -> Result<(), Handback> {
        if !self.claim() {
            return Err(Handback::WriteUnresolved);
        }
        // A navigation during the initial observation must never bind the
        // proof to a different site from the one checked at admission.
        let at = write
            .proof
            .expect
            .as_ref()
            .and_then(|e| url::Url::parse(&e.at).ok())
            .ok_or(Handback::ProofUnavailable)?;
        if at.origin().ascii_serialization() != self.site.1 {
            return Err(Handback::TargetUnverified);
        }
        let value = serde_json::to_string(write).map_err(|_| Handback::ProofUnavailable)?;
        let inserted = self
            .store
            .db
            .connection()
            .execute(Statement::from_sql_and_values(
                Sqlite,
                "INSERT INTO pursue_open_writes (profile, origin, run_id, created_at, proof_json)
                 VALUES (?, ?, ?, unixepoch(), ?) ON CONFLICT(profile, origin) DO NOTHING",
                [
                    self.site.0.clone().into(),
                    self.site.1.clone().into(),
                    self.run.clone().into(),
                    value.into(),
                ],
            ))
            .await
            .map_err(|_| Handback::ProofUnavailable)?;
        if inserted.rows_affected() == 1 {
            Ok(())
        } else {
            Err(Handback::WriteUnresolved)
        }
    }
}

#[cfg(test)]
mod tests;
