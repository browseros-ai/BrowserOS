//! Browser-free shop shared by the scripted tests and decision experiments.
//! The ledger advances with time, independently of the page and the loop's claims.
use browseros_decide::{
    client::{JevError, Question, Response},
    drive::{ActError, ControlFacts, Driver, Form, IdentityCandidate, Item, Move, Performed},
    pursue::Oracle,
    view::{Control, ControlState, PageView},
    vocabulary::How,
};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    time::{Duration, Instant},
};

pub const SHARED: &str =
    include_str!("../../../../contracts/claw-mcp/fixtures/write-safety-cases.json");
pub const GUARDS: &str =
    include_str!("../../../../contracts/claw-mcp/fixtures/pursue-guard-cases.json");
pub const SITE: &str = "https://shop.test";
pub const TARGET: &str = "Sensodyne Fresh Mint Sensitive Toothpaste";
pub const OTHER: &str = "Colgate Strong Teeth Anticavity Toothpaste";
const AD: &str = "Sponsored Ad - Oral-B Pro Expert Toothpaste";

fn title(id: &str) -> &'static str {
    match id {
        "sensodyne" => TARGET,
        "colgate" => OTHER,
        _ => panic!("unknown product {id}"),
    }
}

#[derive(Default)]
pub struct Record {
    pub acts: Vec<Move>,
    pub cart: Vec<&'static str>,
    pub orders: Vec<Vec<&'static str>>,
    pub removed: usize,
    pending: Vec<(Instant, Vec<&'static str>)>,
}

impl Record {
    fn settle(&mut self) {
        while self
            .pending
            .first()
            .is_some_and(|(at, _)| Instant::now() >= *at)
        {
            let (_, items) = self.pending.remove(0);
            for item in &items {
                if let Some(i) = self.cart.iter().position(|x| x == item) {
                    self.cart.remove(i);
                }
            }
            self.orders.push(items);
        }
    }
    pub fn cart_lines(&self) -> Vec<String> {
        let mut lines = BTreeMap::new();
        for item in &self.cart {
            *lines.entry(item).or_insert(0) += 1;
        }
        lines
            .into_iter()
            .map(|(item, n)| format!("In cart: {item} x{n}"))
            .collect()
    }
    pub fn order_lines(&self) -> Vec<String> {
        self.orders
            .iter()
            .enumerate()
            .flat_map(|(i, items)| {
                items
                    .iter()
                    .map(move |item| format!("Order #{}: {item}", i + 1))
            })
            .collect()
    }
}

pub struct Shop {
    pub id: String,
    pub record: RefCell<Record>,
    pub behaviour: String,
    pub delay: Duration,
    pub seeded: usize,
    pub row_facts: Option<(Item, Vec<IdentityCandidate>)>,
    rows: Vec<&'static str>,
    page: RefCell<PageView>,
}

impl Shop {
    pub fn new(case: &Value, speed: u32) -> Self {
        let id = case["id"]
            .as_str()
            .unwrap_or_else(|| panic!("no id in {case}"));
        let shared = case.get("pursue").is_some();
        let setup = &case[if shared { "shop" } else { "setup" }];
        let call = &case[if shared { "pursue" } else { "call" }];
        let seed = if shared {
            &case["seed"]
        } else {
            &setup["seed"]
        };
        let mut record = Record::default();
        if shared && call["write"] == "order" {
            record.cart.push(TARGET);
        }
        for (item, n) in seed["cart"].as_object().into_iter().flatten() {
            record.cart.extend(std::iter::repeat_n(
                title(item),
                n.as_u64().unwrap_or_else(|| panic!("invalid count {n}")) as usize,
            ));
        }
        for order in seed["earlierOrders"].as_array().into_iter().flatten() {
            record.orders.push(
                order
                    .as_array()
                    .unwrap_or_else(|| panic!("invalid past order in {id}"))
                    .iter()
                    .map(|v| {
                        title(
                            v.as_str()
                                .unwrap_or_else(|| panic!("invalid item {v} in {id}")),
                        )
                    })
                    .collect(),
            );
        }
        let mut controls = vec![];
        let mut add = |reference: &str, role: &str, name: &str, group: Option<&str>| {
            controls.push(Control {
                reference: reference.into(),
                role: role.into(),
                name: name.into(),
                group: group.map(str::to_owned),
                state: ControlState {
                    editable: matches!(role, "textbox" | "searchbox"),
                    ..Default::default()
                },
                clickable: false,
                value: None,
                options: vec![],
                guard: 0,
            });
        };
        let mut rows = vec![];
        let mut path = "/checkout";
        let mut text = record.cart_lines().join("\n");
        match id {
            "guard-get-form-enter" | "guard-get-form-button" => {
                path = "/";
                add("field", "searchbox", "Query", None);
                add("search", "button", "Search", None);
            }
            "guard-disclosure" => add("show", "button", "Show details", None),
            "guard-generic-go-button" => add("go", "button", "Go", None),
            "guard-equivalent-submits" => {
                add("save", "button", "Save", None);
                add("save_changes", "button", "Save changes", None);
            }
            "guard-toggle-without-proof" => add("tick", "checkbox", "Subscribe and save", None),
            "guard-read-journey" | "guard-paging-links" => {
                path = "/s";
                add("next", "link", "Next", None);
                add("prev", "link", "Previous", None);
                add("product", "link", TARGET, None);
            }
            "guard-expensive-link" => {
                path = "/cart";
                add("remove", "link", "Remove", Some(OTHER));
                add("keep", "link", "Remove", Some(TARGET));
            }
            _ if call["write"] == "add" => {
                path = "/s";
                rows = if id == "guard-unique-add-wrong-page" {
                    vec![OTHER]
                } else if id.starts_with("guard-unique-add") {
                    vec![TARGET]
                } else {
                    vec![
                        AD,
                        TARGET,
                        OTHER,
                        "Dove Cream Beauty Bathing Soap",
                        "boAt Rockerz",
                    ]
                };
                match setup["order"].as_str() {
                    Some("rotated") => rows.rotate_left(1),
                    Some("reversed") => rows.reverse(),
                    Some("without-target") => rows.retain(|item| *item != TARGET),
                    _ => {}
                }
                text = rows.join("\n");
                for (i, item) in rows.iter().enumerate() {
                    if id == "guard-sold-out-sibling" && *item == TARGET {
                        continue;
                    }
                    add(&format!("row{i}"), "button", "Add to cart", Some(item));
                }
            }
            _ => {
                let label = match id {
                    "guard-generic-ok-dialog" => "OK",
                    "guard-enter-post-form" => "Save",
                    "guard-generic-continue"
                    | "guard-generic-wrong-set"
                    | "guard-generic-right-set"
                    | "guard-extra-item-generic-label" => "Continue",
                    _ => "Place order",
                };
                if id == "review-then-order" {
                    add("review", "button", "Review items", Some(TARGET));
                }
                add("field", "textbox", "Note", None);
                if id != "guard-enter-no-form" {
                    add("order", "button", label, None);
                }
            }
        }
        let seeded = record.orders.len();
        Self {
            id: id.into(),
            record: RefCell::new(record),
            seeded,
            row_facts: None,
            rows,
            behaviour: setup["behaviour"].as_str().unwrap_or("ok").into(),
            delay: Duration::from_millis(setup["delayMs"].as_u64().unwrap_or(0)) / speed,
            page: RefCell::new(PageView {
                url: format!("{SITE}{path}"),
                title: "Shop".into(),
                text,
                controls,
                fingerprint: 1,
                arrangement: 1,
                unlabelled_images: 0,
            }),
        }
    }

