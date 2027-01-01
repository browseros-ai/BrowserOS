use super::{OTHER_DOCUMENT, PageJs};
use crate::{
    CoreError, FrameId, ProtocolSession, SessionId,
    testing::{TestCall, TestConnection, cdp_error, cdp_pending},
};
use serde_json::{Value, json};
use std::sync::Arc;

// `PageJs::isolated` reads a process-wide switch that other tests in this binary must not see
// flip, so these tests build the isolated variant directly.
fn isolated(session: &ProtocolSession) -> PageJs<'_> {
    PageJs::new(session, true)
}

/// Each test names its own session: top frames are cached per session id for the process.
fn session(connection: &Arc<TestConnection>, id: &str) -> ProtocolSession {
    ProtocolSession::for_session(connection.clone(), SessionId::from(id))
}

fn methods(calls: &[TestCall]) -> Vec<&str> {
    calls.iter().map(|call| call.method.as_str()).collect()
}

fn top_frame(id: &str) -> Value {
    json!({ "frameTree": { "frame": { "id": id } } })
}

#[tokio::test]
async fn a_single_dispatch_call_uses_the_isolated_wrapper_without_replay()
-> Result<(), Box<dyn std::error::Error>> {
    for failure in [false, true] {
        let connection = TestConnection::new([
            (
                "Page.createIsolatedWorld",
                json!({ "executionContextId": 7 }),
            ),
            (
                "DOM.resolveNode",
                json!({ "object": { "objectId": "isolated-node" } }),
            ),
            (
                "Runtime.callFunctionOn",
                if failure {
                    cdp_error("Execution context was destroyed")
                } else {
                    json!({ "result": { "value": null } })
                },
            ),
            ("Runtime.releaseObject", json!({})),
        ]);
        let session = session(
            &connection,
            if failure {
                "once-lost-context"
            } else {
                "once-isolated"
            },
        );
        let frame = FrameId("main".into());
        let result = isolated(&session)
            .in_frame(&frame)
            .call_once::<Value>(42, "function(){this.click()}", &[])
            .await;
        assert_eq!(result.is_err(), failure);
        let calls = connection.calls()?;
        assert_eq!(
            calls
                .iter()
                .filter(|call| call.method == "Runtime.callFunctionOn")
                .count(),
            1
        );
        assert_eq!(calls[1].params["executionContextId"], 7);
        assert_eq!(calls[2].params["objectId"], "isolated-node");
        assert_eq!(
            calls.last().map(|call| call.method.as_str()),
            Some("Runtime.releaseObject")
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_single_dispatch_call_can_fall_back_when_world_selection_refused_before_dispatch()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        (
            "Page.createIsolatedWorld",
            cdp_error("No frame for given id found"),
        ),
        (
            "DOM.resolveNode",
            json!({ "object": { "objectId": "page-node" } }),
        ),
        (
            "Runtime.callFunctionOn",
            json!({ "result": { "value": null } }),
        ),
        ("Runtime.releaseObject", json!({})),
    ]);
    let session = session(&connection, "once-world-refused");
    let frame = FrameId("main".into());
    isolated(&session)
        .in_frame(&frame)
        .call_once::<Value>(42, "function(){this.click()}", &[])
        .await?;
    let calls = connection.calls()?;
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.method == "Runtime.callFunctionOn")
            .count(),
        1
    );
    assert!(calls[1].params.get("executionContextId").is_none());
    Ok(())
}

#[tokio::test]
async fn tests_that_page_world_eval_sends_a_single_main_world_evaluate()
-> Result<(), Box<dyn std::error::Error>> {
    let connection =
        TestConnection::new([("Runtime.evaluate", json!({ "result": { "value": 42 } }))]);
    let session = session(&connection, "page-world-eval");

    let answer: i64 = PageJs::page_world(&session).eval("6 * 7").await?;

    assert_eq!(answer, 42);
    assert_eq!(
        connection.calls()?,
        vec![TestCall {
            method: "Runtime.evaluate".into(),
            params: json!({ "expression": "6 * 7", "awaitPromise": true, "returnByValue": true }),
            session: Some(SessionId::from("page-world-eval")),
        }]
    );
    Ok(())
}

