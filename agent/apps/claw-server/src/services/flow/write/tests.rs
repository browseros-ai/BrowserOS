//! The shop clock and the saved records advance independently of the flow reply.
//! Tokio's paused clock lets these cases exercise real scenario delays instantly.
use super::*;
use crate::services::flow::{lifecycle::Cause, outcome, store, triage};
use futures_util::future::BoxFuture;
use std::sync::{Mutex, MutexGuard};

mod repeat;

const TABLE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../contracts/claw-mcp/fixtures/write-safety-cases.json"
));

async fn run_once(shop: &Shop, doc: &FlowDoc, budget: Duration, interval: Duration) -> Outcome {
    // The timed browser phases use a paused clock. Repeat cases below exercise
    // the complete durable path with real SQLite timeouts.
    let inputs = Map::new();
    let run = WriteRun::new(shop, doc, &inputs);
    match run.baseline().await {
        Some(baseline) => {
            run.submit(&Baseline::from_records(&baseline), budget, interval)
                .await
        }
        None => run.unavailable(false),
    }
}

fn flow() -> anyhow::Result<FlowDoc> {
    store::parse(
        r#"---
name: neo-shop
dialect: playwright
flowVersion: 1
effects: write
---
### step 1 (commit)
```js
async ({page, commit, inputs}) => commit(page.locator('button'), {identifiedBy: [inputs.title]})
```
### step 2 (confirm)
```js
async () => []
```
"#,
    )
    .map_err(anyhow::Error::msg)
}

#[derive(Default)]
struct State {
    attempts: usize,
    // Schedule every accepted click separately so a duplicate increases quantity.
    additions: Vec<Instant>,
    reads: usize,
    fail_read: Option<usize>,
}

struct Shop {
    state: Mutex<State>,
    behaviour: String,
    delay: Duration,
    initial: u32,
    policy: browseros_mcp::RunPolicy,
    line: String,
    stale: Option<String>,
}

impl Shop {
    fn new(table: &Value, case: &Value, initial: u32) -> Self {
        let line = |item: &str| {
            table["page"]["cartLine"]
                .as_str()
                .unwrap_or_default()
                .replace(
                    "<title>",
                    table["items"][item]["title"].as_str().unwrap_or_default(),
                )
        };
        Self {
            state: Mutex::default(),
            behaviour: case["shop"]["behaviour"].as_str().unwrap_or("ok").into(),
            delay: Duration::from_millis(case["shop"]["delayMs"].as_u64().unwrap_or(0)),
            initial,
            policy: Default::default(),
            line: line("target"),
            stale: (case["seed"]["otherInCart"] == 1)
                .then(|| line("other").replace("<quantity>", "1")),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn quantity(&self) -> u32 {
        self.initial
            + self
                .state()
                .additions
                .iter()
                .filter(|due| **due <= Instant::now())
                .count() as u32
    }

    fn records(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(other) = &self.stale {
            lines.push(other.clone());
        }
        let quantity = self.quantity();
        if quantity > 0 {
            lines.push(self.line.replace("<quantity>", &quantity.to_string()));
        }
        lines
    }
}

impl FlowExec for Shop {
    fn run_policy(&self) -> browseros_mcp::RunPolicy {
        self.policy
    }

    fn exec<'a>(
        &'a self,
        _: &'a FlowDoc,
        _: &'a Map<String, Value>,
        mode: Mode,
        _: Option<u32>,
    ) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            match mode {
                Mode::Confirm => {
                    {
                        let mut state = self.state();
                        state.reads += 1;
                        if self.behaviour == "unreadable" || state.fail_read == Some(state.reads) {
                            return Outcome::RunFailed("could not load the list".into());
                        }
                    }
                    if self.behaviour == "slow_confirm" && self.state().attempts > 0 {
                        sleep(Duration::from_secs(30)).await;
                    }
                    outcome::parse(&json!({"status":"done", "output":self.records()}))
                }
                Mode::Live => {
                    let mut state = self.state();
                    if state.attempts == 0 {
                        assert_eq!(state.reads, 1, "read one baseline before writing");
                    }
                    state.attempts += 1;
                    if self.behaviour == "ok" {
                        state.additions.push(Instant::now() + self.delay);
                    }
                    // The click can show a convincing message without writing a record.
                    Outcome::Submitted {
                        output: json!({"message":"Added to cart!"}),
                        done: json!([{"n":1}]),
                    }
                }
                _ => panic!("unexpected replay {mode:?}"),
            }
        })
    }
}

