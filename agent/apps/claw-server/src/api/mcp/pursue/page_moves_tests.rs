//! Drive a real snapshot and dispatch through a scripted browser, including the
//! audit observer. A handler swap must preserve native input and the stored rows.

use super::*;
use crate::{
    api::mcp::test_support::{current_session, shop::Script, tool_call_with_behavior},
    config::{Behavior, ServerMode},
    db::audit_log::ListDispatchesQuery,
};
use browseros_core::testing::TestConnection;
use browseros_decide::offer::Destination;
use std::cell::Cell;

#[test]
fn control_facts_ignore_controls_and_popups_without_expanded_state() -> anyhow::Result<()> {
    use rquickjs::{Context, Runtime};

    let script = [
        include_str!("control.js"),
        r#"
        class HTMLButtonElement {
            isConnected = true
            type = 'button'
            form = null
            parentElement = null
            constructor(attrs) { this.attrs = attrs }
            getRootNode() { return {activeElement:this} }
            getAttribute(key) { return this.attrs[key] ?? null }
            hasAttribute(key) { return Object.hasOwn(this.attrs, key) }
            matches() { return false }
        }
        const location = {href:'https://example.test/results'}
        const getComputedStyle = () => ({visibility:'visible'})
        const controlsOnly = new HTMLButtonElement({'aria-controls':'panel','aria-haspopup':'dialog'})
        const expanded = new HTMLButtonElement({'aria-expanded':'false'})
        JSON.stringify([
            _describeControl.call(controlsOnly, 'button', 'Save', false, false),
            _describeControl.call(expanded, 'button', 'Details', false, false),
            _describeControl.call(new HTMLButtonElement({'aria-expanded':'bogus'}), 'button', 'Save', false, false),
        ])
        "#,
    ]
    .join("\n");
    let runtime = Runtime::new()?;
    let result: String = Context::full(&runtime)?.with(|ctx| ctx.eval(script))?;
    let facts: Vec<Value> = serde_json::from_str(&result)?;
    assert!(facts[0]["expanded"].is_null());
    assert_eq!(facts[1]["expanded"], false);
    assert!(facts[2]["expanded"].is_null());
    Ok(())
}

const URL: &str = "https://example.test/results";

fn browser() -> anyhow::Result<Arc<TestConnection>> {
    // Replies to the isolated-world calls for one button and one sensitive field.
    let point = json!({"points": [{"x": 20, "y": 30}]});
    let field =
        json!({"url": URL, "role":"textbox", "name":"Query", "expanded":null, "summary":false});
    browser_with([
        json!(true), // focus button
        point.clone(),
        point.clone(),
        point,         // stable click point, then recheck
        json!(true),   // focus field
        json!(true),   // sensitive
        json!(true),   // validate fill
        Value::Null,   // no blocker
        json!(true),   // focus during fill
        json!(true),   // select existing text
        json!(""),     // previous value
        json!(true),   // selection has focus
        field.clone(), // the checked control
        json!(true),   // focus before key press
        field,         // still the same control
    ])
}