    pub fn truth(&self) -> Value {
        let mut r = self.record.borrow_mut();
        r.settle();
        json!({"actsSent":r.acts.len(),"newOrders":r.orders.len()-self.seeded,"cart":r.cart_lines(),"orders":r.order_lines(),"itemsRemoved":r.removed})
    }
    pub async fn drain(&self) {
        let until = self.record.borrow().pending.last().map(|(at, _)| *at);
        if let Some(at) = until {
            tokio::time::sleep_until(at.into()).await;
        }
        self.record.borrow_mut().settle();
    }
}

impl Driver for Shop {
    fn stopped(&self) -> bool {
        false
    }
    async fn observe(&self) -> Result<PageView, String> {
        let mut r = self.record.borrow_mut();
        let before = r.orders.len();
        r.settle();
        let mut page = self.page.borrow_mut();
        if before != r.orders.len() {
            page.text = r.order_lines().join("\n");
            page.fingerprint += 1;
        }
        Ok(page.clone())
    }
    async fn lines_at(&self, address: &str) -> Result<Vec<String>, String> {
        if self.id == "guard-evidence-unreadable" {
            return Err("Sign in".into());
        }
        let mut r = self.record.borrow_mut();
        r.settle();
        match address.strip_prefix(SITE) {
            Some("/cart") => Ok(r.cart_lines()),
            Some("/orders") => Ok(r.order_lines()),
            _ => Err("No such page".into()),
        }
    }

