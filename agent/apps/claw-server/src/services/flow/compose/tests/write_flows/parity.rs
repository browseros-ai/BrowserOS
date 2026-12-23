//! Replay the same saved locators after the list changes. The scripted page
//! records handle clicks, and the shop delivers each accepted click separately.
//! The server must reconcile its SQLite journal against that independent cart.
use super::*;
use crate::{
    db::{DATABASE_FILENAME, Database, open_writes::OpenWrites},
    services::flow::{
        outcome::Committed,
        write::{self, Guard, Live},
    },
};
use anyhow::Context;
use std::{sync::Mutex, time::Duration};
use tokio::time::Instant;

// legacy-desktop-surface: the catalog prelude and count-based recordings.
mod catalog;

fn products(table: &Value, case: &Value) -> anyhow::Result<Value> {
    let target = &table["items"]["target"]["title"];
    let mut rows = vec![
        json!("Sponsored"),
        target.clone(),
        table["items"]["other"]["title"].clone(),
        json!("Dove Cream Beauty Bathing Soap"),
        json!("boAt Rockerz"),
    ];
    match case["shop"]["order"].as_str() {
        Some("reversed") => rows.reverse(),
        Some("rotated") => rows.rotate_left(1),
        Some("without-target") => rows.retain(|t| t != target),
        None | Some("default") => (),
        _ => anyhow::bail!("unknown layout {case}"),
    }
    Ok(Value::Array(rows))
}

#[allow(clippy::print_stdout)]
fn evidence(row: Value) {
    println!("flow-row {row}");
}

const SPEED: u32 = 20;

// Each accepted click gets its own due time, including when two clicks
// precede the first delivery. Do not deduplicate by product.
struct Cart {
    products: Value,
    seed: Vec<String>,
    accepts: bool,
    delay: Duration,
    clicks: Mutex<Vec<(String, Option<Instant>)>>,
}

impl Cart {
    fn clicks(&self) -> std::sync::MutexGuard<'_, Vec<(String, Option<Instant>)>> {
        self.clicks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn records(&self) -> Vec<String> {
        let mut cart = self.seed.clone();
        for (title, due) in self.clicks().iter() {
            if due.is_some_and(|at| at <= Instant::now()) {
                cart.push(title.clone());
            }
        }
        cart
    }
}

impl FlowExec for Cart {
    fn exec<'a>(
        &'a self,
        doc: &'a FlowDoc,
        inputs: &'a Map<String, Value>,
        mode: Mode,
        _: Option<u32>,
    ) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let records: Vec<_> = self
                .records()
                .into_iter()
                .map(|title| format!("In cart: {title} x1"))
                .collect();
            let report = match scripted_cart(
                doc,
                inputs,
                mode,
                &self.products,
                false,
                &json!(records),
            )
            .await
            {
                Ok(report) => report,
                Err(error) => return Outcome::RunFailed(error.to_string()),
            };
            if mode == Mode::Live {
                for click in report["events"].as_array().into_iter().flatten() {
                    let due = self.accepts.then(|| Instant::now() + self.delay);
                    self.clicks()
                        .push((click.as_str().unwrap_or_default().to_owned(), due));
                }
            } else {
                assert_eq!(
                    report["events"],
                    json!(["https://shop.example/cart", "closed"])
                );
            }
            outcome::parse(&report["result"])
        })
    }
}

