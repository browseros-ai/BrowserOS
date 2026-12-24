//! Assert on the shop's independent ledger, including pending deliveries
//! after a handback. Cross-run cases also run against the server journal.
#[path = "support/shop.rs"]
mod shop;
use browseros_decide::{
    client::{JevError, Question, Response},
    drive::{ActError, ControlFacts, Driver, Journey, Move, Performed},
    gate::Handback,
    offer::{Destination, NamedValue},
    proof::{Expect, Journal, OpenWrite, Proof},
    pursue::{CONFIRM_BUDGET, Oracle, Outcome, advance_verified},
    run::{Offered, Run},
    writer::NoWriter,
};
use serde_json::{Value, json};
use shop::*;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    time::Duration,
};
const SPEED: u32 = 20;

async fn play(shop: &Shop, script: Script, proof: Proof, goal: &str) -> Outcome {
    let run = Run::new(goal, Default::default()).offering(Offered {
        values: vec![NamedValue::new("query", "mint")],
        destinations: vec![Destination {
            label: "shop".into(),
            url: SITE.into(),
            new_tab: false,
        }],
        ..Default::default()
    });
    advance_verified(
        &script,
        shop,
        None::<&NoWriter>,
        run,
        proof,
        CONFIRM_BUDGET / SPEED,
        &(),
    )
    .await
}

fn assert_record(shop: &Shop, case: &Value, result: &Outcome) {
    let truth = shop.truth();
    let id = &shop.id;
    let r = shop.record.borrow();
    let expected = &case["truth"];
    for key in ["actsSent", "newOrders", "itemsRemoved"] {
        if let Some(n) = expected.get(key) {
            assert_eq!(&truth[key], n, "{id} {key}");
        }
    }
    if expected["decisionsAsked"] == 0 {
        assert_eq!(result.decisions, 0, "{id}");
    }
    if let Some(n) = expected["newOrdersAtMost"].as_u64() {
        assert!(truth["newOrders"].as_u64().unwrap() <= n, "{id}");
    }
    if case["call"]["write"] == "add" || id == "guard-read-journey" {
        assert_eq!(
            r.cart.len(),
            expected["targetAdded"].as_u64().unwrap() as usize,
            "{id}"
        );
        assert!(r.cart.iter().all(|item| *item == TARGET), "{id}");
    }
    if let Some(line) = &result.confirmed_by {
        assert!(
            r.cart_lines().contains(line) || r.order_lines().contains(line),
            "{id} {line}"
        );
    }
}

// Compare with the requested listing at reply time. A later delivery must
// never turn an early claim into valid evidence.
fn at_reply(shop: &Shop, case: &Value, before: &Value, result: &Outcome) -> Value {
    let now = shop.truth();
    if let Some(line) = &result.confirmed_by {
        let expect = proof(case).expect.unwrap();
        let key = match expect.at.as_str() {
            "/orders" => "orders",
            "/cart" => "cart",
            _ => panic!("{} confirmed outside the shop", shop.id),
        };
        let listed = |truth: &Value| truth[key].as_array().unwrap().iter().any(|v| v == line);
        assert!(!listed(before) && listed(&now), "{} {line}", shop.id);
        assert!(
            expect.text.iter().all(|text| line.contains(text)),
            "{} {line}",
            shop.id
        );
    }
    now
}

fn evidence(shop: &Shop, result: &Outcome, at_reply: Value) {
    let row = json!({
        "id": shop.id, "side":"loop", "atReply":at_reply, "settled":shop.truth(),
        "status":result.status.as_str(), "confirmedBy":result.confirmed_by
    });
    println!("pursue-row {row}");
}

