//! Exercise multiple calls against the same shop. Only the shop's scheduled
//! additions determine quantity, independently of any server reply.
use super::*;
use crate::db::{DATABASE_FILENAME, Database};

impl Shop {
    fn advance(&self) {
        for due in &mut self.state().additions {
            *due -= self.delay;
        }
    }
}

async fn run(
    store: &OpenWrites,
    shop: &Shop,
    inputs: &Map<String, Value>,
    after_check: bool,
) -> anyhow::Result<Live> {
    let doc = flow()?;
    let guard = Guard {
        store,
        name: &doc.meta.name,
        profile: "Default",
        after_check,
    };
    // Keep SQLite on real time. The first click cannot land inside this
    // short poll window. Advance only the shop's pending writes below.
    let budget = if after_check {
        CONFIRM_BUDGET
    } else {
        Duration::from_millis(10)
    };
    Ok(live(shop, &doc, inputs, guard, budget, INTERVAL).await?)
}

#[tokio::test]
async fn duplicate_cases_each_add_exactly_one_item() -> anyhow::Result<()> {
    let table: Value = serde_json::from_str(TABLE)?;
    let inputs = Map::from_iter([(
        "title".into(),
        table["engines"]["flow"]["identifiedBy"][0].clone(),
    )]);
    for id in [
        "dup-rerun-at-once",
        "dup-rerun-after-late-write",
        "dup-rerun-after-nothing-written",
    ] {
        let case = table["cases"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c["id"] == id)
            .ok_or_else(|| anyhow::anyhow!("missing {id}"))?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(DATABASE_FILENAME);
        let store = OpenWrites::new(Database::open(&path).await?);
        // Start with an older matching line. Its presence alone cannot resolve the retry.
        let mut shop = Shop::new(&table, case, 1);
        let first = run(&store, &shop, &inputs, false).await?;
        assert!(
            matches!(first, Live::Ran(Outcome::NeedsAgent(ref why)) if why.kind == "unconfirmed"),
            "{id}: {first:?}"
        );
        assert_eq!(shop.quantity(), 1);
        let reads = shop.state().reads;
        assert!(matches!(
            run(&store, &shop, &inputs, false).await?,
            Live::Refused
        ));
        assert_eq!(shop.state().reads, reads);
        assert_eq!(shop.state().attempts, 1);
        drop(store);
        let store = OpenWrites::new(Database::open(&path).await?);
        assert!(matches!(
            run(&store, &shop, &inputs, false).await?,
            Live::Refused
        ));
        assert_eq!(shop.state().reads, reads);

        match id {
            "dup-rerun-at-once" => shop.advance(),
            "dup-rerun-after-late-write" => {
                shop.advance();
                store.age_owner_deadlines().await?;
                let Live::AlreadyDone(records) = run(&store, &shop, &inputs, true).await? else {
                    anyhow::bail!("missing late record")
                };
                assert_eq!(records, shop.records());
                assert_eq!(shop.state().reads, reads + 1);
                assert_eq!(shop.state().attempts, 1);
            }
            _ => {
                shop.behaviour = "ok".into();
                store.age_owner_deadlines().await?;
                let Live::Ran(Outcome::Done { confirmed_by, .. }) =
                    run(&store, &shop, &inputs, true).await?
                else {
                    anyhow::bail!("retry did not confirm")
                };
                assert_eq!(confirmed_by, shop.records());
                assert_eq!(shop.state().attempts, 2);
            }
        }
        if id != "dup-rerun-at-once" {
            assert!(
                store
                    .try_begin("neo-shop", "Default", &inputs, false)
                    .await?
                    .is_some(),
                "resolved attempt stayed open"
            );
        }
        shop.advance();
        assert_eq!(
            shop.quantity() - 1,
            case["flow"]["truth"]["newRecords"],
            "{id}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn pre_send_retry_keeps_inherited_guard_for_third_ordinary_attempt() -> anyhow::Result<()> {
    let table: Value = serde_json::from_str(TABLE)?;
    let inputs = Map::from_iter([("title".into(), json!("Book"))]);
    let doc = flow()?;
    let dir = tempfile::tempdir()?;
    let store = OpenWrites::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
    let mut shop = Shop::new(
        &table,
        &json!({"shop":{"behaviour":"noop"},"seed":{"otherInCart":1}}),
        1,
    );
    let first_guard = Guard {
        store: &store,
        name: &doc.meta.name,
        profile: "Default",
        after_check: false,
    };
    assert!(matches!(
        live(&shop, &doc, &inputs, first_guard, Duration::ZERO, INTERVAL).await?,
        Live::Ran(Outcome::NeedsAgent(_))
    ));
    assert_eq!(shop.state().attempts, 1);
    shop.stale = None;

    let miss = Script(outcome::parse(
        &json!({"status":"needs_agent", "kind":"target_mismatch", "step":1, "committed":false}),
    ));
    let retry_guard = Guard {
        store: &store,
        name: &doc.meta.name,
        profile: "Default",
        after_check: true,
    };
    assert!(matches!(
        live(&miss, &doc, &inputs, retry_guard, Duration::ZERO, INTERVAL).await?,
        Live::Ran(Outcome::NeedsAgent(ref why)) if why.kind == "target_mismatch"
    ));
    let third_guard = Guard {
        store: &store,
        name: &doc.meta.name,
        profile: "Default",
        after_check: false,
    };
    assert!(matches!(
        live(&shop, &doc, &inputs, third_guard, Duration::ZERO, INTERVAL).await?,
        Live::Refused
    ));
    assert_eq!(shop.state().attempts, 1);

    // The recheck saw only a subset of the original ledger. Restoring the
    // removed row must not make it look like a newly completed write.
    shop.stale = Some(
        table["page"]["cartLine"]
            .as_str()
            .unwrap_or_default()
            .replace(
                "<title>",
                table["items"]["other"]["title"]
                    .as_str()
                    .unwrap_or_default(),
            )
            .replace("<quantity>", "1"),
    );
    let final_guard = Guard {
        store: &store,
        name: &doc.meta.name,
        profile: "Default",
        after_check: true,
    };
    assert!(matches!(
        live(&shop, &doc, &inputs, final_guard, Duration::ZERO, INTERVAL).await?,
        Live::Ran(Outcome::NeedsAgent(_))
    ));
    assert_eq!(shop.state().attempts, 2);
    Ok(())
}

#[tokio::test]
async fn first_failed_read_does_not_block_a_clean_attempt_or_confirm_stale_records()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = OpenWrites::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
    let inputs = Map::new();
    let table: Value = serde_json::from_str(TABLE)?;
    let shop = Shop::new(&table, &json!({"shop":{"behaviour":"unreadable"}}), 1);
    assert!(
        matches!(run(&store, &shop, &inputs, false).await?, Live::Ran(Outcome::NeedsAgent(why)) if why.committed == Committed::No)
    );
    assert_eq!(shop.state().attempts, 0);
    let mut shop = Shop::new(&table, &json!({"shop":{"behaviour":"noop"}}), 1);
    assert!(matches!(
        run(&store, &shop, &inputs, false).await?,
        Live::Ran(Outcome::NeedsAgent(_))
    ));
    assert_eq!(shop.state().attempts, 1);

    // A temporary empty listing on retry must not turn the original item
    // into confirmation when the shop returns it during polling.
    shop.initial = 0;
    shop.behaviour = "ok".into();
    let doc = flow()?;
    let guard = Guard {
        store: &store,
        name: &doc.meta.name,
        profile: "Default",
        after_check: true,
    };
    let retry = live(
        &shop,
        &doc,
        &inputs,
        guard,
        Duration::from_millis(50),
        INTERVAL,
    )
    .await?;
    assert!(
        matches!(retry, Live::Ran(Outcome::NeedsAgent(why)) if why.committed == Committed::Unknown)
    );
    assert_eq!(shop.quantity(), 1);
    assert_eq!(shop.state().attempts, 2);
    assert!(matches!(
        run(&store, &shop, &inputs, false).await?,
        Live::Refused
    ));
    Ok(())
}

#[tokio::test]
async fn unreadable_recheck_leaves_the_original_write_open() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = OpenWrites::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
    let inputs = Map::new();
    let table: Value = serde_json::from_str(TABLE)?;
    let mut shop = Shop::new(&table, &json!({"shop":{"delayMs":15000}}), 0);
    run(&store, &shop, &inputs, false).await?;
    shop.behaviour = "unreadable".into();
    let result = run(&store, &shop, &inputs, true).await?;
    assert!(
        matches!(result, Live::Ran(Outcome::NeedsAgent(why)) if why.committed == Committed::Unknown)
    );
    assert!(matches!(
        run(&store, &shop, &inputs, false).await?,
        Live::Refused
    ));
    assert_eq!(shop.state().attempts, 1);
    Ok(())
}