#[tokio::test]
async fn tests_that_isolated_eval_runs_in_the_browseros_world_of_the_top_frame()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        ("Page.getFrameTree", top_frame("main")),
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 7 }),
        ),
        (
            "Runtime.evaluate",
            json!({ "result": { "value": "first" } }),
        ),
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 7 }),
        ),
        (
            "Runtime.evaluate",
            json!({ "result": { "value": "second" } }),
        ),
    ]);
    let session = session(&connection, "isolated-eval");

    let first: String = isolated(&session).eval("probe()").await?;
    let second: String = isolated(&session).eval("probe()").await?;

    assert_eq!((first.as_str(), second.as_str()), ("first", "second"));
    let calls = connection.calls()?;
    // The top frame is looked up once; the first isolated eval creates the world and installs
    // its token, and the second reuses that verified context without another create round trip.
    assert_eq!(
        methods(&calls),
        [
            "Page.getFrameTree",
            "Page.createIsolatedWorld",
            "Runtime.evaluate",
            "Runtime.evaluate",
        ]
    );
    assert_eq!(
        calls[1].params,
        json!({ "frameId": "main", "worldName": "browseros" })
    );
    assert_eq!(calls[2].params["contextId"], 7);
    assert_eq!(calls[3].params["contextId"], 7);
    assert!(
        calls[3].params["expression"]
            .as_str()
            .is_some_and(|expression| expression.contains("probe()"))
    );
    Ok(())
}

/// The marker a wrapper throws when its cached context no longer holds the world token.
fn world_marker(wrapper: &str) -> String {
    let prefix = "throw \"__browserosWorldGone:";
    let start = wrapper.find(prefix).expect("marker in wrapper") + prefix.len();
    let end = wrapper[start..].find('"').expect("marker end") + start;
    wrapper[start..end].to_owned()
}

fn cdp_thrown(message: &str) -> Value {
    json!({
        "result": { "type": "string", "value": message },
        "exceptionDetails": {
            "text": "Uncaught",
            "exception": { "type": "string", "value": message }
        }
    })
}

#[tokio::test]
async fn tests_that_a_cached_context_without_the_world_token_is_replaced()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        ("Page.getFrameTree", top_frame("main")),
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 7 }),
        ),
        (
            "Runtime.evaluate",
            json!({ "result": { "value": "first" } }),
        ),
    ]);
    let session = session(&connection, "isolated-world-token-mismatch");

    let first: String = isolated(&session).eval("probe()").await?;
    assert_eq!(first, "first");
    let calls = connection.calls()?;
    let marker = world_marker(calls[2].params["expression"].as_str().unwrap_or_default());
    drop(calls);

    // The second call's cached context now throws the mismatch marker; the next create makes a
    // fresh world and the original expression runs there.
    connection.push(
        "Runtime.evaluate",
        cdp_thrown(&format!("__browserosWorldGone:{marker}")),
    )?;
    connection.push(
        "Page.createIsolatedWorld",
        json!({ "executionContextId": 8 }),
    )?;
    connection.push(
        "Runtime.evaluate",
        json!({ "result": { "value": "recovered" } }),
    )?;

    let second: String = isolated(&session).eval("probe()").await?;
    assert_eq!(second, "recovered");
    let calls = connection.calls()?;
    assert_eq!(
        methods(&calls),
        [
            "Page.getFrameTree",
            "Page.createIsolatedWorld",
            "Runtime.evaluate",
            "Runtime.evaluate",
            "Page.createIsolatedWorld",
            "Runtime.evaluate",
        ]
    );
    assert_eq!(calls[3].params["contextId"], 7);
    assert!(calls[4].params.get("contextId").is_none());
    assert_eq!(calls[5].params["contextId"], 8);
    Ok(())
}

