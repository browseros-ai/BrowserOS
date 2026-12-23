use super::*;
use crate::db::{DATABASE_FILENAME, Migrator, connect_and_migrate, open_writes::OpenWrites};
use anyhow::Context;
use browseros_decide::proof::{Activation, Expect, Proof};
use sea_orm_migration::{MigrationTrait, MigratorTrait, async_trait};
use serde_json::json;

#[tokio::test]
async fn upgrade_preserves_existing_records_and_replays_expiry() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(DATABASE_FILENAME);
    let db = Database::open(&path).await?;
    Migrator::down(db.connection(), Some(1)).await?;
    db.close().await?;
    let db = Database::open(&path).await?;
    db.connection()
        .execute_unprepared(
            "INSERT INTO pursue_open_writes VALUES
         ('Default', 'https://shop.test', 'old', unixepoch()-86401, '{}')",
        )
        .await?;
    let store = Arc::new(Store::new(db));
    let scope = store.site("Default".into(), "https://shop.test".into());
    assert!(scope.previous().await?.is_none());
    assert!(scope.claim());
    let concurrent = store.site("Default".into(), "https://shop.test".into());
    assert!(concurrent.previous().await?.is_none());
    assert!(!concurrent.claim());
    assert!(
        store
            .site("Other".into(), "https://shop.test".into())
            .claim()
    );
    drop(scope);
    assert!(concurrent.claim());
    Ok(())
}

struct BeforePursue;

#[async_trait::async_trait]
impl MigratorTrait for BeforePursue {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        Migrator::migrations()
            .into_iter()
            .take_while(|m| m.name() != "m0036_pursue_open_writes")
            .collect()
    }
}

#[tokio::test]
async fn both_guards_survive_upgrade_and_migration_repair_and_expire_independently()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(DATABASE_FILENAME);
    let prior = BeforePursue::migrations();
    assert_eq!(
        prior.last().context("previous schema")?.name(),
        "m0035_open_skill_writes"
    );
    let (connection, migration) = connect_and_migrate::<BeforePursue>(&path).await?;
    let db = Database {
        connection,
        migration,
    };
    let inputs = serde_json::from_value(json!({"product":"Mint"}))?;
    let saved = OpenWrites::new(db.clone());
    saved
        .try_begin("add-mint", &inputs, false)
        .await?
        .context("initial skill attempt")?
        .open(&["Mint x1".into()])
        .await?;
    drop(saved);
    db.close().await?;

    let db = Database::open(&path).await?;
    let saved = OpenWrites::new(db.clone());
    assert!(saved.try_begin("add-mint", &inputs, false).await?.is_none());
    let writes = Arc::new(Store::new(db.clone()));
    let site = writes.site("Default".into(), "https://shop.test".into());
    let write = OpenWrite {
        proof: Proof {
            identified_by: vec!["Mint".into()],
            expect: Some(Expect {
                at: "https://shop.test/orders".into(),
                text: vec!["Mint".into()],
            }),
        },
        baseline: vec!["order #1 mint".into()],
        control: Activation {
            role: "button".into(),
            name: "Place order".into(),
            form: None,
            enter: false,
        },
    };
    assert_eq!(site.begin(&write).await, Ok(()));
    drop(site);
    drop(writes);
    drop(saved);
    // Simulate an older doctor's ledger repair. Reapplying the two
    // migrations must leave unresolved attempts in both tables intact.
    db.connection().execute_unprepared(
        "DELETE FROM seaql_migrations WHERE version IN ('m0035_open_skill_writes', 'm0036_pursue_open_writes')",
    ).await?;
    db.close().await?;

    let db = Database::open(&path).await?;
    let saved = OpenWrites::new(db.clone());
    let writes = Arc::new(Store::new(db.clone()));
    let site = writes.site("Default".into(), "https://shop.test".into());
    db.connection()
        .execute_unprepared("UPDATE pursue_open_writes SET created_at=unixepoch()-86340")
        .await?;
    let (_, retained) = site.previous().await?.context("missing Pursue write")?;
    assert_eq!(retained.proof, write.proof);
    assert_eq!(retained.baseline, write.baseline);
    assert_eq!(retained.control.name, write.control.name);
    assert_eq!(site.age_past_expiry().await?, 1);
    assert!(site.previous().await?.is_none());
    assert!(saved.try_begin("add-mint", &inputs, false).await?.is_none());
    let retry = saved
        .try_begin("add-mint", &inputs, true)
        .await?
        .context("skill recheck")?;
    assert!(retry.is_recheck());
    assert_eq!(
        retry.new_records(&["Mint x1".into(), "Mint x2".into()]),
        ["Mint x2"]
    );
    Ok(())
}