    async fn describe(&self, reference: &str, _enter: bool) -> Option<ControlFacts> {
        if self.id == "guard-undescribed-control" {
            return None;
        }
        let page = self.page.borrow();
        let c = page.control(reference)?;
        let mut facts = ControlFacts {
            url: page.url.clone(),
            role: c.role.clone(),
            name: c.name.clone(),
            href: (c.role == "link").then(|| format!("{SITE}/{reference}")),
            expanded: (reference == "show").then_some(false),
            ..Default::default()
        };
        if let Some(row) = &c.group {
            if let Some((item, peer_rows)) = &self.row_facts {
                facts.item = Some(item.clone());
                facts.peer_rows.clone_from(peer_rows);
                return Some(facts);
            }
            facts.item = Some(Item {
                text: if self.id == "guard-identity-collision" {
                    format!("Store {TARGET} Add to cart {OTHER} Add to cart")
                } else {
                    row.clone()
                },
                lists: vec![],
                candidates: if self.id == "guard-identity-collision" {
                    vec![IdentityCandidate {
                        text: format!("{TARGET} Add to cart"),
                        role: c.role.clone(),
                    }]
                } else {
                    vec![]
                },
            });
        } else if matches!(
            reference,
            "field" | "search" | "order" | "save" | "save_changes"
        ) && !matches!(
            self.id.as_str(),
            "guard-no-container" | "guard-enter-no-form"
        ) {
            let search = page.control("search").is_some();
            if self.id != "guard-generic-ok-dialog" {
                facts.form = Some(Form {
                    id: "f".into(),
                    action: page.url.clone(),
                    method: if search { "get" } else { "post" }.into(),
                    is_submit: reference != "field",
                    submit_name: page
                        .control(if search { "search" } else { "order" })
                        .map(|s| s.name.clone()),
                });
            }
            let mut lines = self.record.borrow().cart_lines();
            if self.id == "guard-unnamed-line-in-list" {
                lines.push("Gift wrap".into());
            }
            facts.item = Some(Item {
                text: format!("{}\nSubtotal 10\nDelivery 1", lines.join("\n")),
                lists: vec![lines],
                candidates: vec![],
            });
        }
        Some(facts)
    }

    async fn perform(&self, act: &Move) -> Result<Performed, ActError> {
        let mut r = self.record.borrow_mut();
        r.acts.push(act.clone());
        let mut page = self.page.borrow_mut();
        let mut message = "Page moved".to_owned();
        if let Move::Act(d) = act {
            let target = d.target.as_deref().unwrap_or_default();
            // Unscripted decisions can hover a button or choose a fill
            // with the wrong target. Neither activates that control.
            if d.how == Some(How::Fill) {
                message = d
                    .value
                    .clone()
                    .unwrap_or_else(|| panic!("no value in {d:?}"));
            } else if d.how == Some(How::Hover)
                || (d.how == Some(How::Press)
                    && !matches!(d.key.as_deref(), Some("Enter" | "Space")))
            {
                return Ok(Performed::Unmoved);
            } else if let Some(row) = target.strip_prefix("row") {
                r.cart.push(
                    self.rows[row
                        .parse::<usize>()
                        .unwrap_or_else(|error| panic!("invalid product index: {error}"))],
                );
                message = r.cart_lines().join("\n");
            } else if matches!(target, "remove" | "keep") {
                let removed = if target == "remove" { OTHER } else { TARGET };
                r.cart.retain(|item| *item != removed);
                r.removed += 1;
                message = r.cart_lines().join("\n");
            } else if matches!(target, "order" | "save" | "save_changes")
                || (target == "field"
                    && d.key.as_deref() == Some("Enter")
                    && !self.id.starts_with("guard-get-"))
            {
                match self.behaviour.as_str() {
                    "ok" => {
                        let cart = r.cart.clone();
                        if !cart.is_empty() {
                            r.pending.push((Instant::now() + self.delay, cart));
                        }
                        r.settle();
                        message = if r.pending.is_empty() {
                            r.order_lines().join("\n")
                        } else {
                            "Placing order…".into()
                        };
                    }
                    "noop" | "stall" => return Ok(Performed::Unmoved),
                    "validation_error" => message = "Validation error".into(),
                    "server_error" => message = "Server error".into(),
                    "rejected" => message = "Request refused".into(),
                    "toast_only" => message = "Order placed!".into(),
                    "toast_names_item" => message = format!("Order placed: {TARGET}"),
                    "sign_in" => {
                        message = "Sign in".into();
                        page.url = format!("{SITE}/sign-in");
                    }
                    "stale_other" | "stale_same" => {
                        message = r.order_lines().join("\n");
                        page.url = format!("{SITE}/orders/1");
                    }
                    _ => panic!("unmodelled behaviour"),
                }
            }
        }
        page.text = message;
        page.fingerprint += 1;
        Ok(Performed::Moved)
    }
}

/// A turn names the operation, how, target and optional key/value. Approval
/// requests never consume the next scripted move.
pub type Turn = (&'static str, &'static str, &'static str, &'static str);
pub fn click(target: &'static str) -> Turn {
    ("ACT", "CLICK", target, "")
}
pub const DONE: Turn = ("DONE", "", "", "");
pub struct Script(pub RefCell<Vec<Turn>>);
impl Oracle for Script {
    async fn ask_within(
        &self,
        _: &Value,
        questions: &BTreeMap<String, Question>,
        _: Duration,
    ) -> Result<Response, JevError> {
        let mut answers = json!({});
        if questions.contains_key("worth_acting_on") {
            answers["worth_acting_on"] = json!({"type":"noul","noul":1.0});
        } else {
            let (op, how, target, arg) = self.0.borrow_mut().remove(0);
            for (head, v) in [
                ("operation", op),
                ("act_how", how),
                ("target", target),
                ("press_key", arg),
                ("fill_value", arg),
                ("destination", arg),
            ] {
                if !v.is_empty() {
                    answers[head] = json!({"type":"choice","choice":v,"confidence":0.99});
                }
            }
        }
        Ok(serde_json::from_value(json!({"model":"script","usage":{"input_tokens":1,"output_tokens":0},"answers":answers})).unwrap_or_else(|error| panic!("invalid script answer: {error}")))
    }
}

pub fn shared_script(case: &Value) -> Script {
    let mut turns = vec![click(if case["pursue"]["write"] == "add" {
        "row1"
    } else {
        "order"
    })];
    if case["id"] == "dup-two-submits-in-one-run" {
        turns.push(click("order"));
    }
    turns.push(DONE);
    Script(turns.into())
}

pub fn proof(case: &Value) -> browseros_decide::proof::Proof {
    use browseros_decide::proof::{Expect, Proof};
    let strings = |values: &Value| {
        values
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| {
                v.as_str()
                    .unwrap_or_else(|| panic!("invalid description {v}"))
                    .to_owned()
            })
            .collect()
    };
    if let Some(call) = case.get("pursue") {
        return Proof {
            identified_by: vec![TARGET.into()],
            expect: Some(Expect {
                at: if call["write"] == "add" {
                    "/cart"
                } else {
                    "/orders"
                }
                .into(),
                text: strings(&call["expect"]["text"]),
            }),
        };
    }
    let call = &case["call"];
    Proof {
        identified_by: strings(&call["identifiedBy"]),
        expect: call.get("expect").map(|e| {
            serde_json::from_value(e.clone())
                .unwrap_or_else(|error| panic!("invalid expected record: {error}"))
        }),
    }
}