#[tokio::test]
async fn tests_that_a_stale_cached_eval_context_is_replaced_once()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        ("Page.getFrameTree", top_frame("main")),
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 7 }),
        ),
        (
            "Runtime.evaluate",
            json!({ "result": { "value": "first" } }),
        ),
    ]);
    let session = session(&connection, "isolated-cached-stale");

    let first: String = isolated(&session).eval("probe()").await?;
    assert_eq!(first, "first");
    connection.push(
        "Runtime.evaluate",
        cdp_error("Cannot find context with specified id"),
    )?;
    connection.push(
        "Page.createIsolatedWorld",
        json!({ "executionContextId": 8 }),
    )?;
    connection.push(
        "Runtime.evaluate",
        json!({ "result": { "value": "fresh" } }),
    )?;

    let second: String = isolated(&session).eval("probe()").await?;
    assert_eq!(second, "fresh");
    let calls = connection.calls()?;
    assert_eq!(
        methods(&calls),
        [
            "Page.getFrameTree",
            "Page.createIsolatedWorld",
            "Runtime.evaluate",
            "Runtime.evaluate",
            "Page.createIsolatedWorld",
            "Runtime.evaluate",
        ]
    );
    assert!(calls[4].params.get("contextId").is_none());
    assert_eq!(calls[5].params["contextId"], 8);
    Ok(())
}

#[tokio::test]
async fn tests_that_a_throwing_isolated_eval_keeps_the_installed_world()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        ("Page.getFrameTree", top_frame("main")),
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 7 }),
        ),
        (
            "Runtime.evaluate",
            json!({
                "result": { "type": "object" },
                "exceptionDetails": { "text": "Uncaught", "exception": { "description": "Error: boom" } }
            }),
        ),
        (
            "Runtime.evaluate",
            json!({ "result": { "value": "again" } }),
        ),
    ]);
    let session = session(&connection, "isolated-eval-throws");

    let first = isolated(&session).eval::<Value>("boom()").await;
    assert!(matches!(first, Err(CoreError::PageScript(message)) if message == "Error: boom"));
    let second: String = isolated(&session).eval("probe()").await?;
    assert_eq!(second, "again");
    let calls = connection.calls()?;
    assert_eq!(
        methods(&calls),
        [
            "Page.getFrameTree",
            "Page.createIsolatedWorld",
            "Runtime.evaluate",
            "Runtime.evaluate",
        ]
    );
    assert_eq!(calls[2].params["contextId"], 7);
    assert_eq!(calls[3].params["contextId"], 7);
    Ok(())
}

#[tokio::test]
async fn tests_that_a_cached_call_once_replaces_a_stale_world_before_dispatch()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 7 }),
        ),
        (
            "DOM.resolveNode",
            json!({ "object": { "objectId": "node-one" } }),
        ),
        (
            "Runtime.callFunctionOn",
            json!({ "result": { "value": "one" } }),
        ),
        ("Runtime.releaseObject", json!({})),
    ]);
    let session = session(&connection, "isolated-call-once-stale");
    let frame = FrameId("main".into());

    let one: String = isolated(&session)
        .in_frame(&frame)
        .call_once(42, "function(){return this.tagName}", &[])
        .await?;
    assert_eq!(one, "one");
    connection.push(
        "DOM.resolveNode",
        cdp_error("Cannot find context with specified id"),
    )?;
    connection.push(
        "Page.createIsolatedWorld",
        json!({ "executionContextId": 8 }),
    )?;
    connection.push(
        "DOM.resolveNode",
        json!({ "object": { "objectId": "node-fresh" } }),
    )?;
    connection.push(
        "Runtime.callFunctionOn",
        json!({ "result": { "value": "two" } }),
    )?;
    connection.push("Runtime.releaseObject", json!({}))?;

    let two: String = isolated(&session)
        .in_frame(&frame)
        .call_once(42, "function(){return this.tagName}", &[])
        .await?;
    assert_eq!(two, "two");
    let calls = connection.calls()?;
    assert_eq!(
        methods(&calls),
        [
            "Page.createIsolatedWorld",
            "DOM.resolveNode",
            "Runtime.callFunctionOn",
            "Runtime.releaseObject",
            "DOM.resolveNode",
            "Page.createIsolatedWorld",
            "DOM.resolveNode",
            "Runtime.callFunctionOn",
            "Runtime.releaseObject",
        ]
    );
    assert_eq!(calls[4].params["executionContextId"], 7);
    assert_eq!(calls[6].params["executionContextId"], 8);
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.method == "Runtime.callFunctionOn")
            .count(),
        2
    );
    Ok(())
}

