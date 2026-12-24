//! Run the desktop page reads through MCP and the embedded SDK on the synthetic CDP peer.

use super::*;
use browseros_core::content_markdown::{ContentMarkdownOptions, build_content_markdown_expression};
use claw_server::{ids::SessionId, services::help::HelpOpenParams};

fn world() -> World {
    World::new(
        vec![profile("default", "Default", "Default", true)],
        vec![normal_window(10, "default", Some("Default"), true)],
        vec![],
    )
}

async fn value(harness: &DesktopHarness, session: &str, code: &str) -> anyhow::Result<Value> {
    let result = harness.run(session, code).await?;
    anyhow::ensure!(result["isError"] != true, "{result}");
    Ok(DesktopHarness::run_json(&result))
}

#[tokio::test]
async fn markdown_uses_the_core_converter_and_pages_escaped_unicode_across_runs()
-> anyhow::Result<()> {
    let mut world = world();
    // The peer returns this text only for the exact converter expression and options.
    let text = format!("# 🍐é{}{}", "\u{1}".repeat(50_000), "🦀".repeat(60_000));
    world.evaluation = Some((
        build_content_markdown_expression(&ContentMarkdownOptions {
            selector: Some("main".into()),
            viewport_only: Some(true),
            include_links: Some(false),
            include_images: Some(true),
        }),
        text.clone(),
    ));
    let harness = DesktopHarness::start(world, false).await?;
    let session = harness.connect("markdown").await?;
    let mut offset = 0;
    let mut joined = String::new();
    loop {
        let limit = if offset == 0 { 3 } else { 1_000_000 };
        let part = value(
            &harness,
            &session,
            &format!(
                "return await neo.readMarkdown({{ page, selector: 'main', viewportOnly: true,
              includeLinks: false, includeImages: true, offset: {offset}, limit: {limit} }})"
            ),
        )
        .await?;
        let markdown = part["markdown"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing Markdown"))?;
        if offset == 0 {
            assert_eq!(markdown, "# 🍐");
        }
        assert!(part.to_string().len() < 256 * 1024);
        joined.push_str(markdown);
        if part["truncated"] == false {
            assert!(part.get("nextOffset").is_none());
            break;
        }
        assert_eq!(part["truncated"], true);
        assert!(!markdown.is_empty());
        offset += markdown.chars().count();
        assert_eq!(part["nextOffset"], offset);
        assert!(joined.len() < text.len());
    }
    assert_eq!(joined, text);
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn console_returns_short_lines_and_pages_an_oversized_warning() -> anyhow::Result<()> {
    let warning = format!("{}{}", "🦀".repeat(69_000), "\u{1}".repeat(43_000));
    let mut world = world();
    world.console_history = vec![
        json!({"method":"Runtime.consoleAPICalled","params":{
            "type":"warning","timestamp":1,"args":[{"type":"string","value":warning}]
        }}),
        json!({"method":"Runtime.consoleAPICalled","params":{
            "type":"error","timestamp":2,"args":[{"type":"string","value":"still visible"}]
        }}),
    ];
    let harness = DesktopHarness::start(world, false).await?;
    let session = harness.connect("long-console").await?;
    let lines = value(
        &harness,
        &session,
        "return await neo.consoleHistory({page})",
    )
    .await?;
    assert_eq!(lines[1], "error: still visible");
    assert!(lines.to_string().len() < 256 * 1024);
    let sequence: u64 = lines[0]
        .as_str()
        .and_then(|line| line.rsplit_once("… [truncated, sequence="))
        .and_then(|(_, tail)| tail.strip_suffix(']'))
        .ok_or_else(|| anyhow::anyhow!("missing console sequence"))?
        .parse()?;
    let mut joined = String::new();
    let mut offset = 0;
    loop {
        let part = value(&harness, &session, &format!(
            "return await neo.consoleHistory({{page, sequence:{sequence}, offset:{offset}, limit:999999}})"
        )).await?;
        assert!(part.to_string().len() < 256 * 1024);
        let text = part["text"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing message"))?;
        joined.push_str(text);
        if part["truncated"] == false {
            assert!(part.get("nextOffset").is_none());
            break;
        }
        assert!(!text.is_empty());
        offset += text.chars().count();
        assert_eq!(part["nextOffset"], offset);
        assert!(joined.len() < warning.len() + 9);
    }
    assert_eq!(joined.len(), warning.len() + 9);
    assert_eq!(joined, format!("warning: {warning}"));
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn console_replays_earlier_messages_and_respects_a_live_listener() -> anyhow::Result<()> {
    let harness = DesktopHarness::start(world(), false).await?;
    let session = harness.connect("console").await?;
    let read = "return await neo.consoleHistory({ page })";
    assert_eq!(value(&harness, &session, read).await?, json!([]));
    let mut history = Vec::new();
    for n in 0..50 {
        history.push(json!({"method":"Runtime.consoleAPICalled", "params":{
            "type":"warning", "timestamp":n, "args":[{"type":"string","value":format!("warning {n}")}]
        }}));
    }
    history.extend([
        json!({"method":"Runtime.consoleAPICalled", "params":{
            "type":"log","timestamp":50,"args":[{"value":"ignored"}]}}),
        json!({"method":"Runtime.consoleAPICalled", "params":{
            "type":"error","timestamp":51,"args":[{"value":"stored error"}]}}),
        json!({"method":"Runtime.exceptionThrown", "params":{
            "timestamp":52,"exceptionDetails":{"text":"uncaught"}}}),
    ]);
    harness
        .cdp
        .world
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .console_history = history;
    harness.cdp.clear_calls();
    let lines = value(&harness, &session, read).await?;
    assert_eq!(lines.as_array().map(Vec::len), Some(50));
    assert_eq!(lines[0], "warning: warning 2");
    assert_eq!(lines[48], "error: stored error");
    assert_eq!(lines[49], "exception: uncaught");
    assert_eq!(harness.cdp.calls("Runtime.enable").len(), 1);
    assert_eq!(harness.cdp.calls("Runtime.disable").len(), 1);

    harness.cdp.clear_calls();
    // page.on returns synchronously. Pause the next script operation until the
    // synthetic peer sees the listener acquire its Runtime lease.
    let (entered, release) = harness.cdp.hold_next("History.getRecent");
    let listen = value(
        &harness,
        &session,
        "const target = context.pages()[0]
         target.on('console', () => {})
         await neo.recentHistory({ maxResults: 1 })
         return await neo.consoleHistory({ page: target })",
    );
    let wait = async {
        entered.notified().await;
        while harness.cdp.calls("Runtime.enable").is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        release.notify_one();
    };
    let (listening, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(listen, wait)
    })
    .await?;
    let listening = listening?;
    assert_eq!(listening, lines);
    assert_eq!(
        harness.cdp.calls("Runtime.enable").len(),
        1,
        "the listener owns the lease"
    );
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn page_reads_reject_foreign_pages_takeovers_and_forged_arguments() -> anyhow::Result<()> {
    let harness = DesktopHarness::start(world(), false).await?;
    let owner = harness.connect("owner").await?;
    let other = harness.connect("other").await?;
    let tab = value(&harness, &owner, "return (await context.newPage()).tabId").await?;
    let attempts = format!(
        r"
        const target = context.pages().find(p => p.tabId === {tab})
        const attempt = async f => {{
            try {{ await f(); return 'accepted' }} catch(e) {{ return [e.code, e.delivery] }}
        }}
        return [
            await attempt(() => neo.readMarkdown({{ page: target }})),
            await attempt(() => neo.consoleHistory({{ page: target }}))
        ]"
    );
    let denied = |code| json!([[code, "not_sent"], [code, "not_sent"]]);
    assert_eq!(
        value(&harness, &other, &attempts).await?,
        denied("page_not_in_task")
    );
    let id = SessionId::new(&owner);
    harness
        .state
        .help
        .open(
            &id,
            HelpOpenParams {
                request_id: "read-test".into(),
                reason: "Check this page".into(),
                details: None,
                resume_hint: None,
                kind: None,
                browser_tab_id: tab.as_i64(),
                url: None,
                title: None,
            },
        )
        .await;
    assert_eq!(
        value(&harness, &owner, &attempts).await?,
        denied("owner_has_control")
    );
    assert!(harness.state.help.resolve(&id, None).await);
    let bad = value(
        &harness,
        &owner,
        &format!(
            r"
        const target = context.pages().find(p => p.tabId === {tab})
        const codes = []
        for (const f of [
            () => neo.readMarkdown({{ page: target, limit: 0 }}),
            () => neo.readMarkdown({{ page: target, offset: -1 }}),
            () => neo.consoleHistory({{ page: target, tabId: 5 }}),
            () => neo.consoleHistory({{ page: {tab} }})
        ]) {{
            try {{ await f() }} catch(e) {{ codes.push(e.code) }}
        }}
        return codes"
        ),
    )
    .await?;
    assert_eq!(bad, json!(vec!["invalid_input"; 4]));
    assert!(harness.cdp.calls("Runtime.enable").is_empty());
    harness.shutdown().await;
    Ok(())
}
