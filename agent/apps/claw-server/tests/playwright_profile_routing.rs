//! End-to-end synthetic multi-profile routing and one-window-per-profile tests for Desktop
//! Playwright `run`. Uses an in-process synthetic CDP server on 127.0.0.1:0 with zero live
//! profiles, zero live browser access, and zero personal data.

#[path = "playwright/annotated_screenshot.rs"]
mod annotated_screenshot;
#[path = "support/desktop.rs"]
mod desktop;
#[path = "playwright/page_reads.rs"]
mod page_reads;
#[path = "playwright/saved.rs"]
mod saved;
#[path = "playwright/stored_output.rs"]
mod stored_output;

use desktop::*;
use serde_json::{Value, json};
use std::time::Duration;

#[tokio::test]
async fn default_profile_wins_over_focused_secondary_profile_and_display_name() -> anyhow::Result<()>
{
    // Original Default profile is renamed "Personal" on inactive window 10.
    // A secondary profile display-named "Default" is focused on window 20.
    let world = World::new(
        vec![
            profile("prof-default", "Personal", "Default", true),
            profile("prof-decoy", "Default", "Profile 2", true),
            profile("prof-ops", "Operations", "Profile 3", true),
        ],
        vec![
            normal_window(10, "prof-default", Some("Default"), false),
            normal_window(20, "prof-decoy", Some("Profile 2"), true),
            normal_window(30, "prof-ops", Some("Profile 3"), false),
        ],
        vec![
            tab(
                101,
                10,
                Some("prof-default"),
                Some("Default"),
                "https://default.synthetic.test/",
            ),
            tab(
                201,
                20,
                Some("prof-decoy"),
                Some("Profile 2"),
                "https://decoy.synthetic.test/",
            ),
            tab(
                301,
                30,
                Some("prof-ops"),
                Some("Profile 3"),
                "https://ops.synthetic.test/",
            ),
        ],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-default").await?;
    harness.cdp.clear_calls();

    let result = harness
        .run(
            &session,
            r#"
            const initialPages = context.pages().map(p => p.tabId);
            const task = await neo.createTask('default check');
            const opened = await task.newPage();
            const ctxPage = await context.newPage();
            const windows = (await neo.listWindows()).windows.map(w => w.windowId);
            const active = (await neo.activeTab()).tab?.tabId ?? null;
            const history = (await neo.recentHistory()).entries.map(e => e.url);
            return { initialPages, openedTab: opened.tabId, ctxTab: ctxPage.tabId, windows, active, history };
            "#,
        )
        .await?;
    assert_ne!(result["isError"], true, "{result}");
    let value = DesktopHarness::run_json(&result);
    assert_eq!(
        value["initialPages"],
        json!([101]),
        "context.pages() must expose only Default tabs, never focused secondary profiles"
    );
    assert_eq!(value["windows"], json!([10]));
    assert_eq!(value["active"], json!(101));
    assert_eq!(
        value["history"],
        json!(["https://default.synthetic.test/history"])
    );
    for key in ["openedTab", "ctxTab"] {
        let tab_id = value[key]
            .as_i64()
            .ok_or_else(|| anyhow::anyhow!("missing {key}: {value}"))?;
        let created = harness
            .cdp
            .tab(tab_id)
            .ok_or_else(|| anyhow::anyhow!("created tab {tab_id} missing"))?;
        assert_eq!(created.profile_id.as_deref(), Some("prof-default"));
        assert_eq!(created.window_id, 10);
    }
    assert!(
        harness.cdp.calls("Browser.createWindow").is_empty(),
        "must reuse Default's existing window without opening extra windows"
    );
    // Extra check: Default lazy `page` must open/resolve in Default, never focused secondary profile,
    // and targeting focused decoy window 20 directly from an unscoped Default run must refuse not_sent.
    let lazy_default = harness
        .run(
            &session,
            r#"
            await page.opener();
            let crossWinErr = null;
            try { await neo.openTabInWindow(20, 'https://blocked.synthetic.test/'); }
            catch (e) { crossWinErr = { delivery: e.delivery, message: e.message }; }
            return { tabId: page.tabId, crossWinErr };
            "#,
        )
        .await?;
    assert_ne!(lazy_default["isError"], true, "{lazy_default}");
    let lazy_default_val = DesktopHarness::run_json(&lazy_default);
    assert_eq!(
        lazy_default_val["crossWinErr"]["delivery"],
        json!("not_sent"),
        "{lazy_default}"
    );
    let lazy_tab = harness
        .cdp
        .tab(lazy_default_val["tabId"].as_i64().unwrap_or(0))
        .ok_or_else(|| anyhow::anyhow!("lazy_default tab missing: {lazy_default}"))?;
    assert_eq!(lazy_tab.profile_id.as_deref(), Some("prof-default"));
    assert_eq!(lazy_tab.window_id, 10);

    // Direct cross-profile tab handle check: select Work, capture its page tabId, switch back to
    // Default, and ensure the Default run cannot see or reuse the Work tab via lazy `page` or pages().
    let _ = harness
        .run(
            &session,
            "return await neo.selectProfile({ browserProfileId: 'prof-decoy' });",
        )
        .await?;
    let work_lazy = harness
        .run(
            &session,
            "await page.opener(); return { tabId: page.tabId, pages: context.pages().map(p => p.tabId) };",
        )
        .await?;
    assert_ne!(work_lazy["isError"], true, "{work_lazy}");
    let work_lazy_val = DesktopHarness::run_json(&work_lazy);
    let work_lazy_tab = harness
        .cdp
        .tab(work_lazy_val["tabId"].as_i64().unwrap_or(0))
        .ok_or_else(|| anyhow::anyhow!("work_lazy tab missing: {work_lazy}"))?;
    assert_eq!(
        work_lazy_tab.profile_id.as_deref(),
        Some("prof-decoy"),
        "switching to Work must not cling to the previous Default default_page"
    );
    assert_eq!(work_lazy_tab.window_id, 20);
    assert!(
        !work_lazy_val["pages"]
            .as_array()
            .unwrap_or(&Vec::new())
            .contains(&json!(101)),
        "Default tab 101 must not appear when Work is selected"
    );
    let _ = harness
        .run(&session, "return await neo.clearProfile();")
        .await?;
    let back_lazy = harness
        .run(
            &session,
            "await page.opener(); return { tabId: page.tabId };",
        )
        .await?;
    assert_ne!(back_lazy["isError"], true, "{back_lazy}");
    let back_lazy_tab = harness
        .cdp
        .tab(
            DesktopHarness::run_json(&back_lazy)["tabId"]
                .as_i64()
                .unwrap_or(0),
        )
        .ok_or_else(|| anyhow::anyhow!("back_lazy tab missing"))?;
    assert_eq!(
        back_lazy_tab.profile_id.as_deref(),
        Some("prof-default"),
        "clearing profile back to Default must not cling to the Work default_page"
    );
    assert_eq!(back_lazy_tab.window_id, 10);

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn unavailable_default_refuses_ordinary_work_without_touching_focused_profile_and_allows_recovery()
-> anyhow::Result<()> {
    // Default is deleted; Work (win 20) is focused and Operations (win 30) is open.
    let world = World::new(
        vec![
            profile("prof-work", "Work", "Profile 2", true),
            profile("prof-ops", "Operations", "Profile 3", true),
        ],
        vec![
            normal_window(20, "prof-work", Some("Profile 2"), true),
            normal_window(30, "prof-ops", Some("Profile 3"), false),
        ],
        vec![
            tab(
                201,
                20,
                Some("prof-work"),
                Some("Profile 2"),
                "https://work.synthetic.test/",
            ),
            tab(
                301,
                30,
                Some("prof-ops"),
                Some("Profile 3"),
                "https://ops.synthetic.test/",
            ),
        ],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-missing-default").await?;
    harness.cdp.clear_calls();

    let refused = harness
        .run(
            &session,
            r#"
            const pages = context.pages().map(p => p.tabId);
            let openErr = null;
            try { await context.newPage(); } catch (e) { openErr = { code: e.code, delivery: e.delivery, message: e.message }; }
            let activeErr = null;
            try { await neo.activeTab(); } catch (e) { activeErr = { code: e.code, delivery: e.delivery, message: e.message }; }
            const profiles = (await neo.listProfiles()).profiles.map(p => p.browserProfileId);
            return { pages, openErr, activeErr, profiles };
            "#,
        )
        .await?;
    assert_ne!(refused["isError"], true, "{refused}");
    let value = DesktopHarness::run_json(&refused);
    assert_eq!(value["pages"], json!([]));
    assert_eq!(value["openErr"]["delivery"], json!("not_sent"));
    assert!(
        value["openErr"]["message"]
            .as_str()
            .is_some_and(|msg| msg.contains("default_profile_unavailable")
                && !msg.contains("browser_target")),
        "unexpected openErr: {value}"
    );
    assert_eq!(value["activeErr"]["delivery"], json!("not_sent"));
    assert!(
        value["activeErr"]["message"]
            .as_str()
            .is_some_and(|msg| msg.contains("default_profile_unavailable")
                && !msg.contains("browser_target")),
        "unexpected activeErr: {value}"
    );
    assert_eq!(value["profiles"], json!(["prof-work", "prof-ops"]));
    assert!(
        harness.cdp.calls("Browser.createTab").is_empty(),
        "must send zero tab creations to focused Work when Default is unavailable"
    );
    assert!(harness.cdp.calls("Browser.createWindow").is_empty());

    // Explicit user-directed recovery via neo.selectProfile works on the next run.
    let selected = harness
        .run(
            &session,
            "return await neo.selectProfile({ browserProfileId: 'prof-work' });",
        )
        .await?;
    assert_ne!(selected["isError"], true, "{selected}");
    let next = harness
        .run(
            &session,
            "const p = await context.newPage(); return { tabId: p.tabId, pages: context.pages().map(x => x.tabId) };",
        )
        .await?;
    assert_ne!(next["isError"], true, "{next}");
    let tab_id = DesktopHarness::run_json(&next)["tabId"]
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("missing tabId: {next}"))?;
    let created = harness
        .cdp
        .tab(tab_id)
        .ok_or_else(|| anyhow::anyhow!("tab missing"))?;
    assert_eq!(created.profile_id.as_deref(), Some("prof-work"));
    assert_eq!(created.window_id, 20);
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn free_plan_sole_non_default_profile_runs_cleanly_and_blocks_profile_choice()
-> anyhow::Result<()> {
    let world = World::new(
        vec![profile("prof-only", "Work Only", "Profile 1", true)],
        vec![normal_window(20, "prof-only", Some("Profile 1"), true)],
        vec![tab(
            201,
            20,
            Some("prof-only"),
            Some("Profile 1"),
            "https://only.synthetic.test/",
        )],
    );
    let harness = DesktopHarness::start(world, false).await?;
    let session = harness.connect("test-free-sole").await?;
    harness.cdp.clear_calls();

    let result = harness
        .run(
            &session,
            r#"
            const p = await context.newPage();
            let listErr = null;
            try { await neo.listProfiles(); } catch (e) { listErr = { delivery: e.delivery, message: e.message }; }
            return { tabId: p.tabId, listErr };
            "#,
        )
        .await?;
    assert_ne!(result["isError"], true, "{result}");
    let text = result["content"]
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    assert!(
        !text.contains("default_profile_unavailable") && !text.contains("browser_target"),
        "Free-plan sole non-Default profile must not emit spurious before_run error notes: {text}"
    );
    let value = DesktopHarness::run_json(&result);
    assert_eq!(value["listErr"]["delivery"], json!("not_sent"), "{result}");
    assert!(
        value["listErr"]["message"]
            .as_str()
            .is_some_and(|msg| msg.contains("plan_feature_unavailable")),
        "{result}"
    );
    assert!(harness.cdp.calls("Browser.createWindow").is_empty());
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn otr_focused_window_stays_isolated_even_with_legacy_default_label() -> anyhow::Result<()> {
    // Only an OTR window carries legacy browserContextId="Default" (no browserProfileId or
    // liveBrowserContextId); Default itself has 0 normal windows.
    let world = World::new(
        vec![profile("prof-default", "Personal", "Default", true)],
        vec![otr_window(98, Some("Default"), true)],
        vec![tab(
            901,
            98,
            None,
            Some("Default"),
            "https://private.synthetic.test/",
        )],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-otr").await?;
    harness.cdp.clear_calls();

    let result = harness
        .run(
            &session,
            r#"
            const pages = context.pages().map(p => p.tabId);
            const windows = (await neo.listWindows()).windows.map(w => w.windowId);
            let selectErr = null;
            try { await neo.selectProfile({ windowId: 98, strict: true }); }
            catch (e) { selectErr = { delivery: e.delivery, message: e.message }; }
            const p = await context.newPage();
            return { pages, windows, selectErr, openedTab: p.tabId };
            "#,
        )
        .await?;
    assert_ne!(result["isError"], true, "{result}");
    let value = DesktopHarness::run_json(&result);
    assert_eq!(
        value["pages"],
        json!([]),
        "OTR tab must never leak into context.pages()"
    );
    assert_eq!(
        value["windows"],
        json!([]),
        "OTR window must never appear in neo.listWindows()"
    );
    assert_eq!(value["selectErr"]["delivery"], json!("not_sent"));
    assert!(
        value["selectErr"]["message"]
            .as_str()
            .is_some_and(|msg| msg.contains("window_ineligible")),
        "selecting an OTR window must fail window_ineligible: {value}"
    );
    let tab_id = value["openedTab"]
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("missing openedTab"))?;
    let created = harness
        .cdp
        .tab(tab_id)
        .ok_or_else(|| anyhow::anyhow!("tab missing"))?;
    assert_ne!(
        created.window_id, 98,
        "agent tab must never open inside OTR window 98"
    );
    assert_eq!(created.profile_id.as_deref(), Some("prof-default"));
    assert_eq!(harness.cdp.calls("Browser.createWindow").len(), 1);
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn one_window_per_profile_across_modern_metadata_user_windows_concurrent_runs_and_stale_recovery()
-> anyhow::Result<()> {
    // 1) Modern WindowInfo omits optional legacy browserContextId; 2 existing Default user windows;
    //    Work is focused. Repeated & concurrent runs must create 0 windows and preserve user windows.
    let mut world = World::new(
        vec![
            profile("prof-default", "Personal", "Default", true),
            profile("prof-work", "Work", "Profile 2", true),
        ],
        vec![
            normal_window(10, "prof-default", None, false),
            normal_window(11, "prof-default", None, false),
            normal_window(20, "prof-work", None, true),
        ],
        vec![
            tab(
                101,
                10,
                Some("prof-default"),
                None,
                "https://default10.synthetic.test/",
            ),
            tab(
                111,
                11,
                Some("prof-default"),
                None,
                "https://default11.synthetic.test/",
            ),
            tab(
                201,
                20,
                Some("prof-work"),
                None,
                "https://work.synthetic.test/",
            ),
        ],
    );
    world.omit_legacy_directory_on_create = true;
    let harness = DesktopHarness::start(world, true).await?;
    let s1 = harness.connect("test-one-win-1").await?;
    let s2 = harness.connect("test-one-win-2").await?;
    harness.cdp.clear_calls();

    // Extra arg on neo.openWindow must be rejected instead of silently opening a window.
    let bad_open = harness
        .run(
            &s1,
            "try { await neo.openWindow({ browserProfileId: 'prof-work' }); return 'ok'; } catch (e) { return { delivery: e.delivery, message: e.message }; }",
        )
        .await?;
    assert_eq!(
        DesktopHarness::run_json(&bad_open)["delivery"],
        json!("not_sent"),
        "{bad_open}"
    );
    assert!(harness.cdp.calls("Browser.createWindow").is_empty());

    let (r1, r2) = tokio::join!(
        harness.run(&s1, "return (await context.newPage()).tabId;"),
        harness.run(&s2, "return (await context.newPage()).tabId;"),
    );
    let r1 = r1?;
    let r2 = r2?;
    assert_ne!(r1["isError"], true, "{r1}");
    assert_ne!(r2["isError"], true, "{r2}");
    let t1 = harness
        .cdp
        .tab(DesktopHarness::run_json(&r1).as_i64().unwrap_or(0))
        .ok_or_else(|| anyhow::anyhow!("t1 missing: {r1}"))?;
    let t2 = harness
        .cdp
        .tab(DesktopHarness::run_json(&r2).as_i64().unwrap_or(0))
        .ok_or_else(|| anyhow::anyhow!("t2 missing: {r2}"))?;
    assert_eq!(t1.profile_id.as_deref(), Some("prof-default"));
    assert_eq!(t2.profile_id.as_deref(), Some("prof-default"));
    assert_eq!(
        t1.window_id, t2.window_id,
        "both runs must reuse one Default window"
    );
    assert_eq!(harness.cdp.calls("Browser.createWindow").len(), 0);
    // Both user windows (10 and 11) must still exist untouched.
    let default_windows: Vec<i64> = harness
        .cdp
        .windows()
        .into_iter()
        .filter(|window| window.profile_id.as_deref() == Some("prof-default"))
        .map(|window| window.id)
        .collect();
    assert_eq!(default_windows, vec![10, 11]);

    // 2) Close both Default windows -> 2 concurrent runs must open AT MOST 1 inactive Default window.
    harness.cdp.close_window(10);
    harness.cdp.close_window(11);
    harness.cdp.clear_calls();

    let (c1, c2) = tokio::join!(
        harness.run(&s1, "return (await context.newPage()).tabId;"),
        harness.run(&s2, "return (await context.newPage()).tabId;"),
    );
    let c1 = c1?;
    let c2 = c2?;
    assert_ne!(c1["isError"], true, "{c1}");
    assert_ne!(c2["isError"], true, "{c2}");
    let ct1 = harness
        .cdp
        .tab(DesktopHarness::run_json(&c1).as_i64().unwrap_or(0))
        .ok_or_else(|| anyhow::anyhow!("ct1 missing: {c1}"))?;
    let ct2 = harness
        .cdp
        .tab(DesktopHarness::run_json(&c2).as_i64().unwrap_or(0))
        .ok_or_else(|| anyhow::anyhow!("ct2 missing: {c2}"))?;
    assert_eq!(ct1.profile_id.as_deref(), Some("prof-default"));
    assert_eq!(ct2.profile_id.as_deref(), Some("prof-default"));
    assert_eq!(ct1.window_id, ct2.window_id);
    assert_ne!(ct1.window_id, 20, "must never fall back to focused Work");
    let created_windows = harness.cdp.calls("Browser.createWindow");
    assert_eq!(
        created_windows.len(),
        1,
        "concurrent windowless runs must open at most one Default window"
    );
    assert_eq!(
        created_windows[0].params["browserContextId"],
        json!("ctx-prof-default")
    );
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn explicit_profile_load_lazy_window_strict_pin_and_clear_round_trip() -> anyhow::Result<()> {
    let world = World::new(
        vec![
            profile("prof-default", "Personal", "Default", true),
            profile("prof-work", "Work", "Profile 2", false),
            profile("prof-dup-a", "Shared", "Profile 3", true),
            profile("prof-dup-b", "Shared", "Profile 4", true),
        ],
        vec![normal_window(10, "prof-default", Some("Default"), true)],
        vec![tab(
            101,
            10,
            Some("prof-default"),
            Some("Default"),
            "https://default.synthetic.test/",
        )],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-explicit").await?;
    harness.cdp.clear_calls();

    // Ambiguous display name fails without guessing.
    let ambig = harness
        .run(
            &session,
            "try { await neo.selectProfile({ name: 'Shared' }); return 'ok'; } catch (e) { return { delivery: e.delivery, message: e.message }; }",
        )
        .await?;
    let ambig_val = DesktopHarness::run_json(&ambig);
    assert_eq!(ambig_val["delivery"], json!("not_sent"), "{ambig}");
    assert!(
        ambig_val["message"]
            .as_str()
            .is_some_and(|msg| msg.contains("profile_ambiguous")),
        "{ambig}"
    );

    // Select unloaded Work profile -> next run refuses profile_not_loaded without touching Default.
    let sel = harness
        .run(
            &session,
            "return await neo.selectProfile({ name: 'Work' });",
        )
        .await?;
    assert_ne!(sel["isError"], true, "{sel}");
    assert_eq!(
        DesktopHarness::run_json(&sel)["binding"]["revision"],
        json!(1),
        "{sel}"
    );
    let unloaded = harness
        .run(
            &session,
            "try { await context.newPage(); return 'ok'; } catch (e) { return { delivery: e.delivery, message: e.message }; }",
        )
        .await?;
    let unloaded_val = DesktopHarness::run_json(&unloaded);
    assert_eq!(unloaded_val["delivery"], json!("not_sent"), "{unloaded}");
    assert!(
        unloaded_val["message"]
            .as_str()
            .is_some_and(|msg| msg.contains("profile_not_loaded")),
        "{unloaded}"
    );
    assert!(harness.cdp.calls("Browser.createTab").is_empty());

    // Load Work -> next run lazily creates ONE inactive normal Work window and opens the tab there.
    let loaded = harness
        .run(&session, "return await neo.loadProfile('prof-work');")
        .await?;
    assert_ne!(loaded["isError"], true, "{loaded}");
    harness.cdp.clear_calls();
    let in_work = harness
        .run(
            &session,
            "const a = await context.newPage(); const b = await context.newPage(); return [a.tabId, b.tabId];",
        )
        .await?;
    assert_ne!(in_work["isError"], true, "{in_work}");
    let work_tabs_val = DesktopHarness::run_json(&in_work);
    let work_tabs = work_tabs_val
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing work tabs: {in_work}"))?;
    let wa = harness
        .cdp
        .tab(work_tabs[0].as_i64().unwrap_or(0))
        .ok_or_else(|| anyhow::anyhow!("wa missing"))?;
    let wb = harness
        .cdp
        .tab(work_tabs[1].as_i64().unwrap_or(0))
        .ok_or_else(|| anyhow::anyhow!("wb missing"))?;
    assert_eq!(wa.profile_id.as_deref(), Some("prof-work"));
    assert_eq!(wb.profile_id.as_deref(), Some("prof-work"));
    assert_eq!(wa.window_id, wb.window_id);
    assert_ne!(wa.window_id, 10);
    assert_eq!(harness.cdp.calls("Browser.createWindow").len(), 1);

    // Pin that Work window -> neo.openWindow refuses pinned_window_restricts; closing it fails pinned_window_closed.
    let pin = harness
        .run(
            &session,
            &format!(
                "return await neo.selectProfile({{ windowId: {}, strict: true }});",
                wa.window_id
            ),
        )
        .await?;
    assert_ne!(pin["isError"], true, "{pin}");
    let pinned_open = harness
        .run(
            &session,
            "try { await neo.openWindow(); return 'ok'; } catch (e) { return { delivery: e.delivery, message: e.message }; }",
        )
        .await?;
    let pinned_open_val = DesktopHarness::run_json(&pinned_open);
    assert_eq!(
        pinned_open_val["delivery"],
        json!("not_sent"),
        "{pinned_open}"
    );
    assert!(
        pinned_open_val["message"]
            .as_str()
            .is_some_and(|msg| msg.contains("pinned_window_restricts")),
        "{pinned_open}"
    );
    harness.cdp.close_window(wa.window_id);
    let closed_pin = harness
        .run(
            &session,
            "try { await context.newPage(); return 'ok'; } catch (e) { return { delivery: e.delivery, message: e.message }; }",
        )
        .await?;
    let closed_pin_val = DesktopHarness::run_json(&closed_pin);
    assert_eq!(
        closed_pin_val["delivery"],
        json!("not_sent"),
        "{closed_pin}"
    );
    assert!(
        closed_pin_val["message"]
            .as_str()
            .is_some_and(|msg| msg.contains("pinned_window_closed")),
        "{closed_pin}"
    );

    // Clear window pin while keeping Work, then clearProfile to return to Default.
    let cleared_win = harness
        .run(
            &session,
            "return await neo.selectProfile({ windowId: null });",
        )
        .await?;
    assert_ne!(cleared_win["isError"], true, "{cleared_win}");
    let profile_info = harness
        .run(&session, "return await neo.getProfile();")
        .await?;
    let profile_info_val = DesktopHarness::run_json(&profile_info);
    assert_eq!(profile_info_val["bound"], json!(true), "{profile_info}");
    assert!(
        profile_info_val["binding"]["window"].is_null(),
        "{profile_info}"
    );
    assert_eq!(
        profile_info_val["binding"]["revision"],
        json!(3),
        "{profile_info}"
    );

    let cleared = harness
        .run(&session, "return await neo.clearProfile();")
        .await?;
    assert_ne!(cleared["isError"], true, "{cleared}");
    let back_default = harness
        .run(
            &session,
            "const p = await context.newPage(); return p.tabId;",
        )
        .await?;
    assert_ne!(back_default["isError"], true, "{back_default}");
    let def_tab = harness
        .cdp
        .tab(
            DesktopHarness::run_json(&back_default)
                .as_i64()
                .unwrap_or(0),
        )
        .ok_or_else(|| anyhow::anyhow!("def_tab missing: {back_default}"))?;
    assert_eq!(def_tab.profile_id.as_deref(), Some("prof-default"));
    assert_eq!(def_tab.window_id, 10);

    // Working window (strict: false) steers new tabs to that window without restricting openWindow,
    // and falls back on the next run if that window closes.
    let opened_extra = harness
        .run(&session, "return (await neo.openWindow()).window.windowId;")
        .await?;
    assert_ne!(opened_extra["isError"], true, "{opened_extra}");
    let extra_win = DesktopHarness::run_json(&opened_extra)
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("missing extra windowId: {opened_extra}"))?;
    let working = harness
        .run(
            &session,
            &format!("return await neo.selectProfile({{ windowId: {extra_win}, strict: false }});"),
        )
        .await?;
    assert_ne!(working["isError"], true, "{working}");
    let in_working = harness
        .run(&session, "return (await context.newPage()).tabId;")
        .await?;
    assert_ne!(in_working["isError"], true, "{in_working}");
    let working_tab = harness
        .cdp
        .tab(DesktopHarness::run_json(&in_working).as_i64().unwrap_or(0))
        .ok_or_else(|| anyhow::anyhow!("working_tab missing: {in_working}"))?;
    assert_eq!(working_tab.window_id, extra_win);
    harness.cdp.close_window(extra_win);
    let fallback = harness
        .run(&session, "return (await context.newPage()).tabId;")
        .await?;
    assert_ne!(fallback["isError"], true, "{fallback}");
    let fallback_tab = harness
        .cdp
        .tab(DesktopHarness::run_json(&fallback).as_i64().unwrap_or(0))
        .ok_or_else(|| anyhow::anyhow!("fallback_tab missing: {fallback}"))?;
    assert_eq!(fallback_tab.window_id, 10);

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn free_plan_multiple_non_default_profiles_and_downgraded_binding_refuse_cleanly()
-> anyhow::Result<()> {
    // 1) Free plan with 2 non-Default profiles (no Default) must fail default_profile_unavailable.
    let world = World::new(
        vec![
            profile("prof-work", "Work", "Profile 2", true),
            profile("prof-ops", "Operations", "Profile 3", true),
        ],
        vec![
            normal_window(20, "prof-work", Some("Profile 2"), true),
            normal_window(30, "prof-ops", Some("Profile 3"), false),
        ],
        vec![
            tab(
                201,
                20,
                Some("prof-work"),
                Some("Profile 2"),
                "https://work.synthetic.test/",
            ),
            tab(
                301,
                30,
                Some("prof-ops"),
                Some("Profile 3"),
                "https://ops.synthetic.test/",
            ),
        ],
    );
    let harness = DesktopHarness::start(world, false).await?;
    let session = harness.connect("test-free-two").await?;
    harness.cdp.clear_calls();
    let refused = harness
        .run(
            &session,
            "try { await context.newPage(); return 'ok'; } catch (e) { return { delivery: e.delivery, message: e.message }; }",
        )
        .await?;
    let refused_val = DesktopHarness::run_json(&refused);
    assert_eq!(refused_val["delivery"], json!("not_sent"), "{refused}");
    assert!(
        refused_val["message"]
            .as_str()
            .is_some_and(|msg| msg.contains("default_profile_unavailable")),
        "{refused}"
    );
    assert!(harness.cdp.calls("Browser.createTab").is_empty());

    // 2) Ultrafast selects Work, then plan downgrades to Free -> Work refuses plan_feature_unavailable,
    //    while clearProfile stays available or Default works once cleared.
    harness.state.ultrafast.set(true);
    let selected = harness
        .run(
            &session,
            "return await neo.selectProfile({ browserProfileId: 'prof-work' });",
        )
        .await?;
    assert_ne!(selected["isError"], true, "{selected}");
    harness.state.ultrafast.set(false);
    harness.cdp.clear_calls();
    let downgraded = harness
        .run(
            &session,
            "try { await context.newPage(); return 'ok'; } catch (e) { return { delivery: e.delivery, message: e.message }; }",
        )
        .await?;
    let downgraded_val = DesktopHarness::run_json(&downgraded);
    assert_eq!(
        downgraded_val["delivery"],
        json!("not_sent"),
        "{downgraded}"
    );
    assert!(
        downgraded_val["message"]
            .as_str()
            .is_some_and(|msg| msg.contains("plan_feature_unavailable")),
        "{downgraded}"
    );
    assert!(harness.cdp.calls("Browser.createTab").is_empty());

    // Clearing the stale non-Default binding remains allowed even after downgrading to Free.
    let cleared = harness
        .run(&session, "return await neo.clearProfile();")
        .await?;
    assert_ne!(cleared["isError"], true, "{cleared}");
    assert_eq!(
        DesktopHarness::run_json(&cleared)["bound"],
        json!(false),
        "{cleared}"
    );

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn scoped_task_reply_metadata_omits_foreign_tabs_and_inventory_error_fails_closed()
-> anyhow::Result<()> {
    let world = World::new(
        vec![
            profile("prof-default", "Personal", "Default", true),
            profile("prof-work", "Work", "Profile 2", true),
        ],
        vec![
            normal_window(10, "prof-default", Some("Default"), false),
            normal_window(20, "prof-work", Some("Profile 2"), true),
        ],
        vec![
            tab(
                101,
                10,
                Some("prof-default"),
                Some("Default"),
                "https://personal.synthetic.test/",
            ),
            tab(
                201,
                20,
                Some("prof-work"),
                Some("Profile 2"),
                "https://work.synthetic.test/",
            ),
        ],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-scoped-task-meta").await?;

    let _ = harness
        .run(
            &session,
            "return await neo.selectProfile({ name: 'Work' });",
        )
        .await?;
    let created = harness
        .run(
            &session,
            "const t = await neo.createTask('Work task'); const p = await t.newPage(); return { id: t.id, tab: p.tabId };",
        )
        .await?;
    assert_ne!(created["isError"], true, "{created}");
    let created_val = DesktopHarness::run_json(&created);
    let work_task_id = created_val["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing task id: {created}"))?
        .to_owned();
    let work_tab_id = created_val["tab"]
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("missing tab id: {created}"))?;
    harness
        .cdp
        .set_tab_url(work_tab_id, "https://work.synthetic.test/work-only-secret");

    // Clear back to Default and fetch the Work task: neither script result nor _meta task notes
    // may expose the Work tab ID or its URL.
    let _ = harness
        .run(&session, "return await neo.clearProfile();")
        .await?;
    let lookup = harness
        .run(
            &session,
            &format!(
                "const t = await neo.task({work_task_id:?}); return {{ task: t.pages().map(p => p.tabId), context: context.pages().map(p => p.tabId) }};"
            ),
        )
        .await?;
    assert_ne!(lookup["isError"], true, "{lookup}");
    let lookup_val = DesktopHarness::run_json(&lookup);
    assert_eq!(lookup_val["task"], json!([]));
    let serialized = serde_json::to_string(&lookup)?;
    assert!(
        !serialized.contains("work-only-secret"),
        "Work URL leaked into Default run reply: {serialized}"
    );
    let task_notes = lookup["_meta"]["com.browseros.neo/run"]["tasks"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        !task_notes.iter().any(|note| {
            note["tabs"]
                .as_array()
                .is_some_and(|tabs| tabs.iter().any(|tab| tab["tabId"] == json!(work_tab_id)))
        }),
        "Work tab ID leaked into Default _meta task notes: {lookup}"
    );

    // A failed inventory when resolving a task's default page must fail closed rather than
    // treating the task as empty and opening an extra tab.
    let def_task = harness
        .run(
            &session,
            "const t = await neo.createTask('Default task'); const p = await t.newPage(); return { id: t.id, tab: p.tabId };",
        )
        .await?;
    assert_ne!(def_task["isError"], true, "{def_task}");
    harness.cdp.clear_calls();
    harness.cdp.set_fail_next_get_tabs(true);
    let failed_inventory = harness.run(&session, "return await page.title();").await?;
    harness.cdp.set_fail_next_get_tabs(false);
    assert_eq!(
        failed_inventory["isError"], true,
        "inventory error must fail closed instead of opening a new tab: {failed_inventory}"
    );
    assert!(
        harness.cdp.calls("Browser.createTab").is_empty(),
        "failed inventory must not trigger an extra Browser.createTab"
    );

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn same_run_get_profile_reports_active_target_and_distinguishes_next_run_selection()
-> anyhow::Result<()> {
    let world = World::new(
        vec![
            profile("prof-default", "Personal", "Default", true),
            profile("prof-work", "Work", "Profile 2", true),
        ],
        vec![
            normal_window(10, "prof-default", Some("Default"), false),
            normal_window(20, "prof-work", Some("Profile 2"), true),
        ],
        vec![
            tab(
                101,
                10,
                Some("prof-default"),
                Some("Default"),
                "https://personal.synthetic.test/",
            ),
            tab(
                201,
                20,
                Some("prof-work"),
                Some("Profile 2"),
                "https://work.synthetic.test/",
            ),
        ],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-active-target").await?;

    // 1) In Default, selecting Work takes effect on the next run; getProfile() in this run must
    //    keep reporting Default as active while showing Work under nextRun.
    let same_run_select = harness
        .run(
            &session,
            r#"
            await neo.selectProfile({ name: 'Work' });
            const target = await neo.getProfile();
            const p = await context.newPage();
            return { target, tabId: p.tabId };
            "#,
        )
        .await?;
    assert_ne!(same_run_select["isError"], true, "{same_run_select}");
    let val = DesktopHarness::run_json(&same_run_select);
    assert_eq!(val["target"]["bound"], json!(false), "{val}");
    assert_eq!(
        val["target"]["default"]["status"]["profile"]["browserProfileId"],
        json!("prof-default"),
        "{val}"
    );
    assert!(val["target"]["binding"].is_null(), "{val}");
    assert_eq!(val["target"]["nextRun"]["bound"], json!(true), "{val}");
    assert_eq!(
        val["target"]["nextRun"]["binding"]["browserProfileId"],
        json!("prof-work"),
        "{val}"
    );
    let tab1 = harness
        .cdp
        .tab(val["tabId"].as_i64().unwrap_or(0))
        .ok_or_else(|| anyhow::anyhow!("tab1 missing"))?;
    assert_eq!(tab1.window_id, 10);

    // 2) Next run runs in Work; clearing in this run keeps reporting Work as active and labels
    //    Default under nextRun.
    let same_run_clear = harness
        .run(
            &session,
            r#"
            await neo.clearProfile();
            const target = await neo.getProfile();
            const p = await context.newPage();
            return { target, tabId: p.tabId };
            "#,
        )
        .await?;
    assert_ne!(same_run_clear["isError"], true, "{same_run_clear}");
    let val2 = DesktopHarness::run_json(&same_run_clear);
    assert_eq!(val2["target"]["bound"], json!(true), "{val2}");
    assert_eq!(
        val2["target"]["binding"]["browserProfileId"],
        json!("prof-work"),
        "{val2}"
    );
    assert_eq!(val2["target"]["nextRun"]["bound"], json!(false), "{val2}");
    assert_eq!(
        val2["target"]["nextRun"]["directory"],
        json!("Default"),
        "{val2}"
    );
    let tab2 = harness
        .cdp
        .tab(val2["tabId"].as_i64().unwrap_or(0))
        .ok_or_else(|| anyhow::anyhow!("tab2 missing"))?;
    assert_eq!(tab2.window_id, 20);

    // 3) Third run is back in Default with no pending nextRun difference.
    let settled = harness
        .run(&session, "return await neo.getProfile();")
        .await?;
    assert_ne!(settled["isError"], true, "{settled}");
    let val3 = DesktopHarness::run_json(&settled);
    assert_eq!(val3["bound"], json!(false), "{val3}");
    assert_eq!(
        val3["default"]["status"]["profile"]["browserProfileId"],
        json!("prof-default"),
        "{val3}"
    );
    assert!(val3.get("nextRun").is_none(), "{val3}");

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn window_reuse_stays_stable_across_focus_changes_and_honors_explicit_precedence()
-> anyhow::Result<()> {
    let world = World::new(
        vec![
            profile("prof-default", "Personal", "Default", true),
            profile("prof-work", "Work", "Profile 2", true),
        ],
        vec![
            normal_window(10, "prof-default", Some("Default"), true),
            normal_window(11, "prof-default", Some("Default"), false),
            normal_window(20, "prof-work", Some("Profile 2"), false),
        ],
        vec![
            tab(
                101,
                10,
                Some("prof-default"),
                Some("Default"),
                "https://d10.synthetic.test/",
            ),
            tab(
                111,
                11,
                Some("prof-default"),
                Some("Default"),
                "https://d11.synthetic.test/",
            ),
            tab(
                201,
                20,
                Some("prof-work"),
                Some("Profile 2"),
                "https://work.synthetic.test/",
            ),
        ],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-focus-stability").await?;
    harness.cdp.clear_calls();

    let mut placements = Vec::new();
    for focused in [10_i64, 11, 20, 10] {
        harness.cdp.set_focus(focused);
        let res = harness
            .run(&session, "return (await context.newPage()).tabId;")
            .await?;
        assert_ne!(res["isError"], true, "{res}");
        let tab_id = DesktopHarness::run_json(&res).as_i64().unwrap_or(0);
        let created = harness
            .cdp
            .tab(tab_id)
            .ok_or_else(|| anyhow::anyhow!("missing tab {tab_id}"))?;
        placements.push(created.window_id);
    }
    assert_eq!(
        placements,
        vec![10, 10, 10, 10],
        "ordinary Default tabs must stay in one retained window across focus changes"
    );
    assert!(harness.cdp.calls("Browser.createWindow").is_empty());

    // Explicit Working window selection takes precedence over retained window 10.
    let _ = harness
        .run(
            &session,
            "return await neo.selectProfile({ windowId: 11, strict: false });",
        )
        .await?;
    let explicit = harness
        .run(&session, "return (await context.newPage()).tabId;")
        .await?;
    assert_ne!(explicit["isError"], true, "{explicit}");
    let explicit_tab = harness
        .cdp
        .tab(DesktopHarness::run_json(&explicit).as_i64().unwrap_or(0))
        .ok_or_else(|| anyhow::anyhow!("missing explicit tab"))?;
    assert_eq!(explicit_tab.window_id, 11);

    // Clearing returns to retained ordinary Default window 10.
    let _ = harness
        .run(&session, "return await neo.clearProfile();")
        .await?;
    harness.cdp.set_focus(11);
    let back = harness
        .run(&session, "return (await context.newPage()).tabId;")
        .await?;
    assert_ne!(back["isError"], true, "{back}");
    let back_tab = harness
        .cdp
        .tab(DesktopHarness::run_json(&back).as_i64().unwrap_or(0))
        .ok_or_else(|| anyhow::anyhow!("missing back tab"))?;
    assert_eq!(back_tab.window_id, 10);

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn run_deadline_bounds_profile_capture_and_cancels_before_writes() -> anyhow::Result<()> {
    let world = World::new(
        vec![
            profile("prof-default", "Personal", "Default", true),
            profile("prof-work", "Work", "Profile 2", true),
        ],
        vec![
            normal_window(10, "prof-default", Some("Default"), false),
            normal_window(20, "prof-work", Some("Profile 2"), true),
        ],
        vec![
            tab(
                101,
                10,
                Some("prof-default"),
                Some("Default"),
                "https://personal.synthetic.test/",
            ),
            tab(
                201,
                20,
                Some("prof-work"),
                Some("Profile 2"),
                "https://work.synthetic.test/",
            ),
        ],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-budget-capture").await?;

    // Control without delay succeeds and writes one Default tab.
    harness.cdp.clear_calls();
    let control = harness
        .run_with_timeout(&session, "return (await context.newPage()).tabId;", 2_000)
        .await?;
    assert_ne!(control["isError"], true, "{control}");
    assert_eq!(harness.cdp.calls("Browser.createTab").len(), 1);

    // Delay the first Browser.getProfiles read past the 300 ms run budget. The run must time out
    // before writing any tab.
    harness.cdp.clear_calls();
    harness
        .cdp
        .set_delay_next_get_profiles(Some(Duration::from_millis(800)));
    let timed_out = harness
        .run_with_timeout(&session, "return (await context.newPage()).tabId;", 300)
        .await?;
    assert_eq!(
        timed_out["isError"], true,
        "delayed profile capture past run budget must time out: {timed_out}"
    );
    // Wait past the delayed response to confirm no late write escaped after timeout.
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(
        harness.cdp.calls("Browser.createTab").is_empty(),
        "timed-out capture must never issue Browser.createTab: {:?}",
        harness
            .cdp
            .calls("Browser.createTab")
            .iter()
            .map(|c| &c.params)
            .collect::<Vec<_>>()
    );

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn combined_scoped_page_close_matrix_default_and_explicit_one_and_two_pages()
-> anyhow::Result<()> {
    // 1) Two-page close in implicit Default and explicit Work uses exact Target.closeTarget with
    //    zero Browser.closeTab and zero unnecessary survivor opens.
    let world = World::new(
        vec![
            profile("prof-default", "Personal", "Default", true),
            profile("prof-work", "Work", "Profile 2", true),
        ],
        vec![
            normal_window(10, "prof-default", Some("Default"), false),
            normal_window(20, "prof-work", Some("Profile 2"), true),
        ],
        vec![
            tab(
                101,
                10,
                Some("prof-default"),
                Some("Default"),
                "https://d1.synthetic.test/",
            ),
            tab(
                201,
                20,
                Some("prof-work"),
                Some("Profile 2"),
                "https://w1.synthetic.test/",
            ),
        ],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-close-matrix-2p").await?;

    // Implicit Default (2 pages: 101 + newly opened tab)
    harness.cdp.clear_calls();
    let def_two = harness
        .run(
            &session,
            "const p = await context.newPage(); const id = p.tabId; await p.close(); return id;",
        )
        .await?;
    assert_ne!(def_two["isError"], true, "{def_two}");
    let closed_def_id = DesktopHarness::run_json(&def_two).as_i64().unwrap_or(0);
    assert!(harness.cdp.tab(closed_def_id).is_none());
    assert_eq!(harness.cdp.calls("Target.closeTarget").len(), 1);
    assert!(harness.cdp.calls("Browser.closeTab").is_empty());

    // Explicit Work (2 pages: 201 + newly opened tab)
    let _ = harness
        .run(
            &session,
            "return await neo.selectProfile({ name: 'Work' });",
        )
        .await?;
    harness.cdp.clear_calls();
    let work_two = harness
        .run(
            &session,
            "const p = await context.newPage(); const id = p.tabId; await p.close(); return id;",
        )
        .await?;
    assert_ne!(work_two["isError"], true, "{work_two}");
    let closed_work_id = DesktopHarness::run_json(&work_two).as_i64().unwrap_or(0);
    assert!(harness.cdp.tab(closed_work_id).is_none());
    assert_eq!(harness.cdp.calls("Target.closeTarget").len(), 1);
    assert!(harness.cdp.calls("Browser.closeTab").is_empty());

    // Implicit Default 1 page (101) while Work window 20 survives privately -> closes 101 directly
    // via Target.closeTarget with zero survivor newtab opened.
    let _ = harness
        .run(&session, "return await neo.clearProfile();")
        .await?;
    harness.cdp.clear_calls();
    let def_one_with_work = harness
        .run(
            &session,
            "const p = context.pages().find(x => x.tabId === 101); await p.close(); return true;",
        )
        .await?;
    assert_ne!(def_one_with_work["isError"], true, "{def_one_with_work}");
    assert!(harness.cdp.tab(101).is_none());
    assert_eq!(harness.cdp.calls("Target.closeTarget").len(), 1);
    assert!(harness.cdp.calls("Browser.createTab").is_empty());

    // Explicit Work 1 page (201) is now the sole tab in the entire browser -> opens one
    // chrome://newtab/ survivor in Work window 20 FIRST, then closes 201 via Target.closeTarget.
    let _ = harness
        .run(
            &session,
            "return await neo.selectProfile({ name: 'Work' });",
        )
        .await?;
    harness.cdp.clear_calls();
    let work_sole = harness
        .run(
            &session,
            "const p = context.pages().find(x => x.tabId === 201); await p.close(); return true;",
        )
        .await?;
    assert_ne!(work_sole["isError"], true, "{work_sole}");
    assert!(harness.cdp.tab(201).is_none());
    assert_eq!(harness.cdp.calls("Target.closeTarget").len(), 1);
    let created = harness.cdp.calls("Browser.createTab");
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].params["windowId"], json!(20));
    assert_eq!(created[0].params["url"], json!("chrome://newtab/"));
    assert_eq!(harness.cdp.tabs().len(), 1);
    assert_eq!(harness.cdp.tabs()[0].window_id, 20);
    harness.shutdown().await;

    // 2) Implicit Default 1 page as the sole browser-wide tab -> opens one chrome://newtab/
    //    survivor in Default window 10 before Target.closeTarget.
    let solo_default = World::new(
        vec![profile("prof-default", "Personal", "Default", true)],
        vec![normal_window(10, "prof-default", Some("Default"), true)],
        vec![tab(
            101,
            10,
            Some("prof-default"),
            Some("Default"),
            "https://solo-default.synthetic.test/",
        )],
    );
    let harness = DesktopHarness::start(solo_default, true).await?;
    let session = harness.connect("test-close-matrix-1p-default").await?;
    harness.cdp.clear_calls();
    let def_sole = harness
        .run(
            &session,
            "const p = context.pages().find(x => x.tabId === 101); await p.close(); return true;",
        )
        .await?;
    assert_ne!(def_sole["isError"], true, "{def_sole}");
    assert!(harness.cdp.tab(101).is_none());
    assert_eq!(harness.cdp.calls("Target.closeTarget").len(), 1);
    let created = harness.cdp.calls("Browser.createTab");
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].params["windowId"], json!(10));
    assert_eq!(created[0].params["url"], json!("chrome://newtab/"));
    assert_eq!(harness.cdp.tabs().len(), 1);
    assert_eq!(harness.cdp.tabs()[0].window_id, 10);

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn combined_bulk_close_scoped_auth_and_private_survivor_across_profile_and_strict_pin()
-> anyhow::Result<()> {
    // 1) Survivor in another profile: Work has normal window 20 (group G20), Default starts
    //    windowless so the agent opens and owns Default's sole normal window. Default cannot close
    //    Work's window/group, yet closing Default's own group/window succeeds using Work as a
    //    private browser-wide survivor without leaking Work metadata.
    let mut tab201 = tab(
        201,
        20,
        Some("prof-work"),
        Some("Profile 2"),
        "https://work-secret.synthetic.test/",
    );
    tab201.group_id = Some("G20".to_owned());
    let mut world = World::new(
        vec![
            profile("prof-default", "Personal", "Default", true),
            profile("prof-work", "Work", "Profile 2", true),
        ],
        vec![normal_window(20, "prof-work", Some("Profile 2"), true)],
        vec![tab201],
    );
    world.groups = vec![SyntheticGroup {
        group_id: "G20".to_owned(),
        window_id: 20,
        title: "Work Group".to_owned(),
    }];
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-bulk-cross-profile").await?;

    // Open Default's sole window (owned by this session) and group its tab.
    let opened = harness
        .run(
            &session,
            "const w = (await neo.openWindow()).window; return { windowId: w.windowId, tabId: w.activeTabId };",
        )
        .await?;
    assert_ne!(opened["isError"], true, "{opened}");
    let def_tab_id = DesktopHarness::run_json(&opened)["tabId"]
        .as_i64()
        .unwrap_or(0);
    let grouped = harness
        .run(
            &session,
            &format!(
                "const p = context.pages().find(x => x.tabId === {def_tab_id}); return (await neo.createTabGroup({{ pages: [p], title: 'Default Group' }})).group.groupId;"
            ),
        )
        .await?;
    assert_ne!(grouped["isError"], true, "{grouped}");
    let def_group_id = DesktopHarness::run_json(&grouped)
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing group id: {grouped}"))?
        .to_owned();
    harness.cdp.clear_calls();

    // Scoped authorization refuses foreign Work window 20 and group G20 from Default.
    let foreign = harness
        .run(
            &session,
            r#"
            let winErr = null;
            try { await neo.closeWindow(20); } catch (e) { winErr = { delivery: e.delivery, message: e.message }; }
            let grpErr = null;
            try { await neo.closeTabGroup('G20'); } catch (e) { grpErr = { delivery: e.delivery, message: e.message }; }
            return { winErr, grpErr };
            "#,
        )
        .await?;
    assert_ne!(foreign["isError"], true, "{foreign}");
    let foreign_val = DesktopHarness::run_json(&foreign);
    assert_eq!(
        foreign_val["winErr"]["delivery"],
        json!("not_sent"),
        "{foreign}"
    );
    assert_eq!(
        foreign_val["grpErr"]["delivery"],
        json!("not_sent"),
        "{foreign}"
    );
    assert!(harness.cdp.calls("Browser.closeWindow").is_empty());
    assert!(harness.cdp.calls("Browser.closeTabGroup").is_empty());

    // Closing Default's sole group succeeds because Work window 20 survives browser-wide.
    let closed_group = harness
        .run(
            &session,
            &format!("return await neo.closeTabGroup({def_group_id:?});"),
        )
        .await?;
    assert_ne!(closed_group["isError"], true, "{closed_group}");
    let serialized = serde_json::to_string(&closed_group)?;
    assert!(
        !serialized.contains("work-secret") && !serialized.contains("prof-work"),
        "foreign profile metadata leaked: {serialized}"
    );
    assert_eq!(harness.cdp.calls("Browser.closeTabGroup").len(), 1);
    assert!(harness.cdp.tab(def_tab_id).is_none());
    assert!(harness.cdp.tab(201).is_some());

    // Open another Default window and close it via neo.closeWindow while Work window 20 survives.
    let reopened = harness
        .run(&session, "return (await neo.openWindow()).window.windowId;")
        .await?;
    let reopened_win = DesktopHarness::run_json(&reopened).as_i64().unwrap_or(0);
    harness.cdp.clear_calls();
    let closed_win = harness
        .run(
            &session,
            &format!("return await neo.closeWindow({reopened_win});"),
        )
        .await?;
    assert_ne!(closed_win["isError"], true, "{closed_win}");
    assert_eq!(harness.cdp.calls("Browser.closeWindow").len(), 1);
    harness.shutdown().await;

    // 2) Survivor outside a strict pin: Default has user window 11 plus agent-opened window 100;
    //    pin strictly to 100. Closing out-of-pin window 11 is refused, while closing pinned window
    //    100 succeeds because window 11 survives outside the strict pin.
    let pinned_world = World::new(
        vec![profile("prof-default", "Personal", "Default", true)],
        vec![normal_window(11, "prof-default", Some("Default"), true)],
        vec![tab(
            111,
            11,
            Some("prof-default"),
            Some("Default"),
            "https://pin11.synthetic.test/",
        )],
    );
    let harness = DesktopHarness::start(pinned_world, true).await?;
    let session = harness.connect("test-bulk-strict-pin").await?;
    let opened_pin = harness
        .run(&session, "return (await neo.openWindow()).window.windowId;")
        .await?;
    let pinned_win = DesktopHarness::run_json(&opened_pin).as_i64().unwrap_or(0);
    let _ = harness
        .run(
            &session,
            &format!("return await neo.selectProfile({{ windowId: {pinned_win}, strict: true }});"),
        )
        .await?;
    harness.cdp.clear_calls();

    let out_of_pin = harness
        .run(
            &session,
            "try { await neo.closeWindow(11); return 'ok'; } catch (e) { return { delivery: e.delivery, message: e.message }; }",
        )
        .await?;
    assert_eq!(
        DesktopHarness::run_json(&out_of_pin)["delivery"],
        json!("not_sent"),
        "{out_of_pin}"
    );
    assert!(harness.cdp.calls("Browser.closeWindow").is_empty());

    let close_pinned = harness
        .run(
            &session,
            &format!("return await neo.closeWindow({pinned_win});"),
        )
        .await?;
    assert_ne!(close_pinned["isError"], true, "{close_pinned}");
    assert_eq!(harness.cdp.calls("Browser.closeWindow").len(), 1);
    assert!(harness.cdp.tab(111).is_some());

    // Subsequent run still pinned to the closed window fails pinned_window_closed.
    let stale_pin = harness
        .run(
            &session,
            "try { await context.newPage(); return 'ok'; } catch (e) { return { delivery: e.delivery, message: e.message }; }",
        )
        .await?;
    let stale_val = DesktopHarness::run_json(&stale_pin);
    assert_eq!(stale_val["delivery"], json!("not_sent"), "{stale_pin}");
    assert!(
        stale_val["message"]
            .as_str()
            .is_some_and(|msg| msg.contains("pinned_window_closed")),
        "{stale_pin}"
    );

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn combined_close_refuses_true_last_normal_window_popup_only_alternative_and_concurrent_close()
-> anyhow::Result<()> {
    // 1) True last normal window: Default opens and owns the sole normal window in the browser.
    //    Both closeWindow and closeTabGroup must fail "last normal browser window".
    let world = World::new(
        vec![profile("prof-default", "Personal", "Default", true)],
        Vec::new(),
        Vec::new(),
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-last-normal").await?;
    let opened = harness
        .run(
            &session,
            "const w = (await neo.openWindow()).window; return { windowId: w.windowId, tabId: w.activeTabId };",
        )
        .await?;
    let sole_win = DesktopHarness::run_json(&opened)["windowId"]
        .as_i64()
        .unwrap_or(0);
    let sole_tab = DesktopHarness::run_json(&opened)["tabId"]
        .as_i64()
        .unwrap_or(0);
    let grouped = harness
        .run(
            &session,
            &format!(
                "const p = context.pages().find(x => x.tabId === {sole_tab}); return (await neo.createTabGroup({{ pages: [p], title: 'Last Group' }})).group.groupId;"
            ),
        )
        .await?;
    let sole_group = DesktopHarness::run_json(&grouped)
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing sole group id: {grouped}"))?
        .to_owned();
    harness.cdp.clear_calls();

    let last_refused = harness
        .run(
            &session,
            &format!(
                r#"
                let winErr = null;
                try {{ await neo.closeWindow({sole_win}); }} catch (e) {{ winErr = {{ delivery: e.delivery, message: e.message }}; }}
                let grpErr = null;
                try {{ await neo.closeTabGroup({sole_group:?}); }} catch (e) {{ grpErr = {{ delivery: e.delivery, message: e.message }}; }}
                return {{ winErr, grpErr }};
                "#
            ),
        )
        .await?;
    assert_ne!(last_refused["isError"], true, "{last_refused}");
    let last_val = DesktopHarness::run_json(&last_refused);
    assert_eq!(
        last_val["winErr"]["delivery"],
        json!("not_sent"),
        "{last_refused}"
    );
    assert!(
        last_val["winErr"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("last normal browser window")),
        "{last_refused}"
    );
    assert_eq!(
        last_val["grpErr"]["delivery"],
        json!("not_sent"),
        "{last_refused}"
    );
    assert!(
        last_val["grpErr"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("last normal browser window")),
        "{last_refused}"
    );
    assert!(harness.cdp.calls("Browser.closeWindow").is_empty());
    assert!(harness.cdp.calls("Browser.closeTabGroup").is_empty());
    harness.shutdown().await;

    // 2) Popup-only alternative: popup window 50 plus agent-owned normal Default window.
    //    Bulk closeWindow/closeTabGroup still refuse because no other normal window survives,
    //    while individual page.close() closes the normal tab directly when visible popup 50 survives.
    let popup_world = World::new(
        vec![profile("prof-default", "Personal", "Default", true)],
        vec![popup_window(50, "prof-default", Some("Default"), false)],
        vec![tab(
            550,
            50,
            Some("prof-default"),
            Some("Default"),
            "https://popup.synthetic.test/",
        )],
    );
    let harness = DesktopHarness::start(popup_world, true).await?;
    let session = harness.connect("test-popup-only-alt").await?;
    let opened = harness
        .run(
            &session,
            "const w = (await neo.openWindow()).window; return { windowId: w.windowId, tabId: w.activeTabId };",
        )
        .await?;
    let norm_win = DesktopHarness::run_json(&opened)["windowId"]
        .as_i64()
        .unwrap_or(0);
    let norm_tab = DesktopHarness::run_json(&opened)["tabId"]
        .as_i64()
        .unwrap_or(0);
    let grouped = harness
        .run(
            &session,
            &format!(
                "const p = context.pages().find(x => x.tabId === {norm_tab}); return (await neo.createTabGroup({{ pages: [p], title: 'Normal Group' }})).group.groupId;"
            ),
        )
        .await?;
    let norm_group = DesktopHarness::run_json(&grouped)
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing norm group id: {grouped}"))?
        .to_owned();
    harness.cdp.clear_calls();

    let popup_bulk = harness
        .run(
            &session,
            &format!(
                r#"
                let winErr = null;
                try {{ await neo.closeWindow({norm_win}); }} catch (e) {{ winErr = {{ delivery: e.delivery, message: e.message }}; }}
                let grpErr = null;
                try {{ await neo.closeTabGroup({norm_group:?}); }} catch (e) {{ grpErr = {{ delivery: e.delivery, message: e.message }}; }}
                return {{ winErr, grpErr }};
                "#
            ),
        )
        .await?;
    assert_ne!(popup_bulk["isError"], true, "{popup_bulk}");
    let popup_val = DesktopHarness::run_json(&popup_bulk);
    assert!(
        popup_val["winErr"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("last normal browser window")),
        "{popup_bulk}"
    );
    assert!(
        popup_val["grpErr"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("last normal browser window")),
        "{popup_bulk}"
    );
    assert!(harness.cdp.calls("Browser.closeWindow").is_empty());
    assert!(harness.cdp.calls("Browser.closeTabGroup").is_empty());

    let popup_page_close = harness
        .run(
            &session,
            &format!("const p = context.pages().find(x => x.tabId === {norm_tab}); await p.close(); return true;"),
        )
        .await?;
    assert_ne!(popup_page_close["isError"], true, "{popup_page_close}");
    assert!(
        harness.cdp.calls("Browser.createTab").is_empty(),
        "visible popup tab must satisfy individual page.close() without creating chrome://newtab/"
    );
    assert_eq!(harness.cdp.calls("Target.closeTarget").len(), 1);
    assert!(harness.cdp.tab(norm_tab).is_none());
    assert!(harness.cdp.tab(550).is_some());
    harness.shutdown().await;

    // 3) Concurrent close attempts across two sessions: each session owns its own normal window,
    //    and CloseLease serializes closes so both normal windows can never close simultaneously.
    let concurrent_world = World::new(
        vec![profile("prof-default", "Personal", "Default", true)],
        Vec::new(),
        Vec::new(),
    );
    let harness = DesktopHarness::start(concurrent_world, true).await?;
    let s1 = harness.connect("test-concurrent-close-1").await?;
    let s2 = harness.connect("test-concurrent-close-2").await?;
    let w1 = DesktopHarness::run_json(
        &harness
            .run(&s1, "return (await neo.openWindow()).window.windowId;")
            .await?,
    )
    .as_i64()
    .unwrap_or(0);
    let w2 = DesktopHarness::run_json(
        &harness
            .run(&s2, "return (await neo.openWindow()).window.windowId;")
            .await?,
    )
    .as_i64()
    .unwrap_or(0);
    harness.cdp.clear_calls();

    let (entered, release) = harness.cdp.hold_next("Browser.closeWindow");
    let close_w1 = format!("return await neo.closeWindow({w1});");
    let first = harness.run(&s1, &close_w1);
    let second = async {
        entered.notified().await;
        let competing = harness
            .run(
                &s2,
                &format!(
                    "try {{ await neo.closeWindow({w2}); return {{ ok: true }}; }} catch (e) {{ return {{ ok: false, delivery: e.delivery, message: e.message }}; }}"
                ),
            )
            .await?;
        release.notify_one();
        Ok::<Value, anyhow::Error>(competing)
    };
    let (r1, r2) = tokio::try_join!(first, second)?;
    assert_ne!(r1["isError"], true, "{r1}");
    assert_ne!(r2["isError"], true, "{r2}");
    let r2_val = DesktopHarness::run_json(&r2);
    assert_eq!(r2_val["ok"], json!(false), "{r2}");
    assert_eq!(r2_val["delivery"], json!("not_sent"), "{r2}");
    assert!(
        r2_val["message"]
            .as_str()
            .is_some_and(|m| m.contains("Cannot reserve the browser for closing tabs")),
        "{r2}"
    );
    assert_eq!(harness.cdp.calls("Browser.closeWindow").len(), 1);
    assert!(harness.cdp.tabs().iter().any(|t| t.window_id == w2));

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn combined_legacy_native_bulk_close_honors_directory_consistency_and_last_window_guard()
-> anyhow::Result<()> {
    // Older BrowserOS (0.51.0, without ProfileTargeting) identifies tabs and windows only by
    // legacy browserContextId directory labels.
    let world = World::new(
        Vec::new(),
        vec![SyntheticWindow {
            id: 11,
            window_type: "normal".to_owned(),
            is_active: true,
            is_visible: true,
            legacy_directory: Some("Default".to_owned()),
            profile_id: None,
            live_context_id: None,
        }],
        vec![tab(
            111,
            11,
            None,
            Some("Default"),
            "https://legacy11.synthetic.test/",
        )],
    );
    let harness = DesktopHarness::start_with_version(world, false, "0.51.0").await?;
    let session = harness.connect("test-legacy-close").await?;
    let w1 = DesktopHarness::run_json(
        &harness
            .run(&session, "return (await neo.openWindow()).window.windowId;")
            .await?,
    )
    .as_i64()
    .unwrap_or(0);
    harness.cdp.clear_calls();

    // Closing agent-owned legacy window succeeds because legacy normal window 11 survives.
    let ok_close = harness
        .run(&session, &format!("return await neo.closeWindow({w1});"))
        .await?;
    assert_ne!(ok_close["isError"], true, "{ok_close}");
    assert_eq!(harness.cdp.calls("Browser.closeWindow").len(), 1);
    assert!(harness.cdp.tab(111).is_some());

    // Closing the sole remaining legacy normal window is refused.
    let w2 = DesktopHarness::run_json(
        &harness
            .run(&session, "return (await neo.openWindow()).window.windowId;")
            .await?,
    )
    .as_i64()
    .unwrap_or(0);
    harness.cdp.close_window(11);
    harness.cdp.clear_calls();
    let last_close = harness
        .run(
            &session,
            &format!(
                "try {{ await neo.closeWindow({w2}); return 'ok'; }} catch (e) {{ return {{ delivery: e.delivery, message: e.message }}; }}"
            ),
        )
        .await?;
    let last_val = DesktopHarness::run_json(&last_close);
    assert_eq!(last_val["delivery"], json!("not_sent"), "{last_close}");
    assert!(
        last_val["message"]
            .as_str()
            .is_some_and(|m| m.contains("last normal browser window")),
        "{last_close}"
    );
    assert!(harness.cdp.calls("Browser.closeWindow").is_empty());

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn individual_page_close_honors_visible_popup_survivor_across_default_work_and_legacy()
-> anyhow::Result<()> {
    for (mode, legacy, select_work) in [
        ("Default", false, false),
        ("Work", false, true),
        ("legacy", true, false),
    ] {
        for other in ["popup", "hidden_popup", "none"] {
            let home = if select_work { 20 } else { 10 };
            let alternate = if select_work { 10 } else { 20 };
            let profiles = if legacy {
                Vec::new()
            } else {
                vec![
                    profile("prof-default", "Personal", "Default", true),
                    profile("prof-work", "Work", "Profile 2", true),
                ]
            };
            let mut windows = vec![SyntheticWindow {
                id: home,
                window_type: "normal".to_owned(),
                is_active: true,
                is_visible: true,
                legacy_directory: Some(
                    if select_work { "Profile 2" } else { "Default" }.to_owned(),
                ),
                profile_id: (!legacy).then(|| {
                    if select_work {
                        "prof-work"
                    } else {
                        "prof-default"
                    }
                    .to_owned()
                }),
                live_context_id: (!legacy).then(|| {
                    if select_work {
                        "ctx-prof-work"
                    } else {
                        "ctx-prof-default"
                    }
                    .to_owned()
                }),
            }];
            let mut tabs = vec![tab(
                home * 10 + 1,
                home,
                (!legacy).then_some(if select_work {
                    "prof-work"
                } else {
                    "prof-default"
                }),
                Some(if select_work { "Profile 2" } else { "Default" }),
                "https://home.synthetic.test/",
            )];
            if other != "none" {
                windows.push(SyntheticWindow {
                    id: alternate,
                    window_type: "popup".to_owned(),
                    is_active: false,
                    is_visible: true,
                    legacy_directory: Some(
                        if select_work { "Default" } else { "Profile 2" }.to_owned(),
                    ),
                    profile_id: (!legacy).then(|| {
                        if select_work {
                            "prof-default"
                        } else {
                            "prof-work"
                        }
                        .to_owned()
                    }),
                    live_context_id: (!legacy).then(|| {
                        if select_work {
                            "ctx-prof-default"
                        } else {
                            "ctx-prof-work"
                        }
                        .to_owned()
                    }),
                });
                let mut alt_tab = tab(
                    alternate * 10 + 1,
                    alternate,
                    (!legacy).then_some(if select_work {
                        "prof-default"
                    } else {
                        "prof-work"
                    }),
                    Some(if select_work { "Default" } else { "Profile 2" }),
                    "https://popup.synthetic.test/",
                );
                alt_tab.is_hidden = other == "hidden_popup";
                tabs.push(alt_tab);
            }
            let version = if legacy { "0.51.0" } else { "0.54.0.2" };
            let harness = DesktopHarness::start_with_version(
                World::new(profiles, windows, tabs),
                !legacy,
                version,
            )
            .await?;
            let session = harness.connect(&format!("close-{mode}-{other}")).await?;
            if select_work {
                let sel = harness
                    .run(
                        &session,
                        "return await neo.selectProfile({ name: 'Work' });",
                    )
                    .await?;
                assert_ne!(sel["isError"], true, "{sel}");
            }
            let opened = harness
                .run(&session, "return (await context.newPage()).tabId;")
                .await?;
            assert_ne!(opened["isError"], true, "{opened}");
            let tab_id = DesktopHarness::run_json(&opened).as_i64().unwrap_or(0);
            harness.cdp.remove_tab(home * 10 + 1);
            harness.cdp.clear_calls();

            let closed = harness
                .run(
                    &session,
                    &format!(
                        "const p = context.pages().find(x => x.tabId === {tab_id}); await p.close(); return true;"
                    ),
                )
                .await?;
            assert_ne!(closed["isError"], true, "{mode}/{other}: {closed}");
            let needs_safety = other != "popup";
            let creates = harness.cdp.calls("Browser.createTab");
            assert_eq!(
                creates.len(),
                usize::from(needs_safety),
                "{mode}/{other}: creates={creates:?}"
            );
            if needs_safety {
                assert_eq!(creates[0].params["windowId"], json!(home));
                assert_eq!(creates[0].params["url"], json!("chrome://newtab/"));
                assert_eq!(creates[0].params["background"], json!(true));
            }
            assert_eq!(harness.cdp.calls("Target.closeTarget").len(), 1);
            assert!(harness.cdp.tab(tab_id).is_none());
            if legacy {
                assert!(harness.cdp.calls("Browser.getProfiles").is_empty());
            }
            harness.shutdown().await;
        }
    }
    Ok(())
}

#[tokio::test]
async fn nested_skill_execution_stays_frozen_to_active_outer_profile_in_both_directions()
-> anyhow::Result<()> {
    let world = World::new(
        vec![
            profile("prof-default", "Personal", "Default", true),
            profile("prof-work", "Work", "Profile 2", true),
        ],
        vec![
            normal_window(10, "prof-default", Some("Default"), false),
            normal_window(20, "prof-work", Some("Profile 2"), true),
        ],
        vec![
            tab(
                101,
                10,
                Some("prof-default"),
                Some("Default"),
                "https://default.synthetic.test/",
            ),
            tab(
                201,
                20,
                Some("prof-work"),
                Some("Profile 2"),
                "https://work.synthetic.test/",
            ),
        ],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-nested-skill").await?;

    let saved = harness
        .run(
            &session,
            r#"return await neo.saveSkill({
                name: 'test-nested-tabs',
                description: 'Read synthetic tab IDs',
                steps: ['Read synthetic tab IDs.']
            });"#,
        )
        .await?;
    assert_ne!(saved["isError"], true, "{saved}");

    let verified = harness
        .run(
            &session,
            r#"return await neo.saveSkill({
                name: 'test-nested-tabs',
                inputs: { tag: 'string' },
                output: { tabs: 'string' },
                examples: [{ tag: 'A' }, { tag: 'B' }, { tag: 'C' }],
                effects: 'read',
                flow: [{
                    step: 1,
                    fn: 'async ({ context, inputs }) => ({ tabs: inputs.tag + ":" + context.pages().map(p => p.tabId).join(",") })'
                }]
            });"#,
        )
        .await?;
    assert_ne!(verified["isError"], true, "{verified}");
    assert!(
        DesktopHarness::run_json(&verified)
            .as_str()
            .is_some_and(|s| s.contains("verified")),
        "{verified}"
    );

    let replay_code = "const res = await neo.runSkill({ name: 'test-nested-tabs', inputs: { tag: 'tabs' } }); return { outer: context.pages().map(p => p.tabId), inner: res.output?.tabs, status: res.status };";

    // Default outer queues Work then runs skill in the same run -> skill must stay on Default (101).
    let queued_work = harness
        .run(
            &session,
            &format!("await neo.selectProfile({{ name: 'Work' }}); {replay_code}"),
        )
        .await?;
    assert_ne!(queued_work["isError"], true, "{queued_work}");
    let queued_work_val = DesktopHarness::run_json(&queued_work);
    assert_eq!(queued_work_val["status"], json!("done"), "{queued_work}");
    assert_eq!(queued_work_val["outer"], json!([101]), "{queued_work}");
    assert_eq!(queued_work_val["inner"], json!("tabs:101"), "{queued_work}");

    // Next outer run is Work, clears back to Default then runs skill -> skill must stay on Work (201).
    let queued_clear = harness
        .run(
            &session,
            &format!("await neo.clearProfile(); {replay_code}"),
        )
        .await?;
    assert_ne!(queued_clear["isError"], true, "{queued_clear}");
    let queued_clear_val = DesktopHarness::run_json(&queued_clear);
    assert_eq!(queued_clear_val["status"], json!("done"), "{queued_clear}");
    assert_eq!(queued_clear_val["outer"], json!([201]), "{queued_clear}");
    assert_eq!(
        queued_clear_val["inner"],
        json!("tabs:201"),
        "{queued_clear}"
    );

    // Cleared outer run is back on Default (101).
    let cleared = harness.run(&session, replay_code).await?;
    assert_ne!(cleared["isError"], true, "{cleared}");
    let cleared_val = DesktopHarness::run_json(&cleared);
    assert_eq!(cleared_val["outer"], json!([101]), "{cleared}");
    assert_eq!(cleared_val["inner"], json!("tabs:101"), "{cleared}");

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn automatic_group_naming_stays_within_profile_and_never_replays_foreign_titles()
-> anyhow::Result<()> {
    let world = World::new(
        vec![
            profile("prof-default", "Personal", "Default", true),
            profile("prof-work", "Work", "Profile 2", true),
        ],
        vec![
            normal_window(10, "prof-default", Some("Default"), false),
            normal_window(20, "prof-work", Some("Profile 2"), true),
        ],
        vec![
            tab(
                101,
                10,
                Some("prof-default"),
                Some("Default"),
                "https://default.synthetic.test/",
            ),
            tab(
                201,
                20,
                Some("prof-work"),
                Some("Profile 2"),
                "https://work.synthetic.test/",
            ),
        ],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("Codex").await?;

    let sel = harness
        .run(
            &session,
            "return await neo.selectProfile({ name: 'Work' });",
        )
        .await?;
    assert_ne!(sel["isError"], true, "{sel}");
    let opened = harness
        .run(
            &session,
            "const t = await neo.createTask('Work setup'); return { task: t.id, tab: (await t.newPage()).tabId };",
        )
        .await?;
    assert_ne!(opened["isError"], true, "{opened}");
    let work_group_id = {
        let mut found = None;
        for _ in 0..50 {
            if let Some(group) = harness.cdp.groups().into_iter().find(|g| g.window_id == 20) {
                found = Some(group.group_id);
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        found.ok_or_else(|| anyhow::anyhow!("Work automatic tab group was not created"))?
    };

    // Same-profile rename updates Work's group title.
    let same = harness
        .run(
            &session,
            "return (await neo.createTask('Work control')).id;",
        )
        .await?;
    assert_ne!(same["isError"], true, "{same}");
    let work_title = harness
        .cdp
        .groups()
        .into_iter()
        .find(|g| g.group_id == work_group_id)
        .map(|g| g.title)
        .unwrap_or_default();
    assert!(work_title.contains("work-control"), "title={work_title}");

    // Switching to Default and naming a Default task must never retitle Work's group.
    let clear = harness
        .run(&session, "return await neo.clearProfile();")
        .await?;
    assert_ne!(clear["isError"], true, "{clear}");
    harness.cdp.clear_calls();
    let default_rename = harness
        .run(
            &session,
            "await neo.createTask('Default project'); return (await neo.listTabGroups()).groups.map(g => g.groupId);",
        )
        .await?;
    assert_ne!(default_rename["isError"], true, "{default_rename}");
    let updates = harness.cdp.calls("Browser.updateTabGroup");
    assert!(
        !updates.iter().any(|c| c.params["groupId"] == work_group_id),
        "Default rename wrote to Work group: {updates:?}"
    );
    let title_after_default = harness
        .cdp
        .groups()
        .into_iter()
        .find(|g| g.group_id == work_group_id)
        .map(|g| g.title)
        .unwrap_or_default();
    assert!(
        title_after_default.contains("work-control"),
        "title={title_after_default}"
    );

    // Switching back to Work and opening another tab must not replay Default's title onto Work's group.
    let reselect = harness
        .run(
            &session,
            "return await neo.selectProfile({ name: 'Work' });",
        )
        .await?;
    assert_ne!(reselect["isError"], true, "{reselect}");
    harness.cdp.clear_calls();
    let work_second = harness
        .run(&session, "return (await context.newPage()).tabId;")
        .await?;
    assert_ne!(work_second["isError"], true, "{work_second}");
    tokio::time::sleep(Duration::from_millis(150)).await;
    let replay_updates = harness.cdp.calls("Browser.updateTabGroup");
    assert!(
        !replay_updates
            .iter()
            .any(|c| c.params["groupId"] == work_group_id && c.params.get("title").is_some()),
        "later Work sync replayed out-of-scope title: {replay_updates:?}"
    );
    let final_title = harness
        .cdp
        .groups()
        .into_iter()
        .find(|g| g.group_id == work_group_id)
        .map(|g| g.title)
        .unwrap_or_default();
    assert!(
        final_title.contains("work-control") && !final_title.contains("default-project"),
        "final_title={final_title}"
    );

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn unloaded_default_defers_load_for_management_and_accounts_timeout_effects()
-> anyhow::Result<()> {
    let world = World::new(
        vec![
            profile("prof-default", "Personal", "Default", false),
            profile("prof-work", "Work", "Profile 2", true),
        ],
        vec![normal_window(20, "prof-work", Some("Profile 2"), true)],
        vec![tab(
            201,
            20,
            Some("prof-work"),
            Some("Profile 2"),
            "https://work.synthetic.test/",
        )],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-deferred-default").await?;
    harness.cdp.clear_calls();

    // Management reads and selection must not load an unloaded Default.
    let listed = harness
        .run(
            &session,
            "return (await neo.listProfiles()).profiles.length;",
        )
        .await?;
    assert_ne!(listed["isError"], true, "{listed}");
    assert_eq!(DesktopHarness::run_json(&listed), json!(2));
    assert!(harness.cdp.calls("Browser.loadProfile").is_empty());
    assert!(!harness.cdp.profile_loaded("prof-default"));

    harness
        .cdp
        .set_delay_next_load_profile(Some(Duration::from_millis(1_600)));
    let selected = harness
        .run_with_timeout(
            &session,
            "return await neo.selectProfile({ name: 'Work' });",
            1_000,
        )
        .await?;
    assert_ne!(selected["isError"], true, "{selected}");
    assert!(harness.cdp.calls("Browser.loadProfile").is_empty());
    assert!(!harness.cdp.profile_loaded("prof-default"));
    harness.cdp.set_delay_next_load_profile(None);

    // Clear back to Default; ordinary browser work loads Default lazily, opens one window,
    // and immediately exposes the active tab in that same run.
    let cleared = harness
        .run(&session, "return await neo.clearProfile();")
        .await?;
    assert_ne!(cleared["isError"], true, "{cleared}");
    harness.cdp.clear_calls();
    let lazy = harness
        .run(
            &session,
            r#"
            const p = await context.newPage();
            const w = (await neo.listWindows()).windows[0];
            const active = (await neo.activeTab()).tab;
            return { tab: p.tabId, windowId: w.windowId, listedActive: w.activeTabId, active: active?.tabId ?? null };
            "#,
        )
        .await?;
    assert_ne!(lazy["isError"], true, "{lazy}");
    let lazy_val = DesktopHarness::run_json(&lazy);
    assert_eq!(harness.cdp.calls("Browser.loadProfile").len(), 1);
    assert_eq!(
        harness.cdp.calls("Browser.loadProfile")[0].params["browserProfileId"],
        json!("prof-default")
    );
    assert_eq!(harness.cdp.calls("Browser.createWindow").len(), 1);
    assert_eq!(lazy_val["active"], lazy_val["listedActive"], "{lazy}");
    assert!(lazy_val["active"].is_i64(), "{lazy}");

    // A delayed Default load that times out after Browser.loadProfile was dispatched must report
    // non-none effects and retryable=false.
    harness.cdp.set_profile_unloaded("prof-default");
    harness.cdp.clear_calls();
    harness
        .cdp
        .set_delay_next_load_profile(Some(Duration::from_millis(1_600)));
    let timed = harness
        .run_with_timeout(&session, "return (await context.newPage()).tabId;", 1_000)
        .await?;
    let meta = &timed["_meta"]["com.browseros.neo/run"];
    assert_eq!(meta["status"], json!("timeout"), "{timed}");
    assert_eq!(
        harness.cdp.calls("Browser.loadProfile").len(),
        1,
        "loadProfile should have been dispatched before timeout: {timed}"
    );
    assert_ne!(meta["effects"], json!("none"), "{timed}");
    assert_eq!(meta["error"]["retryable"], json!(false), "{timed}");

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn load_profile_disappearing_on_final_validation_reports_not_sent_with_zero_loads()
-> anyhow::Result<()> {
    let world = World::new(
        vec![
            profile("prof-default", "Personal", "Default", true),
            profile("prof-work", "Work", "Profile 2", true),
            profile("prof-ops", "Operations", "Profile 3", false),
        ],
        vec![normal_window(20, "prof-work", Some("Profile 2"), true)],
        vec![tab(
            201,
            20,
            Some("prof-work"),
            Some("Profile 2"),
            "https://work.synthetic.test/",
        )],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-load-delivery").await?;
    let code = "try { const r = await neo.loadProfile('prof-ops'); return { loaded: r.profile.loaded }; } catch (e) { return { message: e.message, delivery: e.delivery }; }";

    harness.cdp.set_omit_profile_on_catalog(None);
    harness.cdp.clear_calls();
    let control = harness.run(&session, code).await?;
    assert_ne!(control["isError"], true, "{control}");
    assert_eq!(DesktopHarness::run_json(&control)["loaded"], json!(true));
    let calls = harness
        .cdp
        .world
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .calls
        .clone();
    let load_idx = calls
        .iter()
        .position(|c| c.method == "Browser.loadProfile")
        .ok_or_else(|| anyhow::anyhow!("control did not send Browser.loadProfile"))?;
    let catalog_reads_before_load = calls[..load_idx]
        .iter()
        .filter(|c| c.method == "Browser.getProfiles")
        .count();
    assert!(
        catalog_reads_before_load >= 2,
        "{catalog_reads_before_load}"
    );

    for omit_at in [catalog_reads_before_load - 1, catalog_reads_before_load] {
        harness.cdp.set_profile_unloaded("prof-ops");
        harness
            .cdp
            .set_omit_profile_on_catalog(Some((omit_at, "prof-ops")));
        harness.cdp.clear_calls();
        let missing = harness.run(&session, code).await?;
        assert_ne!(missing["isError"], true, "omit={omit_at}: {missing}");
        let val = DesktopHarness::run_json(&missing);
        assert_eq!(
            val["delivery"],
            json!("not_sent"),
            "omit={omit_at}: {missing}"
        );
        assert!(
            harness.cdp.calls("Browser.loadProfile").is_empty(),
            "omit={omit_at}: unexpected Browser.loadProfile"
        );
    }

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn first_group_in_other_profile_never_inherits_previous_profile_task_title()
-> anyhow::Result<()> {
    for from_work in [true, false] {
        let world = World::new(
            vec![
                profile("prof-default", "Personal", "Default", true),
                profile("prof-work", "Work", "Profile 2", true),
            ],
            vec![
                normal_window(10, "prof-default", Some("Default"), true),
                normal_window(20, "prof-work", Some("Profile 2"), false),
            ],
            vec![
                tab(
                    101,
                    10,
                    Some("prof-default"),
                    Some("Default"),
                    "https://default.synthetic.test/",
                ),
                tab(
                    201,
                    20,
                    Some("prof-work"),
                    Some("Profile 2"),
                    "https://work.synthetic.test/",
                ),
            ],
        );
        let harness = DesktopHarness::start(world, true).await?;
        let session = harness
            .connect(if from_work {
                "test-first-group-work-to-default"
            } else {
                "test-first-group-default-to-work"
            })
            .await?;

        let (old_label, new_label, source_window, dest_window) = if from_work {
            ("work-almanac", "default-atlas", 20_i64, 10_i64)
        } else {
            ("default-marigold", "work-globe", 10_i64, 20_i64)
        };
        if from_work {
            let selected = harness
                .run(
                    &session,
                    "return await neo.selectProfile({ name: 'Work' });",
                )
                .await?;
            assert_ne!(selected["isError"], true, "{selected}");
        }

        let initial = harness
            .run(
                &session,
                &format!(
                    "const t = await neo.createTask({old_label:?}); return (await t.newPage()).tabId;"
                ),
            )
            .await?;
        assert_ne!(initial["isError"], true, "{initial}");
        let initial_tab = DesktopHarness::run_json(&initial).as_i64().unwrap_or(0);
        let source_group = harness
            .cdp
            .wait_for_group_with_tab(initial_tab)
            .await
            .ok_or_else(|| anyhow::anyhow!("source group not created for from_work={from_work}"))?;
        assert_eq!(source_group.window_id, source_window);
        assert!(
            source_group.title.contains(old_label),
            "source group missing {old_label}: {}",
            source_group.title
        );

        let switched = harness
            .run(
                &session,
                if from_work {
                    "return await neo.clearProfile();"
                } else {
                    "return await neo.selectProfile({ name: 'Work' });"
                },
            )
            .await?;
        assert_ne!(switched["isError"], true, "{switched}");
        harness.cdp.clear_calls();

        let next = harness
            .run(&session, "return (await context.newPage()).tabId;")
            .await?;
        assert_ne!(next["isError"], true, "{next}");
        let next_tab = DesktopHarness::run_json(&next).as_i64().unwrap_or(0);
        let dest_group = harness
            .cdp
            .wait_for_group_with_tab(next_tab)
            .await
            .ok_or_else(|| anyhow::anyhow!("dest group not created for from_work={from_work}"))?;
        assert_eq!(dest_group.window_id, dest_window);
        assert!(
            !dest_group.title.contains(old_label),
            "from_work={from_work}: first group leaked {old_label}: {}",
            dest_group.title
        );
        let group_writes: Vec<_> = harness
            .cdp
            .calls("Browser.createTabGroup")
            .into_iter()
            .chain(harness.cdp.calls("Browser.updateTabGroup"))
            .collect();
        let writes_json = serde_json::to_string(
            &group_writes
                .iter()
                .map(|call| &call.params)
                .collect::<Vec<_>>(),
        )?;
        assert!(
            !writes_json.contains(old_label),
            "from_work={from_work}: CDP group writes leaked {old_label}: {writes_json}"
        );

        let renamed = harness
            .run(
                &session,
                &format!("return (await neo.createTask({new_label:?})).id;"),
            )
            .await?;
        assert_ne!(renamed["isError"], true, "{renamed}");
        let groups = harness.cdp.groups();
        assert!(
            groups
                .iter()
                .any(|g| g.group_id == dest_group.group_id && g.title.contains(new_label)),
            "from_work={from_work}: destination group was not retitled to {new_label}: {:?}",
            groups
                .iter()
                .map(|g| (&g.group_id, &g.title))
                .collect::<Vec<_>>()
        );
        assert!(
            groups
                .iter()
                .any(|g| g.group_id == source_group.group_id && g.title.contains(old_label)),
            "from_work={from_work}: source group lost {old_label}: {:?}",
            groups
                .iter()
                .map(|g| (&g.group_id, &g.title))
                .collect::<Vec<_>>()
        );

        harness.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn resuming_named_default_task_after_work_task_excludes_work_title() -> anyhow::Result<()> {
    let world = World::new(
        vec![
            profile("prof-default", "Personal", "Default", true),
            profile("prof-work", "Work", "Profile 2", true),
        ],
        vec![
            normal_window(10, "prof-default", Some("Default"), true),
            normal_window(20, "prof-work", Some("Profile 2"), false),
        ],
        vec![
            tab(
                101,
                10,
                Some("prof-default"),
                Some("Default"),
                "https://default.synthetic.test/",
            ),
            tab(
                201,
                20,
                Some("prof-work"),
                Some("Profile 2"),
                "https://work.synthetic.test/",
            ),
        ],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-resume-default-task-title").await?;

    let def = harness
        .run(
            &session,
            "return (await neo.createTask('Default atlas')).id;",
        )
        .await?;
    assert_ne!(def["isError"], true, "{def}");
    let def_id = DesktopHarness::run_json(&def)
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing default task id: {def}"))?
        .to_owned();

    let selected = harness
        .run(
            &session,
            "return await neo.selectProfile({ name: 'Work' });",
        )
        .await?;
    assert_ne!(selected["isError"], true, "{selected}");
    let work = harness
        .run(
            &session,
            "const t = await neo.createTask('Work almanac'); return { id: t.id, tab: (await t.newPage()).tabId };",
        )
        .await?;
    assert_ne!(work["isError"], true, "{work}");
    let work_tab = DesktopHarness::run_json(&work)["tab"].as_i64().unwrap_or(0);
    let work_group = harness
        .cdp
        .wait_for_group_with_tab(work_tab)
        .await
        .ok_or_else(|| anyhow::anyhow!("work group missing"))?;
    assert_eq!(work_group.window_id, 20);
    assert!(
        work_group.title.contains("work-almanac"),
        "work group missing work-almanac: {}",
        work_group.title
    );

    let cleared = harness
        .run(&session, "return await neo.clearProfile();")
        .await?;
    assert_ne!(cleared["isError"], true, "{cleared}");
    harness.cdp.clear_calls();

    let resumed = harness
        .run(
            &session,
            &format!(
                "const t = await neo.task({def_id:?}); return {{ id: t.id, tab: (await t.newPage()).tabId }};"
            ),
        )
        .await?;
    assert_ne!(resumed["isError"], true, "{resumed}");
    let resumed_val = DesktopHarness::run_json(&resumed);
    assert_eq!(resumed_val["id"], json!(def_id));
    let def_tab = resumed_val["tab"].as_i64().unwrap_or(0);
    let def_group = harness
        .cdp
        .wait_for_group_with_tab(def_tab)
        .await
        .ok_or_else(|| anyhow::anyhow!("default group missing"))?;
    assert_eq!(def_group.window_id, 10);
    assert!(
        def_group.title.contains("default-atlas"),
        "resumed default group should keep default-atlas: {}",
        def_group.title
    );
    assert!(
        !def_group.title.contains("work-almanac"),
        "resumed default group leaked work-almanac: {}",
        def_group.title
    );
    let writes_json = serde_json::to_string(
        &harness
            .cdp
            .calls("Browser.createTabGroup")
            .into_iter()
            .chain(harness.cdp.calls("Browser.updateTabGroup"))
            .map(|call| call.params)
            .collect::<Vec<_>>(),
    )?;
    assert!(
        !writes_json.contains("work-almanac"),
        "resumed default writes leaked work-almanac: {writes_json}"
    );
    assert!(
        harness
            .cdp
            .groups()
            .iter()
            .any(|g| g.group_id == work_group.group_id && g.title.contains("work-almanac")),
        "work group title must stay intact"
    );

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn pending_rename_stays_inside_strict_window_pin_and_retries_when_authorized()
-> anyhow::Result<()> {
    let world = World::new(
        vec![profile("prof-default", "Personal", "Default", true)],
        vec![
            normal_window(10, "prof-default", Some("Default"), true),
            normal_window(11, "prof-default", Some("Default"), false),
        ],
        vec![
            tab(
                101,
                10,
                Some("prof-default"),
                Some("Default"),
                "https://win10.synthetic.test/",
            ),
            tab(
                111,
                11,
                Some("prof-default"),
                Some("Default"),
                "https://win11.synthetic.test/",
            ),
        ],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("test-strict-pin-pending-retry").await?;

    // Create a group in strict pin 11, then a group in strict pin 10.
    let pin11 = harness
        .run(
            &session,
            "return await neo.selectProfile({ windowId: 11, strict: true });",
        )
        .await?;
    assert_ne!(pin11["isError"], true, "{pin11}");
    let tab11 = DesktopHarness::run_json(
        &harness
            .run(
                &session,
                "const t = await neo.createTask('Window 11'); return (await t.newPage()).tabId;",
            )
            .await?,
    )
    .as_i64()
    .unwrap_or(0);
    let group_b = harness
        .cdp
        .wait_for_group_with_tab(tab11)
        .await
        .ok_or_else(|| anyhow::anyhow!("group B in window 11 missing"))?;
    assert_eq!(group_b.window_id, 11);

    let pin10 = harness
        .run(
            &session,
            "return await neo.selectProfile({ windowId: 10, strict: true });",
        )
        .await?;
    assert_ne!(pin10["isError"], true, "{pin10}");
    let tab10 = DesktopHarness::run_json(
        &harness
            .run(
                &session,
                "const t = await neo.createTask('Window 10'); return (await t.newPage()).tabId;",
            )
            .await?,
    )
    .as_i64()
    .unwrap_or(0);
    let group_a = harness
        .cdp
        .wait_for_group_with_tab(tab10)
        .await
        .ok_or_else(|| anyhow::anyhow!("group A in window 10 missing"))?;
    assert_eq!(group_a.window_id, 10);

    // Fail the first rename of group A so 'Only ten' remains pending on window 10.
    harness
        .cdp
        .set_fail_next_update_tab_group(Some(&group_a.group_id));
    let rename_a = harness
        .run(&session, "return (await neo.createTask('Only ten')).id;")
        .await?;
    assert_ne!(rename_a["isError"], true, "{rename_a}");
    let groups_after_fail = harness.cdp.groups();
    assert!(
        groups_after_fail
            .iter()
            .any(|g| g.group_id == group_a.group_id && !g.title.contains("only-ten")),
        "group A rename should have failed transiently"
    );

    // Pin strictly to window 11 and open a page: group B receives the tab and group A gets zero writes.
    let repin11 = harness
        .run(
            &session,
            "return await neo.selectProfile({ windowId: 11, strict: true });",
        )
        .await?;
    assert_ne!(repin11["isError"], true, "{repin11}");
    harness.cdp.clear_calls();
    let tab11_second = DesktopHarness::run_json(
        &harness
            .run(&session, "return (await context.newPage()).tabId;")
            .await?,
    )
    .as_i64()
    .unwrap_or(0);
    let grouped_b = harness
        .cdp
        .wait_for_group_with_tab(tab11_second)
        .await
        .ok_or_else(|| anyhow::anyhow!("second window-11 tab was not grouped"))?;
    assert_eq!(grouped_b.group_id, group_b.group_id);
    let pin11_writes: Vec<_> = harness
        .cdp
        .calls("Browser.updateTabGroup")
        .into_iter()
        .chain(harness.cdp.calls("Browser.addTabsToGroup"))
        .chain(harness.cdp.calls("Browser.createTabGroup"))
        .collect();
    assert!(
        pin11_writes
            .iter()
            .any(|call| call.params["groupId"].as_str() == Some(group_b.group_id.as_str())),
        "expected group write on pinned window 11 group: {pin11_writes:?}"
    );
    assert!(
        !pin11_writes
            .iter()
            .any(|call| call.params["groupId"].as_str() == Some(group_a.group_id.as_str())),
        "strict pin 11 wrote to out-of-pin group A: {pin11_writes:?}"
    );

    // Switching back to strict pin 10 retries and delivers the preserved pending 'Only ten' title.
    let repin10 = harness
        .run(
            &session,
            "return await neo.selectProfile({ windowId: 10, strict: true });",
        )
        .await?;
    assert_ne!(repin10["isError"], true, "{repin10}");
    harness.cdp.clear_calls();
    let tab10_second = DesktopHarness::run_json(
        &harness
            .run(&session, "return (await context.newPage()).tabId;")
            .await?,
    )
    .as_i64()
    .unwrap_or(0);
    let grouped_a = harness
        .cdp
        .wait_for_group_with_tab(tab10_second)
        .await
        .ok_or_else(|| anyhow::anyhow!("second window-10 tab was not grouped"))?;
    assert_eq!(grouped_a.group_id, group_a.group_id);
    assert!(
        grouped_a.title.contains("only-ten"),
        "pending rename did not retry once strict pin 10 ran: {}",
        grouped_a.title
    );
    assert!(
        harness
            .cdp
            .groups()
            .iter()
            .any(|g| g.group_id == group_b.group_id && g.title.contains("window-11")),
        "window 11 group title must stay untouched"
    );

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn dragged_group_receives_zero_writes_from_original_strict_pin_and_keeps_controls()
-> anyhow::Result<()> {
    for moved in [true, false] {
        let world = World::new(
            vec![profile("prof-default", "Personal", "Default", true)],
            vec![
                normal_window(10, "prof-default", Some("Default"), true),
                normal_window(11, "prof-default", Some("Default"), false),
            ],
            vec![
                tab(
                    101,
                    10,
                    Some("prof-default"),
                    Some("Default"),
                    "https://win10.synthetic.test/",
                ),
                tab(
                    111,
                    11,
                    Some("prof-default"),
                    Some("Default"),
                    "https://win11.synthetic.test/",
                ),
            ],
        );
        let harness = DesktopHarness::start(world, true).await?;
        let session = harness
            .connect(if moved {
                "test-drag-retry-moved"
            } else {
                "test-drag-retry-stationary"
            })
            .await?;

        let pin10 = harness
            .run(
                &session,
                "return await neo.selectProfile({ windowId: 10, strict: true });",
            )
            .await?;
        assert_ne!(pin10["isError"], true, "{pin10}");
        let first_tab = DesktopHarness::run_json(
            &harness
                .run(
                    &session,
                    "const t = await neo.createTask('First label'); return (await t.newPage()).tabId;",
                )
                .await?,
        )
        .as_i64()
        .unwrap_or(0);
        let original = harness
            .cdp
            .wait_for_group_with_tab(first_tab)
            .await
            .ok_or_else(|| anyhow::anyhow!("initial group in window 10 missing"))?;
        assert_eq!(original.window_id, 10);
        assert!(original.title.contains("first-label"), "{}", original.title);

        if moved {
            harness.cdp.move_group(&original.group_id, 11);
        }

        let repin10 = harness
            .run(
                &session,
                "return await neo.selectProfile({ windowId: 10, strict: true });",
            )
            .await?;
        assert_ne!(repin10["isError"], true, "{repin10}");
        harness.cdp.clear_calls();

        // Single run creates a new named task and opens two pages in window 10.
        let batch = harness
            .run(
                &session,
                r#"
                const t = await neo.createTask("Ten only");
                const windows = (await neo.listWindows()).windows.map(w => w.windowId);
                const groups = (await neo.listTabGroups()).groups.map(g => g.groupId);
                const a = await t.newPage();
                const b = await t.newPage();
                return { windows, groups, tabs: [a.tabId, b.tabId] };
                "#,
            )
            .await?;
        assert_ne!(batch["isError"], true, "{batch}");
        let val = DesktopHarness::run_json(&batch);
        assert_eq!(val["windows"], json!([10]));
        let tab_a = val["tabs"][0].as_i64().unwrap_or(0);
        let tab_b = val["tabs"][1].as_i64().unwrap_or(0);
        let group_a = harness
            .cdp
            .wait_for_group_with_tab(tab_a)
            .await
            .ok_or_else(|| anyhow::anyhow!("tab A was not grouped (moved={moved})"))?;
        let group_b = harness
            .cdp
            .wait_for_group_with_tab(tab_b)
            .await
            .ok_or_else(|| anyhow::anyhow!("tab B was not grouped (moved={moved})"))?;
        assert_eq!(group_a.group_id, group_b.group_id);
        assert_eq!(group_a.window_id, 10);
        assert!(group_a.title.contains("ten-only"), "{}", group_a.title);

        let writes: Vec<_> = harness
            .cdp
            .calls("Browser.updateTabGroup")
            .into_iter()
            .chain(harness.cdp.calls("Browser.addTabsToGroup"))
            .chain(harness.cdp.calls("Browser.createTabGroup"))
            .collect();
        let current_original = harness
            .cdp
            .groups()
            .into_iter()
            .find(|g| g.group_id == original.group_id)
            .ok_or_else(|| anyhow::anyhow!("original group vanished"))?;
        if moved {
            assert_ne!(group_a.group_id, original.group_id);
            assert!(
                current_original.title.contains("first-label")
                    && !current_original.title.contains("ten-only"),
                "moved group in window 11 was renamed by strict pin 10: {}",
                current_original.title
            );
            assert!(
                !writes
                    .iter()
                    .any(|call| call.params["groupId"].as_str() == Some(original.group_id.as_str())),
                "strict pin 10 wrote to moved group {}: {writes:?}",
                original.group_id
            );

            // Once authorized in window 11, naming retitles the moved group using current placement.
            let pin11 = harness
                .run(
                    &session,
                    "return await neo.selectProfile({ windowId: 11, strict: true });",
                )
                .await?;
            assert_ne!(pin11["isError"], true, "{pin11}");
            let rename11 = harness
                .run(&session, "return (await neo.createTask('Eleven now')).id;")
                .await?;
            assert_ne!(rename11["isError"], true, "{rename11}");
            let after11 = harness
                .cdp
                .groups()
                .into_iter()
                .find(|g| g.group_id == original.group_id)
                .ok_or_else(|| anyhow::anyhow!("moved group missing after pin 11 rename"))?;
            assert!(
                after11.title.contains("eleven-now"),
                "moved group was not retitled once authorized in window 11: {}",
                after11.title
            );
        } else {
            assert_eq!(group_a.group_id, original.group_id);
            assert!(
                current_original.title.contains("ten-only"),
                "stationary control was not retitled: {}",
                current_original.title
            );
        }

        harness.shutdown().await;
    }
    Ok(())
}

/// Check the same public rows that History reads, including redaction on a
/// host callback and an SDK operation that share no audit tool name.
#[tokio::test]
async fn history_links_only_the_failure_that_escaped_the_script() -> anyhow::Result<()> {
    let world = World::new(
        vec![
            profile("primary", "Personal", "Default", true),
            profile("second", "Shared", "Profile 2", true),
            profile("third", "Shared", "Profile 3", true),
        ],
        vec![normal_window(10, "primary", Some("Default"), true)],
        vec![tab(
            101,
            10,
            Some("primary"),
            Some("Default"),
            "https://example.test/",
        )],
    );
    let h = DesktopHarness::start(world, true).await?;
    let session = h.connect("history").await?;
    let selected = h.run(&session,
        "await neo.selectProfile({name:'Personal'}); return (await neo.getProfile()).nextRun.binding.browserProfileId"
    ).await?;
    assert_eq!(DesktopHarness::run_json(&selected), "primary");
    for name in ["profile-canary", "Shared"] {
        let reply = h
            .run(
                &session,
                &format!("return await neo.selectProfile({{name:'{name}'}})"),
            )
            .await?;
        assert_eq!(
            reply["_meta"]["com.browseros.neo/run"]["error"]["code"],
            "invalid_input"
        );
        let current = h
            .run(
                &session,
                "return (await neo.getProfile()).binding.browserProfileId",
            )
            .await?;
        assert_eq!(
            DesktopHarness::run_json(&current),
            "primary",
            "a rejected selection keeps the binding"
        );
    }
    // These fail before the host call or on window options alone. Both
    // still have a profile method, but neither proves a bad name or ID.
    for input in ["() => true", "{name:'Personal',strict:true}"] {
        let reply = h
            .run(
                &session,
                &format!("return await neo.selectProfile({input})"),
            )
            .await?;
        assert_eq!(
            reply["_meta"]["com.browseros.neo/run"]["error"]["code"],
            "invalid_input"
        );
    }
    let wait = "await Promise.all([page.waitForEvent('download',{timeout:100}), neo.getProfile()])";
    let timeout = h.run(&session, wait).await?;
    assert_eq!(
        timeout["_meta"]["com.browseros.neo/run"]["error"]["code"],
        "wait_timeout"
    );
    let caught = h
        .run(
            &session,
            &format!("try {{ {wait} }} catch {{ return true }}"),
        )
        .await?;
    assert_eq!(DesktopHarness::run_json(&caught), true);
    let thrown = h
        .run(
            &session,
            &format!("try {{ {wait} }} catch {{ throw new Error('throw-canary') }}"),
        )
        .await?;
    assert_eq!(thrown["isError"], true);
    let script = h.run(&session, "throw new Error('script-canary')").await?;
    assert_eq!(script["isError"], true);

    let base = h.base_url.trim_end_matches("/mcp");
    let log: Value = h
        .http
        .get(format!("{base}/api/v1/sessions/{session}"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let public = log.to_string();
    for secret in [
        "profile-canary",
        "throw-canary",
        "script-canary",
        "profile_not_found",
        "profile_ambiguous",
        timeout["_meta"]["com.browseros.neo/run"]["error"]["operationId"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing operation ID"))?,
    ] {
        assert!(
            !public.contains(secret),
            "a private error detail reached the session"
        );
    }
    let rows = log["dispatches"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing dispatches"))?;
    let mut parents = std::collections::BTreeMap::new();
    let mut children = Vec::new();
    let mut failed_runs = 0;
    let mut failed_steps = 0;
    for row in rows {
        let meta: Value = serde_json::from_str(row["resultMeta"].as_str().unwrap_or("{}"))?;
        if meta["isError"] != true {
            assert!(meta.get("scriptFailure").is_none());
            continue;
        }
        if row["toolName"] == "run" {
            failed_runs += 1;
            if let Some(reason) = meta["scriptFailure"].as_str() {
                parents.insert(row["dispatchKey"].to_string(), reason.to_owned());
            }
        } else {
            failed_steps += 1;
            if let Some(reason) = meta["scriptFailure"].as_str() {
                assert_eq!(row["argsJson"], r#"["[redacted]"]"#);
                match reason {
                    "invalidProfile" => assert_eq!(meta["browserMethod"], "neo.selectProfile"),
                    "eventTimeout" => assert_eq!(row["toolName"], "sdk.operation"),
                    _ => anyhow::bail!("unexpected History diagnosis"),
                }
                children.push((row["parentDispatchId"].to_string(), reason.to_owned()));
            }
        }
    }
    assert_eq!(
        (failed_runs, failed_steps),
        (7, 7),
        "retain caught and parent-only errors"
    );
    assert_eq!((parents.len(), children.len()), (5, 5));
    for (parent, reason) in children {
        assert_eq!(parents.remove(&parent), Some(reason));
    }
    h.shutdown().await;
    Ok(())
}