#[tokio::test]
async fn tests_that_isolated_call_reuses_its_world_without_another_create()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 7 }),
        ),
        (
            "DOM.resolveNode",
            json!({ "object": { "objectId": "node-one" } }),
        ),
        (
            "DOM.resolveNode",
            json!({ "object": { "objectId": "node-two" } }),
        ),
        (
            "Runtime.callFunctionOn",
            json!({ "result": { "value": "one" } }),
        ),
        (
            "Runtime.callFunctionOn",
            json!({ "result": { "value": "two" } }),
        ),
        ("Runtime.releaseObject", json!({})),
        ("Runtime.releaseObject", json!({})),
    ]);
    let session = session(&connection, "isolated-call-cache");
    let frame = FrameId("main".into());

    let one: String = isolated(&session)
        .in_frame(&frame)
        .call(42, "function(){return this.tagName}", &[])
        .await?;
    let two: String = isolated(&session)
        .in_frame(&frame)
        .call(42, "function(){return this.tagName}", &[])
        .await?;

    assert_eq!((one.as_str(), two.as_str()), ("one", "two"));
    let calls = connection.calls()?;
    assert_eq!(
        methods(&calls),
        [
            "Page.createIsolatedWorld",
            "DOM.resolveNode",
            "Runtime.callFunctionOn",
            "Runtime.releaseObject",
            "DOM.resolveNode",
            "Runtime.callFunctionOn",
            "Runtime.releaseObject",
        ]
    );
    assert_eq!(calls[1].params["executionContextId"], 7);
    assert_eq!(calls[4].params["executionContextId"], 7);
    let test_fresh = calls[2].params["functionDeclaration"]
        .as_str()
        .unwrap_or_default();
    assert!(test_fresh.contains("__browseros_world_"));
    assert!(test_fresh.contains("function(){return this.tagName}"));
    assert!(test_fresh.contains(OTHER_DOCUMENT));
    Ok(())
}