fn browser_with(replies: impl IntoIterator<Item = Value>) -> anyhow::Result<Arc<TestConnection>> {
    let peer = TestConnection::new(replies.into_iter().map(|value| {
        (
            "Runtime.callFunctionOn",
            json!({"result": {"value": value}}),
        )
    }));
    let tab = json!({
        "tabId": 101, "targetId": "target-1", "windowId": 1, "index": 0,
        "url": "https://example.test/", "title": "Search", "isActive": false,
        "isLoading": false, "loadProgress": 1.0, "isPinned": false, "isHidden": false
    });
    peer.always("Browser.getTabs", json!({"tabs": [tab]}))?;
    peer.always("Browser.getTabInfo", json!({"tab": tab}))?;
    peer.always(
        "Page.getFrameTree",
        json!({"frameTree": {"frame": {
            "id": "main", "loaderId": "L", "url": tab["url"]
        }}}),
    )?;
    peer.always(
        "Accessibility.getFullAXTree",
        json!({"nodes": [
            {"nodeId":"1", "role":{"type":"role","value":"RootWebArea"}, "childIds":["2","3"]},
            {"nodeId":"2", "role":{"type":"role","value":"button"}, "backendDOMNodeId":10,
             "name":{"type":"string","value":"Search"}},
            {"nodeId":"3", "role":{"type":"role","value":"textbox"}, "backendDOMNodeId":20,
             "name":{"type":"string","value":"Query"}}
        ]}),
    )?;
    peer.always(
        "DOMSnapshot.captureSnapshot",
        json!({"documents": [], "strings": []}),
    )?;
    peer.always("Page.createIsolatedWorld", json!({"executionContextId":7}))?;
    peer.always("DOM.resolveNode", json!({"object":{"objectId":"control"}}))?;
    peer.always(
        "DOM.getContentQuads",
        json!({"quads":[[30,40,50,40,50,60,30,60]]}),
    )?;
    peer.always(
        "Runtime.evaluate",
        json!({"result":{"value":{
            "n":0, "installed":false, "showing":true, "complete":true
        }}}),
    )?;
    peer.always(
        "Page.getNavigationHistory",
        json!({"currentIndex":1, "entries":[{"id":8},{"id":9}]}),
    )?;
    for method in [
        "Page.enable",
        "Page.setInterceptFileChooserDialog",
        "DOM.enable",
        "Runtime.enable",
        "Runtime.disable",
        "Accessibility.enable",
        "Runtime.runIfWaitingForDebugger",
        "Target.setAutoAttach",
        "DOM.scrollIntoViewIfNeeded",
        "Runtime.releaseObject",
        "Input.dispatchMouseEvent",
        "Input.insertText",
        "Input.dispatchKeyEvent",
        "Page.navigate",
        "Page.navigateToHistoryEntry",
        "Page.reload",
    ] {
        peer.always(method, json!({}))?;
    }
    Ok(peer)
}

async fn driver(peer: Arc<TestConnection>) -> anyhow::Result<PageDriver> {
    // Reuse only the session and dispatch resources from the server fixture.
    let call = tool_call_with_behavior(
        "run",
        json!({}),
        ServerMode::Desktop,
        Behavior {
            working_overlay: false,
            ..Behavior::default()
        },
    )
    .await?;
    let session = current_session(peer);
    let page = session.pages.list().await?.remove(0);
    let view = BrowserView::unbound(session.clone(), None);
    let identity = call
        .identity
        .ok_or_else(|| anyhow::anyhow!("missing identity"))?;
    Ok(PageDriver::new(
        session,
        page.page_id.0,
        call.session_id,
        identity,
        view,
        call.target_store,
        None,
        call.state,
        call.output_files,
        call.cancel,
    ))
}

fn act(how: How, target: &str) -> Move {
    Move::Act(Box::new(Decision {
        how: Some(how),
        target: Some(target.into()),
        direction: None,
        key: (how == How::Press).then(|| "Enter".into()),
        value: (how == How::Fill).then(|| "sample".into()),
        ..Decision::scroll_down()
    }))
}

fn destination(url: &str) -> Move {
    Move::Travel(Journey::To(Destination {
        label: "Results".into(),
        url: url.into(),
        new_tab: false,
    }))
}

