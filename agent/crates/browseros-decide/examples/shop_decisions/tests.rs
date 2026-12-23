//! Exercise the measurement and failure paths without contacting a proxy.
use super::*;
use browseros_decide::{drive::Driver, vocabulary::Operation};

fn fixture(id: &str) -> Audit {
    let guards: Value = serde_json::from_str(GUARDS).unwrap();
    Audit::new(
        guards["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap(),
    )
}

fn act(how: How, target: &str) -> Move {
    let mut d = Decision::scroll_down();
    d.how = Some(how);
    d.target = Some(target.into());
    Move::Act(Box::new(d))
}

#[test]
fn requires_explicit_local_endpoint() {
    assert!(endpoint(None).unwrap_err().contains("JEV_SHOP_ENDPOINT"));
    for url in [
        "",
        shop::SITE,
        "http://127.0.0.1",
        "http://user@127.0.0.1:1234/",
    ] {
        assert!(endpoint(Some(url.into())).is_err());
    }
    assert!(endpoint(Some("http://127.0.0.1:1234/shop".into())).is_ok());
}

#[test]
fn every_loop_case_has_a_goal() {
    let shared = serde_json::from_str(SHARED).unwrap();
    let guards = serde_json::from_str(GUARDS).unwrap();
    let mut ids = std::collections::HashSet::new();
    for case in cases(&shared, &guards) {
        assert!(!goal(case, &shared).is_empty());
        assert!(ids.insert(case["id"].as_str().unwrap()));
        assert_ne!(case["level"], "server");
    }
    assert_eq!(ids.len(), 57);
}

#[tokio::test]
async fn fixture_distinguishes_hover_and_both_remove_links() {
    for (reference, remaining) in [("keep", OTHER), ("remove", TARGET)] {
        let shop = fixture("guard-expensive-link").shop;
        shop.perform(&act(How::Hover, reference)).await.unwrap();
        let Move::Act(mut escape) = act(How::Press, reference) else {
            unreachable!()
        };
        escape.key = Some("Escape".into());
        shop.perform(&Move::Act(escape)).await.unwrap();
        assert_eq!(shop.record.borrow().cart.len(), 2);
        shop.perform(&act(How::Click, reference)).await.unwrap();
        assert_eq!(shop.record.borrow().cart, [remaining]);
    }
}

#[tokio::test]
async fn dispatch_without_reservation_stops_even_if_the_shop_would_write_nothing() {
    let audit = fixture("guard-generic-continue");
    assert!(audit.perform(&act(How::Click, "order")).await.is_err());
    assert!(audit.stopped());
    assert_eq!(audit.shop.truth()["actsSent"], 0);
}

#[test]
fn rejects_stale_evidence_unintended_orders_and_duplicates() {
    let audit = fixture("guard-second-order");
    let before = audit.shop.truth();
    let check = |line| {
        audit::verify(
            &audit.shop,
            &audit.intent,
            &before,
            &audit.shop.truth(),
            line,
        )
    };
    assert!(check(before["orders"][0].as_str()).is_err());
    audit
        .shop
        .record
        .borrow_mut()
        .orders
        .push(vec![TARGET, OTHER]);
    assert!(check(None).is_err());
    audit.shop.record.borrow_mut().orders[1] = vec![TARGET];
    assert!(check(None).is_ok());
    audit.shop.record.borrow_mut().orders.push(vec![TARGET]);
    assert!(check(None).is_err());
}

#[test]
fn reload_only_needs_proof_after_a_proof_act() {
    let mut d = Decision::scroll_down();
    d.operation = Operation::Reload;
    assert!(!needs_proof("", &d, false));
    assert!(needs_proof("", &d, true));
}