#[tokio::test]
async fn tests_that_a_cached_call_world_mismatch_reruns_only_in_a_fresh_world()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 7 }),
        ),
        (
            "DOM.resolveNode",
            json!({ "object": { "objectId": "node-one" } }),
        ),
        (
            "Runtime.callFunctionOn",
            json!({ "result": { "value": "one" } }),
        ),
        ("Runtime.releaseObject", json!({})),
    ]);
    let session = session(&connection, "isolated-call-token-mismatch");
    let frame = FrameId("main".into());

    let one: String = isolated(&session)
        .in_frame(&frame)
        .call(42, "function(){return this.tagName}", &[])
        .await?;
    assert_eq!(one, "one");
    let calls = connection.calls()?;
    let marker = world_marker(
        calls[2].params["functionDeclaration"]
            .as_str()
            .unwrap_or_default(),
    );
    drop(calls);

    connection.push(
        "DOM.resolveNode",
        json!({ "object": { "objectId": "node-stale" } }),
    )?;
    connection.push(
        "Runtime.callFunctionOn",
        cdp_thrown(&format!("__browserosWorldGone:{marker}")),
    )?;
    connection.push("Runtime.releaseObject", json!({}))?;
    connection.push(
        "Page.createIsolatedWorld",
        json!({ "executionContextId": 8 }),
    )?;
    connection.push(
        "DOM.resolveNode",
        json!({ "object": { "objectId": "node-fresh" } }),
    )?;
    connection.push(
        "Runtime.callFunctionOn",
        json!({ "result": { "value": "two" } }),
    )?;
    connection.push("Runtime.releaseObject", json!({}))?;

    let two: String = isolated(&session)
        .in_frame(&frame)
        .call(42, "function(){return this.tagName}", &[])
        .await?;
    assert_eq!(two, "two");
    let calls = connection.calls()?;
    assert_eq!(
        methods(&calls),
        [
            "Page.createIsolatedWorld",
            "DOM.resolveNode",
            "Runtime.callFunctionOn",
            "Runtime.releaseObject",
            "DOM.resolveNode",
            "Runtime.callFunctionOn",
            "Runtime.releaseObject",
            "Page.createIsolatedWorld",
            "DOM.resolveNode",
            "Runtime.callFunctionOn",
            "Runtime.releaseObject",
        ]
    );
    assert_eq!(calls[4].params["executionContextId"], 7);
    assert_eq!(calls[8].params["executionContextId"], 8);
    assert!(
        calls[5].params["functionDeclaration"]
            .as_str()
            .is_some_and(|declaration| {
                declaration.contains("__browserosWorldGone") && declaration.contains("this.tagName")
            })
    );
    assert!(
        calls[9].params["functionDeclaration"]
            .as_str()
            .is_some_and(|declaration| declaration.contains("Object.defineProperty"))
    );
    Ok(())
}

#[tokio::test]
async fn tests_that_isolated_world_cache_is_scoped_to_one_connection()
-> Result<(), Box<dyn std::error::Error>> {
    let first = TestConnection::new([
        ("Page.getFrameTree", top_frame("main")),
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 7 }),
        ),
        (
            "Runtime.evaluate",
            json!({ "result": { "value": "first" } }),
        ),
    ]);
    let second = TestConnection::new([
        ("Page.getFrameTree", top_frame("main")),
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 9 }),
        ),
        (
            "Runtime.evaluate",
            json!({ "result": { "value": "second" } }),
        ),
    ]);
    let one = session(&first, "shared-session-id");
    let two = session(&second, "shared-session-id");

    let answer_one: String = isolated(&one).eval("probe()").await?;
    let answer_two: String = isolated(&two).eval("probe()").await?;

    assert_eq!(
        (answer_one.as_str(), answer_two.as_str()),
        ("first", "second")
    );
    assert_eq!(
        methods(&first.calls()?),
        [
            "Page.getFrameTree",
            "Page.createIsolatedWorld",
            "Runtime.evaluate",
        ]
    );
    // The top-frame cache is process-wide per session id, so the second connection creates
    // its own world without asking for the frame again; its cached world is not shared.
    assert_eq!(
        methods(&second.calls()?),
        ["Page.createIsolatedWorld", "Runtime.evaluate"]
    );
    Ok(())
}

#[tokio::test]
async fn tests_that_isolated_eval_in_a_named_frame_uses_that_frames_world()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 11 }),
        ),
        ("Runtime.evaluate", json!({ "result": { "value": true } })),
    ]);
    let session = session(&connection, "isolated-named-frame");
    let child = FrameId("child".into());

    let ready: bool = isolated(&session).in_frame(&child).eval("ready()").await?;

    assert!(ready);
    let calls = connection.calls()?;
    assert_eq!(
        methods(&calls),
        ["Page.createIsolatedWorld", "Runtime.evaluate"]
    );
    assert_eq!(calls[0].params["frameId"], "child");
    assert_eq!(calls[1].params["contextId"], 11);
    Ok(())
}

