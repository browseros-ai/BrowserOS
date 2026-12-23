//! Run through server argument handling, the real loop and an on-disk
//! database. Count input and orders on the browser side of the boundary.
use super::super::{Ending, PageReads, finished, tell};
use super::*;
use crate::db::{DATABASE_FILENAME, Database};
use anyhow::Context;
use browseros_decide::{
    drive::{ActError, ControlFacts, Move, Performed},
    pursue::CONFIRM_BUDGET,
    view::PageView,
    writer::NoWriter,
};
use tokio::sync::Notify;

#[allow(dead_code)]
#[path = "../../../../../../../../crates/browseros-decide/tests/support/shop.rs"]
mod shop;
use shop::{DONE, SITE, Script, Shop, TARGET, click};

// legacy-desktop-surface: exercise the no-proof tool with the recorded shop scripts.
mod legacy;

// Emit only the synthetic ledger when running the table with --nocapture.
#[allow(clippy::print_stdout)]
fn evidence(row: Value) {
    println!("pursue-row {row}");
}

const SPEED: u32 = 20;
struct Browser {
    shop: Shop,
    url: String,
    unreadable: bool,
    interrupted: Option<Notify>,
}
impl Driver for Browser {
    fn stopped(&self) -> bool {
        false
    }
    async fn observe(&self) -> Result<PageView, String> {
        let mut page = self.shop.observe().await?;
        page.url = self.url.clone();
        Ok(page)
    }
    async fn lines_at(&self, address: &str) -> Result<Vec<String>, String> {
        if self.unreadable {
            return Err("Sign in".into());
        }
        self.shop.lines_at(address).await
    }
    async fn describe(&self, reference: &str, enter: bool) -> Option<ControlFacts> {
        self.shop.describe(reference, enter).await
    }
    async fn perform(&self, next: &Move) -> Result<Performed, ActError> {
        let performed = self.shop.perform(next).await;
        if let Some(interrupted) = &self.interrupted {
            interrupted.notify_one();
            std::future::pending::<()>().await;
        }
        performed
    }
}

async fn invoke(
    store: &Arc<Store>,
    browser: &Browser,
    args: &Value,
    used: bool,
    script: Script,
    naming: PageNaming,
) -> anyhow::Result<Value> {
    let call = Call {
        store,
        page: 7,
        naming,
        profile: "Default".into(),
        url: browser.url.clone(),
        used,
        options: parse(args, naming).map_err(anyhow::Error::msg)?,
        budget: CONFIRM_BUDGET / SPEED,
    };
    let reply = match call
        .run(
            browser,
            &script,
            None::<&NoWriter>,
            Run::new(
                args["goal"].as_str().unwrap_or("Place the order"),
                Default::default(),
            ),
        )
        .await
    {
        Ok(outcome) => finished(
            7,
            Ending::of(&outcome.status),
            &tell(&outcome),
            outcome.writes,
            PageReads::default(),
            outcome.confirmed_by.as_deref(),
        ),
        Err(reply) => reply,
    };
    reply.structured_content.context("missing structured reply")
}

fn order() -> Script {
    Script(vec![click("order"), DONE].into())
}