struct Script(Outcome);

impl FlowExec for Script {
    fn exec<'a>(
        &'a self,
        doc: &'a FlowDoc,
        _: &'a Map<String, Value>,
        mode: Mode,
        _: Option<u32>,
    ) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            match mode {
                Mode::Confirm if doc.playwright_write() => {
                    outcome::parse(&json!({"status":"done","output":[]}))
                }
                Mode::Live => self.0.clone(),
                _ => panic!("unexpected invocation {mode:?}"),
            }
        })
    }
}

#[tokio::test]
async fn only_definite_pre_commit_handbacks_release_the_write() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = OpenWrites::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
    let mut doc = flow()?;
    for step in &mut doc.steps {
        step.n += 1;
    }
    doc.steps.insert(
        0,
        store::FlowStep {
            n: 1,
            commit: false,
            confirm: false,
            src: "async () => {}".into(),
        },
    );
    for (kind, step, committed, released) in [
        ("not_found", Some(1), json!(false), true),
        ("target_mismatch", Some(2), json!(false), true),
        ("target_ambiguous", Some(2), json!(false), true),
        ("exception", Some(2), json!(false), false),
        ("exception", None, json!(false), false),
        ("owner_has_control", Some(2), json!("unknown"), false),
        ("target_mismatch", Some(2), json!("unknown"), false),
    ] {
        let inputs = serde_json::from_value(json!({"case":[kind,step,committed]}))?;
        let guard = Guard {
            store: &store,
            name: "neo-test",
            profile: "Default",
            after_check: false,
        };
        let exec = Script(outcome::parse(
            &json!({"status":"needs_agent", "kind":kind, "step":step, "committed":committed}),
        ));
        let result = live(&exec, &doc, &inputs, guard, Duration::ZERO, INTERVAL).await?;
        assert!(matches!(result, Live::Ran(Outcome::NeedsAgent(_))));
        assert_eq!(
            store
                .try_begin("neo-test", "Default", &inputs, false)
                .await?
                .is_some(),
            released,
            "{kind} at {step:?}"
        );
    }
    Ok(())
}

async fn check_lost_reply(doc: &FlowDoc, stays_open: bool) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = OpenWrites::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
    let exec = Script(Outcome::RunFailed("stopped".into()));
    let inputs = Map::new();
    let guard = Guard {
        store: &store,
        name: "neo-test",
        profile: "Default",
        after_check: false,
    };
    let result = live(&exec, doc, &inputs, guard, CONFIRM_BUDGET, INTERVAL).await?;
    assert!(matches!(result, Live::Ran(Outcome::RunFailed(_))));
    assert_eq!(
        store
            .try_begin("neo-test", "Default", &inputs, false)
            .await?
            .is_none(),
        stays_open
    );
    Ok(())
}

#[tokio::test]
async fn lost_replies_leave_only_playwright_writes_open() -> anyhow::Result<()> {
    let mut doc = flow()?;
    check_lost_reply(&doc, true).await?;
    doc.meta.effects = store::Effects::Read;
    doc.steps.truncate(1);
    doc.steps[0].commit = false;
    doc.steps[0].src = "async ({ page }) => page.title()".into();
    check_lost_reply(&doc, false).await
}