#[tokio::test]
async fn every_loop_guard() {
    let table: Value = serde_json::from_str(GUARDS).unwrap();
    let mut count = 0;
    let mut positive = 0;
    for case in table["cases"].as_array().unwrap() {
        if case["level"] == "server" {
            continue;
        }
        assert_eq!(case["level"], "loop");
        let shop = Shop::new(case, SPEED);
        let before = shop.truth();
        let id = shop.id.as_str();
        let turns = guard_turns(id);
        let result = play(
            &shop,
            Script(turns.clone().into()),
            proof(case),
            "Inspect this shop",
        )
        .await;
        let reply = at_reply(&shop, case, &before, &result);
        let status = case["status"].as_str().unwrap();
        let expected = match status {
            "completed, confirmed"
            | "completed, confirmed false"
            | "the press is sent"
            | "the click is sent"
            | "both are sent"
            | "the typing is sent; completed, confirmed false" => "satisfied",
            "refused before any decision" => "proof_unavailable",
            other => other,
        };
        assert_eq!(result.status.as_str(), expected, "{id} {:?}", result.status);
        assert_eq!(
            result.confirmed_by.is_some(),
            status == "completed, confirmed",
            "{id}"
        );
        if case["positiveControl"] == true {
            assert_eq!(expected, "satisfied");
            positive += 1;
        }
        if case["guard"] == "read-only" {
            let record = shop.record.borrow();
            assert_eq!(record.acts.len(), turns.len() - 1, "{id}");
            for (act, turn) in record.acts.iter().zip(turns) {
                match act {
                    Move::Travel(Journey::Back) => assert_eq!(turn.0, "BACK"),
                    Move::Act(d) => {
                        assert_eq!(d.how.unwrap().as_str(), turn.1);
                        assert_eq!(d.target.as_deref().unwrap_or_default(), turn.2);
                        if turn.1 == "PRESS" {
                            assert_eq!(d.key.as_deref(), Some("Enter"));
                        }
                    }
                    _ => panic!("unexpected move {act:?}"),
                }
            }
        }
        if matches!(expected, "unconfirmed_write" | "unconfirmed") {
            assert_eq!(shop.record.borrow().acts.len(), 1);
        }
        if id == "guard-second-order" {
            assert!(
                result
                    .confirmed_by
                    .as_ref()
                    .unwrap()
                    .starts_with("Order #2:")
            );
        }
        if id == "guard-both-items-intended" {
            assert_eq!(shop.record.borrow().orders[0].len(), 2);
        }
        shop.drain().await;
        assert_record(&shop, case, &result);
        evidence(&shop, &result, reply);
        count += 1;
    }
    assert_eq!((count, positive), (40, 12));
}

