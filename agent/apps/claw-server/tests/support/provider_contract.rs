//! Reusable contract suite for the `Provider` port (design section 6).
//!
//! Runs against `Synthetic` here and against the `Composio` adapter (backed by its local
//! fake server) in ticket 07 so both adapters hold the exact same behavioral contract.
#![allow(dead_code)]

use claw_server::services::connectors::{
    provider::{Provider, ProviderAccountStatus, ProviderError},
    types::{ProviderAccountId, RejectKind},
};
use serde_json::{Value, json};
use std::sync::Arc;
use url::Url;

/// Fixture inputs supplied by an adapter so the shared contract suite can exercise all
/// nine `Provider` port methods without knowing adapter internals.
pub struct ProviderContractFixture {
    /// Adapter constructed with an accepted key and a user who owns `active_account`,
    /// `unprepared_account`, and `disabled_account`.
    pub provider: Arc<dyn Provider>,
    /// Adapter whose upstream key or relay auth is rejected (must fail `accounts()` with
    /// `Unauthorized` or `RelayRefusedBeforeSend { kind: RejectKind::Permission, .. }`).
    pub rejected_key_provider: Arc<dyn Provider>,
    /// Connector id present in `catalog` and supporting `link` (e.g. `"gmail"`).
    pub connector: String,
    /// Action belonging to `connector` that succeeds with `action_input` (e.g. `"GMAIL_FETCH_EMAILS"`).
    pub action_name: String,
    pub action_input: Value,
    /// Active, non-disabled account owned by this user; included in `prepare`.
    pub active_account: ProviderAccountId,
    /// Active, non-disabled account owned by this user; intentionally omitted from `prepare`.
    pub unprepared_account: ProviderAccountId,
    /// Active account owned by this user whose upstream account or auth config is disabled.
    pub disabled_account: ProviderAccountId,
    /// Allowed `https` file download URL whose bytes are `expected_file_bytes`.
    pub allowed_file_url: Url,
    pub expected_file_bytes: Vec<u8>,
    /// Foreign-host `https` URL that `fetch_file` must refuse.
    pub foreign_file_url: Url,
    /// Plain `http` URL that `fetch_file` must refuse.
    pub insecure_file_url: Url,
}

fn contains_neo_key(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.contains_key("$neo") || map.values().any(contains_neo_key),
        Value::Array(items) => items.iter().any(contains_neo_key),
        _ => false,
    }
}

