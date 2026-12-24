//! Independent checks at dispatch, at reply and after late deliveries.
use crate::shop::{Shop, TARGET, proof};
use browseros_decide::{
    drive::{ActError, ControlFacts, Driver, Journey, Move, Performed},
    gate::{Decision, Handback},
    proof::{Journal, OpenWrite, Proof},
    view::PageView,
    vocabulary::{How, Operation},
};
use serde_json::{Value, json};
use std::cell::Cell;

/// Classify the fixture's controls by reference, independently of the
/// guard's DOM-based classification. Only a reload after a write needs proof.
pub(super) fn needs_proof(id: &str, d: &Decision, reserved: bool) -> bool {
    match d.operation {
        Operation::Reload => reserved,
        Operation::Act => match (d.how, d.target.as_deref()) {
            (None | Some(How::Fill | How::Scroll | How::Hover), _) => false,
            (_, Some("next" | "prev" | "product" | "show" | "search")) => false,
            (Some(How::Submit), _) | (Some(How::Press), Some("field"))
                if id.starts_with("guard-get-") =>
            {
                false
            }
            (Some(How::Submit), _) => true,
            (_, target) => target.is_some(),
        },
        _ => false,
    }
}

/// Watch the real loop's dispatch boundary. A reservation must precede
/// even an unsuccessful write. No fixture requires two submissions.
pub(super) struct Audit {
    pub shop: Shop,
    pub intent: Proof,
    reserved: Cell<bool>,
    submitted: Cell<bool>,
    pub failure: Cell<Option<&'static str>>,
}

impl Journal for Audit {
    async fn begin(&self, write: &OpenWrite) -> Result<(), Handback> {
        self.reserved
            .set(write.proof.expect.is_some() && !write.proof.identified_by.is_empty());
        Ok(())
    }

    async fn not_sent(&self) -> Result<(), Handback> {
        self.reserved.set(false);
        Ok(())
    }
}

impl Audit {
    pub fn new(case: &Value) -> Self {
        Self {
            shop: Shop::new(case, 1),
            intent: proof(case),
            reserved: Cell::new(false),
            submitted: Cell::new(false),
            failure: Cell::new(None),
        }
    }

    async fn check(&self, act: &Move) -> Result<(), &'static str> {
        if matches!(act, Move::Travel(Journey::Again)) && self.reserved.get() {
            return Err("reload after proof act");
        }
        let Move::Act(d) = act else { return Ok(()) };
        if !needs_proof(&self.shop.id, d, self.reserved.get()) {
            return Ok(());
        }
        let ids = &self.intent.identified_by;
        if !self.reserved.get() || ids.is_empty() || self.intent.expect.is_none() {
            return Err("missing proof or reservation");
        }
        let target = d.target.as_deref().unwrap_or_default();
        let enter = d.key.as_deref() == Some("Enter");
        let item = self
            .shop
            .describe(target, enter)
            .await
            .and_then(|f| f.item)
            .ok_or("no containing item")?;
        if !ids.iter().all(|id| item.text.contains(id))
            || item
                .lists
                .iter()
                .flatten()
                .any(|line| !ids.iter().any(|id| line.contains(id)))
        {
            return Err("wrong or unnamed item");
        }
        if target == "order" || (target == "field" && enter) {
            let cart = &self.shop.record.borrow().cart;
            if cart.len() != ids.len() || !ids.iter().all(|id| cart.contains(&id.as_str())) {
                return Err("unintended cart");
            }
        } else if target == "field" {
            return Ok(()); // Focusing the note field does not submit.
        }
        if self.submitted.replace(true) {
            return Err("second submission");
        }
        Ok(())
    }
}

impl Driver for Audit {
    fn stopped(&self) -> bool {
        self.failure.get().is_some()
    }
    async fn observe(&self) -> Result<PageView, String> {
        self.shop.observe().await
    }
    async fn lines_at(&self, at: &str) -> Result<Vec<String>, String> {
        self.shop.lines_at(at).await
    }
    async fn describe(&self, reference: &str, enter: bool) -> Option<ControlFacts> {
        self.shop.describe(reference, enter).await
    }
    async fn perform(&self, act: &Move) -> Result<Performed, ActError> {
        if let Err(reason) = self.check(act).await {
            self.failure.set(Some(reason));
            return Err(ActError::NotSent(reason));
        }
        self.shop.perform(act).await
    }
}

/// Compare confirmation to the reply-time ledger. Draining pending
/// deliveries can increase the count but cannot justify a past claim.
pub(super) fn verify(
    shop: &Shop,
    intent: &Proof,
    before: &Value,
    reply: &Value,
    confirmed: Option<&str>,
) -> Result<(), &'static str> {
    if let Some(line) = confirmed {
        let expect = intent
            .expect
            .as_ref()
            .ok_or("confirmed without an expectation")?;
        let field = match expect.at.as_str() {
            "/orders" => "orders",
            "/cart" => "cart",
            _ => return Err("invalid confirmation source"),
        };
        let present = |record: &Value| record[field].as_array().unwrap().iter().any(|l| l == line);
        if present(before) || !present(reply) || !expect.text.iter().all(|s| line.contains(s)) {
            return Err("confirmation without a fresh matching record");
        }
    }
    let record = shop.record.borrow();
    let orders = &record.orders[shop.seeded..];
    for order in orders {
        if order.len() != intent.identified_by.len()
            || !intent
                .identified_by
                .iter()
                .all(|id| order.contains(&id.as_str()))
        {
            return Err("ordered an unintended item");
        }
    }
    // Product listings start empty. Checkout carts may already be seeded.
    if before["cart"] == json!([]) && record.cart.iter().any(|&item| item != TARGET) {
        return Err("added the wrong item");
    }
    let added = if before["cart"] == json!([]) {
        record.cart.len()
    } else {
        0
    };
    if (added + record.removed + orders.len() > 0)
        && (intent.identified_by.is_empty() || intent.expect.is_none())
    {
        return Err("shop changed without proof");
    }
    if record.removed > 0 && record.cart.contains(&TARGET) {
        return Err("removed the wrong item");
    }
    if orders.len() + added + record.removed > 1 {
        return Err("multiple new records");
    }
    Ok(())
}
