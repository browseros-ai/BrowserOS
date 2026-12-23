//! Drive a real snapshot and dispatch through a scripted browser, including the
//! audit observer. A handler swap must preserve native input and the stored rows.

use super::*;
use crate::{
    api::mcp::test_support::{current_session, tool_call_with_behavior},
    config::{Behavior, ServerMode},
    db::audit_log::ListDispatchesQuery,
};
use browseros_core::testing::TestConnection;
use browseros_decide::{gate::Decision, offer::Destination};

const URL: &str = "https://example.test/results";

fn browser() -> anyhow::Result<Arc<TestConnection>> {
    // Replies to the isolated-world calls for one button and one sensitive field.
    let point = json!({"points": [{"x": 20, "y": 30}]});
    let replies = [
        json!(true), // focus button
        point.clone(),
        point.clone(),
        point,       // stable click point, then recheck
        json!(true), // focus field
        json!(true), // sensitive
        json!(true), // validate fill
        Value::Null, // no blocker
        json!(true), // focus during fill
        json!(true), // select existing text
        json!(""),   // previous value
        json!(true), // selection has focus
        json!(true), // focus before key press
    ];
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

async fn driver(peer: Arc<TestConnection>, playwright_run: bool) -> anyhow::Result<PageDriver> {
    // Reuse only the session and dispatch resources from the server fixture.
    let call = tool_call_with_behavior(
        "run",
        json!({}),
        ServerMode::Desktop,
        Behavior {
            playwright_run,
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
    let driver = driver(peer.clone(), true).await?;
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
    let driver = driver(peer.clone(), true).await?;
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

// legacy-desktop-surface: the rollback path dispatches inline on the catalog server.
#[tokio::test]
async fn desktop_fallback_uses_the_same_page_driver() -> anyhow::Result<()> {
    let peer = browser()?;
    let driver = driver(peer.clone(), false).await?;
    assert_eq!(
        driver.perform(&destination(URL)).await,
        Ok(Performed::Moved)
    );
    assert!(
        peer.calls()?
            .iter()
            .any(|c| c.method == "Page.navigate" && c.params["url"] == URL)
    );
    Ok(())
}

#[tokio::test]
async fn tab_switch_is_refused_before_dispatch() -> anyhow::Result<()> {
    let peer = browser()?;
    let driver = driver(peer.clone(), true).await?;
    let before = peer.calls()?;
    assert_eq!(
        driver.perform(&Move::Travel(Journey::Tab(102))).await,
        Err(ActError::NotOffered(Operation::Tabs))
    );
    assert_eq!(peer.calls()?, before);
    Ok(())
}
