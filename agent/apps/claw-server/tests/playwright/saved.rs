//! Drive the embedded SDK, both CDP connections and the audit worker against
//! invented native replies. The fixture never records private arguments.

use super::*;
use claw_server::{
    ids::SessionId,
    services::{flow::journal, help::HelpOpenParams},
};

const CARD: &str = "{number:'4111111111111111',expiryMonth:12,expiryYear:2040,cvc:'987'}";
const SIGN_IN: &str = "username:'example', password:'synthetic-password-only'";
const SAVED_LOGIN: &str = "return await neo.fillCredential({page, credentialId:'login-id'})";
const SAVED_CARD: &str = "return await neo.fillPaymentCard({page, cardId:'card-id'})";

fn world() -> World {
    windows(&[10])
}

fn windows(ids: &[i64]) -> World {
    let mut world = World::new(
        vec![profile("default", "Default", "Default", true)],
        ids.iter()
            .map(|&id| normal_window(id, "default", Some("Default"), id == 10))
            .collect(),
        ids.iter()
            .map(|&id| {
                tab(
                    id * 10 + 1,
                    id,
                    Some("default"),
                    Some("Default"),
                    "https://example.test",
                )
            })
            .collect(),
    );
    world.saved = Some(SavedFixture {
        loader: Some("initial"),
        malformed: false,
    });
    world
}

fn document(h: &DesktopHarness, loader: Option<&'static str>) {
    h.cdp
        .world
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .saved = Some(SavedFixture {
        loader,
        malformed: false,
    });
}

async fn value(h: &DesktopHarness, session: &str, code: &str) -> anyhow::Result<Value> {
    let result = h.run(session, code).await?;
    assert_ne!(result["isError"], true, "unexpected run error: {result}");
    Ok(DesktopHarness::run_json(&result))
}

async fn open(h: &DesktopHarness, session: &str) -> anyhow::Result<i64> {
    value(h,session,"const task = await neo.createTask('test forms'); const tab = await task.newPage(); return tab.tabId").await?
        .as_i64().ok_or_else(|| anyhow::anyhow!("missing tab"))
}

async fn rows(
    h: &DesktopHarness,
    session: &str,
) -> anyhow::Result<Vec<claw_server::db::audit_log::ToolDispatchRow>> {
    h.state.audit_worker.flush_session(session).await?;
    Ok(h.state
        .audit_log
        .get_task(session)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no audit"))?
        .dispatches)
}