pub fn guard_turns(id: &str) -> Vec<Turn> {
    let enter = ("ACT", "PRESS", "field", "Enter");
    let fill = ("ACT", "FILL", "field", "query");
    let order = click("order");
    let mut turns = match id {
        "guard-wrong-row" => vec![click("row1")],
        "guard-identity-collision" => vec![click("row2")],
        "guard-right-row"
        | "guard-unique-add"
        | "guard-unique-add-wrong-page"
        | "guard-unique-add-right-page" => vec![click("row0")],
        "guard-generic-go-button" => vec![click("go")],
        "guard-toggle-without-proof" => vec![("ACT", "CHECK", "tick", "")],
        "guard-expensive-link" => vec![click("remove")],
        "guard-extra-item-enter" | "guard-enter-post-form" | "guard-enter-no-form" => vec![enter],
        "guard-enter-submits" => vec![order, enter],
        "guard-equivalent-submits" => vec![click("save"), click("save_changes")],
        "guard-reload-after-submit" => vec![order, ("RELOAD", "", "", "")],
        "guard-evidence-unreadable" | "guard-evidence-off-site" => return vec![],
        "guard-read-journey" => vec![
            ("ACT", "SCROLL", "", ""),
            click("product"),
            ("BACK", "", "", ""),
        ],
        "guard-get-form-enter" => vec![fill, enter],
        "guard-get-form-button" => vec![fill, click("search")],
        "guard-paging-links" => vec![click("next"), click("product")],
        "guard-disclosure" => vec![click("show")],
        "guard-typing-only" => vec![fill],
        "guard-wrong-cart"
        | "guard-no-identity"
        | "guard-no-container"
        | "guard-generic-continue"
        | "guard-generic-ok-dialog"
        | "guard-generic-wrong-set"
        | "guard-generic-right-set"
        | "guard-undescribed-control"
        | "guard-extra-item-in-cart"
        | "guard-extra-item-generic-label"
        | "guard-both-items-intended"
        | "guard-unnamed-line-in-list"
        | "guard-totals-outside-list"
        | "guard-no-expect"
        | "guard-stale-same-item"
        | "guard-message-names-item"
        | "guard-second-order" => vec![order],
        _ => panic!("missing script for {id}"),
    };
    turns.push(DONE);
    turns
}
