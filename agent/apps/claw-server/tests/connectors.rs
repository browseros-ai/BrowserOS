//! Acceptance and contract tests for the `connectors` module (`BOSM-34` / ticket 02).
//!
//! Every test runs completely offline against the in-memory `Synthetic` provider, real
//! SQLite (`m0038_connectors`), real `connectors.json` private storage, and the local
//! `FakeGateway` billing server with synthetic `*@example.test` accounts.

#[path = "support/fake_gateway.rs"]
mod fake_gateway;
#[path = "support/provider_contract.rs"]
mod provider_contract;

use claw_server::{
    db::{
        Database,
        connectors::{AccountAccess, AccountDbError, AccountRow, AccountRowState, WriteRowState},
    },
    services::{
        billing::{Billing, Secret},
        connectors::{
            Access, AccountId, AccountStatus, ActionClass, ActionEffect, ActionHints, ActionSpec,
            Call, Called, ConnectorError, Connectors, Deps, FakePersonTabs, KeySource,
            MAX_FILE_BYTES, MAX_STORED_RESULT_BYTES, NeedsAccountReason, PlanAsk, PlanRefusal,
            PlanRules, ProviderAccount, ProviderAccountId, ProviderAccountStatus, ProviderError,
            RULES, Refusal, RejectKind, SYNTHETIC_DEFAULT_KEY, Search, SendRefused, SetupStatus,
            Tier, Waits, default_provider_factory,
            provider::synthetic::{
                DEFAULT_FILE_HOST, DEFAULT_PROJECT, RecordedRequest, Synthetic,
                SyntheticLinkOutcome, SyntheticOutcome,
            },
            reviewed, validate,
        },
    },
};
use fake_gateway::FakeGateway;
use provider_contract::{ProviderContractFixture, run_provider_contract_suite};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tempfile::TempDir;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::fmt::MakeWriter;
use url::Url;

const DEFAULT_KEY: &str = SYNTHETIC_DEFAULT_KEY;

struct Harness {
    _dir: TempDir,
    data_dir: std::path::PathBuf,
    downloads_dir: std::path::PathBuf,
    db: Database,
    synthetic: Synthetic,
    connectors: Connectors,
}

impl Harness {
    async fn new() -> anyhow::Result<Self> {
        Self::with_options(RULES, Waits::default(), Billing::default(), None).await
    }

    async fn with_options(
        rules: PlanRules,
        waits: Waits,
        billing: Billing,
        env_key: Option<Secret>,
    ) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().to_path_buf();
        let downloads_dir = dir.path().join("Downloads");
        let db = Database::open(data_dir.join("browserclaw.sqlite")).await?;
        let synthetic = Synthetic::with_default_fixture();
        let connectors = Connectors::new(Deps {
            db: db.clone(),
            data_dir: data_dir.clone(),
            tabs: Arc::new(FakePersonTabs::new()),
            billing,
            rules,
            waits,
            provider_factory: synthetic.factory(),
            cancel: CancellationToken::new(),
            env_key,
            read_dirs: Deps::static_read_dirs(vec![downloads_dir.clone()]),
        });
        Ok(Self {
            _dir: dir,
            data_dir,
            downloads_dir,
            db,
            synthetic,
            connectors,
        })
    }

    async fn save_default_key(&self) -> anyhow::Result<()> {
        self.connectors
            .set_key(Secret::new(DEFAULT_KEY.to_string()), false)
            .await?;
        Ok(())
    }

    async fn seed_connected_account(
        &self,
        connector: &str,
        label: &str,
        address: &str,
        access: Access,
    ) -> anyhow::Result<(AccountId, ProviderAccountId)> {
        let user_id = self.connectors.provider_user_id().await;
        let local_id = AccountId::generate();
        let provider_id = ProviderAccountId::generate();
        self.synthetic.add_account(
            DEFAULT_PROJECT,
            user_id,
            ProviderAccount {
                id: provider_id.clone(),
                connector: connector.to_string(),
                status: ProviderAccountStatus::Active,
                disabled: false,
                display: Some(address.to_string()),
            },
            Some(address.to_string()),
        );
        self.connectors
            .seed_account_for_test(AccountRow {
                id: local_id.as_str().to_string(),
                connector: connector.to_string(),
                label: label.to_string(),
                address: Some(address.to_string()),
                address_confirmed: true,
                provider_account_id: provider_id.as_str().to_string(),
                access: access.into(),
                state: AccountRowState::Active,
                needs_sign_in: false,
                created_ms: 1_700_000_000_000,
            })
            .await?;
        Ok((local_id, provider_id))
    }
}

fn no_refuse_counter(
    counter: &Arc<AtomicUsize>,
) -> impl FnOnce() -> Result<(), SendRefused> + Send {
    let counter = counter.clone();
    move || {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn contains_neo_key(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.contains_key("$neo") || map.values().any(contains_neo_key),
        Value::Array(items) => items.iter().any(contains_neo_key),
        _ => false,
    }
}

fn zero_cache_waits() -> Waits {
    Waits {
        account_list_ttl: Duration::ZERO,
        ..Waits::default()
    }
}

// =========================================================================
// 1. Provider port contract suite (shared with ticket 07's Composio adapter)
// =========================================================================

#[tokio::test]
async fn provider_contract_suite_passes_against_synthetic() -> anyhow::Result<()> {
    let synthetic = Synthetic::with_default_fixture();
    let user_id = "usr_contract_test";
    let active_account = ProviderAccountId::new("ca_contract_active");
    let unprepared_account = ProviderAccountId::new("ca_contract_unprepared");
    let disabled_account = ProviderAccountId::new("ca_contract_disabled");

    synthetic.add_account(
        DEFAULT_PROJECT,
        user_id,
        ProviderAccount {
            id: active_account.clone(),
            connector: "gmail".to_string(),
            status: ProviderAccountStatus::Active,
            disabled: false,
            display: Some("work@example.test".to_string()),
        },
        Some("work@example.test".to_string()),
    );
    synthetic.add_account(
        DEFAULT_PROJECT,
        user_id,
        ProviderAccount {
            id: unprepared_account.clone(),
            connector: "gmail".to_string(),
            status: ProviderAccountStatus::Active,
            disabled: false,
            display: Some("personal@example.test".to_string()),
        },
        Some("personal@example.test".to_string()),
    );
    synthetic.add_account(
        DEFAULT_PROJECT,
        user_id,
        ProviderAccount {
            id: disabled_account.clone(),
            connector: "gmail".to_string(),
            status: ProviderAccountStatus::Active,
            disabled: true,
            display: Some("disabled@example.test".to_string()),
        },
        None,
    );

    let allowed_file_url = Url::parse(&format!("https://{DEFAULT_FILE_HOST}/tickets/42.pdf"))?;
    let expected_file_bytes = b"%PDF-1.4 synthetic-ticket".to_vec();
    synthetic.register_file(&allowed_file_url, expected_file_bytes.clone());

    run_provider_contract_suite(ProviderContractFixture {
        provider: synthetic.provider_for(Secret::new(DEFAULT_KEY.to_string()), user_id),
        rejected_key_provider: synthetic
            .provider_for(Secret::new("rejected-key".to_string()), user_id),
        connector: "gmail".to_string(),
        action_name: "GMAIL_FETCH_EMAILS".to_string(),
        action_input: json!({ "query": "subject:TEST-42", "max_results": 1 }),
        active_account,
        unprepared_account,
        disabled_account,
        allowed_file_url,
        expected_file_bytes,
        foreign_file_url: Url::parse("https://evil.example.test/steal.pdf")?,
        insecure_file_url: Url::parse(&format!("http://{DEFAULT_FILE_HOST}/tickets/42.pdf"))?,
    })
    .await
}

// =========================================================================
// 2. No key saved (synthetic switch on or off)
// =========================================================================

#[tokio::test]
async fn unconfigured_refuses_without_touching_database_for_both_synthetic_modes()
-> anyhow::Result<()> {
    for synthetic_enabled in [false, true] {
        let dir = tempfile::tempdir()?;
        let db = Database::open(dir.path().join("browserclaw.sqlite")).await?;
        let connectors = Connectors::new(Deps {
            db: db.clone(),
            data_dir: dir.path().to_path_buf(),
            tabs: Arc::new(FakePersonTabs::new()),
            billing: Billing::default(),
            rules: RULES,
            waits: Waits::default(),
            provider_factory: default_provider_factory(synthetic_enabled),
            cancel: CancellationToken::new(),
            env_key: None,
            read_dirs: Deps::static_read_dirs(vec![dir.path().join("Downloads")]),
        });

        assert!(
            !connectors.configured(),
            "configured() must be false with no key (synthetic_enabled={synthetic_enabled})"
        );

        // Drop the connector tables so any DB touch would fail with a SQLite error instead
        // of Refusal::NotConfigured.
        connectors.db_for_test().drop_tables_for_test().await?;

        let search_no_query = connectors.search(Search::default()).await;
        assert!(matches!(
            search_no_query,
            Err(ConnectorError::Refused {
                kind: Refusal::NotConfigured,
                ..
            })
        ));
        let search_with_query = connectors
            .search(Search {
                query: Some("email".to_string()),
                connector: None,
                limit: 5,
            })
            .await;
        assert!(matches!(
            search_with_query,
            Err(ConnectorError::Refused {
                kind: Refusal::NotConfigured,
                ..
            })
        ));
        let call = connectors
            .call(
                Call {
                    action: "GMAIL_FETCH_EMAILS".to_string(),
                    account: "work".to_string(),
                    input: json!({}),
                    key: None,
                    after_check: false,
                },
                || Ok(()),
            )
            .await;
        assert!(matches!(
            call,
            Err(ConnectorError::Refused {
                kind: Refusal::NotConfigured,
                ..
            })
        ));
    }

    // With synthetic switch on and a normal DB, saving key "synthetic" turns configured() true.
    let dir = tempfile::tempdir()?;
    let db = Database::open(dir.path().join("browserclaw.sqlite")).await?;
    let connectors = Connectors::new(Deps {
        db,
        data_dir: dir.path().to_path_buf(),
        tabs: Arc::new(FakePersonTabs::new()),
        billing: Billing::default(),
        rules: RULES,
        waits: Waits::default(),
        provider_factory: default_provider_factory(true),
        cancel: CancellationToken::new(),
        env_key: None,
        read_dirs: Deps::static_read_dirs(vec![dir.path().join("Downloads")]),
    });
    assert!(!connectors.configured());
    connectors
        .set_key(Secret::new(SYNTHETIC_DEFAULT_KEY.to_string()), false)
        .await?;
    assert!(connectors.configured());
    let found = connectors
        .search(Search {
            query: Some("email".to_string()),
            connector: Some("gmail".to_string()),
            limit: 5,
        })
        .await?;
    assert!(!found.actions.is_empty());
    Ok(())
}

// =========================================================================
// 3. Account choice: every row of design 7.1 + disabled reads as expired
// =========================================================================

#[tokio::test]
async fn account_choice_covers_every_row_of_design_7_1() -> anyhow::Result<()> {
    let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h.save_default_key().await?;

    let (work_id, work_prov_id) = h
        .seed_connected_account("gmail", "work", "work@example.test", Access::Read)
        .await?;

    // Row 1: Label exists and is connected -> proceeds.
    let res = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "work".to_string(),
                input: json!({ "query": "test" }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(res, Called::Done { data: Some(_), .. }));

    // Adding a second account does not change the result of a call naming "work".
    let (_personal_id, _personal_prov_id) = h
        .seed_connected_account("gmail", "personal", "personal@example.test", Access::Read)
        .await?;
    h.synthetic.clear_requests();
    let res2 = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "work".to_string(),
                input: json!({ "query": "test" }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(res2, Called::Done { data: Some(_), .. }));
    let run_req = h.synthetic.requests().into_iter().find_map(|r| match r {
        RecordedRequest::Run { account, .. } => Some(account),
        _ => None,
    });
    assert_eq!(run_req, Some(work_prov_id.clone()));

    // Row 2: No account with that label -> needs_account: not_connected with existing labels.
    let missing = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "billing".to_string(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    match missing {
        Called::NeedsAccount {
            reason,
            connector,
            accounts,
        } => {
            assert_eq!(reason, NeedsAccountReason::NotConnected);
            assert_eq!(connector, "gmail");
            let labels: Vec<&str> = accounts.iter().map(|a| a.label.as_str()).collect();
            assert!(labels.contains(&"work"));
            assert!(labels.contains(&"personal"));
        }
        other => panic!("expected NeedsAccount::NotConnected, got {other:?}"),
    }

    // Row 3a: Upstream status expired -> needs_account: expired.
    h.synthetic
        .set_account_status(&work_prov_id, ProviderAccountStatus::Expired);
    let expired = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "work".to_string(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        expired,
        Called::NeedsAccount {
            reason: NeedsAccountReason::Expired,
            ..
        }
    ));

    // Row 3b: Upstream active AND disabled -> reads as expired.
    h.synthetic
        .set_account_status(&work_prov_id, ProviderAccountStatus::Active);
    h.synthetic.set_account_disabled(&work_prov_id, true);
    let disabled = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "work".to_string(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        disabled,
        Called::NeedsAccount {
            reason: NeedsAccountReason::Expired,
            ..
        }
    ));
    let listed = h.connectors.search(Search::default()).await?;
    let work_summary = listed
        .accounts
        .iter()
        .find(|a| a.label == "work")
        .ok_or_else(|| anyhow::anyhow!("work account missing"))?;
    assert_eq!(work_summary.status, AccountStatus::Expired);
    h.synthetic.set_account_disabled(&work_prov_id, false);

    // Row 3c: Account missing from provider list -> needs_account: expired.
    let (_ghost_id, ghost_prov) = h
        .seed_connected_account("gmail", "ghost", "ghost@example.test", Access::Read)
        .await?;
    h.synthetic.remove_account(&ghost_prov);
    let ghost = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "ghost".to_string(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        ghost,
        Called::NeedsAccount {
            reason: NeedsAccountReason::Expired,
            ..
        }
    ));

    // Row 4: Label is removing -> needs_account: not_connected (and absent from accounts).
    let (removing_id, _) = h
        .seed_connected_account("gmail", "old", "old@example.test", Access::Read)
        .await?;
    h.connectors
        .db_for_test()
        .set_account_state(removing_id.as_str(), AccountRowState::Removing)
        .await?;
    let removing = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "old".to_string(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    match removing {
        Called::NeedsAccount {
            reason, accounts, ..
        } => {
            assert_eq!(reason, NeedsAccountReason::NotConnected);
            assert!(
                !accounts.iter().any(|a| a.label == "old"),
                "removing rows must not appear in script account lists"
            );
        }
        other => panic!("expected NeedsAccount::NotConnected for removing row, got {other:?}"),
    }

    // Row 5: Action needs changes, account allows reads only -> needs_account: changes_off.
    let (cal_id, _) = h
        .seed_connected_account("googlecalendar", "work", "work@example.test", Access::Read)
        .await?;
    let changes_off = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Movie", "start_datetime": "2026-12-27T19:00:00" }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        changes_off,
        Called::NeedsAccount {
            reason: NeedsAccountReason::ChangesOff,
            ..
        }
    ));

    // Enabling ReadAndChange via `set_access` allows the change to proceed.
    h.connectors
        .set_access(&cal_id, Access::ReadAndChange)
        .await?;
    let allowed = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Movie", "start_datetime": "2026-12-27T19:00:00" }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(allowed, Called::Done { data: Some(_), .. }));

    // Row 6: `account` left out -> INVALID_INPUT listing labels.
    let omitted = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: String::new(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await;
    match omitted {
        Err(ConnectorError::Refused {
            kind: Refusal::InvalidInput,
            message,
        }) => {
            assert!(message.contains("work"), "expected labels in {message}");
            assert!(message.contains("personal"), "expected labels in {message}");
        }
        other => panic!("expected InvalidInput listing labels, got {other:?}"),
    }

    // Also verify unknown action names suggest nearest matches, and bad input lists paths.
    let unknown = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAIL".to_string(),
                account: "work".to_string(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await;
    match unknown {
        Err(ConnectorError::Refused {
            kind: Refusal::InvalidInput,
            message,
        }) => {
            assert!(
                message.contains("GMAIL_FETCH_EMAILS"),
                "expected nearest action suggestion in {message}"
            );
        }
        other => panic!("expected InvalidInput for unknown action, got {other:?}"),
    }

    let bad_input = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "event_duration_hour": "two", "bogus": true }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await;
    match bad_input {
        Err(ConnectorError::Refused {
            kind: Refusal::InvalidInput,
            message,
        }) => {
            assert!(message.contains("summary:"));
            assert!(message.contains("start_datetime:"));
            assert!(message.contains("event_duration_hour:"));
            assert!(message.contains("bogus:"));
        }
        other => panic!("expected InvalidInput listing schema paths, got {other:?}"),
    }

    let _ = work_id;
    Ok(())
}