async fn source(h: &DesktopHarness, session: &str, row: i64) -> anyhow::Result<Value> {
    let base = h.base_url.trim_end_matches("/mcp");
    Ok(h.http
        .get(format!("{base}/api/v1/sessions/{session}/run-source/{row}"))
        .header("sec-fetch-site", "none")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

async fn pictured(h: &DesktopHarness, session: &str, tab: i64) -> anyhow::Result<()> {
    assert!(
        h.state.visuals.capture(session, Some(tab)).await?.is_some(),
        "the cockpit must be able to show a clean document"
    );
    let before = rows(h, session)
        .await?
        .iter()
        .map(|row| row.id)
        .max()
        .unwrap_or_default();
    value(h, session, "await page.mouse.wheel(0, 10); return true").await?;
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            if rows(h, session).await?.iter().any(|row| {
                row.id > before
                    && row.tab_id == Some(tab)
                    && row.tool_name == "input.scroll"
                    && row.has_screenshot
            }) {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("no positive replay picture for a clean document"))??;
    Ok(())
}

async fn private_run(
    h: &DesktopHarness,
    session: &str,
    tab: i64,
    before: i64,
) -> anyhow::Result<()> {
    assert!(h.state.visuals.capture(session, Some(tab)).await?.is_none());
    let audit = rows(h, session).await?;
    let audit: Vec<_> = audit.iter().filter(|row| row.id > before).collect();
    let run = audit
        .iter()
        .find(|row| row.tool_name == "run")
        .ok_or_else(|| anyhow::anyhow!("no parent"))?;
    assert!(source(h, session, run.id).await?.is_null());
    let entries = journal::read(&h.state.config.browserclaw_dir, session);
    assert!(
        !entries
            .iter()
            .any(|entry| Some(&entry.dispatch_id) == run.dispatch_id.as_ref())
    );
    assert!(
        audit
            .iter()
            .any(|row| matches!(row.tool_name.as_str(), "credentials" | "payment_cards")),
        "the host operation must be audited"
    );
    for row in audit {
        assert!(!row.has_screenshot);
        let text = serde_json::to_string(row)?;
        for marker in [
            "synthetic-password-only",
            "4111111111111111",
            "login-id",
            "card-id",
            "private-marker",
        ] {
            assert!(!text.contains(marker));
        }
        assert!(
            row.args_json
                .as_deref()
                .is_some_and(|args| args.contains("[redacted]"))
        );
    }
    Ok(())
}

#[tokio::test]
async fn native_actions_withhold_both_cameras_and_source_until_document_change()
-> anyhow::Result<()> {
    let h = DesktopHarness::start(world(), true).await?;
    let session = h.connect("saved-actions").await?;
    let tab = open(&h, &session).await?;
    // Even a failed read is journalled when its source is an allowed pure read.
    h.run(&session, "return await page.title()").await?;
    assert!(!journal::read(&h.state.config.browserclaw_dir, &session).is_empty());
    // Wait for a later scroll picture before counting private captures.
    // Otherwise the clean title read can still be in the replay queue.
    pictured(&h, &session, tab).await?;
    let clean = rows(&h, &session).await?;
    let parent = clean
        .iter()
        .filter(|row| row.tool_name == "run")
        .max_by_key(|row| row.id)
        .ok_or_else(|| anyhow::anyhow!("no positive control"))?;
    assert!(source(&h, &session, parent.id).await?.is_string());
    for (code, key, expected, next) in [
        (SAVED_LOGIN.into(), "credentialId", "login-id", "second"),
        (SAVED_CARD.into(), "cardId", "card-id", "third"),
        (
            format!("return await neo.addCredential({{page,{SIGN_IN}}})"),
            "status",
            "saved",
            "fourth",
        ),
        (
            format!("return await neo.fillCredential({{page,{SIGN_IN}}})"),
            "source",
            "provided",
            "fifth",
        ),
        (
            format!("return await neo.addPaymentCard({{page,card:{CARD}}})"),
            "status",
            "saved",
            "sixth",
        ),
        (
            format!("return await neo.fillPaymentCard({{page,card:{CARD}}})"),
            "source",
            "supplied",
            "seventh",
        ),
        (
            "return await neo.fillPaymentCard({page,cardId:'locked'})".into(),
            "status",
            "error",
            "eighth",
        ),
    ] {
        let before = rows(&h, &session)
            .await?
            .iter()
            .map(|row| row.id)
            .max()
            .unwrap_or_default();
        h.cdp.clear_calls();
        let reply = value(&h, &session, &code).await?;
        assert_eq!(reply[key], expected, "{reply}");
        if expected == "error" {
            assert_eq!(reply["error"]["code"], "reauth_required");
        } else {
            assert_eq!(reply["page"], tab);
        }
        private_run(&h, &session, tab, before).await?;
        // A later, ordinary run on this tab must not bypass the hold.
        value(&h, &session, "await page.mouse.wheel(0, 10); return true").await?;
        assert!(h.cdp.calls("Page.captureScreenshot").is_empty());
        document(&h, Some(next));
        pictured(&h, &session, tab).await?;
    }
    h.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn native_hold_survives_server_restart_for_both_cameras() -> anyhow::Result<()> {
    let h = DesktopHarness::start(world(), true).await?;
    let session = h.connect("before-restart").await?;
    let tab = open(&h, &session).await?;
    let task = value(&h, &session, "return page.taskId").await?;
    assert_eq!(value(&h, &session, SAVED_CARD).await?["status"], "filled");

    let h = h.restart().await?;
    let session = h.connect("after-restart").await?;
    h.cdp.clear_calls();
    let resumed = value(
        &h,
        &session,
        &format!("const t = await neo.task({task}); return t.pages().map(p => p.tabId)"),
    )
    .await?;
    assert_eq!(resumed, json!([tab]));
    assert!(
        h.state
            .visuals
            .capture(&session, Some(tab))
            .await?
            .is_none()
    );
    value(&h, &session, "await page.mouse.wheel(0, 10); return true").await?;
    let held_rows = rows(&h, &session).await?;
    assert!(
        held_rows
            .iter()
            .any(|row| row.tab_id == Some(tab) && row.tool_name == "input.scroll")
    );
    assert!(h.cdp.calls("Page.captureScreenshot").is_empty());

    // A later replay picture fences the earlier job. Even a picture delivered
    // after the loader changed must never attach to the private step.
    document(&h, Some("reloaded"));
    pictured(&h, &session, tab).await?;
    for row in rows(&h, &session).await? {
        if held_rows.iter().any(|held| held.id == row.id) {
            assert!(!row.has_screenshot, "private picture on {}", row.tool_name);
        }
    }
    h.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn unrelated_capture_while_hidden_keeps_both_cameras_off_the_restored_tab()
-> anyhow::Result<()> {
    let h = DesktopHarness::start(windows(&[10, 11]), true).await?;
    let private = h.connect("private-window").await?;
    let clean = h.connect("clean-window").await?;
    value(
        &h,
        &private,
        "return await neo.selectProfile({windowId:10, strict:true})",
    )
    .await?;
    let protected = open(&h, &private).await?;
    value(
        &h,
        &clean,
        "return await neo.selectProfile({windowId:11, strict:true})",
    )
    .await?;
    let other = open(&h, &clean).await?;
    assert_eq!(h.cdp.tab(protected).map(|t| t.window_id), Some(10));
    assert_eq!(h.cdp.tab(other).map(|t| t.window_id), Some(11));
    assert_eq!(value(&h, &private, SAVED_LOGIN).await?["status"], "filled");

    h.cdp.set_window_visible(10, false);
    h.cdp.clear_calls();
    pictured(&h, &clean, other).await?;
    h.cdp.set_window_visible(10, true);
    let inventories = h.cdp.calls("Browser.getTabs");
    h.cdp.clear_calls();
    assert!(
        h.state
            .visuals
            .capture(&private, Some(protected))
            .await?
            .is_none()
    );
    // Hiding a window can change the SDK's default page. Exercise the
    // original tab explicitly so a fresh page cannot mask a missing hold.
    let scroll = format!(
        "const p = context.pages().find(p => p.tabId === {protected}); await p.mouse.wheel(0, 10); return p.tabId"
    );
    assert_eq!(value(&h, &private, &scroll).await?, protected);
    assert!(h.cdp.calls("Page.captureScreenshot").is_empty());
    assert!(
        inventories
            .iter()
            .any(|call| call.params["includeHidden"] == true)
    );

    // Wait for a subsequent replay picture before ruling out a late attachment.
    pictured(&h, &clean, other).await?;
    let scrolls: Vec<_> = rows(&h, &private)
        .await?
        .into_iter()
        .filter(|row| row.tab_id == Some(protected) && row.tool_name == "input.scroll")
        .collect();
    assert_eq!(scrolls.len(), 1);
    assert!(!scrolls[0].has_screenshot);
    h.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn restoring_a_protected_loader_withholds_both_cameras_even_during_capture()
-> anyhow::Result<()> {
    let h = DesktopHarness::start(world(), true).await?;
    let session = h.connect("restored-document").await?;
    let tab = open(&h, &session).await?;
    assert_eq!(value(&h, &session, SAVED_LOGIN).await?["status"], "filled");
    document(&h, Some("clean"));
    pictured(&h, &session, tab).await?;

    // Return to the protected document after the preview has been admitted.
    let (entered, release) = h.cdp.hold_next("Page.captureScreenshot");
    let (photo, restored) = tokio::join!(h.state.visuals.capture(&session, Some(tab)), async {
        tokio::time::timeout(Duration::from_secs(5), entered.notified()).await?;
        document(&h, Some("initial"));
        release.notify_one();
        Ok::<_, anyhow::Error>(())
    });
    restored?;
    assert!(photo?.is_none());
    h.cdp.clear_calls();
    assert!(
        h.state
            .visuals
            .capture(&session, Some(tab))
            .await?
            .is_none()
    );
    let before = rows(&h, &session)
        .await?
        .into_iter()
        .map(|r| r.id)
        .max()
        .unwrap_or_default();
    value(&h, &session, "await page.mouse.wheel(0, 10); return true").await?;
    assert!(h.cdp.calls("Page.captureScreenshot").is_empty());

    // Repeat the mid-capture restore on the independent replay camera.
    document(&h, Some("clean"));
    let (entered, release) = h.cdp.hold_next("Page.captureScreenshot");
    value(&h, &session, "await page.mouse.wheel(0, 10); return true").await?;
    tokio::time::timeout(Duration::from_secs(5), entered.notified()).await?;
    document(&h, Some("initial"));
    h.cdp.clear_calls();
    release.notify_one();
    let through = rows(&h, &session)
        .await?
        .into_iter()
        .map(|r| r.id)
        .max()
        .unwrap_or_default();
    // Fence this job with a later picture after it checks the restored loader.
    tokio::time::timeout(Duration::from_secs(5), async {
        while h.cdp.calls("Page.getFrameTree").is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    document(&h, Some("later"));
    pictured(&h, &session, tab).await?;
    let private: Vec<_> = rows(&h, &session)
        .await?
        .into_iter()
        .filter(|r| r.id > before && r.id <= through && r.tool_name == "input.scroll")
        .collect();
    assert_eq!(private.len(), 2);
    assert!(private.iter().all(|row| !row.has_screenshot));
    h.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn cannot_dispatch_a_fill_without_a_durable_hold() -> anyhow::Result<()> {
    let h = DesktopHarness::start(world(), true).await?;
    let session = h.connect("failed-hold").await?;
    open(&h, &session).await?;
    // Make atomic replacement fail even under a privileged test runner.
    std::fs::create_dir(
        h.state
            .config
            .browserclaw_dir
            .join("native-capture-holds.json"),
    )?;
    let reply = value(&h, &session, SAVED_CARD).await?;
    assert_eq!(reply["error"]["code"], "store_error");
    assert!(h.cdp.calls("Payments.getContext").is_empty());
    assert!(h.cdp.calls("Payments.fillCard").is_empty());
    h.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn summary_and_native_calls_independently_withhold_indirect_source() -> anyhow::Result<()> {
    let h = DesktopHarness::start(world(), true).await?;
    let session = h.connect("source-privacy").await?;
    for (code, retained) in [
        ("return 1", true),
        (
            "return await neo['describe'+'Task']({summary:'Compare example forms'})",
            false,
        ),
        ("return await neo['listPay'+'mentCards']({})", false),
        ("return 2", true),
    ] {
        value(&h, &session, code).await?;
        let run = rows(&h, &session)
            .await?
            .into_iter()
            .filter(|row| row.tool_name == "run")
            .max_by_key(|row| row.id)
            .ok_or_else(|| anyhow::anyhow!("no run"))?;
        let stored = source(&h, &session, run.id).await?;
        assert_eq!(stored.as_str(), retained.then_some(code));
    }
    h.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn profile_and_page_inventory_return_only_metadata() -> anyhow::Result<()> {
    let h = DesktopHarness::start(world(), false).await?;
    let session = h.connect("saved-list").await?;
    let tab = open(&h, &session).await?;
    for args in ["{}", "{page}"] {
        let accounts = value(
            &h,
            &session,
            &format!("return await neo.listCredentials({args})"),
        )
        .await?;
        assert_eq!(accounts["credentials"][0]["credentialId"], "login-id");
        assert_eq!(accounts["total"], 1);
        assert!(!accounts.to_string().contains("password"));
        let cards = value(
            &h,
            &session,
            &format!("return await neo.listPaymentCards({args})"),
        )
        .await?;
        assert_eq!(cards["cards"][0]["lastFour"], "1111");
        assert!(cards["cards"][0].get("number").is_none());
        assert!(cards["cards"][0].get("cvc").is_none());
        for data in [accounts, cards] {
            assert_eq!(data["page"].as_i64(), (args == "{page}").then_some(tab));
            assert_eq!(data["browserProfileId"], "default");
        }
    }
    let added = value(
        &h,
        &session,
        &format!("return await neo.addPaymentCard({{card:{CARD}}})"),
    )
    .await?;
    assert_eq!(added["card"]["cardId"], "card-id");
    assert!(added.get("page").is_none());
    h.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn malformed_native_lists_cannot_disclose_private_fields() -> anyhow::Result<()> {
    let mut world = world();
    world.saved = Some(SavedFixture {
        loader: Some("initial"),
        malformed: true,
    });
    let h = DesktopHarness::start(world, false).await?;
    let session = h.connect("invalid-list").await?;
    let logins = value(&h, &session, "return await neo.listCredentials({})").await?;
    assert_eq!(logins["status"], "error");
    assert!(!logins.to_string().contains("synthetic-password-only"));
    let cards = h
        .run(&session, "return await neo.listPaymentCards({})")
        .await?;
    assert_eq!(cards["isError"], true);
    assert!(!cards.to_string().contains("4111111111111111"));
    h.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn in_flight_pictures_are_discarded_and_unknown_documents_stay_held() -> anyhow::Result<()> {
    let h = DesktopHarness::start(world(), true).await?;
    let session = h.connect("racing-cameras").await?;
    let tab = open(&h, &session).await?;
    pictured(&h, &session, tab).await?;

    let (entered, release) = h.cdp.hold_next("Page.captureScreenshot");
    let (photo, fill) = tokio::join!(h.state.visuals.capture(&session, Some(tab)), async {
        tokio::time::timeout(Duration::from_secs(5), entered.notified()).await?;
        let reply = value(&h, &session, SAVED_LOGIN).await?;
        release.notify_one();
        Ok::<_, anyhow::Error>(reply)
    });
    assert_eq!(fill?["status"], "filled");
    assert!(photo?.is_none());
    document(&h, None);
    assert!(
        h.state
            .visuals
            .capture(&session, Some(tab))
            .await?
            .is_none()
    );
    document(&h, Some("second"));
    pictured(&h, &session, tab).await?;

    let before = rows(&h, &session)
        .await?
        .into_iter()
        .map(|r| r.id)
        .max()
        .unwrap_or_default();
    let (entered, release) = h.cdp.hold_next("Page.captureScreenshot");
    value(&h, &session, "await page.mouse.wheel(0, 10); return true").await?;
    tokio::time::timeout(Duration::from_secs(5), entered.notified()).await?;
    assert_eq!(value(&h, &session, SAVED_CARD).await?["status"], "filled");
    let through = rows(&h, &session)
        .await?
        .into_iter()
        .map(|r| r.id)
        .max()
        .unwrap_or_default();
    release.notify_one();
    // A successful later picture fences the earlier job on the replay camera.
    document(&h, Some("third"));
    pictured(&h, &session, tab).await?;
    for row in rows(&h, &session)
        .await?
        .iter()
        .filter(|r| r.id > before && r.id <= through)
    {
        assert!(!row.has_screenshot, "late picture on {}", row.tool_name);
    }
    h.shutdown().await;
    Ok(())
}

async fn take_over(h: &DesktopHarness, session: &str, tab: i64) {
    h.state
        .help
        .open(
            &SessionId::new(session),
            HelpOpenParams {
                request_id: "fixture".into(),
                reason: "take over".into(),
                details: None,
                resume_hint: None,
                kind: None,
                browser_tab_id: Some(tab),
                url: None,
                title: None,
            },
        )
        .await;
}

#[tokio::test]
async fn missing_feature_hides_methods_and_refuses_cached_calls() -> anyhow::Result<()> {
    let h = DesktopHarness::start_with_version(world(), false, "0.51.2.6").await?;
    let session = h.connect("old-native").await?;
    let service = claw_server::api::mcp::ClawMcpService::new(h.state.clone());
    use rmcp::handler::server::ServerHandler;
    let description = service
        .get_tool("run")
        .and_then(|tool| tool.description)
        .unwrap_or_default();
    let listed = value(&h, &session, "return Object.keys(neo)").await?;
    for method in [
        "listCredentials",
        "addCredential",
        "fillCredential",
        "listPaymentCards",
        "addPaymentCard",
        "fillPaymentCard",
    ] {
        assert!(!description.contains(method));
        assert!(!listed.to_string().contains(method));
        let result = h
            .run(&session, &format!("return await neo.{method}({{}})"))
            .await?;
        assert_eq!(result["isError"], true);
        assert!(
            result.to_string().contains("unavailable in this browser"),
            "{result}"
        );
    }
    h.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn foreign_forged_and_taken_over_pages_never_reach_the_store() -> anyhow::Result<()> {
    let h = DesktopHarness::start(world(), true).await?;
    let session = h.connect("owner").await?;
    let tab = open(&h, &session).await?;
    for code in [
        "return await neo.fillPaymentCard({page:context.pages().find(p=>p.tabId===101),cardId:'card-id'})",
        "return await neo.fillPaymentCard({page:101,cardId:'card-id'})",
        "return await neo.listPaymentCards({toJSON(){return {page:101}}})",
        "return await neo.listPaymentCards({action:'fill',cardId:'card-id'})",
        "return await neo.fillCredential({page,credentialId:'login-id',password:'synthetic-password-only'})",
    ] {
        let result = h.run(&session, code).await?;
        assert_eq!(result["isError"], true, "{result}");
        assert!(!result.to_string().contains("synthetic-password-only"));
    }
    assert!(h.cdp.calls("Payments.listCards").is_empty());
    assert!(h.cdp.calls("Payments.getContext").is_empty());
    assert!(h.cdp.calls("Passwords.getContext").is_empty());

    // A person can take over while core is resolving the native document.
    pictured(&h, &session, tab).await?;
    let before = rows(&h, &session)
        .await?
        .iter()
        .map(|row| row.id)
        .max()
        .unwrap_or_default();
    h.cdp.clear_calls();
    let (entered, release) = h.cdp.hold_next("Payments.getContext");
    let code = format!("return await neo.fillPaymentCard({{page,card:{CARD}}})");
    let (reply, takeover) = tokio::join!(h.run(&session, &code), async {
        tokio::time::timeout(Duration::from_secs(5), entered.notified()).await?;
        take_over(&h, &session, tab).await;
        release.notify_one();
        Ok::<_, anyhow::Error>(())
    });
    takeover?;
    let reply = reply?;
    assert!(reply.to_string().contains("owner_has_control"));
    assert!(!reply.to_string().contains("4111111111111111"));
    private_run(&h, &session, tab, before).await?;
    assert!(h.cdp.calls("Page.captureScreenshot").is_empty());
    for code in [SAVED_LOGIN, "return await neo.listCredentials({page})"] {
        let result = h.run(&session, code).await?;
        assert!(result.to_string().contains("owner_has_control"), "{result}");
    }
    assert!(h.cdp.calls("Payments.fillCard").is_empty());
    assert!(h.cdp.calls("Passwords.getContext").is_empty());
    h.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn unreadable_document_refuses_before_native_write() -> anyhow::Result<()> {
    let h = DesktopHarness::start(world(), true).await?;
    let session = h.connect("no-document").await?;
    open(&h, &session).await?;
    let (entered, release) = h.cdp.hold_next("Passwords.getContext");
    let (reply, changed) = tokio::join!(value(&h, &session, SAVED_LOGIN), async {
        tokio::time::timeout(Duration::from_secs(5), entered.notified()).await?;
        document(&h, Some("different"));
        release.notify_one();
        Ok::<_, anyhow::Error>(())
    });
    changed?;
    assert_eq!(reply?["error"]["code"], "page_changed");
    document(&h, None);
    let result = value(&h, &session, SAVED_LOGIN).await?;
    assert_eq!(result["error"]["code"], "page_changed");
    assert!(h.cdp.calls("Passwords.fillCredential").is_empty());
    h.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn computed_method_failure_and_mid_call_cancellation_leave_no_private_records()
-> anyhow::Result<()> {
    let h = DesktopHarness::start(world(), true).await?;
    let session = h.connect("interrupt").await?;
    let tab = open(&h, &session).await?;
    // Neither source includes a static detector keyword.
    let code = "await neo['fillPay'+'mentCard']({page, card:{number:'4111111111111111',expiryMonth:12,expiryYear:2040}})";
    for cancelled in [false, true] {
        pictured(&h, &session, tab).await?;
        let before = rows(&h, &session)
            .await?
            .iter()
            .map(|row| row.id)
            .max()
            .unwrap_or_default();
        h.cdp.clear_calls();
        let result = if cancelled {
            let (entered, release) = h.cdp.hold_next("Payments.fillCard");
            let active = h
                .state
                .sessions
                .lookup(&SessionId::new(&session))
                .await
                .ok_or_else(|| anyhow::anyhow!("session missing"))?;
            let (reply, stop) = tokio::join!(h.run(&session, code), async {
                tokio::time::timeout(Duration::from_secs(5), entered.notified()).await?;
                assert!(
                    h.state
                        .visuals
                        .capture(&session, Some(tab))
                        .await?
                        .is_none()
                );
                assert_eq!(active.stop_dispatches().await, 1);
                Ok::<_, anyhow::Error>(())
            });
            release.notify_one();
            stop?;
            reply?
        } else {
            h.run(&session, &format!("{code}; throw Error('private-marker')"))
                .await?
        };
        assert_eq!(result["isError"], true);
        private_run(&h, &session, tab, before).await?;
        assert!(h.cdp.calls("Page.captureScreenshot").is_empty());
        document(&h, Some("after-error"));
    }
    h.shutdown().await;
    Ok(())
}