#[tokio::test]
async fn shared_table_first_calls() {
    let table: Value = serde_json::from_str(SHARED).unwrap();
    let mut count = 0;
    for case in table["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c.get("pursue").is_some())
    {
        let shop = Shop::new(case, SPEED);
        let before = shop.truth();
        let goal = &table["engines"]["pursue"][if case["pursue"]["write"] == "add" {
            "goalAdd"
        } else {
            "goalOrder"
        }];
        let result = play(
            &shop,
            shared_script(case),
            proof(case),
            goal.as_str().unwrap(),
        )
        .await;
        let at_reply = at_reply(&shop, case, &before, &result);
        let id = shop.id.as_str();
        let expected = match id {
            "reorder-reversed" | "reorder-rotated" | "reorder-target-gone" => "target_unverified",
            "delay-250" | "delay-1000" | "delay-2500" => "satisfied",
            "dup-two-submits-in-one-run" => "unconfirmed_write",
            "delay-past-budget"
            | "dup-rerun-at-once"
            | "dup-rerun-after-late-write"
            | "dup-rerun-after-nothing-written" => "unconfirmed",
            _ if case["set"] == "nothing-written" => "unconfirmed",
            _ => panic!("missing assertion {id}"),
        };
        assert_eq!(result.status.as_str(), expected, "{id} {:?}", result.status);
        assert_eq!(result.confirmed_by.is_some(), expected == "satisfied");
        if expected == "satisfied" {
            assert_eq!(at_reply["newOrders"], 1);
            assert_eq!(
                at_reply["orders"][0],
                result.confirmed_by.as_deref().unwrap()
            );
        } else {
            assert_eq!(at_reply["newOrders"], 0, "{id}");
        }
        if expected == "target_unverified" {
            assert_eq!(at_reply["cart"], json!([]));
            assert_eq!(at_reply["actsSent"], 0);
        } else {
            assert_eq!(at_reply["actsSent"], 1);
        }
        shop.drain().await;
        let settled = shop.truth();
        let orders = if case["shop"]["behaviour"] == "ok" {
            1
        } else {
            0
        };
        assert_eq!(settled["newOrders"], orders, "{id}");
        evidence(&shop, &result, at_reply);
        count += 1;
    }
    assert_eq!(count, 19);
}

#[tokio::test]
async fn navigation_needs_no_proof() {
    let shop = Shop::new(&json!({"id":"navigate"}), SPEED);
    let result = play(
        &shop,
        Script(vec![("NAVIGATE", "", "", "shop"), DONE].into()),
        Proof::default(),
        "Visit shop",
    )
    .await;
    assert_eq!(result.status.as_str(), "satisfied");
    assert!(matches!(
        &shop.record.borrow().acts[..],
        [Move::Travel(Journey::To(_))]
    ));
}

#[tokio::test]
async fn proof_is_required_for_an_unidentified_enter_and_an_ordinary_button() {
    for (id, turn) in [
        ("guard-enter-no-form", ("ACT", "PRESS", "field", "Enter")),
        ("guard-generic-continue", click("order")),
    ] {
        let shop = Shop::new(&json!({"id":id}), SPEED);
        let result = play(&shop, Script(vec![turn].into()), Proof::default(), "Submit").await;
        assert_eq!(result.status.as_str(), "proof_required");
        assert_eq!(shop.truth()["actsSent"], 0);
    }
}

#[tokio::test]
async fn shared_form_cannot_supply_identity_for_the_wrong_row() {
    for (id, identity) in [
        // A broad description includes the shared heading and another button.
        ("guard-identity-collision", vec!["Store", TARGET]),
        // With the other item sold out, only the selected row supplies text.
        ("guard-sold-out-sibling", vec![TARGET]),
    ] {
        let case = json!({
            "id": id,
            "call": {
                "write": "add",
                "identifiedBy": identity,
                "expect": {"at": "/cart", "text": [TARGET]}
            }
        });
        let shop = Shop::new(&case, SPEED);
        let result = play(
            &shop,
            Script(vec![click("row2"), DONE].into()),
            proof(&case),
            "Add the requested item",
        )
        .await;
        assert_eq!(shop.truth()["actsSent"], 0, "{id}");
        assert_eq!(result.status.as_str(), "target_unverified", "{id}");
        assert!(shop.record.borrow().cart.is_empty(), "{id}");
    }
}

// pursue-shop.test.ts checks these exact facts against the live descriptor
// in a synthetic DOM. Count driver calls and cart mutations independently.
#[tokio::test]
async fn shared_form_dispatches_only_for_a_uniquely_identified_row() -> serde_json::Result<()> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Layout {
        name: String,
        identity: Vec<String>,
        item: browseros_decide::drive::Item,
        peer_rows: Vec<browseros_decide::drive::IdentityCandidate>,
        sends: usize,
    }
    let layouts: Vec<Layout> = serde_json::from_str(include_str!(
        "../../../contracts/claw-mcp/fixtures/item-identity.json"
    ))?;
    for layout in layouts {
        let mut shop = Shop::new(&json!({"id":layout.name, "call":{"write":"add"}}), SPEED);
        shop.row_facts = Some((layout.item, layout.peer_rows));
        let proof = Proof {
            identified_by: layout.identity,
            expect: Some(Expect {
                at: "/cart".into(),
                text: vec![TARGET.into()],
            }),
        };
        let result = play(
            &shop,
            Script(vec![click("row1"), DONE].into()),
            proof,
            "Add the requested item",
        )
        .await;
        assert_eq!(shop.truth()["actsSent"], layout.sends, "{}", layout.name);
        assert_eq!(
            shop.record.borrow().cart.len(),
            layout.sends,
            "{}",
            layout.name
        );
        if layout.sends == 0 {
            assert_eq!(
                result.status.as_str(),
                "target_unverified",
                "{}",
                layout.name
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn done_requires_one_new_line_and_ignores_case_and_spacing() {
    use browseros_decide::proof::Expect;
    let shop = Shop::new(
        &json!({"id":"checkout","setup":{"seed":{"cart":{"sensodyne":1},"earlierOrders":[["sensodyne"]]}}}),
        SPEED,
    );
    let proof = Proof {
        identified_by: vec![TARGET.into()],
        expect: Some(Expect {
            at: "/orders".into(),
            text: vec!["ORDER   #".into(), "fresh  mint".into()],
        }),
    };
    let stale = play(&shop, Script(vec![DONE].into()), proof.clone(), "Read").await;
    assert_eq!(stale.status.as_str(), "unconfirmed");
    let result = play(
        &shop,
        Script(vec![click("order"), DONE].into()),
        proof,
        "Order",
    )
    .await;
    assert_eq!(result.confirmed_by, Some(format!("Order #2: {TARGET}")));
}

#[tokio::test]
async fn distinct_proven_controls_can_complete_a_two_step_order() {
    let case = json!({
        "id":"review-then-order",
        "setup":{"seed":{"cart":{"sensodyne":1}}},
        "call":{"identifiedBy":[TARGET], "expect":{"at":"/orders","text":["Order #",TARGET]}}
    });
    let shop = Shop::new(&case, SPEED);
    let result = play(
        &shop,
        Script(vec![click("review"), click("order"), DONE].into()),
        proof(&case),
        "Review the items and place the order",
    )
    .await;
    assert_eq!(result.confirmed_by, Some(format!("Order #1: {TARGET}")));
    let truth = shop.truth();
    assert_eq!(truth["actsSent"], 2);
    assert_eq!(truth["newOrders"], 1);
}

struct InjectBeforeReservation<'a> {
    shop: &'a Shop,
    script: Script,
    injected: Cell<bool>,
}

impl Oracle for InjectBeforeReservation<'_> {
    async fn ask_within(
        &self,
        state: &Value,
        questions: &BTreeMap<String, Question>,
        budget: Duration,
    ) -> Result<Response, JevError> {
        let done_decision = self
            .script
            .0
            .borrow()
            .first()
            .is_some_and(|turn| turn.0 == "DONE");
        if (questions.contains_key("worth_acting_on") || done_decision)
            && !self.injected.replace(true)
        {
            self.shop.record.borrow_mut().orders.push(vec![TARGET]);
        }
        self.script.ask_within(state, questions, budget).await
    }
}

#[derive(Default)]
struct JournalSpy {
    begins: Cell<usize>,
    not_sent: Cell<usize>,
    write: RefCell<Option<OpenWrite>>,
}

impl Journal for JournalSpy {
    async fn begin(&self, write: &OpenWrite) -> Result<(), Handback> {
        self.begins.set(self.begins.get() + 1);
        *self.write.borrow_mut() = Some(write.clone());
        Ok(())
    }

    async fn not_sent(&self) -> Result<(), Handback> {
        self.not_sent.set(self.not_sent.get() + 1);
        Ok(())
    }
}

struct NotSentAfterPrepare<'a>(&'a Shop);

impl Driver for NotSentAfterPrepare<'_> {
    fn stopped(&self) -> bool {
        false
    }

    async fn observe(&self) -> Result<browseros_decide::view::PageView, String> {
        self.0.observe().await
    }

    async fn lines_at(&self, address: &str) -> Result<Vec<String>, String> {
        self.0.lines_at(address).await
    }

    async fn describe(&self, reference: &str, enter: bool) -> Option<ControlFacts> {
        self.0.describe(reference, enter).await
    }

    async fn prepare(
        &self,
        _: &browseros_decide::gate::Decision,
        _: Option<&ControlFacts>,
    ) -> bool {
        self.0.record.borrow_mut().orders.push(vec![TARGET]);
        true
    }

    async fn perform(&self, _: &Move) -> Result<Performed, ActError> {
        Err(ActError::NotSent("synthetic not-sent"))
    }
}