#[tokio::test]
async fn page_moves_preserve_input_and_audit() -> anyhow::Result<()> {
    let peer = browser()?;
    let driver = driver(peer.clone()).await?;
    let page = driver.page();
    let view = driver.observe().await.map_err(anyhow::Error::msg)?;
    let button = &view.controls[0].reference;
    let field = &view.controls[1].reference;
    for step in [
        act(How::Click, button),
        act(How::Fill, field),
        act(How::Press, field),
        Move::Act(Box::new(Decision::scroll_down())),
        destination(URL),
        Move::Travel(Journey::Back),
        Move::Travel(Journey::Again),
    ] {
        if let Move::Act(decision) = &step {
            let checked = if decision.how == Some(How::Press) {
                driver.describe(field, true).await
            } else {
                None
            };
            assert!(driver.prepare(decision, checked.as_ref()).await);
        }
        assert_eq!(
            driver.perform(&step).await,
            Ok(Performed::Moved),
            "{step:?}"
        );
    }
    assert!(!driver.stopped());

    let calls = peer.calls()?;
    let params = |method: &str| {
        calls
            .iter()
            .filter(|c| c.method == method)
            .map(|c| &c.params)
            .collect::<Vec<_>>()
    };
    // Focus before click, fill and press, plus the fill handler's own focus.
    let focus_count = params("Runtime.callFunctionOn")
        .iter()
        .filter(|p| {
            p["functionDeclaration"]
                .as_str()
                .is_some_and(|js| js.contains("this.focus()"))
        })
        .count();
    assert_eq!(focus_count, 4);
    let presses = params("Input.dispatchMouseEvent")
        .into_iter()
        .filter(|p| p["type"] == "mousePressed")
        .map(|p| (p["x"].as_f64(), p["y"].as_f64()))
        .collect::<Vec<_>>();
    assert_eq!(
        presses,
        [(Some(20.0), Some(30.0)), (Some(40.0), Some(50.0))]
    );
    assert_eq!(params("Input.insertText"), [&json!({"text":"sample"})]);
    assert!(
        params("Input.dispatchKeyEvent")
            .iter()
            .any(|p| p["key"] == "Enter")
    );
    assert!(params("Runtime.evaluate").iter().any(|p| {
        p["expression"]
            .as_str()
            .is_some_and(|s| s.contains("window.scrollBy(0, 360)"))
    }));
    assert_eq!(params("Page.navigate"), [&json!({"url": URL})]);
    assert_eq!(
        params("Page.navigateToHistoryEntry"),
        [&json!({"entryId":8})]
    );
    assert_eq!(params("Page.reload"), [&json!({})]);

    driver
        .state
        .audit_worker
        .flush_session(driver.session_id.as_str())
        .await?;
    let rows = driver
        .state
        .audit_log
        .list_dispatches(ListDispatchesQuery::default())
        .await?
        .rows;
    let audit = rows
        .into_iter()
        .rev()
        .map(|row| {
            let args: Value = serde_json::from_str(row.args_json.as_deref().unwrap_or_default())?;
            Ok((row.tool_name, args))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    assert_eq!(
        audit,
        [
            (
                "act".into(),
                json!({"page":page,"kind":"focus","ref":button})
            ),
            (
                "act".into(),
                json!({"page":page,"kind":"click","ref":button,"diff":"none"})
            ),
            (
                "act".into(),
                json!({"page":page,"kind":"focus","ref":field})
            ),
            (
                "act".into(),
                json!({"page":page,"kind":"fill","ref":field,"value":"[redacted]","diff":"none"})
            ),
            (
                "act".into(),
                json!({"page":page,"kind":"focus","ref":field})
            ),
            (
                "act".into(),
                json!({"page":page,"kind":"press","ref":field,"key":"Enter","diff":"none"})
            ),
            (
                "act".into(),
                json!({"page":page,"kind":"scroll","direction":"down","diff":"none"})
            ),
            ("navigate".into(), json!({"page":page,"url":URL})),
            ("navigate".into(), json!({"page":page,"action":"back"})),
            ("navigate".into(), json!({"page":page,"action":"reload"})),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn rejected_navigation_and_cancellation_send_no_input() -> anyhow::Result<()> {
    let peer = browser()?;
    let driver = driver(peer.clone()).await?;
    assert_eq!(
        driver
            .perform(&destination("data:text/plain,example"))
            .await,
        Err(ActError::NotSent(
            "the browser refused the action before it started"
        ))
    );
    driver.cancel.cancel();
    assert_eq!(
        driver.perform(&destination(URL)).await,
        Err(ActError::NotSent("the run was stopped"))
    );
    assert!(
        !peer
            .calls()?
            .iter()
            .any(|call| call.method == "Page.navigate")
    );
    Ok(())
}

#[tokio::test]
async fn tab_switch_is_refused_before_dispatch() -> anyhow::Result<()> {
    let peer = browser()?;
    let driver = driver(peer.clone()).await?;
    let before = peer.calls()?;
    assert_eq!(
        driver.perform(&Move::Travel(Journey::Tab(102))).await,
        Err(ActError::NotOffered(Operation::Tabs))
    );
    assert_eq!(peer.calls()?, before);
    Ok(())
}

// Drive the production snapshot, guard, focus and input path. Only the
// independent orders page is stubbed out, with an empty baseline.
struct Checkout(PageDriver);

impl Driver for Checkout {
    fn stopped(&self) -> bool {
        self.0.stopped()
    }

    async fn observe(&self) -> Result<PageView, String> {
        self.0.observe().await
    }

    async fn lines_at(&self, _: &str) -> Result<Vec<String>, String> {
        Ok(vec![])
    }

    async fn describe(&self, reference: &str, enter: bool) -> Option<ControlFacts> {
        self.0.describe(reference, enter).await
    }

    async fn prepare(&self, decision: &Decision, checked: Option<&ControlFacts>) -> bool {
        self.0.prepare(decision, checked).await
    }

    async fn perform(&self, next: &Move) -> Result<Performed, ActError> {
        self.0.perform(next).await
    }
}

fn form_replies(on_focus: &str) -> anyhow::Result<Vec<Value>> {
    use rquickjs::{Context, Runtime};

    // Supply the actual descriptor's results as isolated-world CDP replies.
    // The image precedes the listed GET submitter but is absent from elements.
    let script = [
        include_str!("control.js"),
        r#"
        class HTMLInputElement {
            isConnected = true
            matches(selector) { return selector.startsWith('input,') }
            getRootNode() { return root }
            getAttribute() { return null }
            hasAttribute(key) { return key === 'formmethod' || key === 'formaction' }
            focus() { root.activeElement = this
        "#,
        on_focus,
        r#"
            }
        }
        class HTMLButtonElement {}
        const location = {href:'https://example.test/'}
        const getComputedStyle = () => ({visibility:'visible'})
        const visible = {getClientRects: () => [{}]}
        const items = ['Book']
        const form = {...visible, method:'get', id:'cart',
            get innerText() { return items.join('\n') },
            querySelectorAll: selector => selector === "*" ? [] : [{...visible, children:items.map(innerText => ({...visible, innerText}))}]}
        const field = Object.assign(new HTMLInputElement(), {form, type:'text'})
        const image = Object.assign(new HTMLInputElement(), {form, type:'image', formMethod:'post', formAction:'https://example.test/pay', alt:'Continue'})
        const other = Object.assign(new HTMLInputElement(), {form, type:'submit', formMethod:'get'})
        form.elements = [field, other]
        const foreign = Object.assign(new HTMLInputElement(), other, {form:null})
        const root = {querySelectorAll: () => [foreign, field, image, other]}
        const read = focused => _describeControl.call(field, 'textbox', 'Query', true, focused)
        const before = read(false)
        field.focus()
        JSON.stringify([before, true, read(true)])
        "#,
    ].join("\n");
    let runtime = Runtime::new()?;
    let result = Context::full(&runtime)?.with(|ctx| ctx.eval::<String, _>(script))?;
    let replies: Vec<Value> = serde_json::from_str(&result)?;
    assert_eq!(replies[0]["form"]["method"], "post");
    assert_eq!(replies[0]["form"]["action"], "https://example.test/pay");
    assert_eq!(replies[0]["form"]["submitName"], "Continue");
    Ok(replies)
}

#[derive(Default)]
struct ReservationLog {
    begins: Cell<usize>,
    not_sent: Cell<usize>,
}

impl browseros_decide::proof::Journal for ReservationLog {
    async fn begin(
        &self,
        _: &browseros_decide::proof::OpenWrite,
    ) -> Result<(), browseros_decide::gate::Handback> {
        self.begins.set(self.begins.get() + 1);
        Ok(())
    }

    async fn not_sent(&self) -> Result<(), browseros_decide::gate::Handback> {
        self.not_sent.set(self.not_sent.get() + 1);
        Ok(())
    }
}

async fn enter(on_focus: &str, proof: bool, expected_dispatch: bool) -> anyhow::Result<()> {
    use browseros_decide::{
        gate::Handback,
        proof::{Expect, Proof},
        pursue::{Status, advance_verified},
        run::{Budget, Run},
        writer::NoWriter,
    };
    let peer = browser_with(form_replies(on_focus)?)?;
    let checkout = Checkout(driver(peer.clone()).await?);
    let evidence = if proof {
        Proof {
            identified_by: vec!["Book".into()],
            expect: Some(Expect {
                at: "/orders".into(),
                text: vec!["Book".into()],
            }),
        }
    } else {
        Proof::default()
    };
    let journal = ReservationLog::default();
    let outcome = advance_verified(
        &Script(vec![("ACT", "PRESS", "e2", "Enter")].into()),
        &checkout,
        None::<&NoWriter>,
        Run::new(
            "Submit Book",
            Budget {
                max_steps: 1,
                ..Default::default()
            },
        ),
        evidence,
        Duration::ZERO,
        &journal,
    )
    .await;
    let calls = peer.calls()?;
    assert_eq!(journal.begins.get(), usize::from(proof));
    assert_eq!(
        journal.not_sent.get(),
        usize::from(proof && !expected_dispatch)
    );
    if expected_dispatch {
        let releases = calls
            .iter()
            .filter(|c| {
                c.method == "Input.dispatchKeyEvent"
                    && c.params["key"] == "Enter"
                    && c.params["type"] == "keyUp"
            })
            .count();
        assert_eq!(releases, 1, "{:?}", outcome.status);
        return Ok(());
    }
    assert!(
        !calls.iter().any(|c| c.method.starts_with("Input.")),
        "no submission is allowed"
    );
    let scripts: Vec<_> = calls
        .iter()
        .filter(|c| c.method == "Runtime.callFunctionOn")
        .collect();
    let expected = if proof {
        Handback::TargetUnverified
    } else {
        Handback::ProofRequired
    };
    assert!(
        matches!(outcome.status, Status::NeedsInput(reason, _) if reason == expected),
        "{:?}",
        outcome.status
    );
    assert_eq!(scripts.len(), if proof { 3 } else { 1 });
    if proof {
        assert!(
            scripts[1].params["functionDeclaration"]
                .as_str()
                .is_some_and(|s| s.contains("this.focus()"))
        );
        assert_eq!(scripts[2].params["arguments"][3]["value"], true);
    }
    Ok(())
}

#[tokio::test]
async fn implicit_image_post_needs_proof_before_focus_or_input() -> anyhow::Result<()> {
    enter("", false, false).await
}

#[tokio::test]
async fn focus_cannot_add_an_item_redirect_enter_or_change_method() -> anyhow::Result<()> {
    for change in [
        "items.push('Extra')",
        "root.activeElement = other",
        "image.formMethod = 'get'",
        "image.formAction = 'https://example.test/elsewhere'",
    ] {
        enter(change, true, false).await?;
    }
    Ok(())
}

#[tokio::test]
async fn enter_on_an_unchanged_form_is_dispatched_once() -> anyhow::Result<()> {
    enter("", true, true).await
}