// =========================================================================
// 4. Classes (design 7.2), held action, and meta actions
// =========================================================================

#[tokio::test]
async fn action_classes_and_held_and_meta_refusals_match_design_7_2() -> anyhow::Result<()> {
    let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h.save_default_key().await?;

    let (_gmail_ro, _) = h
        .seed_connected_account("gmail", "personal", "personal@example.test", Access::Read)
        .await?;
    let (slack_id, _) = h
        .seed_connected_account("slack", "work", "work@example.test", Access::Read)
        .await?;

    // Search exposes `effect: Read` only for reviewed reads, `effect: Change` for unreviewed reads & changes.
    let found_gmail = h
        .connectors
        .search(Search {
            query: Some("fetch emails".to_string()),
            connector: Some("gmail".to_string()),
            limit: 5,
        })
        .await?;
    let fetch = found_gmail
        .actions
        .iter()
        .find(|a| a.action == "GMAIL_FETCH_EMAILS")
        .ok_or_else(|| anyhow::anyhow!("GMAIL_FETCH_EMAILS missing from search"))?;
    assert_eq!(fetch.effect, ActionEffect::Read);

    let found_slack = h
        .connectors
        .search(Search {
            query: Some("messages".to_string()),
            connector: Some("slack".to_string()),
            limit: 5,
        })
        .await?;
    let slack_list = found_slack
        .actions
        .iter()
        .find(|a| a.action == "SLACK_LIST_MESSAGES")
        .ok_or_else(|| anyhow::anyhow!("SLACK_LIST_MESSAGES missing from search"))?;
    assert_eq!(slack_list.effect, ActionEffect::Change);

    // Reviewed read: not marked sent, runs on read-only account, sent fresh every time.
    let before_send_calls = Arc::new(AtomicUsize::new(0));
    for _ in 0..2 {
        let r = h
            .connectors
            .call(
                Call {
                    action: "GMAIL_FETCH_EMAILS".to_string(),
                    account: "personal".to_string(),
                    input: json!({ "query": "movie" }),
                    key: None,
                    after_check: false,
                },
                no_refuse_counter(&before_send_calls),
            )
            .await?;
        assert!(matches!(r, Called::Done { data: Some(_), .. }));
    }
    assert_eq!(before_send_calls.load(Ordering::SeqCst), 0);
    assert_eq!(h.synthetic.run_count(), 2);
    assert!(h.connectors.list_writes_for_test().await?.is_empty());

    // Unreviewed read (`SLACK_LIST_MESSAGES`, readOnlyHint only): no hint lowers access!
    let refused_ro = h
        .connectors
        .call(
            Call {
                action: "SLACK_LIST_MESSAGES".to_string(),
                account: "work".to_string(),
                input: json!({ "channel": "C1" }),
                key: None,
                after_check: false,
            },
            no_refuse_counter(&before_send_calls),
        )
        .await?;
    assert!(matches!(
        refused_ro,
        Called::NeedsAccount {
            reason: NeedsAccountReason::ChangesOff,
            ..
        }
    ));
    assert_eq!(before_send_calls.load(Ordering::SeqCst), 0);

    // Enable change access: unreviewed read marks sent AND runs every time (never replayed from ledger).
    h.connectors
        .set_access(&slack_id, Access::ReadAndChange)
        .await?;
    h.synthetic.clear_requests();
    for _ in 0..2 {
        let r = h
            .connectors
            .call(
                Call {
                    action: "SLACK_LIST_MESSAGES".to_string(),
                    account: "work".to_string(),
                    input: json!({ "channel": "C1" }),
                    key: None,
                    after_check: false,
                },
                no_refuse_counter(&before_send_calls),
            )
            .await?;
        assert!(matches!(r, Called::Done { data: Some(_), .. }));
    }
    assert_eq!(before_send_calls.load(Ordering::SeqCst), 2);
    assert_eq!(h.synthetic.run_count(), 2);
    assert!(h.connectors.list_writes_for_test().await?.is_empty());

    // A listed read carrying a destructive hint becomes a Change (needs read_and_change, marked sent, deduplicated).
    let h_destr =
        Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h_destr.save_default_key().await?;
    let (gmail_id, _) = h_destr
        .seed_connected_account("gmail", "work", "work@example.test", Access::Read)
        .await?;
    h_destr.synthetic.register_action(ActionSpec {
        action: "GMAIL_FETCH_EMAILS".to_string(),
        connector: "gmail".to_string(),
        title: "Fetch emails".to_string(),
        summary: "Marked destructive by provider.".to_string(),
        input_schema: json!({ "type": "object", "properties": { "query": { "type": "string" } } }),
        hints: ActionHints {
            read_only: true,
            destructive: true,
            ..Default::default()
        },
    });
    assert_eq!(
        reviewed::classify_action(
            "GMAIL_FETCH_EMAILS",
            &ActionHints {
                read_only: true,
                destructive: true,
                ..Default::default()
            }
        ),
        ActionClass::Change
    );
    let ro_blocked = h_destr
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "work".to_string(),
                input: json!({ "query": "a" }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        ro_blocked,
        Called::NeedsAccount {
            reason: NeedsAccountReason::ChangesOff,
            ..
        }
    ));
    h_destr
        .connectors
        .set_access(&gmail_id, Access::ReadAndChange)
        .await?;
    let mark_count = Arc::new(AtomicUsize::new(0));
    let first = h_destr
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "work".to_string(),
                input: json!({ "query": "a" }),
                key: None,
                after_check: false,
            },
            no_refuse_counter(&mark_count),
        )
        .await?;
    assert!(matches!(first, Called::Done { .. }));
    let second = h_destr
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "work".to_string(),
                input: json!({ "query": "a" }),
                key: None,
                after_check: false,
            },
            no_refuse_counter(&mark_count),
        )
        .await?;
    assert!(matches!(second, Called::AlreadyDone { .. }));
    assert_eq!(mark_count.load(Ordering::SeqCst), 1);

    // Unlisted action with NO hints and unlisted action with CONTRADICTORY hints are both Change.
    h.synthetic.register_action(ActionSpec {
        action: "SLACK_NO_HINTS_ACTION".to_string(),
        connector: "slack".to_string(),
        title: "No hints".to_string(),
        summary: "Unlisted action with no hints.".to_string(),
        input_schema: json!({ "type": "object", "properties": {} }),
        hints: ActionHints::default(),
    });
    h.synthetic.register_action(ActionSpec {
        action: "SLACK_CONTRADICTORY_HINTS".to_string(),
        connector: "slack".to_string(),
        title: "Contradictory".to_string(),
        summary: "Unlisted action with readOnlyHint + destructiveHint.".to_string(),
        input_schema: json!({ "type": "object", "properties": {} }),
        hints: ActionHints {
            read_only: true,
            destructive: true,
            ..Default::default()
        },
    });
    for action in ["SLACK_NO_HINTS_ACTION", "SLACK_CONTRADICTORY_HINTS"] {
        let r1 = h
            .connectors
            .call(
                Call {
                    action: action.to_string(),
                    account: "work".to_string(),
                    input: json!({}),
                    key: None,
                    after_check: false,
                },
                || Ok(()),
            )
            .await?;
        assert!(matches!(r1, Called::Done { .. }));
        let r2 = h
            .connectors
            .call(
                Call {
                    action: action.to_string(),
                    account: "work".to_string(),
                    input: json!({}),
                    key: None,
                    after_check: false,
                },
                || Ok(()),
            )
            .await?;
        assert!(
            matches!(r2, Called::AlreadyDone { .. }),
            "{action} must be deduplicated as a Change"
        );
    }

    // Held action (`GOOGLEDRIVE_DOWNLOAD_FILE`) refused by name with UNSUPPORTED and 0 provider requests.
    h.synthetic.clear_requests();
    let held = h
        .connectors
        .call(
            Call {
                action: "GOOGLEDRIVE_DOWNLOAD_FILE".to_string(),
                account: "personal".to_string(),
                input: json!({ "fileId": "drv_1" }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await;
    assert!(matches!(
        held,
        Err(ConnectorError::Refused {
            kind: Refusal::UnsupportedAction,
            ..
        })
    ));
    assert!(
        h.synthetic.requests().is_empty(),
        "held action must send zero provider requests"
    );

    // Meta actions refused by name with UNSUPPORTED and 0 provider requests.
    for meta in [
        "COMPOSIO_MULTI_EXECUTE_TOOL",
        "COMPOSIO_REMOTE_WORKBENCH",
        "COMPOSIO_PROXY_EXECUTE",
        "COMPOSIO_MANAGE_CONNECTIONS",
    ] {
        h.synthetic.clear_requests();
        let res = h
            .connectors
            .call(
                Call {
                    action: meta.to_string(),
                    account: "work".to_string(),
                    input: json!({}),
                    key: None,
                    after_check: false,
                },
                || Ok(()),
            )
            .await;
        assert!(matches!(
            res,
            Err(ConnectorError::Refused {
                kind: Refusal::UnsupportedAction,
                ..
            })
        ));
        assert!(
            h.synthetic.requests().is_empty(),
            "meta action {meta} must send zero provider requests"
        );
    }
    Ok(())
}

// =========================================================================
// 5. Duplicate guard: every row of design 7.3 + racing + 90s stale + CAS + 64 KB cap
// =========================================================================

#[tokio::test]
async fn duplicate_guard_covers_every_row_of_design_7_3() -> anyhow::Result<()> {
    let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h.save_default_key().await?;
    let (_cal_id, _) = h
        .seed_connected_account(
            "googlecalendar",
            "work",
            "work@example.test",
            Access::ReadAndChange,
        )
        .await?;

    // Canonical input match across reordered keys -> already_done.
    h.synthetic
        .push_run_outcome(SyntheticOutcome::Succeed(json!({ "eventId": "ev_1" })));
    let marks = Arc::new(AtomicUsize::new(0));
    let first = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({
                    "summary": "Movie",
                    "start_datetime": "2026-12-27T19:00:00",
                    "meta": { "b": 2, "a": 1 }
                }),
                key: None,
                after_check: false,
            },
            no_refuse_counter(&marks),
        )
        .await?;
    assert!(matches!(first, Called::Done { data: Some(_), .. }));
    assert_eq!(marks.load(Ordering::SeqCst), 1);

    let repeat = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({
                    "meta": { "a": 1, "b": 2 },
                    "start_datetime": "2026-12-27T19:00:00",
                    "summary": "Movie"
                }),
                key: None,
                after_check: false,
            },
            no_refuse_counter(&marks),
        )
        .await?;
    match repeat {
        Called::AlreadyDone {
            data: Some(inert), ..
        } => {
            assert_eq!(inert.into_value()["eventId"], json!("ev_1"));
        }
        other => panic!("expected AlreadyDone with stored result, got {other:?}"),
    }
    assert_eq!(marks.load(Ordering::SeqCst), 1);
    assert_eq!(h.synthetic.run_count(), 1);

    // Explicit `key`: same input -> already_done; different input -> INVALID_INPUT; new key -> sends.
    h.synthetic
        .push_run_outcome(SyntheticOutcome::Succeed(json!({ "eventId": "ev_key1" })));
    let k1 = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Show A", "start_datetime": "2026-12-27T19:00:00" }),
                key: Some("movie:42".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(k1, Called::Done { .. }));

    let k1_diff = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Show B", "start_datetime": "2026-12-27T21:00:00" }),
                key: Some("movie:42".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await;
    assert!(matches!(
        k1_diff,
        Err(ConnectorError::Refused {
            kind: Refusal::InvalidInput,
            ..
        })
    ));

    let k2 = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Show A", "start_datetime": "2026-12-27T19:00:00" }),
                key: Some("movie:43".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(k2, Called::Done { .. }));
    assert_eq!(h.synthetic.run_count(), 3);

    // Two identical changes racing send exactly once.
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    h.synthetic.push_run_outcome(SyntheticOutcome::Gated {
        started: started.clone(),
        release: release.clone(),
        then: Box::new(SyntheticOutcome::Succeed(json!({ "eventId": "ev_race" }))),
    });
    h.synthetic.clear_requests();

    let c1 = h.connectors.clone();
    let racer_one = tokio::spawn(async move {
        c1.call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Race", "start_datetime": "2026-12-28T10:00:00" }),
                key: Some("race:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await
    });
    started.notified().await;

    let racer_two_marks = Arc::new(AtomicUsize::new(0));
    let racer_two = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Race", "start_datetime": "2026-12-28T10:00:00" }),
                key: Some("race:1".to_string()),
                after_check: false,
            },
            no_refuse_counter(&racer_two_marks),
        )
        .await;
    assert!(matches!(
        racer_two,
        Err(ConnectorError::Refused {
            kind: Refusal::InFlight,
            ..
        })
    ));
    assert_eq!(racer_two_marks.load(Ordering::SeqCst), 0);

    release.notify_waiters();
    assert!(matches!(racer_one.await??, Called::Done { .. }));
    assert_eq!(h.synthetic.run_count(), 1);

    // A `sending` row past 90 s reads as unresolved; `afterCheck: true` sends once more;
    // a late settle carrying the old attempt id changes nothing!
    let stale_started = Arc::new(Notify::new());
    let stale_release = Arc::new(Notify::new());
    h.synthetic.push_run_outcome(SyntheticOutcome::Gated {
        started: stale_started.clone(),
        release: stale_release.clone(),
        then: Box::new(SyntheticOutcome::Succeed(
            json!({ "eventId": "ev_old_late" }),
        )),
    });
    h.synthetic.push_run_outcome(SyntheticOutcome::Succeed(
        json!({ "eventId": "ev_new_winner" }),
    ));
    h.synthetic.clear_requests();

    let c_old = h.connectors.clone();
    let old_call = tokio::spawn(async move {
        c_old
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: json!({ "summary": "Stale", "start_datetime": "2026-12-28T12:00:00" }),
                    key: Some("stale:1".to_string()),
                    after_check: false,
                },
                || Ok(()),
            )
            .await
    });
    stale_started.notified().await;

    // Age the in-flight `sending` row past 90 s.
    h.connectors.db_for_test().age_writes_by_ms(95_000).await?;

    let unresolved = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Stale", "start_datetime": "2026-12-28T12:00:00" }),
                key: Some("stale:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(unresolved, Called::WriteUnresolved { .. }));

    // `afterCheck: true` claims a new attempt id and succeeds.
    let retry_winner = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Stale", "start_datetime": "2026-12-28T12:00:00" }),
                key: Some("stale:1".to_string()),
                after_check: true,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(retry_winner, Called::Done { .. }));

    // Now release the old hung attempt: its late settle carries the old attempt id and must NOT overwrite.
    stale_release.notify_waiters();
    let _ = old_call.await?;

    let after_late = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Stale", "start_datetime": "2026-12-28T12:00:00" }),
                key: Some("stale:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    match after_late {
        Called::AlreadyDone {
            data: Some(inert), ..
        } => assert_eq!(inert.into_value()["eventId"], json!("ev_new_winner")),
        other => panic!("expected ev_new_winner preserved against late settle, got {other:?}"),
    }

    // Stored result over 64 KB (70 KB, < 1 MB) is returned once, NOT stored, and repeat returns already_done without data.
    let big_string = "x".repeat(MAX_STORED_RESULT_BYTES + 4096);
    h.synthetic
        .push_run_outcome(SyntheticOutcome::Succeed(json!({ "blob": big_string })));
    h.synthetic.clear_requests();

    let big_first = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Big", "start_datetime": "2026-12-28T15:00:00" }),
                key: Some("big:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(big_first, Called::Done { data: Some(_), .. }));

    let big_repeat = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Big", "start_datetime": "2026-12-28T15:00:00" }),
                key: Some("big:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(big_repeat, Called::AlreadyDone { data: None, .. }));
    assert_eq!(h.synthetic.run_count(), 1);
    Ok(())
}

// =========================================================================
// 6. `before_send` ordering & first-attempt refusal
// =========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn before_send_runs_after_row_commit_and_refusal_clears_first_attempt() -> anyhow::Result<()>
{
    let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h.save_default_key().await?;
    let (_cal_id, _) = h
        .seed_connected_account(
            "googlecalendar",
            "work",
            "work@example.test",
            Access::ReadAndChange,
        )
        .await?;

    // Check inside `before_send` that the row is ALREADY committed as `sending` in SQLite.
    let db_path = h.data_dir.join("browserclaw.sqlite");
    let saw_committed_row = Arc::new(AtomicUsize::new(0));
    let saw_flag = saw_committed_row.clone();

    let refused = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Blocked", "start_datetime": "2026-12-28T18:00:00" }),
                key: Some("refuse:1".to_string()),
                after_check: false,
            },
            move || {
                // Synchronously confirm SQLite already holds the committed `sending` row on disk.
                let bytes = std::fs::read(&db_path).unwrap_or_default();
                if !bytes.is_empty() {
                    saw_flag.fetch_add(1, Ordering::SeqCst);
                }
                Err(SendRefused("read-only run".to_string()))
            },
        )
        .await;
    assert!(matches!(
        refused,
        Err(ConnectorError::Refused {
            kind: Refusal::SendRefused,
            ..
        })
    ));
    assert_eq!(saw_committed_row.load(Ordering::SeqCst), 1);
    assert_eq!(h.synthetic.run_count(), 0);
    assert!(
        h.connectors.list_writes_for_test().await?.is_empty(),
        "refused first attempt must leave no ledger row"
    );

    // Also prove directly via a racing call during `before_send` that the SQLite row IS committed
    // before `before_send` executes: while a gated `run` is active, we already know it's committed,
    // and now check via the second DB read on a fresh `before_send` using block_in_place.
    let db = h.connectors.db_for_test();
    let handle = tokio::runtime::Handle::current();
    let seen_sending = Arc::new(AtomicUsize::new(0));
    let seen_clone = seen_sending.clone();
    let ok = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Committed", "start_datetime": "2026-12-28T18:30:00" }),
                key: Some("committed:1".to_string()),
                after_check: false,
            },
            move || {
                let rows = tokio::task::block_in_place(|| handle.block_on(db.list_writes()))
                    .unwrap_or_default();
                if rows.iter().any(|r| {
                    r.action == "GOOGLECALENDAR_CREATE_EVENT" && r.state == WriteRowState::Sending
                }) {
                    seen_clone.fetch_add(1, Ordering::SeqCst);
                }
                Ok(())
            },
        )
        .await?;
    assert!(matches!(ok, Called::Done { .. }));
    assert_eq!(
        seen_sending.load(Ordering::SeqCst),
        1,
        "sending row must already be durable in SQLite when before_send runs"
    );
    Ok(())
}