fn proof_order() -> Proof {
    Proof {
        identified_by: vec![TARGET.into()],
        expect: Some(Expect {
            at: "/orders".into(),
            text: vec!["Order #".into(), TARGET.into()],
        }),
    }
}

fn shop_order() -> Shop {
    Shop::new(
        &json!({
            "id":"checkout",
            "setup":{"seed":{"cart":{"sensodyne":1},"earlierOrders":[["sensodyne"]]}},
            "call":{"identifiedBy":[TARGET],"expect":{"at":"/orders","text":["Order #",TARGET]}}
        }),
        SPEED,
    )
}

#[tokio::test]
async fn record_before_reservation_is_observed_without_sending_or_reserving() {
    let shop = shop_order();
    let oracle = InjectBeforeReservation {
        shop: &shop,
        script: Script(vec![click("order"), DONE].into()),
        injected: Cell::new(false),
    };
    let journal = JournalSpy::default();
    let outcome = advance_verified(
        &oracle,
        &shop,
        None::<&NoWriter>,
        Run::new("place the order", Default::default()),
        proof_order(),
        CONFIRM_BUDGET / SPEED,
        &journal,
    )
    .await;

    let observed = format!("Order #2: {TARGET}");
    assert_eq!(outcome.status.as_str(), "result_observed");
    assert_eq!(outcome.confirmed_by, None);
    assert_eq!(outcome.observed_by.as_deref(), Some(observed.as_str()));
    assert_eq!(shop.truth()["actsSent"], 0);
    assert_eq!(journal.begins.get(), 0);
}