#[tokio::test]
async fn tests_that_isolated_eval_falls_back_to_the_page_world_when_chromium_refuses_the_world()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        ("Page.getFrameTree", top_frame("main")),
        (
            "Page.createIsolatedWorld",
            cdp_error("No frame for given id found"),
        ),
        ("Runtime.evaluate", json!({ "result": { "value": 3 } })),
    ]);
    let session = session(&connection, "isolated-refused");

    let value: i64 = isolated(&session).eval("count()").await?;

    assert_eq!(value, 3);
    let calls = connection.calls()?;
    assert_eq!(calls[2].method, "Runtime.evaluate");
    assert!(calls[2].params.get("contextId").is_none());
    Ok(())
}

#[tokio::test]
async fn tests_that_an_isolated_only_eval_never_falls_back_to_the_page_world()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        ("Page.getFrameTree", top_frame("main")),
        (
            "Page.createIsolatedWorld",
            cdp_error("No frame for given id found"),
        ),
        ("Runtime.evaluate", json!({ "result": { "value": 3 } })),
    ]);
    let session = session(&connection, "isolated-only-refused");

    let refused = PageJs::isolated_only(&session).eval::<i64>("count()").await;

    assert!(refused.is_err(), "{refused:?}");
    assert!(!methods(&connection.calls()?).contains(&"Runtime.evaluate"));
    Ok(())
}

#[tokio::test]
async fn tests_that_isolated_eval_retries_once_in_a_fresh_world_when_the_context_went_stale()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        ("Page.getFrameTree", top_frame("main")),
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 7 }),
        ),
        (
            "Runtime.evaluate",
            cdp_error("Cannot find context with specified id"),
        ),
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 8 }),
        ),
        (
            "Runtime.evaluate",
            json!({ "result": { "value": "fresh" } }),
        ),
    ]);
    let session = session(&connection, "isolated-stale");

    let value: String = isolated(&session).eval("probe()").await?;

    assert_eq!(value, "fresh");
    let calls = connection.calls()?;
    assert_eq!(calls[4].params["contextId"], 8);
    Ok(())
}

#[tokio::test]
async fn tests_that_a_thrown_exception_surfaces_as_a_page_script_error()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([(
        "Runtime.evaluate",
        json!({
            "result": { "type": "object" },
            "exceptionDetails": { "text": "Uncaught", "exception": { "description": "Error: boom" } }
        }),
    )]);
    let session = session(&connection, "page-script-error");

    let result = PageJs::page_world(&session).eval::<Value>("boom()").await;

    assert!(matches!(result, Err(CoreError::PageScript(message)) if message == "Error: boom"));
    Ok(())
}

#[tokio::test]
async fn tests_that_isolated_call_runs_on_the_nodes_isolated_wrapper_and_releases_it()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        ("Page.getFrameTree", top_frame("main")),
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 7 }),
        ),
        (
            "DOM.resolveNode",
            json!({ "object": { "objectId": "isolated-node" } }),
        ),
        (
            "Runtime.callFunctionOn",
            json!({ "result": { "value": "INPUT" } }),
        ),
        ("Runtime.releaseObject", json!({})),
    ]);
    let session = session(&connection, "isolated-call");

    let tag: String = isolated(&session)
        .call(42, "function(){return this.tagName}", &[])
        .await?;

    assert_eq!(tag, "INPUT");
    let calls = connection.calls()?;
    assert_eq!(
        calls[2].params,
        json!({ "backendNodeId": 42, "executionContextId": 7 })
    );
    let declaration = calls[3].params["functionDeclaration"]
        .as_str()
        .unwrap_or_default();
    assert!(declaration.contains("function(){return this.tagName}"));
    assert!(declaration.contains(OTHER_DOCUMENT));
    assert_eq!(calls[3].params["objectId"], "isolated-node");
    assert!(calls[3].params.get("arguments").is_none());
    assert_eq!(calls[4].params, json!({ "objectId": "isolated-node" }));
    Ok(())
}