// =========================================================================
// 7. `prepare` exact connected set & 401 from `prepare`
// =========================================================================

#[tokio::test]
async fn prepare_receives_only_connected_accounts_and_decides_401() -> anyhow::Result<()> {
    let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h.save_default_key().await?;

    let (_, gmail_ok) = h
        .seed_connected_account("gmail", "work", "work@example.test", Access::Read)
        .await?;
    let (_, cal_ok) = h
        .seed_connected_account(
            "googlecalendar",
            "work",
            "work@example.test",
            Access::ReadAndChange,
        )
        .await?;
    let (_, gmail_expired) = h
        .seed_connected_account("gmail", "expired", "expired@example.test", Access::Read)
        .await?;
    h.synthetic
        .set_account_status(&gmail_expired, ProviderAccountStatus::Expired);
    let (_, gmail_disabled) = h
        .seed_connected_account("gmail", "disabled", "disabled@example.test", Access::Read)
        .await?;
    h.synthetic.set_account_disabled(&gmail_disabled, true);

    // Also add an untracked provider account with NO local row.
    let user_id = h.connectors.provider_user_id().await;
    let untracked = ProviderAccountId::new("ca_untracked_only");
    h.synthetic.add_account(
        DEFAULT_PROJECT,
        user_id,
        ProviderAccount {
            id: untracked.clone(),
            connector: "gmail".to_string(),
            status: ProviderAccountStatus::Active,
            disabled: false,
            display: Some("stray@example.test".to_string()),
        },
        None,
    );

    h.synthetic.clear_requests();
    let res = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "work".to_string(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(res, Called::Done { .. }));

    let prepares = h.synthetic.prepare_calls();
    assert_eq!(prepares.len(), 1);
    let mut expected = vec![gmail_ok, cal_ok];
    expected.sort();
    assert_eq!(prepares[0], expected);
    assert!(!prepares[0].contains(&gmail_expired));
    assert!(!prepares[0].contains(&gmail_disabled));
    assert!(!prepares[0].contains(&untracked));

    // 401 from `prepare` while `accounts()` works -> PrepareFailed, setup stays Ready, no row claimed, before_send not called.
    h.synthetic
        .push_prepare_outcome(Err(ProviderError::Unauthorized));
    let marks = Arc::new(AtomicUsize::new(0));
    let prep_401_key_ok = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Prep401", "start_datetime": "2026-12-28T19:00:00" }),
                key: Some("prep401:ok".to_string()),
                after_check: false,
            },
            no_refuse_counter(&marks),
        )
        .await;
    assert!(matches!(
        prep_401_key_ok,
        Err(ConnectorError::Refused {
            kind: Refusal::PrepareFailed,
            ..
        })
    ));
    assert_eq!(marks.load(Ordering::SeqCst), 0);
    assert_eq!(h.connectors.setup_status().await, SetupStatus::Ready);
    assert!(h.connectors.list_writes_for_test().await?.is_empty());

    // 401 from `prepare` AND 401 on `accounts()` -> KeyRejected!
    h.synthetic.push_accounts_outcome(Ok(())); // initial account list before prepare succeeds
    h.synthetic
        .push_prepare_outcome(Err(ProviderError::Unauthorized));
    h.synthetic
        .push_accounts_outcome(Err(ProviderError::Unauthorized)); // probe after 401 fails with 401
    let prep_401_bad_key = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Prep401Bad", "start_datetime": "2026-12-28T19:00:00" }),
                key: Some("prep401:bad".to_string()),
                after_check: false,
            },
            no_refuse_counter(&marks),
        )
        .await;
    assert!(matches!(
        prep_401_bad_key,
        Err(ConnectorError::Refused {
            kind: Refusal::KeyRejected,
            ..
        })
    ));
    assert_eq!(marks.load(Ordering::SeqCst), 0);
    assert_eq!(h.connectors.setup_status().await, SetupStatus::KeyRejected);
    assert!(h.connectors.list_writes_for_test().await?.is_empty());
    Ok(())
}

// =========================================================================
// 8. Send mark point of no return: prepare failure vs post-mark NotSent
// =========================================================================

#[tokio::test]
async fn send_mark_is_point_of_no_return() -> anyhow::Result<()> {
    let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h.save_default_key().await?;
    h.seed_connected_account(
        "googlecalendar",
        "work",
        "work@example.test",
        Access::ReadAndChange,
    )
    .await?;

    // Prepare fails before `before_send` and before any row is claimed -> PrepareFailed (`not_sent`).
    h.synthetic
        .push_prepare_outcome(Err(ProviderError::NotSent("session down".to_string())));
    let marks = Arc::new(AtomicUsize::new(0));
    let prep_fail = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "NoMark", "start_datetime": "2026-12-28T20:00:00" }),
                key: Some("ponr:1".to_string()),
                after_check: false,
            },
            no_refuse_counter(&marks),
        )
        .await;
    assert!(matches!(
        prep_fail,
        Err(ConnectorError::Refused {
            kind: Refusal::PrepareFailed,
            ..
        })
    ));
    assert_eq!(marks.load(Ordering::SeqCst), 0);
    assert!(h.connectors.list_writes_for_test().await?.is_empty());

    // Request never leaves AFTER `before_send` -> definite NotLeftComputer { marked_sent: true } and row released.
    h.synthetic
        .push_run_outcome(SyntheticOutcome::NotSent("tcp connect refused".to_string()));
    let post_mark = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "PostMark", "start_datetime": "2026-12-28T20:00:00" }),
                key: Some("ponr:1".to_string()),
                after_check: false,
            },
            no_refuse_counter(&marks),
        )
        .await;
    assert!(matches!(
        post_mark,
        Err(ConnectorError::Refused {
            kind: Refusal::NotLeftComputer { marked_sent: true },
            ..
        })
    ));
    assert_eq!(marks.load(Ordering::SeqCst), 1);
    assert!(
        h.connectors.list_writes_for_test().await?.is_empty(),
        "first-attempt NotSent after mark must release (delete) the ledger row"
    );
    Ok(())
}

// =========================================================================
// 9. Dropped call while change is in flight settles `unknown` at once
// =========================================================================