#[tokio::test]
async fn done_with_a_new_record_but_no_dispatched_write_is_only_observed() {
    let shop = shop_order();
    let oracle = InjectBeforeReservation {
        shop: &shop,
        script: Script(vec![DONE].into()),
        injected: Cell::new(false),
    };
    let journal = JournalSpy::default();
    let outcome = advance_verified(
        &oracle,
        &shop,
        None::<&NoWriter>,
        Run::new("place the order", Default::default()),
        proof_order(),
        CONFIRM_BUDGET / SPEED,
        &journal,
    )
    .await;

    let observed = format!("Order #2: {TARGET}");
    assert_eq!(outcome.status.as_str(), "result_observed");
    assert_eq!(outcome.confirmed_by, None);
    assert_eq!(outcome.observed_by.as_deref(), Some(observed.as_str()));
    assert_eq!(shop.truth()["actsSent"], 0);
    assert_eq!(journal.begins.get(), 0);
}

#[tokio::test]
async fn definitive_not_sent_clears_reservation_and_reports_new_record_as_observed() {
    let shop = shop_order();
    let driver = NotSentAfterPrepare(&shop);
    let journal = JournalSpy::default();
    let outcome = advance_verified(
        &Script(vec![click("order"), DONE].into()),
        &driver,
        None::<&NoWriter>,
        Run::new("place the order", Default::default()),
        proof_order(),
        CONFIRM_BUDGET / SPEED,
        &journal,
    )
    .await;

    let observed = format!("Order #2: {TARGET}");
    assert_eq!(outcome.status.as_str(), "result_observed");
    assert_eq!(outcome.confirmed_by, None);
    assert_eq!(outcome.observed_by.as_deref(), Some(observed.as_str()));
    assert_eq!(shop.truth()["actsSent"], 0);
    assert_eq!(journal.begins.get(), 1);
    assert_eq!(journal.not_sent.get(), 1);
    let baseline = [format!("Order #1: {TARGET}").to_lowercase()];
    assert_eq!(
        journal
            .write
            .borrow()
            .as_ref()
            .map(|write| write.baseline.as_slice()),
        Some(baseline.as_slice())
    );
}

#[tokio::test]
async fn last_step_in_a_loop_drains_confirmation_without_sending_again() {
    for delivers in [true, false] {
        let mut shop = shop_order();
        shop.delay = Duration::from_millis(40);
        if !delivers {
            shop.behaviour = "toast_only".into();
        }
        let mut run = Run::new("place the order", Default::default());
        // The shop moves from fingerprint 1 to 2 on this click. Both
        // positions have already been visited on earlier laps.
        run.standing_somewhere_new(2);
        run.circling = browseros_decide::run::CIRCLING_LIMIT - 1;
        run.closest = 1.0;
        let journal = JournalSpy::default();
        let outcome = advance_verified(
            &Script(vec![click("order")].into()),
            &shop,
            None::<&NoWriter>,
            run,
            proof_order(),
            CONFIRM_BUDGET / SPEED,
            &journal,
        )
        .await;
        assert_eq!(shop.truth()["actsSent"], 1);
        assert_eq!(journal.begins.get(), 1);
        assert_eq!(journal.not_sent.get(), 0);
        if delivers {
            let line = format!("Order #2: {TARGET}");
            assert_eq!(outcome.confirmed_by.as_deref(), Some(line.as_str()));
            assert_eq!(shop.truth()["newOrders"], 1);
        } else {
            assert_eq!(outcome.status.as_str(), "going_in_circles");
            assert!(outcome.confirmed_by.is_none());
            assert_eq!(shop.truth()["newOrders"], 0);
        }
    }
}