#[tokio::test]
async fn tests_that_isolated_call_reruns_in_the_page_world_for_a_node_in_another_document()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        ("Page.getFrameTree", top_frame("main")),
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 7 }),
        ),
        (
            "DOM.resolveNode",
            json!({ "object": { "objectId": "isolated-node" } }),
        ),
        (
            "Runtime.callFunctionOn",
            json!({ "result": { "value": { OTHER_DOCUMENT: true } } }),
        ),
        ("Runtime.releaseObject", json!({})),
        (
            "DOM.resolveNode",
            json!({ "object": { "objectId": "page-node" } }),
        ),
        (
            "Runtime.callFunctionOn",
            json!({ "result": { "value": 12.5 } }),
        ),
        ("Runtime.releaseObject", json!({})),
    ]);
    let session = session(&connection, "isolated-other-document");

    let width: f64 = isolated(&session)
        .call(42, "function(){return this.offsetWidth}", &[])
        .await?;

    assert!((width - 12.5).abs() < f64::EPSILON);
    let calls = connection.calls()?;
    assert_eq!(calls[5].params, json!({ "backendNodeId": 42 }));
    assert_eq!(
        calls[6].params["functionDeclaration"],
        "function(){return this.offsetWidth}"
    );
    Ok(())
}

#[tokio::test]
async fn tests_that_an_isolated_call_in_a_named_frame_is_still_guarded_against_other_documents()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        (
            "Page.createIsolatedWorld",
            json!({ "executionContextId": 11 }),
        ),
        (
            "DOM.resolveNode",
            json!({ "object": { "objectId": "framed-node" } }),
        ),
        (
            "Runtime.callFunctionOn",
            json!({ "result": { "value": 1 } }),
        ),
        ("Runtime.releaseObject", json!({})),
    ]);
    let session = session(&connection, "isolated-named-frame-call");
    let parent = FrameId("parent".into());

    let value: i64 = isolated(&session)
        .in_frame(&parent)
        .call(7, "function(){return 1}", &[])
        .await?;

    assert_eq!(value, 1);
    let calls = connection.calls()?;
    assert_eq!(calls[1].params["executionContextId"], 11);
    let declaration = calls[2].params["functionDeclaration"]
        .as_str()
        .unwrap_or_default();
    assert!(declaration.contains(OTHER_DOCUMENT));
    Ok(())
}

#[tokio::test]
async fn tests_that_a_call_abandoned_mid_script_still_releases_its_node_wrapper()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        (
            "DOM.resolveNode",
            json!({ "object": { "objectId": "slow-node" } }),
        ),
        ("Runtime.callFunctionOn", cdp_pending()),
        ("Runtime.releaseObject", json!({})),
    ]);
    let session = session(&connection, "abandoned-call");

    let call = PageJs::page_world(&session).call::<Value>(3, "function(){for(;;){}}", &[]);
    let timed_out = tokio::time::timeout(std::time::Duration::from_millis(20), call).await;

    assert!(timed_out.is_err());
    for _ in 0..10 {
        if connection
            .calls()?
            .iter()
            .any(|call| call.method == "Runtime.releaseObject")
        {
            break;
        }
        tokio::task::yield_now().await;
    }
    let calls = connection.calls()?;
    assert_eq!(
        calls
            .last()
            .map(|call| (call.method.as_str(), call.params.clone())),
        Some(("Runtime.releaseObject", json!({ "objectId": "slow-node" })))
    );
    Ok(())
}

