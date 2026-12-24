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
            .try_begin("neo-cart", "Default", &inputs, false)
            .await?
            .ok_or_else(|| anyhow::anyhow!("first run was refused"))?;
        assert!(
            store
                .try_begin("neo-cart", "Default", &reordered, true)
                .await?
                .is_none()
        );
        attempt.open(&["Example x1".to_string()]).await?;
        assert!(
            store
                .try_begin("neo-cart", "Default", &reordered, true)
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
            .try_begin("neo-cart", "Default", &reordered, false)
            .await?
            .is_none()
    );
    assert!(
        store
            .try_begin("neo-other", "Default", &inputs, false)
            .await?
            .is_some()
    );
    let different =
        serde_json::from_value(json!({"title":"Example", "options":[{"x":false,"y":2}]}))?;
    assert!(
        store
            .try_begin("neo-cart", "Default", &different, false)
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
            store
                .try_begin("neo-cart", "Default", &inputs, false)
                .await?
                .is_some(),
            expired
        );
    }
    Ok(())
}

#[tokio::test]
async fn reservations_are_isolated_by_profile_directory() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(DATABASE_FILENAME);
    let (db, _) = connect_and_migrate::<Migrator>(&path).await?;
    db.close().await?;
    let store = OpenWrites::new(Database::open(&path).await?);
    let inputs: Map<String, Value> = serde_json::from_value(json!({"item":"book"}))?;

    let profile_a = store
        .try_begin("neo-cart", "profile-a", &inputs, false)
        .await?
        .ok_or_else(|| anyhow::anyhow!("profile A could not reserve"))?;
    profile_a.open(&[]).await?;
    drop(profile_a);

    // A profile-B recheck must start a distinct attempt, not borrow A's empty
    // baseline and treat B's pre-existing record as A's successful write.
    let profile_b = store
        .try_begin("neo-cart", "profile-b", &inputs, true)
        .await?
        .ok_or_else(|| anyhow::anyhow!("profile B was conflated with profile A"))?;
    assert!(!profile_b.is_recheck());
    profile_b.open(&["Book in B".to_string()]).await?;
    drop(profile_b);

    let retry_a = store
        .try_begin("neo-cart", "profile-a", &inputs, true)
        .await?
        .ok_or_else(|| anyhow::anyhow!("profile A reservation was consumed by B"))?;
    assert!(retry_a.is_recheck());
    assert_eq!(
        retry_a.new_records(&["Book in A".to_string()]),
        ["Book in A"]
    );
    Ok(())
}

#[tokio::test]
async fn ambiguous_legacy_reservations_block_every_profile_until_expiry() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(DATABASE_FILENAME);
    let (db, _) = connect_and_migrate::<Migrator>(&path).await?;
    db.close().await?;
    let store = OpenWrites::new(Database::open(&path).await?);
    let inputs: Map<String, Value> = serde_json::from_value(json!({"item":"book"}))?;
    let mut canonical = Value::Object(inputs.clone());
    canonical.sort_all_objects();
    let legacy_key = digest(serde_json::to_vec(&("neo-cart", canonical))?);
    store
        .db
        .connection()
        .execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO open_skill_writes (write_key, baseline_json, opened_at_ms) VALUES (?, ?, ?)",
            [legacy_key.into(), "[]".to_string().into(), now_epoch_ms().into()],
        ))
        .await?;

    assert!(
        store
            .try_begin("neo-cart", "profile-a", &inputs, true)
            .await?
            .is_none()
    );
    assert!(
        store
            .try_begin("neo-cart", "profile-b", &inputs, true)
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn another_store_cannot_recheck_a_reservation_before_owner_deadline() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(DATABASE_FILENAME);
    let (db, _) = connect_and_migrate::<Migrator>(&path).await?;
    db.close().await?;
    let first = OpenWrites::new(Database::open(&path).await?);
    let second = OpenWrites::new(Database::open(&path).await?);
    let inputs: Map<String, Value> = serde_json::from_value(json!({"item":"book"}))?;

    first
        .try_begin_with_window(
            "neo-cart",
            "Default",
            &inputs,
            false,
            std::time::Duration::from_secs(30),
        )
        .await?
        .ok_or_else(|| anyhow::anyhow!("first store could not reserve"))?
        .open(&["Book x1".into()])
        .await?;
    assert!(
        second
            .try_begin("neo-cart", "Default", &inputs, true)
            .await?
            .is_none()
    );

    second
        .db
        .connection()
        .execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE open_skill_writes SET owner_deadline_ms=?",
            [(now_epoch_ms() - 1).into()],
        ))
        .await?;
    let retry = second
        .try_begin("neo-cart", "Default", &inputs, true)
        .await?
        .ok_or_else(|| anyhow::anyhow!("expired owner reservation was not reclaimable"))?;
    assert_eq!(retry.new_records(&["Book x1".into()]), Vec::<String>::new());
    Ok(())
}
