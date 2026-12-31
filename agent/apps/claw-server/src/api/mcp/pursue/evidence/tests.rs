use super::*;
use crate::api::mcp::test_support::current_session;
use browseros_core::testing::{TestConnection, cdp_error, cdp_pending};
use serde_json::Value;

#[test]
fn requested_evidence_address_is_pinned() -> anyhow::Result<()> {
    let asked = Url::parse("https://shop.test/orders?state=paid&sort=new#recent")?;
    assert!(same_address(
        &asked,
        &Url::parse("https://shop.test/orders/?sort=new&state=paid#recent")?
    ));
    for landed in [
        "https://shop.test/dashboard?state=paid&sort=new#recent",
        "https://shop.test/orders?sort=new#recent",
        "https://shop.test/orders?state=paid&sort=new#all",
    ] {
        assert!(!same_address(&asked, &Url::parse(landed)?), "{landed}");
    }
    Ok(())
}

enum Mode {
    Read,
    DropReader,
    MissingTabInfo,
}

async fn exercise(answer: Value, mode: Mode) -> anyhow::Result<Result<Vec<String>, String>> {
    exercise_at(answer, mode, "https://shop.test/orders").await
}

async fn exercise_at(
    answer: Value,
    mode: Mode,
    address: &str,
) -> anyhow::Result<Result<Vec<String>, String>> {
    let tab = |id: u32| json!({"tabId":id,"targetId":format!("tab-{id}"),"windowId":1,"index":0,"url":"https://shop.test/","title":"Shop","isActive":id==1,"isLoading":false,"loadProgress":1.0,"isPinned":false,"isHidden":false});
    let ready =
        json!({"result":{"value":{"n":0,"installed":false,"showing":true,"complete":true}}});
    let peer = TestConnection::new([
        ("Browser.getTabInfo", json!({"tab":tab(1)})),
        ("Runtime.evaluate", ready.clone()),
        ("Runtime.evaluate", ready),
        ("Runtime.evaluate", json!({"result":{"value":200}})),
        ("Runtime.evaluate", answer),
    ]);
    peer.always("Browser.getTabs", json!({"tabs":[tab(1),tab(2)]}))?;
    peer.always(
        "Browser.getTabInfo",
        match mode {
            Mode::MissingTabInfo => cdp_error("unavailable"),
            _ => json!({"tab":tab(2)}),
        },
    )?;
    peer.always("Browser.createTab", json!({"tab":tab(2)}))?;
    peer.always("Page.getFrameTree",json!({"frameTree":{"frame":{"id":"main","loaderId":"L","url":"https://shop.test/orders"}}}))?;
    peer.always("Page.createIsolatedWorld", json!({"executionContextId":7}))?;
    for method in [
        "Page.enable",
        "Page.setInterceptFileChooserDialog",
        "DOM.enable",
        "Runtime.enable",
        "Runtime.disable",
        "Accessibility.enable",
        "Runtime.runIfWaitingForDebugger",
        "Target.setAutoAttach",
        "Page.navigate",
        "Browser.closeTab",
    ] {
        peer.always(method, json!({}))?;
    }
    let session = current_session(peer.clone());
    let page = session.pages.list().await?.remove(0).page_id;
    let view = BrowserView::unbound(session, None);
    let cancel = CancellationToken::new();
    let expected_address = address.to_owned();
    let task_address = expected_address.clone();
    let task = tokio::spawn(async move { read(&view, page, &task_address, &cancel).await });
    if matches!(mode, Mode::DropReader) {
        tokio::time::timeout(std::time::Duration::from_secs(4), async {
            // The isolated-world guard embeds the script as an escaped literal, so look
            // for a distinctive fragment rather than the unwrapped expression.
            while !peer.calls()?.iter().any(|c| {
                c.method == "Runtime.evaluate"
                    && c.params["expression"].as_str().is_some_and(|expression| {
                        expression.contains("document.body.innerText.split")
                    })
            }) {
                tokio::task::yield_now().await;
            }
            task.abort();
            while !peer.calls()?.iter().any(|c| c.method == "Browser.closeTab") {
                tokio::task::yield_now().await;
            }
            anyhow::Ok(())
        })
        .await??;
    }
    let result = task.await.unwrap_or_else(|_| Err("cancelled".into()));
    let calls = peer.calls()?;
    let named = |name: &str| {
        calls
            .iter()
            .filter(|c| c.method == name)
            .collect::<Vec<_>>()
    };
    assert_eq!(named("Browser.createTab")[0].params["background"], true);
    assert_eq!(named("Browser.closeTab").len(), 1);
    assert_eq!(
        named("Browser.closeTab")[0].params,
        json!({"targetId":"tab-2"})
    );
    if matches!(mode, Mode::MissingTabInfo) {
        assert!(named("Page.navigate").is_empty());
        return Ok(result);
    }
    assert!(calls.iter().all(|c| !c.method.contains("activate")
        && c.method != "Page.bringToFront"
        && c.method != "Browser.selectTab"));
    assert!(
        named("Target.attachToTarget")
            .iter()
            .all(|c| c.params["targetId"] == "tab-2")
    );
    assert_eq!(named("Page.navigate").len(), 1);
    assert_eq!(named("Page.navigate")[0].params["url"], expected_address);
    Ok(result)
}

#[tokio::test]
async fn closes_after_reading_in_background() -> anyhow::Result<()> {
    let reply = json!({"result":{"value":{"url":"https://shop.test/orders","login":false,"lines":["Order #1"]}}});
    assert_eq!(
        exercise(reply, Mode::Read).await?,
        Ok(vec!["Order #1".to_owned()])
    );
    Ok(())
}

#[tokio::test]
async fn evidence_allows_reordered_keys_but_preserves_value_order_per_key() -> anyhow::Result<()> {
    let asked = "https://shop.test/orders?account=A&sort=desc&account=B";
    let reply = |query: &str| {
        json!({"result":{"value":{
            "url": format!("https://shop.test/orders?{query}"),
            "login": false,
            "lines": ["Order #1"]
        }}})
    };
    assert_eq!(
        exercise_at(reply("sort=desc&account=A&account=B"), Mode::Read, asked).await?,
        Ok(vec!["Order #1".to_owned()])
    );
    assert!(
        exercise_at(reply("sort=desc&account=B&account=A"), Mode::Read, asked)
            .await?
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn closes_on_error_or_invalid_landing() -> anyhow::Result<()> {
    for reply in [
        cdp_error("failed"),
        json!({"result":{"value":{"url":"https://shop.test/dashboard","login":false,"lines":["Order #1"]}}}),
        json!({"result":{"value":{"url":"https://other.test/orders","login":false,"lines":[]}}}),
        json!({"result":{"value":{"url":"https://shop.test/login","login":true,"lines":[]}}}),
    ] {
        assert!(exercise(reply, Mode::Read).await?.is_err());
    }
    Ok(())
}
#[tokio::test]
async fn closes_when_the_reader_is_dropped() -> anyhow::Result<()> {
    assert!(exercise(cdp_pending(), Mode::DropReader).await?.is_err());
    Ok(())
}

#[tokio::test]
async fn closes_even_if_created_tab_never_answers() -> anyhow::Result<()> {
    assert!(exercise(Value::Null, Mode::MissingTabInfo).await?.is_err());
    Ok(())
}