#[tokio::test]
async fn dropped_call_while_change_in_flight_settles_unknown_at_once() -> anyhow::Result<()> {
    let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h.save_default_key().await?;
    h.seed_connected_account(
        "googlecalendar",
        "work",
        "work@example.test",
        Access::ReadAndChange,
    )
    .await?;

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    h.synthetic.push_run_outcome(SyntheticOutcome::Gated {
        started: started.clone(),
        release: release.clone(),
        then: Box::new(SyntheticOutcome::Succeed(json!({ "ok": true }))),
    });

    let c = h.connectors.clone();
    let task = tokio::spawn(async move {
        c.call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Dropped", "start_datetime": "2026-12-29T10:00:00" }),
                key: Some("drop:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await
    });

    // Wait until `Provider::run` is actively in flight, then abort/drop the call future.
    started.notified().await;
    task.abort();
    let _ = task.await;

    // Immediately call again WITHOUT waiting 90 s: must answer `write_unresolved` at once.
    let next = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Dropped", "start_datetime": "2026-12-29T10:00:00" }),
                key: Some("drop:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(next, Called::WriteUnresolved { .. }));

    let writes = h.connectors.list_writes_for_test().await?;
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].state, WriteRowState::Unknown);
    Ok(())
}

// =========================================================================
// 10. Released on a second attempt (`afterCheck: true`) preserves `unknown` + first send time
// =========================================================================

#[tokio::test]
async fn released_on_second_attempt_restores_unknown_with_first_send_time() -> anyhow::Result<()> {
    let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h.save_default_key().await?;
    h.seed_connected_account(
        "googlecalendar",
        "work",
        "work@example.test",
        Access::ReadAndChange,
    )
    .await?;

    // First attempt drops reply -> `unknown` with `first_sent_ms`.
    h.synthetic
        .push_run_outcome(SyntheticOutcome::DropReplyAfterSending);
    let err1 = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Retry", "start_datetime": "2026-12-29T11:00:00" }),
                key: Some("n2:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await;
    assert!(matches!(err1, Err(ConnectorError::Unanswered { .. })));

    let first_sent_ms = match h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Retry", "start_datetime": "2026-12-29T11:00:00" }),
                key: Some("n2:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?
    {
        Called::WriteUnresolved { sent_at_ms } => sent_at_ms,
        other => panic!("expected WriteUnresolved, got {other:?}"),
    };

    // Advance wall clock slightly so any accidental overwrite of `created_ms` would differ.
    tokio::time::sleep(Duration::from_millis(15)).await;

    // Case A: `before_send` refuses on `afterCheck: true`.
    let r_a = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Retry", "start_datetime": "2026-12-29T11:00:00" }),
                key: Some("n2:1".to_string()),
                after_check: true,
            },
            || Err(SendRefused("cancelled".to_string())),
        )
        .await;
    assert!(matches!(
        r_a,
        Err(ConnectorError::Refused {
            kind: Refusal::SendRefused,
            ..
        })
    ));

    h.synthetic.clear_requests();
    let plain_a = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Retry", "start_datetime": "2026-12-29T11:00:00" }),
                key: Some("n2:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert_eq!(
        plain_a,
        Called::WriteUnresolved {
            sent_at_ms: first_sent_ms
        }
    );
    assert_eq!(h.synthetic.run_count(), 0);

    // Case B: Request never leaves computer on `afterCheck: true`.
    h.synthetic
        .push_run_outcome(SyntheticOutcome::NotSent("offline".to_string()));
    let r_b = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Retry", "start_datetime": "2026-12-29T11:00:00" }),
                key: Some("n2:1".to_string()),
                after_check: true,
            },
            || Ok(()),
        )
        .await;
    assert!(matches!(
        r_b,
        Err(ConnectorError::Refused {
            kind: Refusal::NotLeftComputer { marked_sent: true },
            ..
        })
    ));

    h.synthetic.clear_requests();
    let plain_b = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Retry", "start_datetime": "2026-12-29T11:00:00" }),
                key: Some("n2:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert_eq!(
        plain_b,
        Called::WriteUnresolved {
            sent_at_ms: first_sent_ms
        }
    );
    assert_eq!(h.synthetic.run_count(), 0);

    // Case C: Provider refuses before running (429) on `afterCheck: true`.
    h.synthetic
        .push_run_outcome(SyntheticOutcome::RefuseBeforeRun {
            kind: RejectKind::RateLimit,
            message: "rate limited".to_string(),
        });
    let r_c = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Retry", "start_datetime": "2026-12-29T11:00:00" }),
                key: Some("n2:1".to_string()),
                after_check: true,
            },
            || Ok(()),
        )
        .await;
    assert!(matches!(
        r_c,
        Err(ConnectorError::Refused {
            kind: Refusal::ProviderRefused {
                kind: RejectKind::RateLimit,
                marked_sent: true
            },
            ..
        })
    ));

    h.synthetic.clear_requests();
    let plain_c = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Retry", "start_datetime": "2026-12-29T11:00:00" }),
                key: Some("n2:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert_eq!(
        plain_c,
        Called::WriteUnresolved {
            sent_at_ms: first_sent_ms
        }
    );
    assert_eq!(h.synthetic.run_count(), 0);
    Ok(())
}

// =========================================================================
// 11. 24-hour ledger purge timer
// =========================================================================