/// Runs the full `Provider` port contract suite against `fixture`.
pub async fn run_provider_contract_suite(fixture: ProviderContractFixture) -> anyhow::Result<()> {
    let provider = &fixture.provider;

    // 1. Catalog lists connectors and filters by query.
    let all_connectors = provider.catalog(None).await?;
    assert!(
        all_connectors.iter().any(|c| c.id == fixture.connector),
        "catalog(None) must include {}",
        fixture.connector
    );
    let filtered = provider.catalog(Some(&fixture.connector)).await?;
    assert!(
        filtered.iter().any(|c| c.id == fixture.connector),
        "catalog(Some(connector)) must match {}",
        fixture.connector
    );

    // 2. Search hydrates input schemas, respects connector filter and limit.
    let searched = provider
        .search("email", Some(&fixture.connector), 2)
        .await?;
    assert!(searched.len() <= 2, "search must respect limit");
    for spec in &searched {
        assert_eq!(spec.connector, fixture.connector);
        assert!(
            spec.input_schema.is_object(),
            "search must return hydrated object input_schema for {}",
            spec.action
        );
    }

    // 3. Single action lookup finds known actions and returns None for unknown ones.
    let spec = provider
        .action(&fixture.action_name)
        .await?
        .ok_or_else(|| anyhow::anyhow!("expected known action {}", fixture.action_name))?;
    assert_eq!(spec.action, fixture.action_name);
    assert_eq!(spec.connector, fixture.connector);
    assert!(spec.input_schema.is_object());
    assert!(
        provider
            .action("DEFINITELY_UNKNOWN_ACTION_999")
            .await?
            .is_none(),
        "unknown action must return None"
    );

    // 4. Accounts lists this user's accounts and marks disabled ones unusable.
    let accounts = provider.accounts().await?;
    let active = accounts
        .iter()
        .find(|a| a.id == fixture.active_account)
        .ok_or_else(|| anyhow::anyhow!("active_account missing from accounts()"))?;
    assert_eq!(active.status, ProviderAccountStatus::Active);
    assert!(!active.disabled);
    assert!(active.is_usable());

    let disabled = accounts
        .iter()
        .find(|a| a.id == fixture.disabled_account)
        .ok_or_else(|| anyhow::anyhow!("disabled_account missing from accounts()"))?;
    assert!(
        disabled.disabled,
        "disabled account must report disabled=true"
    );
    assert!(!disabled.is_usable());

    // 5. Rejected auth returns Unauthorized or RelayRefusedBeforeSend(Permission) on accounts().
    let bad_key = fixture.rejected_key_provider.accounts().await;
    assert!(
        matches!(
            bad_key,
            Err(ProviderError::Unauthorized
                | ProviderError::RelayRefusedBeforeSend {
                    kind: RejectKind::Permission,
                    ..
                })
        ),
        "rejected auth must fail accounts() with Unauthorized or RelayRefusedBeforeSend(Permission), got {bad_key:?}"
    );

    // 6. `prepare` pins exact usable accounts; `run` succeeds for pinned and refuses unpinned.
    provider
        .prepare(std::slice::from_ref(&fixture.active_account))
        .await?;
    let reply = provider
        .run(&fixture.active_account, &spec, &fixture.action_input)
        .await?;
    assert!(
        !contains_neo_key(reply.as_value()),
        "Provider::run must return Inert without $neo keys"
    );

    let unpinned = provider
        .run(&fixture.unprepared_account, &spec, &fixture.action_input)
        .await;
    assert!(
        matches!(unpinned, Err(ProviderError::RefusedBeforeRun { .. })),
        "run for an account outside the last prepare must be refused before running, got {unpinned:?}"
    );

    // 7. Reserved `instant_account` is always refused before running.
    let instant = provider
        .run(
            &ProviderAccountId::new("instant_account"),
            &spec,
            &json!({}),
        )
        .await;
    assert!(
        matches!(instant, Err(ProviderError::RefusedBeforeRun { .. })),
        "instant_account must be refused before running, got {instant:?}"
    );

    // 8. `link` creates a pending account with an https URL, and `delete` removes it.
    let link = provider
        .link(&fixture.connector, "opaque-contract-alias")
        .await?;
    assert_eq!(
        link.redirect_url.scheme(),
        "https",
        "link redirect_url must use https"
    );
    provider.delete(&link.pending_account_id).await?;
    let after_delete = provider.accounts().await?;
    assert!(
        !after_delete.iter().any(|a| a.id == link.pending_account_id),
        "deleted pending account must disappear from accounts()"
    );

    // 9. `fetch_file` enforces https, allow-listed host, and byte limit.
    let downloaded = provider
        .fetch_file(
            &fixture.allowed_file_url,
            u64::try_from(fixture.expected_file_bytes.len()).unwrap_or(u64::MAX),
        )
        .await?;
    assert_eq!(downloaded, fixture.expected_file_bytes);

    if !fixture.expected_file_bytes.is_empty() {
        let too_small = provider
            .fetch_file(
                &fixture.allowed_file_url,
                u64::try_from(fixture.expected_file_bytes.len() - 1).unwrap_or(0),
            )
            .await;
        assert!(
            matches!(
                too_small,
                Err(ProviderError::ReplyTooLarge { .. } | ProviderError::RefusedBeforeRun { .. })
            ),
            "fetch_file over limit must fail, got {too_small:?}"
        );
    }

    let foreign = provider.fetch_file(&fixture.foreign_file_url, 1024).await;
    assert!(
        matches!(
            foreign,
            Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::Permission,
                ..
            })
        ),
        "fetch_file must refuse foreign host, got {foreign:?}"
    );

    let insecure = provider.fetch_file(&fixture.insecure_file_url, 1024).await;
    assert!(
        matches!(
            insecure,
            Err(ProviderError::RefusedBeforeRun {
                kind: RejectKind::Permission,
                ..
            })
        ),
        "fetch_file must refuse plain http, got {insecure:?}"
    );

    Ok(())
}