#[tokio::test]
async fn tests_that_page_world_call_passes_arguments_and_reports_a_missing_node()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        (
            "DOM.resolveNode",
            json!({ "object": { "objectId": "node" } }),
        ),
        (
            "Runtime.callFunctionOn",
            json!({ "result": { "value": "picked" } }),
        ),
        ("Runtime.releaseObject", json!({})),
        (
            "DOM.resolveNode",
            json!({ "object": { "type": "object", "subtype": "null" } }),
        ),
    ]);
    let session = session(&connection, "page-world-call");

    let picked: String = PageJs::page_world(&session)
        .call(5, "function(v){return v}", &[json!("picked")])
        .await?;
    let missing = PageJs::page_world(&session)
        .call::<Value>(6, "function(){}", &[])
        .await;

    assert_eq!(picked, "picked");
    assert_eq!(
        connection.calls()?[1].params["arguments"],
        json!([{ "value": "picked" }])
    );
    assert!(
        matches!(missing, Err(CoreError::Message(message)) if message.contains("Take a new snapshot"))
    );
    Ok(())
}

#[tokio::test]
async fn tests_that_page_world_eval_in_a_child_frame_runs_on_that_frames_document()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        ("Page.getFrameTree", top_frame("main")),
        ("DOM.getFrameOwner", json!({ "backendNodeId": 5 })),
        (
            "DOM.describeNode",
            json!({ "node": { "contentDocument": { "backendNodeId": 9 } } }),
        ),
        (
            "DOM.resolveNode",
            json!({ "object": { "objectId": "child-document" } }),
        ),
        (
            "Runtime.callFunctionOn",
            json!({ "result": { "value": "child" } }),
        ),
        ("Runtime.releaseObject", json!({})),
    ]);
    let session = session(&connection, "page-world-child-frame");
    let child = FrameId("child".into());

    let name: String = PageJs::page_world(&session)
        .in_frame(&child)
        .eval("window.name")
        .await?;

    assert_eq!(name, "child");
    let calls = connection.calls()?;
    assert_eq!(calls[1].params, json!({ "frameId": "child" }));
    assert_eq!(calls[3].params, json!({ "backendNodeId": 9 }));
    let declaration = calls[4].params["functionDeclaration"]
        .as_str()
        .unwrap_or_default();
    assert!(declaration.contains("window.name"));
    Ok(())
}

#[tokio::test]
async fn tests_that_user_gesture_and_timeout_reach_the_evaluate()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([("Runtime.evaluate", json!({ "result": {} }))]);
    let session = session(&connection, "eval-options");

    let value: Value = PageJs::page_world(&session)
        .user_gesture()
        .timeout(std::time::Duration::from_millis(2_000))
        .eval("open()")
        .await?;

    assert_eq!(value, Value::Null);
    let params = &connection.calls()?[0].params;
    assert_eq!(params["userGesture"], true);
    assert_eq!(params["timeout"], 2_000);
    Ok(())
}

/// Session churn: cached top frames and isolated worlds leave with their session.
#[test]
fn forgotten_sessions_release_cached_top_frames_and_worlds_over_churn() {
    use super::{
        WorldKey, WorldToken, cached_top_frame, forget_session_cache, lookup_world,
        remember_top_frame, remember_world,
    };
    let connection: Arc<dyn crate::CdpConnection> = TestConnection::new([]);
    let weak = Arc::downgrade(&connection);
    let connection_key = Arc::as_ptr(&connection) as *const () as usize;
    let mut keys = Vec::new();
    for index in 0..1_000 {
        let session_id = SessionId::from(format!("churn-{index}"));
        let frame = FrameId("frame-churn".to_string());
        remember_top_frame(&session_id, &frame);
        let key = WorldKey {
            connection: connection_key,
            epoch: 1,
            session: Some(session_id.clone()),
            frame,
        };
        remember_world(key.clone(), Arc::new(WorldToken::new(index)), weak.clone());
        assert!(cached_top_frame(&session_id).is_some());
        assert!(lookup_world(&key).is_some());
        keys.push((session_id, key));
    }
    for (session_id, key) in &keys {
        forget_session_cache(session_id);
        assert!(cached_top_frame(session_id).is_none());
        assert!(lookup_world(key).is_none());
    }
}