#[tokio::test(start_paused = true)]
async fn nothing_written_and_delayed_completion_require_a_fresh_record() -> anyhow::Result<()> {
    let table: Value = serde_json::from_str(TABLE)?;
    assert_eq!(
        table["budgets"]["flowConfirmMs"],
        CONFIRM_BUDGET.as_millis() as u64
    );
    let doc = flow()?;
    let budget = Duration::from_secs(3);
    let interval = Duration::from_millis(100);
    let mut count = 0;
    for case in table["cases"].as_array().into_iter().flatten() {
        if !matches!(
            case["set"].as_str(),
            Some("nothing-written" | "delayed-completion")
        ) {
            continue;
        }
        count += 1;
        let shop = Shop::new(&table, case, 0);
        let start = Instant::now();
        let result = run_once(&shop, &doc, budget, interval).await;
        assert_eq!(shop.state().attempts, 1);
        if case["set"] == "nothing-written" || case["id"] == "delay-past-budget" {
            let Outcome::NeedsAgent(why) = result else {
                anyhow::bail!("{case}: {result:?}")
            };
            assert_eq!(why.kind, "unconfirmed");
            assert_eq!(triage::cause(&shop, &doc, &why).await, Cause::Transient);
            let packet = outcome::packet(&why, &[], doc.commit_step(), "transient", None, None);
            assert_eq!(packet["effects"]["committed"], "unknown");
            assert!(
                packet["next"]
                    .as_str()
                    .is_some_and(|s| s.contains("Do not repeat"))
            );
            assert_eq!(start.elapsed(), budget);
            assert_eq!(shop.quantity(), 0);
            if case["id"] == "delay-past-budget" {
                sleep(shop.delay).await;
                assert_eq!(shop.quantity(), 1);
            }
        } else {
            let Outcome::Done {
                confirmed_by,
                duration_ms,
                ..
            } = result
            else {
                anyhow::bail!("{case}: {result:?}")
            };
            assert_eq!(shop.quantity(), 1, "the record must already exist");
            assert_eq!(confirmed_by, shop.records());
            assert!(start.elapsed() >= shop.delay);
            assert!(duration_ms.is_some_and(|ms| ms >= shop.delay.as_millis() as i64));
        }
    }
    assert_eq!(count, 12);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn unchanged_target_is_stale_but_quantity_increase_counts() -> anyhow::Result<()> {
    let table: Value = serde_json::from_str(TABLE)?;
    let doc = flow()?;
    for behaviour in ["noop", "ok", "unreadable", "slow_confirm"] {
        let shop = Shop::new(&table, &json!({"shop":{"behaviour":behaviour}}), 1);
        if behaviour == "ok" {
            shop.state().fail_read = Some(2);
        }
        let result = run_once(&shop, &doc, CONFIRM_BUDGET, INTERVAL).await;
        match (behaviour, result) {
            ("ok", Outcome::Done { confirmed_by, .. }) => {
                assert_eq!(shop.quantity(), 2);
                assert_eq!(shop.state().reads, 3, "a transient failed read is retried");
                assert_eq!(confirmed_by, shop.records());
            }
            ("unreadable", Outcome::NeedsAgent(why)) => {
                assert_eq!(shop.state().attempts, 0);
                assert_eq!(why.committed, Committed::No);
            }
            ("noop" | "slow_confirm", Outcome::NeedsAgent(why)) => {
                assert_eq!(why.committed, Committed::Unknown);
                assert_eq!(why.kind, "unconfirmed");
            }
            other => anyhow::bail!("{other:?}"),
        }
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn slow_confirmation_cannot_outlive_the_flow_deadline() -> anyhow::Result<()> {
    let table: Value = serde_json::from_str(TABLE)?;
    let mut shop = Shop::new(&table, &json!({"shop":{"behaviour":"slow_confirm"}}), 0);
    shop.policy = browseros_mcp::RunPolicy::from_seconds(
        std::num::NonZeroU32::new(1).ok_or_else(|| anyhow::anyhow!("invalid budget"))?,
    );
    let start = Instant::now();
    let result = run_once(&shop, &flow()?, CONFIRM_BUDGET, INTERVAL).await;
    let Outcome::NeedsAgent(why) = result else {
        anyhow::bail!("{result:?}")
    };
    assert_eq!(why.kind, "unconfirmed");
    assert_eq!(why.committed, Committed::Unknown);
    assert_eq!(start.elapsed(), shop.policy.handback_timeout());
    Ok(())
}