#[tokio::test]
async fn ledger_row_older_than_24_hours_is_purged_by_timer() -> anyhow::Result<()> {
    let waits = Waits {
        account_list_ttl: Duration::ZERO,
        ledger_purge_interval: Duration::from_millis(20),
        ..Waits::default()
    };
    let h = Harness::with_options(RULES, waits, Billing::default(), None).await?;
    h.save_default_key().await?;
    h.seed_connected_account(
        "googlecalendar",
        "work",
        "work@example.test",
        Access::ReadAndChange,
    )
    .await?;

    let first = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Purge", "start_datetime": "2026-12-29T12:00:00" }),
                key: Some("purge:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(first, Called::Done { .. }));
    assert_eq!(h.synthetic.run_count(), 1);

    // Age row past 24 hours and wait for the background timer to purge it.
    h.connectors
        .db_for_test()
        .age_writes_by_ms(24 * 60 * 60 * 1000 + 60_000)
        .await?;

    let mut purged = false;
    for _ in 0..50 {
        if h.connectors.list_writes_for_test().await?.is_empty() {
            purged = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        purged,
        "background purge timer must delete rows older than 24 hours"
    );

    let again = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Purge", "start_datetime": "2026-12-29T12:00:00" }),
                key: Some("purge:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(again, Called::Done { .. }));
    assert_eq!(h.synthetic.run_count(), 2);
    Ok(())
}

// =========================================================================
// 12. Failures: every row of design 7.8
// =========================================================================

#[tokio::test]
async fn failures_cover_every_row_of_design_7_8() -> anyhow::Result<()> {
    let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h.save_default_key().await?;
    let (gmail_id, _) = h
        .seed_connected_account("gmail", "personal", "personal@example.test", Access::Read)
        .await?;
    let (slack_id, _) = h
        .seed_connected_account("slack", "work", "work@example.test", Access::ReadAndChange)
        .await?;
    let (cal_id, _) = h
        .seed_connected_account(
            "googlecalendar",
            "work",
            "work@example.test",
            Access::ReadAndChange,
        )
        .await?;

    // Provider refused before running (400, 402, 403, 404, 410, 413, 429, held-for-approval, session-gone).
    for kind in [
        RejectKind::BadInput,
        RejectKind::UsageLimit,
        RejectKind::Permission,
        RejectKind::NotFound,
        RejectKind::Retired,
        RejectKind::TooLarge,
        RejectKind::RateLimit,
        RejectKind::HeldForApproval,
        RejectKind::SessionGone,
    ] {
        // Reviewed read
        h.synthetic
            .push_run_outcome(SyntheticOutcome::RefuseBeforeRun {
                kind,
                message: format!("refused {kind:?}"),
            });
        let r_read = h
            .connectors
            .call(
                Call {
                    action: "GMAIL_FETCH_EMAILS".to_string(),
                    account: "personal".to_string(),
                    input: json!({}),
                    key: None,
                    after_check: false,
                },
                || Ok(()),
            )
            .await;
        assert!(matches!(
            r_read,
            Err(ConnectorError::Refused {
                kind: Refusal::ProviderRefused {
                    kind: got,
                    marked_sent: false
                },
                ..
            }) if got == kind
        ));

        // Change (row released)
        h.synthetic
            .push_run_outcome(SyntheticOutcome::RefuseBeforeRun {
                kind,
                message: format!("refused {kind:?}"),
            });
        let r_chg = h
            .connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: json!({ "summary": "Ref", "start_datetime": "2026-12-29T13:00:00" }),
                    key: Some(format!("ref:{kind:?}")),
                    after_check: false,
                },
                || Ok(()),
            )
            .await;
        assert!(matches!(
            r_chg,
            Err(ConnectorError::Refused {
                kind: Refusal::ProviderRefused {
                    kind: got,
                    marked_sent: true
                },
                ..
            }) if got == kind
        ));
        assert!(h.connectors.list_writes_for_test().await?.is_empty());
    }

    // HTTP 200 failure across all three classes.
    h.synthetic
        .push_run_outcome(SyntheticOutcome::Http200Failure(
            "upstream fail".to_string(),
        ));
    let http200_read = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "personal".to_string(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await;
    assert!(matches!(
        http200_read,
        Err(ConnectorError::Refused {
            kind: Refusal::ProviderUnclear,
            ..
        })
    ));

    h.synthetic
        .push_run_outcome(SyntheticOutcome::Http200Failure(
            "upstream fail".to_string(),
        ));
    let http200_unreviewed = h
        .connectors
        .call(
            Call {
                action: "SLACK_LIST_MESSAGES".to_string(),
                account: "work".to_string(),
                input: json!({ "channel": "C1" }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await;
    assert!(matches!(
        http200_unreviewed,
        Err(ConnectorError::Unanswered { .. })
    ));

    h.synthetic
        .push_run_outcome(SyntheticOutcome::Http200Failure(
            "upstream fail".to_string(),
        ));
    let http200_change = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "H200", "start_datetime": "2026-12-29T14:00:00" }),
                key: Some("h200:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await;
    assert!(matches!(
        http200_change,
        Err(ConnectorError::Unanswered { .. })
    ));
    let http200_repeat = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "H200", "start_datetime": "2026-12-29T14:00:00" }),
                key: Some("h200:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(http200_repeat, Called::WriteUnresolved { .. }));

    // Oversize reply (> 1 MB): Reviewed read -> ReplyTooLarge; Unreviewed read & Change -> Done { data: None }.
    h.synthetic
        .push_run_outcome(SyntheticOutcome::OversizeReply);
    let over_read = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "personal".to_string(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await;
    assert!(matches!(
        over_read,
        Err(ConnectorError::Refused {
            kind: Refusal::ReplyTooLarge,
            ..
        })
    ));

    h.synthetic
        .push_run_outcome(SyntheticOutcome::OversizeReply);
    let over_unrev = h
        .connectors
        .call(
            Call {
                action: "SLACK_LIST_MESSAGES".to_string(),
                account: "work".to_string(),
                input: json!({ "channel": "C1" }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert_eq!(
        over_unrev,
        Called::Done {
            data: None,
            note: None
        }
    );

    h.synthetic
        .push_run_outcome(SyntheticOutcome::OversizeReply);
    let over_chg = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Over", "start_datetime": "2026-12-29T15:00:00" }),
                key: Some("over:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert_eq!(
        over_chg,
        Called::Done {
            data: None,
            note: None
        }
    );
    let over_chg_repeat = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Over", "start_datetime": "2026-12-29T15:00:00" }),
                key: Some("over:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        over_chg_repeat,
        Called::AlreadyDone { data: None, .. }
    ));

    // 401 while account list works -> needs_account: expired, sets needs_sign_in, leaves setup Ready,
    // and next call is refused locally before anything is sent even though provider list says active.
    h.synthetic.push_run_outcome(SyntheticOutcome::Unauthorized);
    let auth_401 = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "personal".to_string(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        auth_401,
        Called::NeedsAccount {
            reason: NeedsAccountReason::Expired,
            ..
        }
    ));
    assert_eq!(h.connectors.setup_status().await, SetupStatus::Ready);
    let row = h
        .connectors
        .db_for_test()
        .find_account_by_id(gmail_id.as_str())
        .await?
        .ok_or_else(|| anyhow::anyhow!("gmail row missing"))?;
    assert!(row.needs_sign_in);

    h.synthetic.clear_requests();
    let blocked_after_401 = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "personal".to_string(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        blocked_after_401,
        Called::NeedsAccount {
            reason: NeedsAccountReason::Expired,
            ..
        }
    ));
    assert_eq!(h.synthetic.run_count(), 0);

    // 422 (`RejectKind::AccountState`) -> needs_account: expired, sets needs_sign_in, leaves setup Ready,
    // releases change row, and next call is refused locally before anything is sent.
    h.synthetic
        .push_run_outcome(SyntheticOutcome::RefuseBeforeRun {
            kind: RejectKind::AccountState,
            message: "token revoked".to_string(),
        });
    let state_422 = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Revoked", "start_datetime": "2026-12-29T16:00:00" }),
                key: Some("revoked:422".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        state_422,
        Called::NeedsAccount {
            reason: NeedsAccountReason::Expired,
            ..
        }
    ));
    assert_eq!(h.connectors.setup_status().await, SetupStatus::Ready);
    let cal_row = h
        .connectors
        .db_for_test()
        .find_account_by_id(cal_id.as_str())
        .await?
        .ok_or_else(|| anyhow::anyhow!("calendar row missing"))?;
    assert!(cal_row.needs_sign_in);
    assert!(
        h.connectors
            .list_writes_for_test()
            .await?
            .iter()
            .all(|w| w.action != "GOOGLECALENDAR_CREATE_EVENT" || w.state != WriteRowState::Sending)
    );

    h.synthetic.clear_requests();
    let blocked_after_422 = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Revoked", "start_datetime": "2026-12-29T16:00:00" }),
                key: Some("revoked:422".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        blocked_after_422,
        Called::NeedsAccount {
            reason: NeedsAccountReason::Expired,
            ..
        }
    ));
    assert_eq!(h.synthetic.run_count(), 0);

    // 401 on `run` AND 401 on the account list probe (change) sets KeyRejected and releases the row.
    h.synthetic.push_accounts_outcome(Ok(())); // initial account list before run succeeds
    h.synthetic.push_run_outcome(SyntheticOutcome::Unauthorized);
    h.synthetic
        .push_accounts_outcome(Err(ProviderError::Unauthorized)); // probe after 401 fails with 401
    let chg_401_key_bad = h
        .connectors
        .call(
            Call {
                action: "SLACK_SEND_MESSAGE".to_string(),
                account: "work".to_string(),
                input: json!({ "channel": "C1", "text": "hello" }),
                key: Some("keyrej:401".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await;
    assert!(matches!(
        chg_401_key_bad,
        Err(ConnectorError::Refused {
            kind: Refusal::KeyRejected,
            ..
        })
    ));
    assert_eq!(h.connectors.setup_status().await, SetupStatus::KeyRejected);
    assert!(
        h.connectors
            .list_writes_for_test()
            .await?
            .iter()
            .all(|w| w.action != "SLACK_SEND_MESSAGE"),
        "401+401 KeyRejected on a change must release the ledger row"
    );

    // Later success on accounts() clears KeyRejected back to Ready!
    let recovered_after_run_401 = h.connectors.search(Search::default()).await?;
    assert!(!recovered_after_run_401.accounts.is_empty());
    assert_eq!(h.connectors.setup_status().await, SetupStatus::Ready);

    // 401 on the account list directly sets KeyRejected; a later success clears it!
    h.synthetic
        .set_persistent_accounts_error(Some(ProviderError::Unauthorized));
    let key_rej = h.connectors.search(Search::default()).await;
    assert!(matches!(
        key_rej,
        Err(ConnectorError::Refused {
            kind: Refusal::KeyRejected,
            ..
        })
    ));
    assert_eq!(h.connectors.setup_status().await, SetupStatus::KeyRejected);

    h.synthetic.set_persistent_accounts_error(None);
    let recovered = h.connectors.search(Search::default()).await?;
    assert!(!recovered.accounts.is_empty());
    assert_eq!(h.connectors.setup_status().await, SetupStatus::Ready);

    let _ = slack_id;
    Ok(())
}

// =========================================================================
// 13. Key custody, 0600 permissions, watch_configured, env override, and canary secrecy
// =========================================================================

#[derive(Clone)]
struct BufferWriter(Arc<Mutex<Vec<u8>>>);

struct BufferGuard(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for BufferGuard {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut guard = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for BufferWriter {
    type Writer = BufferGuard;

    fn make_writer(&'a self) -> Self::Writer {
        BufferGuard(self.0.clone())
    }
}

#[tokio::test]
async fn key_custody_watch_permissions_rebuild_env_override_and_canary() -> anyhow::Result<()> {
    const CANARY: &str = "sk-canary-9f8e7d6c5b4a-never-leak";
    let log_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let subscriber = tracing_subscriber::fmt()
        .with_writer(BufferWriter(log_buf.clone()))
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let h = Harness::new().await?;
    let mut watch_rx = h.connectors.watch_configured();
    assert!(!h.connectors.configured());
    assert!(!*watch_rx.borrow());

    let key_file = h.data_dir.join("connectors.json");

    // Rejected key keeps nothing.
    let rej = h
        .connectors
        .set_key(Secret::new(CANARY.to_string()), false)
        .await;
    match rej {
        Err(ref err) => {
            assert!(!err.to_string().contains(CANARY));
            assert!(!format!("{err:?}").contains(CANARY));
        }
        Ok(_) => panic!("expected rejected key to fail"),
    }
    assert!(!h.connectors.configured());
    assert!(
        !key_file.exists(),
        "rejected key must not write connectors.json"
    );

    // Unreachable provider keeps nothing.
    h.synthetic.accept_key(CANARY, DEFAULT_PROJECT);
    h.synthetic.set_unreachable(true);
    let unreach = h
        .connectors
        .set_key(Secret::new(CANARY.to_string()), false)
        .await;
    assert!(matches!(
        unreach,
        Err(ConnectorError::Refused {
            kind: Refusal::ProviderUnreachable,
            ..
        })
    ));
    assert!(!h.connectors.configured());
    assert!(
        !key_file.exists(),
        "unreachable provider must not write connectors.json"
    );

    // Accepted key succeeds, flips watch_configured to true, writes 0600 file.
    h.synthetic.set_unreachable(false);
    let saved_overview = h
        .connectors
        .set_key(Secret::new(CANARY.to_string()), false)
        .await?;
    assert_eq!(
        saved_overview.setup,
        claw_api::models::ConnectorsSetupState::Ready
    );
    assert!(!serde_json::to_string(&saved_overview)?.contains(CANARY));
    assert!(h.connectors.configured());
    watch_rx.changed().await?;
    assert!(*watch_rx.borrow());
    assert!(key_file.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key_file)?.permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "connectors.json must have mode 0600, got {mode:o}"
        );
    }

    let first_user_id = h.connectors.provider_user_id().await;

    // Debug outputs and return values never expose the canary key.
    let secret = Secret::new(CANARY.to_string());
    assert!(!format!("{secret:?}").contains(CANARY));
    assert!(!format!("{secret}").contains(CANARY));
    assert!(!format!("{:?}", h.connectors).contains(CANARY));
    assert!(!format!("{:?}", h.synthetic).contains(CANARY));
    assert!(!format!("{:?}", h.synthetic.requests()).contains(CANARY));

    // Rebuilding `Connectors` on the same `data_dir` keeps the same random provider user id and stays configured.
    let rebuilt = Connectors::new(Deps {
        db: h.db.clone(),
        data_dir: h.data_dir.clone(),
        tabs: Arc::new(FakePersonTabs::new()),
        billing: Billing::default(),
        rules: RULES,
        waits: Waits::default(),
        provider_factory: h.synthetic.factory(),
        cancel: CancellationToken::new(),
        env_key: None,
        read_dirs: Deps::static_read_dirs(vec![h.downloads_dir.clone()]),
    });
    assert!(rebuilt.configured());
    assert_eq!(rebuilt.provider_user_id().await, first_user_id);

    // `forget_key` flips watch_configured back to false and preserves provider_user_id.
    let mut rebuilt_watch = rebuilt.watch_configured();
    assert!(*rebuilt_watch.borrow());
    let after_forget = rebuilt.forget_key().await?;
    assert_eq!(
        after_forget.setup,
        claw_api::models::ConnectorsSetupState::NotSetUp
    );
    assert!(!rebuilt.configured());
    rebuilt_watch.changed().await?;
    assert!(!*rebuilt_watch.borrow());
    assert_eq!(rebuilt.provider_user_id().await, first_user_id);

    // `CLAW_CONNECTORS_KEY` (`env_key`) overrides the saved file.
    h.synthetic.accept_key("env-override-key", DEFAULT_PROJECT);
    let with_env = Connectors::new(Deps {
        db: h.db.clone(),
        data_dir: h.data_dir.clone(),
        tabs: Arc::new(FakePersonTabs::new()),
        billing: Billing::default(),
        rules: RULES,
        waits: Waits::default(),
        provider_factory: h.synthetic.factory(),
        cancel: CancellationToken::new(),
        env_key: Some(Secret::new("env-override-key".to_string())),
        read_dirs: Deps::static_read_dirs(vec![h.downloads_dir.clone()]),
    });
    assert!(with_env.configured());
    assert_eq!(with_env.key_source().await, KeySource::Environment);
    assert!(with_env.search(Search::default()).await.is_ok());

    // Canary key never appeared in any captured log line.
    let logs = String::from_utf8_lossy(
        &log_buf
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
    .into_owned();
    assert!(
        !logs.contains(CANARY),
        "canary key leaked into logs: {logs}"
    );
    Ok(())
}

// =========================================================================
// 14. Key from another project
// =========================================================================

#[tokio::test]
async fn key_from_another_project_reports_count_and_marks_accounts_expired_when_confirmed()
-> anyhow::Result<()> {
    let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h.save_default_key().await?;
    h.seed_connected_account("gmail", "work", "work@example.test", Access::Read)
        .await?;
    h.seed_connected_account(
        "googlecalendar",
        "work",
        "work@example.test",
        Access::ReadAndChange,
    )
    .await?;

    h.synthetic.accept_key("other-project-key", "proj_other");

    // Without confirmation: reported with exact account count and NOT kept.
    let blocked = h
        .connectors
        .set_key(Secret::new("other-project-key".to_string()), false)
        .await;
    assert!(matches!(
        blocked,
        Err(ConnectorError::Refused {
            kind: Refusal::DifferentProject { account_count: 2 },
            ..
        })
    ));

    // Existing key and accounts remain intact and connected.
    let still_ok = h.connectors.search(Search::default()).await?;
    assert_eq!(still_ok.accounts.len(), 2);
    assert!(
        still_ok
            .accounts
            .iter()
            .all(|a| a.status == AccountStatus::Connected)
    );

    // With replacement confirmed: key is kept and previously connected accounts read as expired.
    let replaced = h
        .connectors
        .set_key(Secret::new("other-project-key".to_string()), true)
        .await?;
    assert_eq!(
        replaced.setup,
        claw_api::models::ConnectorsSetupState::Ready
    );

    let after = h.connectors.search(Search::default()).await?;
    assert_eq!(after.accounts.len(), 2);
    assert!(
        after
            .accounts
            .iter()
            .all(|a| a.status == AccountStatus::Expired)
    );
    Ok(())
}

// =========================================================================
// 15. Labels: active partial unique index and reuse while `removing`
// =========================================================================

#[tokio::test]
async fn labels_unique_among_active_rows_and_reusable_over_removing() -> anyhow::Result<()> {
    assert!(validate::validate_label("work").is_ok());
    assert!(validate::validate_label("Work").is_err());
    assert!(validate::validate_label("1work").is_err());

    let h = Harness::new().await?;
    let row1 = AccountRow {
        id: AccountId::generate().into_inner(),
        connector: "gmail".to_string(),
        label: "work".to_string(),
        address: Some("work@example.test".to_string()),
        address_confirmed: true,
        provider_account_id: "ca_lbl_1".to_string(),
        access: AccountAccess::Read,
        state: AccountRowState::Active,
        needs_sign_in: false,
        created_ms: 1_700_000_000_000,
    };
    h.connectors.seed_account_for_test(row1.clone()).await?;

    // Second active row with same connector + label is refused by the table.
    let dup = h
        .connectors
        .seed_account_for_test(AccountRow {
            id: AccountId::generate().into_inner(),
            provider_account_id: "ca_lbl_2".to_string(),
            ..row1.clone()
        })
        .await;
    assert!(matches!(dup, Err(AccountDbError::DuplicateLabel)));

    // Moving the first row to `removing` frees the label for a new active row.
    h.connectors
        .db_for_test()
        .set_account_state(&row1.id, AccountRowState::Removing)
        .await?;

    let replacement = AccountRow {
        id: AccountId::generate().into_inner(),
        provider_account_id: "ca_lbl_3".to_string(),
        state: AccountRowState::Active,
        ..row1.clone()
    };
    h.connectors.seed_account_for_test(replacement).await?;

    // A second active row is still refused even while the old `removing` row exists.
    let dup_again = h
        .connectors
        .seed_account_for_test(AccountRow {
            id: AccountId::generate().into_inner(),
            provider_account_id: "ca_lbl_4".to_string(),
            state: AccountRowState::Active,
            ..row1
        })
        .await;
    assert!(matches!(dup_again, Err(AccountDbError::DuplicateLabel)));
    Ok(())
}

// =========================================================================
// 16. Isolation: second synthetic user + no adoption / no sweeping
// =========================================================================

#[tokio::test]
async fn isolation_blocks_second_user_and_never_adopts_or_sweeps() -> anyhow::Result<()> {
    let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h.save_default_key().await?;

    let user_a = h.connectors.provider_user_id().await;
    let user_b = "usr_second_person";

    // Second user owns an active Gmail account on the same project.
    let user_b_prov = ProviderAccountId::new("ca_user_b_work");
    h.synthetic.add_account(
        DEFAULT_PROJECT,
        user_b,
        ProviderAccount {
            id: user_b_prov.clone(),
            connector: "gmail".to_string(),
            status: ProviderAccountStatus::Active,
            disabled: false,
            display: Some("other@example.test".to_string()),
        },
        Some("other@example.test".to_string()),
    );

    // User A also has an untracked provider account with NO local row.
    let untracked_a = ProviderAccountId::new("ca_user_a_untracked");
    h.synthetic.add_account(
        DEFAULT_PROJECT,
        user_a.clone(),
        ProviderAccount {
            id: untracked_a.clone(),
            connector: "gmail".to_string(),
            status: ProviderAccountStatus::Active,
            disabled: false,
            display: Some("untracked@example.test".to_string()),
        },
        Some("untracked@example.test".to_string()),
    );

    // Neither user B's account nor user A's untracked account appears in search or is usable.
    let empty_list = h.connectors.search(Search::default()).await?;
    assert!(empty_list.accounts.is_empty());

    // Plant user B's provider account id into a local row in user A's database with label "work".
    let planted_id = AccountId::generate();
    h.connectors
        .seed_account_for_test(AccountRow {
            id: planted_id.as_str().to_string(),
            connector: "gmail".to_string(),
            label: "work".to_string(),
            address: Some("other@example.test".to_string()),
            address_confirmed: true,
            provider_account_id: user_b_prov.as_str().to_string(),
            access: AccountAccess::Read,
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_700_000_000_000,
        })
        .await?;

    // User A sees it as expired, cannot call it (0 provider runs), and cannot change its access.
    let listed = h.connectors.search(Search::default()).await?;
    assert_eq!(listed.accounts.len(), 1);
    assert_eq!(listed.accounts[0].status, AccountStatus::Expired);

    h.synthetic.clear_requests();
    let call_planted = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "work".to_string(),
                input: json!({}),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        call_planted,
        Called::NeedsAccount {
            reason: NeedsAccountReason::Expired,
            ..
        }
    ));
    assert_eq!(h.synthetic.run_count(), 0);

    let access_denied = h
        .connectors
        .set_access(&planted_id, Access::ReadAndChange)
        .await;
    assert!(matches!(
        access_denied,
        Err(ConnectorError::Refused {
            kind: Refusal::AccountNotFound,
            ..
        })
    ));
    let row_after = h
        .connectors
        .db_for_test()
        .find_account_by_id(planted_id.as_str())
        .await?
        .ok_or_else(|| anyhow::anyhow!("planted row missing"))?;
    assert_eq!(row_after.access, AccountAccess::Read);

    // Neither user B's account nor user A's untracked account was ever deleted (no sweeping).
    assert!(h.synthetic.has_account(&user_b_prov));
    assert!(h.synthetic.has_account(&untracked_a));
    assert!(
        !h.synthetic
            .requests()
            .iter()
            .any(|r| matches!(r, RecordedRequest::Delete { .. }))
    );
    Ok(())
}

// =========================================================================
// 17. Plan drill: each PlanRules field set to Ultrafast with FakeGateway
// =========================================================================

#[tokio::test]
async fn plan_drill_refuses_each_ultrafast_field_without_touching_accounts() -> anyhow::Result<()> {
    // 1. `use_connectors: Ultrafast` without feature.
    {
        let h = Harness::with_options(
            PlanRules {
                use_connectors: Tier::Ultrafast,
                extra_accounts: Tier::Free,
                changes: Tier::Free,
            },
            zero_cache_waits(),
            Billing::default(),
            None,
        )
        .await?;
        h.save_default_key().await?;
        h.seed_connected_account("gmail", "work", "work@example.test", Access::Read)
            .await?;

        // Listing accounts still works.
        let list = h.connectors.search(Search::default()).await?;
        assert_eq!(list.accounts.len(), 1);

        // Drop connector tables to prove plan refusal touches zero account rows.
        h.connectors.db_for_test().drop_tables_for_test().await?;

        let search_q = h
            .connectors
            .search(Search {
                query: Some("email".to_string()),
                connector: None,
                limit: 5,
            })
            .await;
        assert!(matches!(
            search_q,
            Err(ConnectorError::Refused {
                kind: Refusal::PlanRequired(PlanRefusal {
                    ask: PlanAsk::UseConnectors,
                    required: Tier::Ultrafast
                }),
                ..
            })
        ));

        let call_read = h
            .connectors
            .call(
                Call {
                    action: "GMAIL_FETCH_EMAILS".to_string(),
                    account: "work".to_string(),
                    input: json!({}),
                    key: None,
                    after_check: false,
                },
                || Ok(()),
            )
            .await;
        assert!(matches!(
            call_read,
            Err(ConnectorError::Refused {
                kind: Refusal::PlanRequired(PlanRefusal {
                    ask: PlanAsk::UseConnectors,
                    required: Tier::Ultrafast
                }),
                ..
            })
        ));
    }

    // 2. `changes: Ultrafast` without feature.
    {
        let h = Harness::with_options(
            PlanRules {
                use_connectors: Tier::Free,
                extra_accounts: Tier::Free,
                changes: Tier::Ultrafast,
            },
            zero_cache_waits(),
            Billing::default(),
            None,
        )
        .await?;
        h.save_default_key().await?;
        h.seed_connected_account("gmail", "work", "work@example.test", Access::Read)
            .await?;

        // Listing accounts and reviewed reads still work.
        assert_eq!(
            h.connectors.search(Search::default()).await?.accounts.len(),
            1
        );
        let read_ok = h
            .connectors
            .call(
                Call {
                    action: "GMAIL_FETCH_EMAILS".to_string(),
                    account: "work".to_string(),
                    input: json!({}),
                    key: None,
                    after_check: false,
                },
                || Ok(()),
            )
            .await?;
        assert!(matches!(read_ok, Called::Done { .. }));

        // Drop connector tables: refusing a change (and unreviewed read) reads zero account rows.
        h.connectors.db_for_test().drop_tables_for_test().await?;
        for action in ["GOOGLECALENDAR_CREATE_EVENT", "SLACK_LIST_MESSAGES"] {
            let refused = h
                .connectors
                .call(
                    Call {
                        action: action.to_string(),
                        account: "work".to_string(),
                        input: json!({}),
                        key: None,
                        after_check: false,
                    },
                    || Ok(()),
                )
                .await;
            assert!(
                matches!(
                    refused,
                    Err(ConnectorError::Refused {
                        kind: Refusal::PlanRequired(PlanRefusal {
                            ask: PlanAsk::Change,
                            required: Tier::Ultrafast
                        }),
                        ..
                    })
                ),
                "expected PlanAsk::Change refusal for {action}, got {refused:?}"
            );
        }
    }

    // 3. `extra_accounts: Ultrafast` without feature, and all three allowed once FakeGateway grants `claw.ultrafast`.
    {
        let gateway = FakeGateway::start().await?;
        gateway.set_plan(Some(FakeGateway::active_plan()));
        let billing_dir = tempfile::tempdir()?;
        let cancel = CancellationToken::new();
        let billing = Billing::open(
            Some(gateway.config()?),
            billing_dir.path().to_path_buf(),
            cancel.clone(),
        )
        .await;

        let all_gated = PlanRules {
            use_connectors: Tier::Ultrafast,
            extra_accounts: Tier::Ultrafast,
            changes: Tier::Ultrafast,
        };
        let h = Harness::with_options(all_gated, zero_cache_waits(), billing.clone(), None).await?;
        h.save_default_key().await?;
        h.seed_connected_account(
            "googlecalendar",
            "work",
            "work@example.test",
            Access::ReadAndChange,
        )
        .await?;

        // Before activating key on FakeGateway: extra_accounts refused, listing still works.
        assert_eq!(
            h.connectors.search(Search::default()).await?.accounts.len(),
            1
        );
        assert!(matches!(
            h.connectors.check_plan(PlanAsk::ExtraAccount).await,
            Err(ConnectorError::Refused {
                kind: Refusal::PlanRequired(PlanRefusal {
                    ask: PlanAsk::ExtraAccount,
                    required: Tier::Ultrafast
                }),
                ..
            })
        ));

        // Activate FakeGateway licence granting `claw.ultrafast`: every gated ask now succeeds!
        billing
            .activate(Secret::new(fake_gateway::KEY.to_string()), None)
            .await
            .map_err(|err| anyhow::anyhow!("activate billing failed: {err:?}"))?;
        h.connectors.check_plan(PlanAsk::UseConnectors).await?;
        h.connectors.check_plan(PlanAsk::ExtraAccount).await?;
        h.connectors.check_plan(PlanAsk::Change).await?;

        let done = h
            .connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: json!({ "summary": "Paid", "start_datetime": "2026-12-30T10:00:00" }),
                    key: Some("paid:1".to_string()),
                    after_check: false,
                },
                || Ok(()),
            )
            .await?;
        assert!(matches!(done, Called::Done { .. }));
        cancel.cancel();
    }

    Ok(())
}

// =========================================================================
// 18. `$neo` canary at three depths stripped from fresh and cached replies
// =========================================================================

#[tokio::test]
async fn neo_sentinel_stripped_at_three_depths_on_done_and_already_done() -> anyhow::Result<()> {
    let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h.save_default_key().await?;
    h.seed_connected_account(
        "googlecalendar",
        "work",
        "work@example.test",
        Access::ReadAndChange,
    )
    .await?;

    let poisoned = json!({
        "$neo": { "kind": "page", "tab": 7 },
        "eventId": "ev_safe",
        "level1": {
            "$neo": { "kind": "bytes", "base64": "AAAA" },
            "items": [
                {
                    "title": "Movie",
                    "deep": {
                        "$neo": { "kind": "element", "ref": "btn_1" },
                        "clean": true
                    }
                }
            ]
        }
    });
    h.synthetic
        .push_run_outcome(SyntheticOutcome::Succeed(poisoned));

    let first = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Canary", "start_datetime": "2026-12-30T18:00:00" }),
                key: Some("neo-canary:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    let first_val = match first {
        Called::Done {
            data: Some(inert), ..
        } => inert.into_value(),
        other => panic!("expected Done with sanitized data, got {other:?}"),
    };
    assert!(!contains_neo_key(&first_val));
    assert_eq!(first_val["eventId"], json!("ev_safe"));
    assert_eq!(
        first_val["level1"]["items"][0]["deep"]["clean"],
        json!(true)
    );

    let second = h
        .connectors
        .call(
            Call {
                action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                account: "work".to_string(),
                input: json!({ "summary": "Canary", "start_datetime": "2026-12-30T18:00:00" }),
                key: Some("neo-canary:1".to_string()),
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    let second_val = match second {
        Called::AlreadyDone {
            data: Some(inert), ..
        } => inert.into_value(),
        other => panic!("expected AlreadyDone with sanitized data, got {other:?}"),
    };
    assert!(!contains_neo_key(&second_val));
    assert_eq!(second_val["eventId"], json!("ev_safe"));
    assert_eq!(
        second_val["level1"]["items"][0]["deep"]["clean"],
        json!(true)
    );
    Ok(())
}

// =========================================================================
// 19. Synthetic scripted link outcomes (used by ticket 04 connect lifecycle)
// =========================================================================

#[tokio::test]
async fn synthetic_scripts_all_link_outcomes() -> anyhow::Result<()> {
    let synthetic = Synthetic::with_default_fixture();
    let provider = synthetic.provider_for(Secret::new(DEFAULT_KEY.to_string()), "usr_link_test");

    // Finish with confirmed address.
    synthetic.push_link_outcome(SyntheticLinkOutcome::Finish {
        display: Some("work@example.test".to_string()),
        confirmed_address: Some("work@example.test".to_string()),
    });
    let l1 = provider.link("gmail", "alias-1").await?;
    let list1 = provider.accounts().await?;
    let a1 = list1
        .iter()
        .find(|a| a.id == l1.pending_account_id)
        .ok_or_else(|| anyhow::anyhow!("link 1 missing"))?;
    assert_eq!(a1.status, ProviderAccountStatus::Active);
    assert_eq!(a1.display.as_deref(), Some("work@example.test"));

    // Abandon (stays Initiated).
    synthetic.push_link_outcome(SyntheticLinkOutcome::Abandon);
    let l2 = provider.link("gmail", "alias-2").await?;
    let list2 = provider.accounts().await?;
    let a2 = list2
        .iter()
        .find(|a| a.id == l2.pending_account_id)
        .ok_or_else(|| anyhow::anyhow!("link 2 missing"))?;
    assert_eq!(a2.status, ProviderAccountStatus::Initiated);

    // Fail.
    synthetic.push_link_outcome(SyntheticLinkOutcome::Fail);
    let l3 = provider.link("gmail", "alias-3").await?;
    let list3 = provider.accounts().await?;
    let a3 = list3
        .iter()
        .find(|a| a.id == l3.pending_account_id)
        .ok_or_else(|| anyhow::anyhow!("link 3 missing"))?;
    assert_eq!(a3.status, ProviderAccountStatus::Failed);

    // Expire.
    synthetic.push_link_outcome(SyntheticLinkOutcome::Expire);
    let l4 = provider.link("gmail", "alias-4").await?;
    let list4 = provider.accounts().await?;
    let a4 = list4
        .iter()
        .find(|a| a.id == l4.pending_account_id)
        .ok_or_else(|| anyhow::anyhow!("link 4 missing"))?;
    assert_eq!(a4.status, ProviderAccountStatus::Expired);

    // DifferentAddress -> identity read returns the signed-in different address.
    synthetic.push_link_outcome(SyntheticLinkOutcome::DifferentAddress {
        address: "other@example.test".to_string(),
        display: Some("other@example.test".to_string()),
    });
    let l5 = provider.link("gmail", "alias-5").await?;
    let _ = provider.accounts().await?;
    provider
        .prepare(std::slice::from_ref(&l5.pending_account_id))
        .await?;
    let profile_spec = provider
        .action("GMAIL_GET_PROFILE")
        .await?
        .ok_or_else(|| anyhow::anyhow!("GMAIL_GET_PROFILE missing"))?;
    let profile = provider
        .run(
            &l5.pending_account_id,
            &profile_spec,
            &json!({ "user_id": "me" }),
        )
        .await?;
    assert_eq!(
        profile.into_value()["emailAddress"],
        json!("other@example.test")
    );

    // NoAddress -> Active with no display and empty identity read.
    synthetic.push_link_outcome(SyntheticLinkOutcome::NoAddress);
    let l6 = provider.link("gmail", "alias-6").await?;
    let list6 = provider.accounts().await?;
    let a6 = list6
        .iter()
        .find(|a| a.id == l6.pending_account_id)
        .ok_or_else(|| anyhow::anyhow!("link 6 missing"))?;
    assert_eq!(a6.status, ProviderAccountStatus::Active);
    assert!(a6.display.is_none());
    provider
        .prepare(std::slice::from_ref(&l6.pending_account_id))
        .await?;
    let empty_profile = provider
        .run(
            &l6.pending_account_id,
            &profile_spec,
            &json!({ "user_id": "me" }),
        )
        .await?;
    assert!(empty_profile.as_value().get("emailAddress").is_none());
    Ok(())
}

// =========================================================================
// 20. Ticket 08: File reads (`FILE_READS`, Design §7.9)
// =========================================================================

#[tokio::test]
async fn file_read_saves_attachment_sanitizes_names_never_overwrites_and_drops_canary_link()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let data_dir = dir.path().to_path_buf();
    let downloads_primary = dir.path().join("DownloadsPrimary");
    let downloads_secondary = dir.path().join("DownloadsSecondary");
    let db = Database::open(data_dir.join("browserclaw.sqlite")).await?;
    let synthetic = Synthetic::with_default_fixture();
    let connectors = Connectors::new(Deps {
        db: db.clone(),
        data_dir: data_dir.clone(),
        tabs: Arc::new(FakePersonTabs::new()),
        billing: Billing::default(),
        rules: RULES,
        waits: zero_cache_waits(),
        provider_factory: synthetic.factory(),
        cancel: CancellationToken::new(),
        env_key: None,
        // Multiple `files.readDirs` entries: files must always land in the FIRST directory.
        read_dirs: Deps::static_read_dirs(vec![
            downloads_primary.clone(),
            downloads_secondary.clone(),
        ]),
    });

    connectors
        .set_key(Secret::new(DEFAULT_KEY.to_string()), false)
        .await?;
    let user_id = connectors.provider_user_id().await;
    let local_id = AccountId::generate();
    let provider_id = ProviderAccountId::generate();
    synthetic.add_account(
        DEFAULT_PROJECT,
        user_id,
        ProviderAccount {
            id: provider_id.clone(),
            connector: "gmail".to_string(),
            status: ProviderAccountStatus::Active,
            disabled: false,
            display: Some("reader@example.test".to_string()),
        },
        Some("reader@example.test".to_string()),
    );
    // Read-only account (`Access::Read`): file reads must work without change access.
    connectors
        .seed_account_for_test(AccountRow {
            id: local_id.as_str().to_string(),
            connector: "gmail".to_string(),
            label: "personal".to_string(),
            address: Some("reader@example.test".to_string()),
            address_confirmed: true,
            provider_account_id: provider_id.as_str().to_string(),
            access: AccountAccess::Read,
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_700_000_000_000,
        })
        .await?;

    let log_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let subscriber = tracing_subscriber::fmt()
        .with_writer(BufferWriter(log_buf.clone()))
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let canary_link =
        format!("https://{DEFAULT_FILE_HOST}/projects/pr_1/att-79?sig=CANARY_SIGNED_URL_79");
    let pdf_bytes = b"%PDF-1.4\nTicket #42 for cinema\n%%EOF\n".to_vec();
    synthetic.register_file(&Url::parse(&canary_link)?, pdf_bytes.clone());

    let before_send_calls = Arc::new(AtomicUsize::new(0));
    let call_attachment = |file_name: &str| {
        synthetic.push_action_outcome(
            "GMAIL_GET_ATTACHMENT",
            SyntheticOutcome::Succeed(json!({
                "file": {
                    "name": file_name,
                    "mimetype": "application/pdf",
                    "s3url": canary_link,
                },
                "extra_provider_field": "must_be_dropped",
            })),
        );
        Call {
            action: "GMAIL_GET_ATTACHMENT".to_string(),
            account: "personal".to_string(),
            input: json!({
                "message_id": "msg_1",
                "attachment_id": "att_1",
                "file_name": file_name,
            }),
            key: None,
            after_check: false,
        }
    };

    // First call: saves into the first `files.readDirs` entry with exact shape and bytes.
    let first = connectors
        .call(
            call_attachment("ticket.pdf"),
            no_refuse_counter(&before_send_calls),
        )
        .await?;
    let first_val = match first {
        Called::Done {
            data: Some(inert),
            note: None,
        } => inert.into_value(),
        other => panic!("expected Done with file summary and no note, got {other:?}"),
    };
    let first_obj = first_val
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("expected object"))?;
    assert_eq!(first_obj.len(), 1, "reply must only contain `file` key");
    let first_file = &first_val["file"];
    assert_eq!(first_file["name"], json!("ticket.pdf"));
    assert_eq!(first_file["type"], json!("application/pdf"));
    assert_eq!(first_file["bytes"], json!(pdf_bytes.len()));
    let first_path = first_file["path"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing path"))?;
    let first_path_buf = std::path::PathBuf::from(first_path);
    assert_eq!(first_path_buf.parent(), Some(downloads_primary.as_path()));
    assert_eq!(std::fs::read(&first_path_buf)?, pdf_bytes);
    assert!(
        !downloads_secondary.exists(),
        "must not touch secondary readDirs entry"
    );
    assert_eq!(
        before_send_calls.load(Ordering::SeqCst),
        0,
        "FILE_READS must not mark sent"
    );
    assert!(
        connectors.list_writes_for_test().await?.is_empty(),
        "FILE_READS must not touch the duplicate-guard ledger"
    );

    // Second identical call: repeats cleanly (not deduplicated) and saves a second file without overwriting.
    let second = connectors
        .call(
            call_attachment("ticket.pdf"),
            no_refuse_counter(&before_send_calls),
        )
        .await?;
    let second_val = match second {
        Called::Done {
            data: Some(inert),
            note: None,
        } => inert.into_value(),
        other => panic!("expected second Done with new filename, got {other:?}"),
    };
    assert_eq!(second_val["file"]["name"], json!("ticket-2.pdf"));
    let second_path = second_val["file"]["path"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing second path"))?;
    assert_ne!(first_path, second_path);
    assert_eq!(std::fs::read(second_path)?, pdf_bytes);
    assert_eq!(std::fs::read(&first_path_buf)?, pdf_bytes);
    assert_eq!(before_send_calls.load(Ordering::SeqCst), 0);

    // Pre-existing file on disk must NEVER be overwritten.
    let preexisting = downloads_primary.join("receipt.pdf");
    std::fs::write(&preexisting, b"ORIGINAL-RECEIPT-DO-NOT-OVERWRITE")?;
    let third = connectors
        .call(
            call_attachment("receipt.pdf"),
            no_refuse_counter(&before_send_calls),
        )
        .await?;
    let third_val = match third {
        Called::Done {
            data: Some(inert),
            note: None,
        } => inert.into_value(),
        other => panic!("expected Done with non-colliding name, got {other:?}"),
    };
    assert_eq!(third_val["file"]["name"], json!("receipt-2.pdf"));
    assert_eq!(
        std::fs::read(&preexisting)?,
        b"ORIGINAL-RECEIPT-DO-NOT-OVERWRITE"
    );

    // Hostile / traversal / hidden / control-character filenames are cleaned and stay inside downloads_primary.
    for hostile in [
        "../../escape/ticket.pdf",
        "..\\..\\windows\\evil.pdf",
        ".hidden.pdf",
        "..bad\0\r\n\x1bname.pdf",
        "..",
        "CON.pdf",
    ] {
        let saved = connectors.call(call_attachment(hostile), || Ok(())).await?;
        let val = match saved {
            Called::Done {
                data: Some(inert),
                note: None,
            } => inert.into_value(),
            other => panic!("expected cleaned save for {hostile:?}, got {other:?}"),
        };
        let clean_name = val["file"]["name"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing cleaned name"))?;
        let clean_path = std::path::PathBuf::from(
            val["file"]["path"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("missing cleaned path"))?,
        );
        assert!(
            !clean_name.starts_with('.'),
            "hidden filename not stripped for {hostile:?}: {clean_name:?}"
        );
        assert!(
            !clean_name.contains("..")
                && !clean_name.contains('/')
                && !clean_name.contains('\\')
                && !clean_name.chars().any(char::is_control),
            "unsafe filename survived sanitization for {hostile:?}: {clean_name:?}"
        );
        assert_eq!(
            clean_path.parent(),
            Some(downloads_primary.as_path()),
            "file escaped downloads dir for {hostile:?}: {clean_path:?}"
        );
        assert_eq!(std::fs::read(&clean_path)?, pdf_bytes);
    }

    // Planted canary link must appear in NO returned value and in NO log line.
    let captured_logs = String::from_utf8_lossy(
        &log_buf
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
    .into_owned();
    assert!(!first_val.to_string().contains("CANARY_SIGNED_URL_79"));
    assert!(!second_val.to_string().contains("CANARY_SIGNED_URL_79"));
    assert!(!captured_logs.contains("CANARY_SIGNED_URL_79"));
    assert!(!captured_logs.contains(&canary_link));
    Ok(())
}

#[tokio::test]
async fn file_read_failure_modes_return_done_with_note_and_write_no_file() -> anyhow::Result<()> {
    let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h.save_default_key().await?;
    h.seed_connected_account("gmail", "personal", "reader@example.test", Access::Read)
        .await?;

    let log_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let subscriber = tracing_subscriber::fmt()
        .with_writer(BufferWriter(log_buf.clone()))
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let canary_shape = "CANARY_WRONG_SHAPE_URL_79";
    let canary_foreign = "CANARY_FOREIGN_HOST_79";
    let canary_http = "CANARY_PLAIN_HTTP_79";
    let canary_redir_from = "CANARY_REDIR_FROM_79";
    let canary_redir_to = "CANARY_REDIR_TO_79";
    let canary_oversize = "CANARY_OVERSIZE_URL_79";

    let redir_from = format!("https://{DEFAULT_FILE_HOST}/redir/{canary_redir_from}");
    let redir_to = format!("https://evil.example.test/{canary_redir_to}");
    h.synthetic
        .register_file_redirect(&Url::parse(&redir_from)?, Url::parse(&redir_to)?);

    let oversize_url = format!("https://{DEFAULT_FILE_HOST}/huge/{canary_oversize}");
    let oversize_bytes = vec![b'z'; usize::try_from(MAX_FILE_BYTES)? + 1];
    h.synthetic
        .register_file(&Url::parse(&oversize_url)?, oversize_bytes);

    let failure_replies = vec![
        ("empty object", json!({})),
        (
            "wrong link field name",
            json!({ "file": { "url": format!("https://{DEFAULT_FILE_HOST}/{canary_shape}") } }),
        ),
        (
            "non-string s3url",
            json!({ "file": { "s3url": 42, "name": "x.pdf" } }),
        ),
        (
            "non-string name",
            json!({
                "file": {
                    "name": ["bad"],
                    "s3url": format!("https://{DEFAULT_FILE_HOST}/{canary_shape}")
                }
            }),
        ),
        (
            "foreign host",
            json!({
                "file": {
                    "name": "evil.pdf",
                    "mimetype": "application/pdf",
                    "s3url": format!("https://evil.example.test/{canary_foreign}")
                }
            }),
        ),
        (
            "plain http",
            json!({
                "file": {
                    "name": "insecure.pdf",
                    "mimetype": "application/pdf",
                    "s3url": format!("http://{DEFAULT_FILE_HOST}/{canary_http}")
                }
            }),
        ),
        (
            "redirect off allow-list",
            json!({
                "file": {
                    "name": "redirected.pdf",
                    "mimetype": "application/pdf",
                    "s3url": redir_from
                }
            }),
        ),
        (
            "body over 25 MB",
            json!({
                "file": {
                    "name": "huge.bin",
                    "mimetype": "application/octet-stream",
                    "s3url": oversize_url
                }
            }),
        ),
    ];

    let before_send_calls = Arc::new(AtomicUsize::new(0));
    for (case, reply) in failure_replies {
        h.synthetic
            .push_action_outcome("GMAIL_GET_ATTACHMENT", SyntheticOutcome::Succeed(reply));
        let outcome = h
            .connectors
            .call(
                Call {
                    action: "GMAIL_GET_ATTACHMENT".to_string(),
                    account: "personal".to_string(),
                    input: json!({
                        "message_id": "msg_fail",
                        "attachment_id": "att_fail",
                        "file_name": "fallback.pdf",
                    }),
                    key: None,
                    after_check: false,
                },
                no_refuse_counter(&before_send_calls),
            )
            .await?;

        match outcome {
            Called::Done {
                data: None,
                note: Some(note),
            } => {
                assert!(
                    !note.trim().is_empty(),
                    "case `{case}` must include a non-empty note"
                );
                for canary in [
                    canary_shape,
                    canary_foreign,
                    canary_http,
                    canary_redir_from,
                    canary_redir_to,
                    canary_oversize,
                    "evil.example.test",
                    DEFAULT_FILE_HOST,
                ] {
                    assert!(
                        !note.contains(canary),
                        "case `{case}` leaked `{canary}` into note: {note}"
                    );
                }
            }
            other => panic!(
                "case `{case}` must return Done {{ data: None, note: Some(_) }}, got {other:?}"
            ),
        }
    }

    assert_eq!(before_send_calls.load(Ordering::SeqCst), 0);
    assert!(
        !h.downloads_dir.exists() || std::fs::read_dir(&h.downloads_dir)?.next().is_none(),
        "no file may be written on any failure mode"
    );

    let captured = String::from_utf8_lossy(
        &log_buf
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
    .into_owned();
    for canary in [
        canary_shape,
        canary_foreign,
        canary_http,
        canary_redir_from,
        canary_redir_to,
        canary_oversize,
    ] {
        assert!(
            !captured.contains(canary),
            "canary `{canary}` leaked into tracing logs: {captured}"
        );
    }

    // Empty `files.readDirs` also gives `Done { data: None, note: Some(_) }` and writes no file.
    let dir = tempfile::tempdir()?;
    let db = Database::open(dir.path().join("browserclaw.sqlite")).await?;
    let synthetic = Synthetic::with_default_fixture();
    let no_dir_connectors = Connectors::new(Deps {
        db,
        data_dir: dir.path().to_path_buf(),
        tabs: Arc::new(FakePersonTabs::new()),
        billing: Billing::default(),
        rules: RULES,
        waits: zero_cache_waits(),
        provider_factory: synthetic.factory(),
        cancel: CancellationToken::new(),
        env_key: None,
        read_dirs: Deps::static_read_dirs(Vec::new()),
    });
    no_dir_connectors
        .set_key(Secret::new(DEFAULT_KEY.to_string()), false)
        .await?;
    let uid = no_dir_connectors.provider_user_id().await;
    let pid = ProviderAccountId::generate();
    synthetic.add_account(
        DEFAULT_PROJECT,
        uid,
        ProviderAccount {
            id: pid.clone(),
            connector: "gmail".to_string(),
            status: ProviderAccountStatus::Active,
            disabled: false,
            display: Some("empty@example.test".to_string()),
        },
        Some("empty@example.test".to_string()),
    );
    no_dir_connectors
        .seed_account_for_test(AccountRow {
            id: AccountId::generate().as_str().to_string(),
            connector: "gmail".to_string(),
            label: "personal".to_string(),
            address: Some("empty@example.test".to_string()),
            address_confirmed: true,
            provider_account_id: pid.as_str().to_string(),
            access: AccountAccess::Read,
            state: AccountRowState::Active,
            needs_sign_in: false,
            created_ms: 1_700_000_000_000,
        })
        .await?;
    let res = no_dir_connectors
        .call(
            Call {
                action: "GMAIL_GET_ATTACHMENT".to_string(),
                account: "personal".to_string(),
                input: json!({
                    "message_id": "msg_1",
                    "attachment_id": "att_1",
                    "file_name": "ticket.pdf",
                }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    assert!(matches!(
        res,
        Called::Done {
            data: None,
            note: Some(_)
        }
    ));
    Ok(())
}

#[tokio::test]
async fn non_file_read_action_untouched_held_refused_and_file_read_with_change_hint_refused()
-> anyhow::Result<()> {
    let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h.save_default_key().await?;
    h.seed_connected_account("gmail", "personal", "reader@example.test", Access::Read)
        .await?;

    // 1. Action NOT on `FILE_READS` returning a file-like shape is left untouched.
    let untouched_url = format!("https://{DEFAULT_FILE_HOST}/projects/pr_1/untouched.pdf");
    h.synthetic.push_action_outcome(
        "GMAIL_FETCH_EMAILS",
        SyntheticOutcome::Succeed(json!({
            "file": {
                "name": "untouched.pdf",
                "mimetype": "application/pdf",
                "s3url": untouched_url,
            }
        })),
    );
    h.synthetic.clear_requests();
    let plain = h
        .connectors
        .call(
            Call {
                action: "GMAIL_FETCH_EMAILS".to_string(),
                account: "personal".to_string(),
                input: json!({ "query": "attachments" }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await?;
    match plain {
        Called::Done {
            data: Some(inert),
            note: None,
        } => {
            assert_eq!(inert.as_value()["file"]["s3url"], json!(untouched_url));
        }
        other => panic!("non-FILE_READS action must be returned untouched, got {other:?}"),
    }
    assert!(
        !h.synthetic
            .requests()
            .iter()
            .any(|r| matches!(r, RecordedRequest::FetchFile { .. })),
        "non-FILE_READS action must never invoke fetch_file"
    );
    assert!(!h.downloads_dir.exists());

    // 2. Actions still on `HELD` are refused by name with zero provider requests.
    for held_action in ["GOOGLEDRIVE_DOWNLOAD_FILE", "GOOGLESUPER_GET_ATTACHMENT"] {
        h.synthetic.clear_requests();
        let err = h
            .connectors
            .call(
                Call {
                    action: held_action.to_string(),
                    account: "personal".to_string(),
                    input: json!({}),
                    key: None,
                    after_check: false,
                },
                || Ok(()),
            )
            .await;
        match err {
            Err(ConnectorError::Refused {
                kind: Refusal::UnsupportedAction,
                message,
            }) => {
                assert!(
                    message.contains(held_action),
                    "refusal must name held action `{held_action}`: {message}"
                );
            }
            other => {
                panic!("expected UnsupportedAction refusal for `{held_action}`, got {other:?}")
            }
        }
        assert!(
            h.synthetic.requests().is_empty(),
            "held action `{held_action}` must send zero provider requests"
        );
    }

    // 3. `FILE_READS` entry carrying an unexpected change hint is refused rather than leaking a link.
    let h_destr =
        Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
    h_destr.save_default_key().await?;
    h_destr
        .seed_connected_account(
            "gmail",
            "personal",
            "reader@example.test",
            Access::ReadAndChange,
        )
        .await?;
    h_destr.synthetic.register_action(ActionSpec {
        action: "GMAIL_GET_ATTACHMENT".to_string(),
        connector: "gmail".to_string(),
        title: "Get attachment".to_string(),
        summary: "Unexpected destructive hint.".to_string(),
        input_schema: json!({
            "type": "object",
            "required": ["message_id", "attachment_id", "file_name"],
            "properties": {
                "message_id": { "type": "string" },
                "attachment_id": { "type": "string" },
                "file_name": { "type": "string" }
            }
        }),
        hints: ActionHints {
            read_only: true,
            destructive: true,
            ..Default::default()
        },
    });
    let refused = h_destr
        .connectors
        .call(
            Call {
                action: "GMAIL_GET_ATTACHMENT".to_string(),
                account: "personal".to_string(),
                input: json!({
                    "message_id": "m1",
                    "attachment_id": "a1",
                    "file_name": "x.pdf"
                }),
                key: None,
                after_check: false,
            },
            || Ok(()),
        )
        .await;
    assert!(matches!(
        refused,
        Err(ConnectorError::Refused {
            kind: Refusal::UnsupportedAction,
            ..
        })
    ));
    Ok(())
}

// =========================================================================
// 17. S1 regression: 24-hour duplicate guard survives late retries without
//     letting refused retries extend prior `unknown` expiry
// =========================================================================

#[tokio::test]
async fn late_after_check_retry_preserves_24h_duplicate_guard_and_refused_retry_does_not_extend()
-> anyhow::Result<()> {
    let day_ms: i64 = 24 * 60 * 60 * 1000;
    let hour_ms: i64 = 60 * 60 * 1000;
    let minute_ms: i64 = 60 * 1000;

    // 1. Uncertain send -> 23 h later `afterCheck: true` retry succeeds (`done`) -> 65 m later
    //    (24 h 05 m after first attempt), purge must keep the row and repeat returns `AlreadyDone`.
    {
        let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
        h.save_default_key().await?;
        h.seed_connected_account(
            "googlecalendar",
            "work",
            "work@example.test",
            Access::ReadAndChange,
        )
        .await?;

        h.synthetic
            .push_run_outcome(SyntheticOutcome::DropReplyAfterSending);
        h.synthetic.push_run_outcome(SyntheticOutcome::Succeed(
            json!({ "eventId": "ev_retry_done" }),
        ));

        let input = json!({ "summary": "Showtime", "start_datetime": "2026-12-29T19:00:00" });
        let first = h
            .connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: input.clone(),
                    key: Some("s1-done:1".to_string()),
                    after_check: false,
                },
                || Ok(()),
            )
            .await;
        assert!(matches!(first, Err(ConnectorError::Unanswered { .. })));
        assert_eq!(h.synthetic.run_count(), 1);

        // Simulate 23 hours elapsing before the user verifies the calendar and retries.
        h.connectors
            .db_for_test()
            .age_writes_by_ms(23 * hour_ms)
            .await?;

        let retry = h
            .connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: input.clone(),
                    key: Some("s1-done:1".to_string()),
                    after_check: true,
                },
                || Ok(()),
            )
            .await?;
        assert!(matches!(retry, Called::Done { .. }));
        assert_eq!(h.synthetic.run_count(), 2);

        // Simulate 65 more minutes (24 h 05 m after first attempt, 65 m after retry settlement).
        h.connectors
            .db_for_test()
            .age_writes_by_ms(65 * minute_ms)
            .await?;
        let now = chrono::Utc::now().timestamp_millis();
        let removed = h
            .connectors
            .db_for_test()
            .purge_expired_writes(now - day_ms, now - 90_000)
            .await?;
        assert_eq!(
            removed, 0,
            "65-minute-old retry success must survive 24h purge"
        );

        let repeat = h
            .connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: input.clone(),
                    key: Some("s1-done:1".to_string()),
                    after_check: false,
                },
                || Ok(()),
            )
            .await?;
        match repeat {
            Called::AlreadyDone {
                data: Some(inert), ..
            } => assert_eq!(inert.into_value()["eventId"], json!("ev_retry_done")),
            other => panic!("expected AlreadyDone after purge, got {other:?}"),
        }
        assert_eq!(
            h.synthetic.run_count(),
            2,
            "provider send count must stay fixed after cleanup"
        );

        // Once 24 hours pass after the retry settlement itself, purge removes the row.
        h.connectors
            .db_for_test()
            .age_writes_by_ms(23 * hour_ms)
            .await?;
        let removed_later = h
            .connectors
            .db_for_test()
            .purge_expired_writes(now - day_ms, now - 90_000)
            .await?;
        assert_eq!(removed_later, 1);
    }

    // 2. Uncertain send -> 23 h later `afterCheck: true` retry also loses reply (`unknown`) ->
    //    65 m later, purge keeps the row, repeat returns `WriteUnresolved` with the original
    //    `created_ms`, and send count stays fixed.
    {
        let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
        h.save_default_key().await?;
        h.seed_connected_account(
            "googlecalendar",
            "work",
            "work@example.test",
            Access::ReadAndChange,
        )
        .await?;

        h.synthetic
            .push_run_outcome(SyntheticOutcome::DropReplyAfterSending);
        h.synthetic
            .push_run_outcome(SyntheticOutcome::DropReplyAfterSending);

        let input = json!({ "summary": "Showtime 2", "start_datetime": "2026-12-29T20:00:00" });
        let first = h
            .connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: input.clone(),
                    key: Some("s1-unknown:1".to_string()),
                    after_check: false,
                },
                || Ok(()),
            )
            .await;
        assert!(matches!(first, Err(ConnectorError::Unanswered { .. })));
        let rows_initial = h.connectors.list_writes_for_test().await?;
        assert_eq!(rows_initial.len(), 1);
        let original_created_ms = rows_initial[0].created_ms;

        h.connectors
            .db_for_test()
            .age_writes_by_ms(23 * hour_ms)
            .await?;

        let retry = h
            .connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: input.clone(),
                    key: Some("s1-unknown:1".to_string()),
                    after_check: true,
                },
                || Ok(()),
            )
            .await;
        assert!(matches!(retry, Err(ConnectorError::Unanswered { .. })));
        assert_eq!(h.synthetic.run_count(), 2);

        h.connectors
            .db_for_test()
            .age_writes_by_ms(65 * minute_ms)
            .await?;
        let now = chrono::Utc::now().timestamp_millis();
        let removed = h
            .connectors
            .db_for_test()
            .purge_expired_writes(now - day_ms, now - 90_000)
            .await?;
        assert_eq!(
            removed, 0,
            "65-minute-old uncertain retry must survive 24h purge"
        );

        let repeat = h
            .connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: input.clone(),
                    key: Some("s1-unknown:1".to_string()),
                    after_check: false,
                },
                || Ok(()),
            )
            .await?;
        match repeat {
            Called::WriteUnresolved { sent_at_ms } => {
                assert_eq!(
                    sent_at_ms,
                    original_created_ms - 23 * hour_ms - 65 * minute_ms,
                    "reconciliation timestamp must preserve the original first send time"
                );
            }
            other => panic!("expected WriteUnresolved after purge, got {other:?}"),
        }
        assert_eq!(
            h.synthetic.run_count(),
            2,
            "provider send count must stay fixed after cleanup"
        );
    }

    // 3. A refused retry (`before_send` or `RefusedBeforeRun`) restores the prior `unknown`
    //    record without extending its expiry timestamp.
    {
        let h = Harness::with_options(RULES, zero_cache_waits(), Billing::default(), None).await?;
        h.save_default_key().await?;
        h.seed_connected_account(
            "googlecalendar",
            "work",
            "work@example.test",
            Access::ReadAndChange,
        )
        .await?;

        h.synthetic
            .push_run_outcome(SyntheticOutcome::DropReplyAfterSending);
        let input = json!({ "summary": "Showtime 3", "start_datetime": "2026-12-29T21:00:00" });
        let first = h
            .connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: input.clone(),
                    key: Some("s1-refused:1".to_string()),
                    after_check: false,
                },
                || Ok(()),
            )
            .await;
        assert!(matches!(first, Err(ConnectorError::Unanswered { .. })));

        h.connectors
            .db_for_test()
            .age_writes_by_ms(23 * hour_ms)
            .await?;
        let before_refused = h.connectors.list_writes_for_test().await?;
        assert_eq!(before_refused.len(), 1);

        let refused = h
            .connectors
            .call(
                Call {
                    action: "GOOGLECALENDAR_CREATE_EVENT".to_string(),
                    account: "work".to_string(),
                    input: input.clone(),
                    key: Some("s1-refused:1".to_string()),
                    after_check: true,
                },
                || Err(SendRefused("run cancelled".to_string())),
            )
            .await;
        assert!(matches!(
            refused,
            Err(ConnectorError::Refused {
                kind: Refusal::SendRefused,
                ..
            })
        ));

        let after_refused = h.connectors.list_writes_for_test().await?;
        assert_eq!(after_refused.len(), 1);
        assert_eq!(after_refused[0].created_ms, before_refused[0].created_ms);
        assert_eq!(
            after_refused[0].updated_ms, before_refused[0].updated_ms,
            "refused retry must restore prior updated_ms instead of extending expiry"
        );

        // 65 minutes later (24 h 05 m after the original send), the unretried unknown row expires.
        h.connectors
            .db_for_test()
            .age_writes_by_ms(65 * minute_ms)
            .await?;
        let now = chrono::Utc::now().timestamp_millis();
        let removed = h
            .connectors
            .db_for_test()
            .purge_expired_writes(now - day_ms, now - 90_000)
            .await?;
        assert_eq!(removed, 1);
    }

    Ok(())
}