async fn exercise(case: &Value) -> anyhow::Result<()> {
    let id = case["id"].as_str().context("case id")?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(DATABASE_FILENAME);
    let mut store = Arc::new(Store::new(Database::open(&path).await?));
    let shared = case.get("pursue").is_some();
    let mut setup = case[if shared { "shop" } else { "setup" }].clone();
    setup["seed"]["cart"] = json!({"sensodyne":1});
    if setup.get("behaviour").is_none() {
        setup["behaviour"] = json!("stall");
    }
    let mut browser = Browser {
        shop: Shop::new(&json!({"id":id,"setup":setup}), SPEED),
        url: format!("{SITE}/checkout"),
        unreadable: false,
        interrupted: (id == "guard-crash-mid-act").then(Notify::new),
    };
    let first = json!({"identifiedBy":TARGET,"expect":{"at":"/orders","text":["Order #",TARGET]}});
    if let Some(stop) = &browser.interrupted {
        // Drop the entire handler while the browser is still processing the
        // dispatched click. There is no opportunity for post-act persistence.
        tokio::select! {
            _ = stop.notified() => {},
            _ = invoke(&store, &browser, &first, false, order(), PageNaming::NativeTab) => panic!("the act did not start"),
        }
        browser.interrupted = None;
    } else {
        let reply = invoke(
            &store,
            &browser,
            &first,
            false,
            order(),
            PageNaming::NativeTab,
        )
        .await?;
        assert_eq!(reply["status"], "unconfirmed", "{id} {reply}");
        assert_eq!(reply["confirmed"], false);
    }
    let first_truth = browser.shop.truth();
    assert_eq!(first_truth["actsSent"], 1, "{id}");
    assert_eq!(first_truth["newOrders"], 0, "{id}");
    let mut second = if shared {
        first.clone()
    } else {
        case["call"].clone()
    };
    let mut script = Script(vec![].into()); // Any decision on a blocked retry fails.
    let mut used = false;
    match id {
        "guard-new-task" => {}
        "guard-restart" | "guard-crash-mid-act" => {
            drop(store);
            store = Arc::new(Store::new(Database::open(&path).await?));
        }
        "guard-landed-late" | "guard-after-check-but-landed" | "dup-rerun-after-late-write" => {
            browser.shop.drain().await
        }
        "guard-after-check-nothing-written" | "dup-rerun-after-nothing-written" => {
            browser.shop.behaviour = "ok".into();
            if shared {
                second["afterCheck"] = json!(true);
            }
            script = order();
        }
        "guard-recheck-unreadable" => browser.unreadable = true,
        "guard-other-site" => {
            browser.url = "https://other.test/".into();
            script = Script(vec![("ACT", "SCROLL", "", ""), DONE].into());
        }
        "guard-expired" => {
            let site = store.site("Default".into(), SITE.into());
            assert_eq!(site.age_past_expiry().await?, 1);
            browser.shop.behaviour = "ok".into();
            script = order();
        }
        "dup-rerun-at-once" => used = true,
        _ => panic!("missing server script {id}"),
    }
    let result = invoke(
        &store,
        &browser,
        &second,
        used,
        script,
        PageNaming::NativeTab,
    )
    .await?;
    let at_reply = browser.shop.truth();
    let expected = match id {
        "dup-rerun-at-once" => "write_unresolved",
        "dup-rerun-after-late-write" => "already_present",
        "dup-rerun-after-nothing-written" => "completed, confirmed",
        _ => case["status"].as_str().context("expected status")?,
    };
    let acted = expected.starts_with("completed");
    if acted {
        assert_eq!(result["outcome"], "completed", "{id} {result}");
    } else {
        assert_eq!(result["status"], expected, "{id} {result}");
        assert_eq!(result["decisions"], 0);
    }
    assert_eq!(
        result["confirmed"],
        matches!(expected, "already_present" | "completed, confirmed")
    );
    if result["confirmed"] == true {
        assert_eq!(result["confirmedBy"], format!("Order #1: {TARGET}"));
        assert_eq!(at_reply["newOrders"], 1, "{id}");
        assert_eq!(at_reply["orders"][0], result["confirmedBy"], "{id}");
        let scope = store.site("Default".into(), SITE.into());
        assert!(scope.previous().await?.is_none());
    }
    browser.shop.drain().await;
    let truth = browser.shop.truth();
    assert_eq!(truth["actsSent"], if acted { 2 } else { 1 }, "{id}");
    let orders = if shared {
        &case["pursue"]["truth"]["newRecords"]
    } else {
        &case["truth"]["newOrders"]
    };
    if !orders.is_null() {
        assert_eq!(&truth["newOrders"], orders, "{id}");
    }
    assert!(truth["newOrders"].as_u64().context("order count")? <= 1);
    evidence(json!({
        "id":id, "side":"server", "first":first_truth, "atReply":at_reply,
        "status":result["status"], "confirmedBy":result["confirmedBy"], "settled":truth
    }));
    Ok(())
}

#[tokio::test]
async fn every_server_guard_and_shared_rerun() -> anyhow::Result<()> {
    let mut counts = (0, 0, 0);
    for table in [shop::GUARDS, shop::SHARED] {
        let data: Value = serde_json::from_str(table)?;
        for case in data["cases"].as_array().context("fixture cases")? {
            if case["level"] == "server" {
                counts.0 += 1;
                if case["positiveControl"] == true {
                    counts.1 += 1;
                }
            } else if case["id"]
                .as_str()
                .context("case id")?
                .starts_with("dup-rerun-")
            {
                counts.2 += 1;
            } else {
                continue;
            }
            exercise(case).await?;
        }
    }
    assert_eq!(counts, (9, 3, 3));
    Ok(())
}

#[test]
fn malformed_arguments_fail_before_the_loop() {
    for args in [
        json!({"identifiedBy":""}),
        json!({"identifiedBy":[]}),
        json!({"identifiedBy":["item",null]}),
        json!({"expect":null}),
        json!({"expect":{"at":"/orders"}}),
        json!({"expect":{"at":42,"text":"ok"}}),
        json!({"expect":{"at":"/orders","text":[" "]}}),
        json!({"afterCheck":"true"}),
        json!({"afterCheck":null}),
    ] {
        assert!(parse(&args, PageNaming::NativeTab).is_err(), "{args}");
    }
    let valid =
        json!({"identifiedBy":"item","expect":{"at":"/orders","text":"item"},"afterCheck":true});
    assert!(parse(&valid, PageNaming::NativeTab).is_ok());
    assert!(parse(&valid, PageNaming::HostPage).is_err());
}
