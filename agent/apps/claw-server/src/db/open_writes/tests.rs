use super::*;
use crate::db::{DATABASE_FILENAME, connect_and_migrate, migration::Migrator};
use sea_orm_migration::{MigrationTrait, MigratorTrait, async_trait};
use serde_json::json;

struct BeforeGuard;

#[async_trait::async_trait]
impl MigratorTrait for BeforeGuard {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        Migrator::migrations()
            .into_iter()
            .take_while(|m| m.name() != "m0035_open_skill_writes")
            .collect()
    }
}

#[tokio::test]
async fn upgrade_persists_only_fingerprints_and_expires_after_one_day() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(DATABASE_FILENAME);
    let (previous, _) = connect_and_migrate::<BeforeGuard>(&path).await?;
    previous.close().await?;
    let inputs = serde_json::from_value(json!({"title":"Example", "options":[{"x":true,"y":2}]}))?;
    let reordered = serde_json::from_str(r#"{"options":[{"y":2,"x":true}],"title":"Example"}"#)?;
    let store = OpenWrites::new(Database::open(&path).await?);
    {
        let attempt = store
            .try_begin("neo-cart", &inputs, false)
            .await?
            .ok_or_else(|| anyhow::anyhow!("first run was refused"))?;
        assert!(
            store
                .try_begin("neo-cart", &reordered, true)
                .await?
                .is_none()
        );
        attempt.open(&["Example x1".to_string()]).await?;
        assert!(
            store
                .try_begin("neo-cart", &reordered, true)
                .await?
                .is_none()
        );
    }
    store.db.close().await?;
    let store = OpenWrites::new(Database::open(&path).await?);
    let db = store.db.connection();
    let row = db
        .query_one(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT write_key, baseline_json FROM open_skill_writes",
        ))
        .await?
        .ok_or_else(|| anyhow::anyhow!("missing open write"))?;
    assert!(!row.try_get::<String>("", "write_key")?.contains("Example"));
    assert!(
        !row.try_get::<String>("", "baseline_json")?
            .contains("Example")
    );
    assert!(
        store
            .try_begin("neo-cart", &reordered, false)
            .await?
            .is_none()
    );
    assert!(
        store
            .try_begin("neo-other", &inputs, false)
            .await?
            .is_some()
    );
    let different =
        serde_json::from_value(json!({"title":"Example", "options":[{"x":false,"y":2}]}))?;
    assert!(
        store
            .try_begin("neo-cart", &different, false)
            .await?
            .is_some()
    );

    for (age, expired) in [(TTL_MS - 60_000, false), (TTL_MS + 1, true)] {
        db.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE open_skill_writes SET opened_at_ms = ?",
            [(now_epoch_ms() - age).into()],
        ))
        .await?;
        assert_eq!(
            store.try_begin("neo-cart", &inputs, false).await?.is_some(),
            expired
        );
    }
    Ok(())
}