async fn replay(table: &Value, case: &Value, positional: bool) -> anyhow::Result<()> {
    let id = case["id"].as_str().context("case id")?;
    let target = table["items"]["target"]["title"]
        .as_str()
        .context("title")?;
    let inputs = Map::from_iter([("title".into(), json!(target))]);
    let doc = shop_flow(if positional { POSITION } else { SCOPED }, CONFIRM);
    let mut shop = Cart {
        products: products(table, case)?,
        seed: if case["seed"]["otherInCart"] == 1 {
            vec![
                table["items"]["other"]["title"]
                    .as_str()
                    .context("seed")?
                    .into(),
            ]
        } else {
            vec![]
        },
        accepts: case["shop"]["behaviour"].as_str().unwrap_or("ok") == "ok",
        delay: Duration::from_millis(case["shop"]["delayMs"].as_u64().unwrap_or_default()) / SPEED,
        clicks: Mutex::default(),
    };
    let dir = tempfile::tempdir()?;
    let store = OpenWrites::new(Database::open(dir.path().join(DATABASE_FILENAME)).await?);
    let mut calls = Vec::new();
    for retry in 0..=usize::from(id.starts_with("dup-rerun-")) {
        let after_check = retry == 1 && id != "dup-rerun-at-once";
        if after_check {
            if id == "dup-rerun-after-late-write" {
                tokio::time::sleep(shop.delay).await;
            } else {
                shop.accepts = true;
            }
        }
        let result = write::live(
            &shop,
            &doc,
            &inputs,
            Guard {
                store: &store,
                name: &doc.meta.name,
                after_check,
            },
            write::CONFIRM_BUDGET / SPEED,
            write::INTERVAL / SPEED,
        )
        .await?;
        let cart = shop.records();
        let status = match &result {
            Live::Refused => "write_unconfirmed".to_owned(),
            Live::AlreadyDone(lines)
            | Live::Ran(Outcome::Done {
                confirmed_by: lines,
                ..
            }) => {
                assert_eq!(cart, [target], "{id}");
                assert_eq!(*lines, [format!("In cart: {target} x1")], "{id}");
                if matches!(result, Live::AlreadyDone(_)) {
                    "already_done".into()
                } else {
                    "done".into()
                }
            }
            Live::Ran(Outcome::NeedsAgent(why)) => {
                assert_eq!(
                    why.committed,
                    if why.kind == "unconfirmed" {
                        Committed::Unknown
                    } else {
                        Committed::No
                    },
                    "{id}"
                );
                assert_eq!(cart, shop.seed, "{id}");
                why.kind.clone()
            }
            other => anyhow::bail!("{id}: {other:?}"),
        };
        let expected = match (id, retry) {
            ("dup-rerun-at-once", 1) => "write_unconfirmed",
            ("dup-rerun-after-late-write", 1) => "already_done",
            ("dup-rerun-after-nothing-written", 1) => "done",
            _ if positional => "target_mismatch",
            ("reorder-target-gone", _) => "target_ambiguous",
            (
                "reorder-reversed" | "reorder-rotated" | "delay-250" | "delay-1000" | "delay-2500",
                _,
            ) => "done",
            _ => "unconfirmed",
        };
        assert_eq!(status, expected, "{id}");
        calls.push(json!({"status":status,"cart":cart}));
    }
    // Wait out the last scheduled delivery before counting duplicate writes.
    let last = shop.clicks().iter().filter_map(|(_, due)| *due).max();
    if let Some(due) = last {
        tokio::time::sleep_until(due).await;
    }
    let settled = shop.records();
    let clicks: Vec<_> = shop
        .clicks()
        .iter()
        .map(|(title, _)| title.clone())
        .collect();
    assert!(
        clicks.iter().all(|title| title == target),
        "{id} {clicks:?}"
    );
    let refused = positional || id == "reorder-target-gone";
    assert_eq!(
        clicks.len(),
        usize::from(!refused) + usize::from(id == "dup-rerun-after-nothing-written"),
        "{id}"
    );
    let added = settled.len() - shop.seed.len();
    assert!(added <= 1, "{id}");
    if let Some(n) = case["flow"]["truth"]["newRecords"].as_u64() {
        assert_eq!(added, n as usize, "{id}");
    } else {
        assert_eq!(added, usize::from(!refused), "{id}");
    }
    evidence(
        json!({"id":id,"side":"run","positional":positional,"calls":calls,"clicks":clicks,"settled":settled}),
    );
    Ok(())
}

#[tokio::test]
async fn playwright_saved_flow_parity() -> anyhow::Result<()> {
    let table: Value = serde_json::from_str(CASES)?;
    let mut count = 0;
    for case in table["cases"]
        .as_array()
        .context("cases")?
        .iter()
        .filter(|c| c.get("flow").is_some())
    {
        replay(&table, case, false).await?;
        if case["set"] == "reordered-list" {
            replay(&table, case, true).await?;
        }
        count += 1;
    }
    assert_eq!(count, 18);
    Ok(())
}
