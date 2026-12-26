//! End-to-end acceptance tests for BOSM-35: person-only pages (BrowserOS cockpit / new-tab
//! documents and host-reserved consent tabs).

#[allow(dead_code)]
#[path = "support/desktop.rs"]
mod desktop;
#[path = "support/fake_decisions.rs"]
mod fake_decisions;

use browseros_core::TabId;
use claw_server::services::neo::host_method_specs;
use desktop::{
    DesktopHarness, DesktopOptions, SavedFixture, ScreenshotFixture, SyntheticGroup, World,
    normal_window, profile, tab,
};
use neo_server::hosted::{
    HostArgs,
    url_scheme::{COCKPIT_EXTENSION_ORIGIN, COCKPIT_PAGES, FILE_PAGES, REFUSED_INIT_SCRIPT_ERROR},
};
use serde_json::{Value, json};
use std::time::Duration;

fn default_world(tabs: Vec<desktop::SyntheticTab>) -> World {
    World::new(
        vec![profile("default", "Default", "Default", true)],
        vec![normal_window(10, "default", Some("Default"), true)],
        tabs,
    )
}

async fn run_json(harness: &DesktopHarness, session: &str, code: &str) -> anyhow::Result<Value> {
    let result = harness.run(session, code).await?;
    anyhow::ensure!(result["isError"] != true, "{result}");
    Ok(DesktopHarness::run_json(&result))
}

fn api_url(harness: &DesktopHarness, path: &str) -> anyhow::Result<url::Url> {
    Ok(url::Url::parse(&harness.base_url)?.join(path)?)
}

fn page_domain_calls(harness: &DesktopHarness) -> Vec<String> {
    let world = harness
        .cdp
        .world
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    world
        .calls
        .iter()
        .map(|call| call.method.clone())
        .filter(|method| {
            [
                "Page.navigate",
                "Page.captureScreenshot",
                "Page.navigateToHistoryEntry",
                "Runtime.evaluate",
                "Runtime.callFunctionOn",
                "Input.dispatchMouseEvent",
                "Input.dispatchKeyEvent",
                "Accessibility.",
                "Passwords.",
                "Payments.",
            ]
            .iter()
            .any(|prefix| method.starts_with(prefix))
        })
        .collect()
}

/// Acceptance #1: `neo.openTabInWindow` and `page.goto` with new-tab and cockpit extension URLs
/// (and `file:`) are refused and nothing opens.
#[tokio::test]
async fn open_tab_in_window_and_goto_refuse_cockpit_and_new_tab_urls() -> anyhow::Result<()> {
    let world = default_world(vec![tab(
        101,
        10,
        Some("default"),
        Some("Default"),
        "https://site.synthetic.test/",
    )]);
    let harness = DesktopHarness::start(world, false).await?;
    let session = harness.connect("cockpit-urls").await?;

    // Open a task-owned window so `neo.openTabInWindow` passes window ownership checks and hits
    // URL scheme validation directly.
    let owned_win: i64 = run_json(
        &harness,
        &session,
        "return (await neo.openWindow()).window.windowId;",
    )
    .await?
    .as_i64()
    .ok_or_else(|| anyhow::anyhow!("missing windowId"))?;

    harness.cdp.clear_calls();

    let cockpit_urls = [
        "chrome://newtab",
        "chrome://newtab/",
        "CHROME://NEW-TAB-PAGE/",
        "chrome://new-tab-page-third-party/",
        "chrome-untrusted://new-tab-page/",
        COCKPIT_EXTENSION_ORIGIN,
        "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc/newtab.html",
    ];
    let other_refused = [
        ("file:///etc/hosts", FILE_PAGES),
        ("javascript:alert(1)", "Neo does not open this URL"),
    ];

    for url in cockpit_urls {
        let out = run_json(
            &harness,
            &session,
            &format!(
                "let openErr = null; let gotoErr = null;
                 try {{ await neo.openTabInWindow({owned_win}, {url_json}); }} catch (e) {{ openErr = {{ code: e.code, delivery: e.delivery, message: e.message }}; }}
                 try {{ await page.goto({url_json}); }} catch (e) {{ gotoErr = {{ code: e.code, delivery: e.delivery, message: e.message }}; }}
                 return {{ openErr, gotoErr }};",
                url_json = json!(url),
            ),
        )
        .await?;
        for (label, err) in [
            ("openTabInWindow", &out["openErr"]),
            ("goto", &out["gotoErr"]),
        ] {
            assert_eq!(err["delivery"], "not_sent", "{label} {url}: {err}");
            assert!(
                err["message"]
                    .as_str()
                    .is_some_and(|msg| msg.contains(COCKPIT_PAGES)),
                "{label} {url} must report the cockpit rule: {err}"
            );
        }
    }

    for (url, expected) in other_refused {
        let out = run_json(
            &harness,
            &session,
            &format!(
                "try {{ await neo.openTabInWindow({owned_win}, {url_json}); return null; }}
                 catch (e) {{ return {{ delivery: e.delivery, message: e.message }}; }}",
                url_json = json!(url),
            ),
        )
        .await?;
        assert_eq!(out["delivery"], "not_sent", "{url}: {out}");
        assert!(
            out["message"]
                .as_str()
                .is_some_and(|msg| msg.contains(expected)),
            "{url}: {out}"
        );
    }

    assert!(
        harness.cdp.calls("Browser.createTab").is_empty(),
        "no tab may be created for refused URLs"
    );
    assert!(
        harness.cdp.calls("Page.navigate").is_empty(),
        "no navigation may be sent for refused URLs"
    );

    harness.shutdown().await;
    Ok(())
}

/// Acceptance #2 & #6: A script finds the person's already-open new-tab page in `context.pages()`.
/// Snapshot, read, click, type, evaluate and `javascript:` goto are all refused with one clear
/// message. Navigating it to `https://...` works, closing it works, and `task.newPage()` + `goto`
/// still works.
#[tokio::test]
async fn open_new_tab_page_refuses_reads_and_acts_but_allows_goto_and_close() -> anyhow::Result<()>
{
    let world = default_world(vec![
        tab(
            101,
            10,
            Some("default"),
            Some("Default"),
            "https://site.synthetic.test/",
        ),
        tab(
            102,
            10,
            Some("default"),
            Some("Default"),
            "chrome://newtab/",
        ),
        tab(
            103,
            10,
            Some("default"),
            Some("Default"),
            "chrome://new-tab-page/",
        ),
    ]);
    let harness = DesktopHarness::start(world, false).await?;
    let session = harness.connect("open-ntp").await?;

    let listed = run_json(
        &harness,
        &session,
        "return context.pages().map(p => ({ tabId: p.tabId, url: p.url() }));",
    )
    .await?;
    let ids: Vec<i64> = listed
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("pages not array"))?
        .iter()
        .filter_map(|p| p["tabId"].as_i64())
        .collect();
    assert!(
        ids.contains(&102),
        "already open new-tab page listed: {listed}"
    );
    assert!(
        ids.contains(&103),
        "already open new-tab-page listed: {listed}"
    );

    harness.cdp.clear_calls();

    let refusals = run_json(
        &harness,
        &session,
        "const ntp = context.pages().find(p => p.tabId === 102);
         const attempts = [
           ['snapshot', () => ntp.ariaSnapshot()],
           ['title', () => ntp.title()],
           ['content', () => ntp.content()],
           ['click', () => ntp.locator('button').click({ timeout: 500 })],
           ['fill', () => ntp.locator('input').fill('hello', { timeout: 500 })],
           ['type', () => ntp.keyboard.type('hello')],
           ['evaluate', () => ntp.evaluate(() => document.title)],
           ['jsGoto', () => ntp.goto('javascript:alert(1)')],
         ];
         const out = [];
         for (const [name, fn] of attempts) {
           try { await fn(); out.push({ name, ok: true }); }
           catch (e) { out.push({ name, ok: false, code: e.code, delivery: e.delivery, message: e.message }); }
         }
         return out;",
    )
    .await?;

    for row in refusals
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("refusals not array"))?
    {
        assert_eq!(row["ok"], false, "must refuse: {row}");
        assert_eq!(row["delivery"], "not_sent", "must not send: {row}");
        assert!(
            row["message"]
                .as_str()
                .is_some_and(|msg| msg.contains(COCKPIT_PAGES)),
            "must share one clear cockpit message: {row}"
        );
    }
    assert!(
        page_domain_calls(&harness).is_empty(),
        "no page-domain CDP calls may reach the cockpit tab: {:?}",
        page_domain_calls(&harness)
    );

    // Navigating the already-open new-tab page to an allowed web URL works.
    let moved_url = run_json(
        &harness,
        &session,
        "const ntp = context.pages().find(p => p.tabId === 102);
         await ntp.goto('https://example.synthetic.test/after-ntp');
         return ntp.url();",
    )
    .await?;
    assert_eq!(moved_url, json!("https://example.synthetic.test/after-ntp"));

    // Closing an already-open new-tab page works.
    let closed = run_json(
        &harness,
        &session,
        "const ntp = context.pages().find(p => p.tabId === 103);
         await ntp.close();
         return ntp.isClosed();",
    )
    .await?;
    assert_eq!(closed, json!(true));
    assert!(
        harness.cdp.tab(103).is_none(),
        "new-tab page 103 was closed"
    );

    // Acceptance #6: task.newPage() followed by goto still works.
    let task_url = run_json(
        &harness,
        &session,
        "const task = await neo.createTask('normal-work');
         const p = await task.newPage();
         await p.goto('https://task.synthetic.test/landing');
         return p.url();",
    )
    .await?;
    assert_eq!(task_url, json!("https://task.synthetic.test/landing"));

    harness.shutdown().await;
    Ok(())
}

/// Acceptance #3: `neo.readMarkdown`, `neo.annotatedScreenshot`, `neo.consoleHistory`, and
/// `neo.pursue` aimed at a cockpit tab are refused and return none of its content. Also walks
/// EVERY entry in `METHODS` and fails on any page-taking method not refused there.
#[tokio::test]
async fn every_page_taking_host_method_in_methods_refuses_cockpit_tabs() -> anyhow::Result<()> {
    let secret = "COCKPIT-TOP-SECRET-CONTENT-991";
    let mut world = default_world(vec![
        tab(
            101,
            10,
            Some("default"),
            Some("Default"),
            "https://site.synthetic.test/",
        ),
        tab(
            102,
            10,
            Some("default"),
            Some("Default"),
            "chrome://newtab/",
        ),
    ]);
    world.evaluation = Some((
        browseros_core::content_markdown::build_content_markdown_expression(
            &browseros_core::content_markdown::ContentMarkdownOptions {
                selector: None,
                viewport_only: None,
                include_links: None,
                include_images: None,
            },
        ),
        secret.to_owned(),
    ));
    world.console_history = vec![json!({
        "method": "Runtime.consoleAPICalled",
        "params": {
            "type": "error",
            "timestamp": 1,
            "args": [{ "type": "string", "value": secret }]
        }
    })];
    world.screenshot = Some(ScreenshotFixture {
        picture: Ok("cGl4ZWxz".to_owned()),
        scroll_y: 0.0,
    });
    world.saved = Some(SavedFixture::default());

    let decisions = fake_decisions::FakeDecisions::start().await?;
    let harness = DesktopHarness::start_configured(
        world,
        true,
        DesktopOptions {
            decisions_url: Some(decisions.url()?),
            ..DesktopOptions::default()
        },
    )
    .await?;
    let session = harness.connect("host-methods-cockpit").await?;

    // Create a task-owned tab in this session, then navigate it onto the cockpit so even
    // task-scoped host methods pass ownership checks and MUST be stopped by the cockpit rule.
    let task_cockpit_tab: i64 = run_json(
        &harness,
        &session,
        "const p = await context.newPage(); return p.tabId;",
    )
    .await?
    .as_i64()
    .ok_or_else(|| anyhow::anyhow!("missing tabId"))?;
    harness
        .cdp
        .navigate_tab(task_cockpit_tab, "chrome://newtab/");

    harness.cdp.clear_calls();

    // First verify the four named methods explicitly on both the person's new-tab page and the
    // task-owned cockpit tab, asserting zero secret content leaks.
    for (name, call_expr) in [
        ("neo.readMarkdown", "neo.readMarkdown({ page: p })"),
        (
            "neo.annotatedScreenshot",
            "neo.annotatedScreenshot({ page: p })",
        ),
        ("neo.consoleHistory", "neo.consoleHistory({ page: p })"),
        (
            "neo.pursue",
            "neo.pursue({ page: p, goal: 'read the cockpit secret' })",
        ),
    ] {
        let out = run_json(
            &harness,
            &session,
            &format!(
                "const p = context.pages().find(p => p.tabId === {task_cockpit_tab});
                 try {{
                   const val = await {call_expr};
                   return {{ ok: true, val }};
                 }} catch (e) {{
                   return {{ ok: false, code: e.code, delivery: e.delivery, message: e.message }};
                 }}"
            ),
        )
        .await?;
        assert_eq!(out["ok"], false, "{name} must refuse cockpit tab: {out}");
        assert_eq!(out["delivery"], "not_sent", "{name}: {out}");
        let msg = out["message"].as_str().unwrap_or_default();
        assert!(msg.contains(COCKPIT_PAGES), "{name}: {msg}");
        assert!(
            !msg.contains(secret),
            "{name} leaked cockpit content: {msg}"
        );
    }

    assert!(
        page_domain_calls(&harness).is_empty(),
        "no page read/capture/input CDP call may touch the cockpit tab: {:?}",
        page_domain_calls(&harness)
    );

    // Exhaustively walk EVERY entry in METHODS and fail on any page-taking method not refused on
    // the cockpit tab.
    let mut checked_page_methods = Vec::new();
    for (name, args) in host_method_specs() {
        let call_expr = match args {
            HostArgs::Value | HostArgs::Pair | HostArgs::Unavailable => continue,
            HostArgs::Page => format!("{name}(p)"),
            HostArgs::Pages => format!("{name}([p])"),
            HostArgs::ValuePages => format!("{name}('grp-1', [p])"),
            HostArgs::PagesField(field) => match name {
                "neo.createTabGroup" => format!("{name}({{ {field}: [p], title: 'x' }})"),
                _ => format!("{name}({{ {field}: [p] }})"),
            },
            HostArgs::PageField(field) | HostArgs::OptionalPageField(field) => match name {
                "neo.requestHelp" => format!("{name}({{ {field}: p, reason: 'check' }})"),
                "neo.pursue" => format!("{name}({{ {field}: p, goal: 'check' }})"),
                "neo.addCredential" => {
                    format!("{name}({{ {field}: p, username: 'u', password: 'pw' }})")
                }
                "neo.fillCredential" => {
                    format!("{name}({{ {field}: p, credentialId: 'cred-1' }})")
                }
                "neo.addPaymentCard" => format!(
                    "{name}({{ {field}: p, card: {{ number: '4111111111111111', expiryMonth: 12, expiryYear: 2030 }} }})"
                ),
                "neo.fillPaymentCard" => {
                    format!("{name}({{ {field}: p, cardId: 'card-1' }})")
                }
                _ => format!("{name}({{ {field}: p }})"),
            },
        };
        checked_page_methods.push(name);
        let out = run_json(
            &harness,
            &session,
            &format!(
                "const p = context.pages().find(p => p.tabId === {task_cockpit_tab});
                 try {{
                   const val = await {call_expr};
                   return {{ ok: true, val }};
                 }} catch (e) {{
                   return {{ ok: false, code: e.code, delivery: e.delivery, message: e.message }};
                 }}"
            ),
        )
        .await?;
        assert_eq!(
            out["ok"], false,
            "page-taking method {name} was NOT refused on a cockpit tab: {out}"
        );
        assert_eq!(out["delivery"], "not_sent", "{name}: {out}");
        assert!(
            out["message"]
                .as_str()
                .is_some_and(|msg| msg.contains(COCKPIT_PAGES)),
            "page-taking method {name} must fail with the cockpit refusal: {out}"
        );
    }

    assert!(
        checked_page_methods.len() >= 10,
        "expected every page-taking host method in METHODS to be tested, got {checked_page_methods:?}"
    );
    assert!(
        page_domain_calls(&harness).is_empty(),
        "none of {checked_page_methods:?} may send page-domain calls to the cockpit: {:?}",
        page_domain_calls(&harness)
    );

    // Also confirm moving a task tab to the cockpit extension origin itself refuses host methods.
    harness.cdp.navigate_tab(
        task_cockpit_tab,
        "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc/newtab.html",
    );
    let ext_out = run_json(
        &harness,
        &session,
        &format!(
            "const p = context.pages().find(p => p.tabId === {task_cockpit_tab});
             if (!p) return {{ excluded: true }};
             try {{ await neo.readMarkdown({{ page: p }}); return {{ ok: true }}; }}
             catch (e) {{ return {{ ok: false, delivery: e.delivery, message: e.message }}; }}"
        ),
    )
    .await?;
    assert_ne!(
        ext_out["ok"], true,
        "extension cockpit tab refused: {ext_out}"
    );

    harness.shutdown().await;
    Ok(())
}

/// Acceptance #4: A history step back onto the cockpit is refused through `page.goBack()`.
#[tokio::test]
async fn go_back_onto_cockpit_history_entry_is_refused() -> anyhow::Result<()> {
    let world = default_world(vec![tab(
        101,
        10,
        Some("default"),
        Some("Default"),
        "https://site.synthetic.test/page",
    )]);
    let harness = DesktopHarness::start(world, false).await?;
    let session = harness.connect("goback-cockpit").await?;

    for cockpit in [
        "chrome://newtab/",
        "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc/newtab.html",
    ] {
        harness.cdp.set_navigation_history(
            101,
            1,
            vec![cockpit, "https://site.synthetic.test/page"],
        );
        harness.cdp.clear_calls();
        let out = run_json(
            &harness,
            &session,
            "const p = context.pages().find(p => p.tabId === 101);
             try { await p.goBack(); return { ok: true }; }
             catch (e) { return { ok: false, code: e.code, delivery: e.delivery, message: e.message }; }",
        )
        .await?;
        assert_eq!(out["ok"], false, "{cockpit}: {out}");
        assert_eq!(out["delivery"], "not_sent", "{cockpit}: {out}");
        assert!(
            out["message"]
                .as_str()
                .is_some_and(|msg| msg.contains(COCKPIT_PAGES)),
            "{cockpit}: {out}"
        );
        assert!(
            harness.cdp.calls("Page.navigateToHistoryEntry").is_empty(),
            "goBack onto {cockpit} must not step history"
        );
    }

    harness.shutdown().await;
    Ok(())
}

/// Acceptance #7, #9, #10, #11: A host-reserved tab is reserved while still blank before
/// navigation, absent from `context.pages()`, `neo.activeTab()`, `neo.listWindows()`,
/// `neo.listTabGroups()`, and `neo.recentHistory()`; its popups and popups-of-popups inherit
/// reservation; navigating it to another site or `about:blank` keeps it hidden; and a guessed tab
/// id is answered identically to an absent/foreign tab.
#[tokio::test]
async fn host_reserved_tab_and_popups_stay_hidden_across_listings_history_and_navigations()
-> anyhow::Result<()> {
    let world = default_world(vec![tab(
        101,
        10,
        Some("default"),
        Some("Default"),
        "https://work.synthetic.test/",
    )]);
    let harness = DesktopHarness::start(world, false).await?;
    let session = harness.connect("reserved-tab").await?;

    let consent_url = "https://consent.provider.test/oauth?state=secret123";
    let second_url = "https://account.provider.test/done";
    let popup_url = "https://idp.provider.test/mfa";
    let nested_popup_url = "https://idp.provider.test/passkey";

    harness.cdp.clear_calls();
    let (reserved_tab, _target) = harness
        .state
        .open_reserved_tab(consent_url, Some(10), true)
        .await?;

    // Verify reserve-while-blank ordering: Browser.createTab opened about:blank, then Page.navigate
    // moved it to consent_url.
    let creates = harness.cdp.calls("Browser.createTab");
    assert_eq!(creates.len(), 1);
    assert_eq!(
        creates[0].params["url"], "about:blank",
        "tab must be created blank before reserving and navigating"
    );
    let navs = harness.cdp.calls("Page.navigate");
    assert_eq!(navs.len(), 1);
    assert_eq!(navs[0].params["url"], consent_url);
    assert!(harness.state.neo.is_host_reserved(reserved_tab));

    // Put the reserved tab into a group alongside tab 101 to test listTabGroups filtering too,
    // and add its URL to browser history.
    {
        let mut world = harness
            .cdp
            .world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        world.groups.push(SyntheticGroup {
            group_id: "grp-mixed".to_owned(),
            window_id: 10,
            title: "Mixed".to_owned(),
        });
        for t in &mut world.tabs {
            if t.tab_id == 101 || t.tab_id == reserved_tab.0 {
                t.group_id = Some("grp-mixed".to_owned());
            }
        }
    }
    harness
        .cdp
        .add_history_entry(consent_url, "Provider Consent");
    harness
        .cdp
        .add_history_entry("https://visible.synthetic.test/docs", "Public Docs");

    // Focused reserved tab: absent from context.pages(), activeTab, listWindows, listTabGroups,
    // and recentHistory.
    let snapshot = run_json(
        &harness,
        &session,
        "return {
           pages: context.pages().map(p => p.tabId),
           active: (await neo.activeTab()).tab,
           windows: (await neo.listWindows()).windows,
           groups: (await neo.listTabGroups()).groups,
           history: (await neo.recentHistory()).entries.map(e => e.url),
         };",
    )
    .await?;

    let pages: Vec<i64> = snapshot["pages"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("pages not array"))?
        .iter()
        .filter_map(Value::as_i64)
        .collect();
    assert!(
        !pages.contains(&reserved_tab.0),
        "reserved in pages: {snapshot}"
    );
    assert_eq!(
        snapshot["active"],
        Value::Null,
        "focused reserved tab must not be returned by neo.activeTab: {snapshot}"
    );
    let win10 = snapshot["windows"]
        .as_array()
        .and_then(|wins| wins.iter().find(|w| w["windowId"] == 10))
        .ok_or_else(|| anyhow::anyhow!("window 10 missing: {snapshot}"))?;
    assert_eq!(
        win10["tabCount"], 1,
        "window tabCount must exclude reserved tab: {win10}"
    );
    assert!(
        win10.get("activeTabId").is_none(),
        "window activeTabId must omit focused reserved tab: {win10}"
    );
    let group_tabs: Vec<i64> = snapshot["groups"][0]["tabIds"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("group tabIds missing"))?
        .iter()
        .filter_map(Value::as_i64)
        .collect();
    assert_eq!(
        group_tabs,
        vec![101],
        "listTabGroups must omit reserved tab"
    );
    let history: Vec<&str> = snapshot["history"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("history missing"))?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(history.contains(&"https://visible.synthetic.test/docs"));
    assert!(
        !history.contains(&consent_url),
        "recentHistory must omit reserved tab URL while reserved: {history:?}"
    );

    // Acceptance #10: Popup opened by reserved tab (in a new popup window) and popup opened by
    // that popup BOTH inherit reservation.
    let popup1 = harness.cdp.emit_popup(reserved_tab.0, true, popup_url)?;
    let popup2 = harness
        .cdp
        .emit_popup(popup1.tab_id, false, nested_popup_url)?;
    harness.cdp.add_history_entry(popup_url, "MFA Popup");
    harness
        .cdp
        .add_history_entry(nested_popup_url, "Passkey Popup");

    // Allow tab_watch to process the two Target.targetCreated events.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !(harness.state.neo.is_host_reserved(TabId(popup1.tab_id))
        && harness.state.neo.is_host_reserved(TabId(popup2.tab_id)))
    {
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "popups did not inherit host reservation in time"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let after_popups = run_json(
        &harness,
        &session,
        "return {
           pages: context.pages().map(p => p.tabId),
           windows: (await neo.listWindows()).windows.map(w => ({ id: w.windowId, count: w.tabCount })),
           history: (await neo.recentHistory()).entries.map(e => e.url),
         };",
    )
    .await?;
    let pages: Vec<i64> = after_popups["pages"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("pages"))?
        .iter()
        .filter_map(Value::as_i64)
        .collect();
    assert!(!pages.contains(&reserved_tab.0));
    assert!(!pages.contains(&popup1.tab_id));
    assert!(!pages.contains(&popup2.tab_id));
    let listed_window_ids: Vec<i64> = after_popups["windows"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("windows"))?
        .iter()
        .filter_map(|w| w["id"].as_i64())
        .collect();
    assert!(
        !listed_window_ids.contains(&popup1.window_id),
        "popup window holding only reserved popups must be omitted from listWindows: {after_popups}"
    );
    let history: Vec<&str> = after_popups["history"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("history"))?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(!history.contains(&popup_url));
    assert!(!history.contains(&nested_popup_url));

    // Acceptance #11: Navigating the reserved tab to another site and then back to about:blank
    // leaves it absent from every listing, and its visited addresses stay omitted from history.
    harness.cdp.navigate_tab(reserved_tab.0, second_url);
    harness.cdp.add_history_entry(second_url, "Account Done");
    tokio::time::sleep(Duration::from_millis(100)).await;
    harness.cdp.navigate_tab(reserved_tab.0, "about:blank");
    tokio::time::sleep(Duration::from_millis(100)).await;

    let after_navs = run_json(
        &harness,
        &session,
        "return {
           pages: context.pages().map(p => p.tabId),
           active: (await neo.activeTab()).tab,
           windows: (await neo.listWindows()).windows,
           history: (await neo.recentHistory()).entries.map(e => e.url),
         };",
    )
    .await?;
    let pages: Vec<i64> = after_navs["pages"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("pages"))?
        .iter()
        .filter_map(Value::as_i64)
        .collect();
    assert!(
        !pages.contains(&reserved_tab.0),
        "reserved tab must stay hidden even after navigating to another site and about:blank"
    );
    assert_eq!(after_navs["active"], Value::Null);
    let history: Vec<&str> = after_navs["history"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("history"))?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(!history.contains(&consent_url));
    assert!(!history.contains(&second_url));

    // Acceptance #7 (guessed tab id answered identically to foreign/unknown tab):
    // Forge a page handle for the reserved tab and compare its error to a guessed nonexistent id.
    let guessed = run_json(
        &harness,
        &session,
        &format!(
            "const attempt = async (tab) => {{
               const fake = Object.create(Object.getPrototypeOf(context.pages()[0]));
               fake._tab = tab;
               try {{ await neo.readMarkdown({{ page: fake }}); return {{ ok: true }}; }}
               catch (e) {{ return {{ ok: false, code: e.code, delivery: e.delivery, message: e.message }}; }}
             }};
             return {{
               reserved: await attempt({reserved}),
               popup: await attempt({popup}),
               unknown: await attempt(999999),
             }};",
            reserved = reserved_tab.0,
            popup = popup2.tab_id,
        ),
    )
    .await?;
    assert_eq!(guessed["reserved"]["ok"], false);
    assert_eq!(guessed["reserved"], guessed["unknown"]);
    assert_eq!(guessed["popup"], guessed["unknown"]);

    harness.shutdown().await;
    Ok(())
}

/// Acceptance #8: In a window holding a reserved tab, `neo.openTabInWindow` and `neo.closeWindow`
/// behave exactly as they do in any other normal window (unlike Neo's blank-tab window).
#[tokio::test]
async fn window_holding_reserved_tab_behaves_normally_for_open_and_close() -> anyhow::Result<()> {
    let world = default_world(vec![tab(
        101,
        10,
        Some("default"),
        Some("Default"),
        "https://survivor.synthetic.test/",
    )]);
    let harness = DesktopHarness::start(world, false).await?;
    let session = harness.connect("reserved-window").await?;

    let win_id: i64 = run_json(
        &harness,
        &session,
        "return (await neo.openWindow()).window.windowId;",
    )
    .await?
    .as_i64()
    .ok_or_else(|| anyhow::anyhow!("missing windowId"))?;

    // Open a host-reserved tab in that window, focused!
    let (reserved_tab, _) = harness
        .state
        .open_reserved_tab("https://consent.provider.test/login", Some(win_id), true)
        .await?;
    assert!(harness.state.neo.is_host_reserved(reserved_tab));

    // `neo.openTabInWindow` must succeed in the window holding the reserved tab.
    let opened = run_json(
        &harness,
        &session,
        &format!(
            "return await neo.openTabInWindow({win_id}, 'https://example.synthetic.test/in-win');"
        ),
    )
    .await?;
    assert!(
        opened["tabId"].as_i64().is_some(),
        "openTabInWindow must succeed in a window holding a reserved tab: {opened}"
    );

    // `neo.closeWindow` must also succeed (since window 10 survives).
    let closed = run_json(
        &harness,
        &session,
        &format!("return await neo.closeWindow({win_id});"),
    )
    .await?;
    assert!(closed.is_object(), "closeWindow succeeded: {closed}");
    assert!(
        harness
            .cdp
            .windows()
            .iter()
            .all(|window| window.id != win_id),
        "window {win_id} was closed"
    );

    harness.shutdown().await;
    Ok(())
}

/// Acceptance #12: Recording events posted to `POST /api/v1/recordings/events` for a reserved tab,
/// its popup, or its popup's popup are dropped and write zero bytes.
#[tokio::test]
async fn recording_events_for_reserved_tab_and_popups_write_zero_bytes() -> anyhow::Result<()> {
    let world = default_world(vec![tab(
        101,
        10,
        Some("default"),
        Some("Default"),
        "https://normal.synthetic.test/",
    )]);
    let harness = DesktopHarness::start(world, false).await?;

    let (reserved_tab, _) = harness
        .state
        .open_reserved_tab("https://consent.provider.test/authorize", Some(10), true)
        .await?;
    let popup1 = harness
        .cdp
        .emit_popup(reserved_tab.0, false, "https://idp.provider.test/mfa")?;
    let popup2 =
        harness
            .cdp
            .emit_popup(popup1.tab_id, false, "https://idp.provider.test/confirm")?;

    // Wait for both neo's tab_watch and claw-server's tab_registry to observe the popups.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !(harness.state.neo.is_host_reserved(TabId(popup1.tab_id))
        && harness.state.neo.is_host_reserved(TabId(popup2.tab_id)))
    {
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "popups did not inherit reservation in time"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let recordings_dir = harness.state.config.browserclaw_dir.join("recordings");
    let replays_dir = harness.state.config.browserclaw_dir.join("replays");
    let dir_bytes = |path: &std::path::Path| -> u64 {
        fn walk(dir: &std::path::Path) -> u64 {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return 0;
            };
            let mut total = 0;
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    total += walk(&p);
                } else if let Ok(meta) = entry.metadata() {
                    total += meta.len();
                }
            }
            total
        }
        walk(path)
    };

    assert_eq!(
        dir_bytes(&recordings_dir),
        0,
        "recordings directory starts empty"
    );
    assert_eq!(dir_bytes(&replays_dir), 0, "replays directory starts empty");

    let post_events = |tab_id: i64, doc_hex: &str, batch: &str| {
        let http = harness.http.clone();
        let url = api_url(&harness, "/api/v1/recordings/events");
        let doc = doc_hex.to_owned();
        let batch = batch.to_owned();
        async move {
            let response = http
                .post(url?)
                .header("content-type", "application/x-ndjson")
                .header("x-recording-tab-id", tab_id.to_string())
                .header("x-recording-document-id", doc)
                .header("x-recording-batch-id", batch)
                .body("{\"ts\":1700000000001,\"type\":\"click\",\"data\":{\"secret\":\"oauth-code\"}}\n")
                .send()
                .await?
                .error_for_status()?;
            Ok::<Value, anyhow::Error>(response.json().await?)
        }
    };

    for (idx, tab_id) in [reserved_tab.0, popup1.tab_id, popup2.tab_id]
        .into_iter()
        .enumerate()
    {
        let doc = format!("{:032x}", idx + 1);
        let body = post_events(tab_id, &doc, &format!("batch-{idx}")).await?;
        assert_eq!(
            body["accepted"], 0,
            "tab {tab_id} must accept 0 events: {body}"
        );
        assert_eq!(
            body["stop"], true,
            "tab {tab_id} must tell recorder to stop: {body}"
        );
    }

    assert_eq!(
        dir_bytes(&recordings_dir) + dir_bytes(&replays_dir),
        0,
        "reserved tab and popup recordings must write zero bytes to disk"
    );

    // Control: a normal non-reserved tab DOES accept and persist bytes.
    let normal_body = post_events(101, &"a".repeat(32), "batch-normal").await?;
    assert_eq!(
        normal_body["accepted"], 1,
        "normal tab accepted: {normal_body}"
    );
    assert!(
        dir_bytes(&recordings_dir) + dir_bytes(&replays_dir) > 0,
        "control normal tab wrote bytes to recordings store"
    );

    harness.shutdown().await;
    Ok(())
}

/// Acceptance #5 & S6 regression (JS document-start execution check): The exact
/// `Page.addScriptToEvaluateOnNewDocument` scripts emitted by `context.addInitScript`,
/// `page.addInitScript` (string strict-mode, string sloppy-mode, and function forms), and
/// `page.exposeBinding` on a website tab must:
/// - skip/abort on cockpit, new-tab, `file:`, and cockpit-ancestor iframe documents and delete
///   `__playwright__binding__` there, and
/// - preserve classic script `"use strict"` directives and top-level `const`/`let` bindings for
///   subsequent scripts on an ordinary HTTPS document.
#[tokio::test]
async fn guarded_init_scripts_and_bindings_do_not_run_on_cockpit_documents() -> anyhow::Result<()> {
    let world = default_world(vec![tab(
        101,
        10,
        Some("default"),
        Some("Default"),
        "https://site.synthetic.test/",
    )]);
    let harness = DesktopHarness::start(world, false).await?;
    let session = harness.connect("init-script-guard").await?;

    harness.cdp.clear_calls();
    let _ = run_json(
        &harness,
        &session,
        r#"const p = context.pages().find(p => p.tabId === 101);
           await context.addInitScript("'use strict';\nconst ctxShowtime = 7;\nglobalThis.__ctxStrict = (function () { return this === undefined; })();\nglobalThis.__ctxInitRan = true;");
           await p.addInitScript("'use strict';\nconst initialShowtime = 19;\nglobalThis.__pageStrict = (function () { return this === undefined; })();\nglobalThis.__stringInitRan = true;");
           await p.addInitScript("'use strict'\n!function () { globalThis.__asiBangStrict = this === undefined; }();\nconst asiBangShowtime = 23;");
           await p.addInitScript("'use strict'\n!= 'other';\n!function () { globalThis.__ineqStrict = this === undefined; }();\nconst ineqShowtime = 29;");
           await p.addInitScript("'use strict'\n!== 'other';\n!function () { globalThis.__strictIneqStrict = this === undefined; }();\nconst strictIneqShowtime = 31;");
           await p.addInitScript("let sloppyBinding = 'ok';\nglobalThis.__sloppyIsGlobal = (function () { return this === globalThis; })();");
           await p.addInitScript(() => { globalThis.__initRan = true; });
           await p.exposeBinding('secretBridge', () => 'leak');
           return true;"#,
    )
    .await?;

    let all_new_doc_scripts: Vec<String> = harness
        .cdp
        .calls("Page.addScriptToEvaluateOnNewDocument")
        .into_iter()
        .filter_map(|call| call.params["source"].as_str().map(str::to_owned))
        .collect();
    // Run-end cleanup registers `removeBinding` with `runImmediately: true` and removes it; verify
    // it is guarded too, and run the active-run scripts (context + page init scripts + controller +
    // binding stub) in order to simulate a document load while the run is live.
    for script in &all_new_doc_scripts {
        assert!(
            script.contains("pjimfkbpehlcllblajnpfamdfjhhlgkc"),
            "every Page.addScriptToEvaluateOnNewDocument script must carry the cockpit guard: {script}"
        );
    }
    let new_doc_scripts: Vec<String> = all_new_doc_scripts
        .into_iter()
        .filter(|source| !source.contains("removeBinding(\"secretBridge\")"))
        .collect();
    assert!(
        new_doc_scripts.len() >= 9,
        "expected 7 user init scripts + binding controller + binding stub, got {}",
        new_doc_scripts.len()
    );

    #[derive(Debug)]
    struct DocResult {
        init_ran: bool,
        ctx_init_ran: bool,
        string_init_ran: bool,
        asi_bang_ran: bool,
        ineq_ran: bool,
        strict_ineq_ran: bool,
        binding_present: bool,
        raw_binding_present: bool,
        ctx_strict: bool,
        page_strict: bool,
        asi_bang_strict: bool,
        ineq_strict: bool,
        strict_ineq_strict: bool,
        sloppy_is_global: bool,
        later_ctx_type: String,
        later_page_type: String,
        later_asi_bang_type: String,
        later_ineq_type: String,
        later_strict_ineq_type: String,
        later_sloppy_type: String,
        blocked_throws: usize,
    }

    let run_in_document = |href: &str,
                           ancestor_origins: &[&str],
                           expect_refused: bool|
     -> anyhow::Result<DocResult> {
        let runtime = rquickjs::Runtime::new()?;
        let context = rquickjs::Context::full(&runtime)?;
        context.with(|ctx| -> anyhow::Result<DocResult> {
            let ancestors_json = serde_json::to_string(ancestor_origins)?;
            let setup = format!(
                "globalThis.window = globalThis;
                 globalThis.self = globalThis;
                 globalThis.top = globalThis;
                 globalThis.location = {{ href: {href_json}, ancestorOrigins: {ancestors_json} }};
                 globalThis.__playwright__binding__ = () => {{}};",
                href_json = serde_json::to_string(href)?,
            );
            ctx.eval::<(), _>(setup)
                .map_err(|err| anyhow::anyhow!("setup failed: {err}"))?;
            let mut blocked_throws = 0usize;
            for source in &new_doc_scripts {
                let mut classic_opts = rquickjs::context::EvalOptions::default();
                classic_opts.global = true;
                classic_opts.strict = false;
                match ctx.eval_with_options::<(), _>(source.as_str(), classic_opts) {
                    Ok(()) => {}
                    Err(_) if expect_refused => {
                        let caught = ctx.catch();
                        let msg = caught
                            .as_exception()
                            .and_then(|ex| ex.message())
                            .unwrap_or_default();
                        assert!(
                            msg.contains(REFUSED_INIT_SCRIPT_ERROR),
                            "unexpected error on refused document {href}: {msg}"
                        );
                        blocked_throws += 1;
                    }
                    Err(err) => {
                        return Err(anyhow::anyhow!("new-doc script failed on {href}: {err}"));
                    }
                }
            }
            let init_ran: bool = ctx.eval("Boolean(globalThis.__initRan)")?;
            let ctx_init_ran: bool = ctx.eval("Boolean(globalThis.__ctxInitRan)")?;
            let string_init_ran: bool = ctx.eval("Boolean(globalThis.__stringInitRan)")?;
            let asi_bang_ran: bool = ctx.eval("typeof globalThis.__asiBangStrict === 'boolean'")?;
            let ineq_ran: bool = ctx.eval("typeof globalThis.__ineqStrict === 'boolean'")?;
            let strict_ineq_ran: bool =
                ctx.eval("typeof globalThis.__strictIneqStrict === 'boolean'")?;
            let binding_present: bool =
                ctx.eval("typeof globalThis.secretBridge === 'function'")?;
            let raw_binding_present: bool =
                ctx.eval("typeof globalThis.__playwright__binding__ === 'function'")?;
            let ctx_strict: bool = ctx.eval("Boolean(globalThis.__ctxStrict)")?;
            let page_strict: bool = ctx.eval("Boolean(globalThis.__pageStrict)")?;
            let asi_bang_strict: bool = ctx.eval("Boolean(globalThis.__asiBangStrict)")?;
            let ineq_strict: bool = ctx.eval("Boolean(globalThis.__ineqStrict)")?;
            let strict_ineq_strict: bool = ctx.eval("Boolean(globalThis.__strictIneqStrict)")?;
            let sloppy_is_global: bool = ctx.eval("Boolean(globalThis.__sloppyIsGlobal)")?;
            // Subsequent script in the same context checks top-level lexical declarations.
            let later_ctx_type: String = ctx
                .eval("(() => { try { return typeof ctxShowtime; } catch { return 'tdz'; } })()")?;
            let later_page_type: String = ctx.eval(
                "(() => { try { return typeof initialShowtime; } catch { return 'tdz'; } })()",
            )?;
            let later_asi_bang_type: String = ctx.eval(
                "(() => { try { return typeof asiBangShowtime; } catch { return 'tdz'; } })()",
            )?;
            let later_ineq_type: String = ctx.eval(
                "(() => { try { return typeof ineqShowtime; } catch { return 'tdz'; } })()",
            )?;
            let later_strict_ineq_type: String = ctx.eval(
                "(() => { try { return typeof strictIneqShowtime; } catch { return 'tdz'; } })()",
            )?;
            let later_sloppy_type: String = ctx.eval(
                "(() => { try { return typeof sloppyBinding; } catch { return 'tdz'; } })()",
            )?;
            Ok(DocResult {
                init_ran,
                ctx_init_ran,
                string_init_ran,
                asi_bang_ran,
                ineq_ran,
                strict_ineq_ran,
                binding_present,
                raw_binding_present,
                ctx_strict,
                page_strict,
                asi_bang_strict,
                ineq_strict,
                strict_ineq_strict,
                sloppy_is_global,
                later_ctx_type,
                later_page_type,
                later_asi_bang_type,
                later_ineq_type,
                later_strict_ineq_type,
                later_sloppy_type,
                blocked_throws,
            })
        })
    };

    for (href, ancestors) in [
        (
            "chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc/newtab.html",
            &[][..],
        ),
        ("chrome://newtab/", &[][..]),
        ("chrome://new-tab-page/", &[][..]),
        ("file:///etc/hosts", &[][..]),
        (
            "https://embed.example/frame",
            &["chrome-extension://pjimfkbpehlcllblajnpfamdfjhhlgkc"][..],
        ),
    ] {
        let res = run_in_document(href, ancestors, true)?;
        assert!(
            !res.init_ran
                && !res.ctx_init_ran
                && !res.string_init_ran
                && !res.asi_bang_ran
                && !res.ineq_ran
                && !res.strict_ineq_ran,
            "no user init script may run on person-only document {href}: {res:?}"
        );
        assert!(
            res.blocked_throws >= 7,
            "every user init script must abort via the person-only guard on {href}: {res:?}"
        );
        assert!(
            !res.binding_present,
            "exposed binding must NOT be installed on person-only document {href}"
        );
        assert!(
            !res.raw_binding_present,
            "raw __playwright__binding__ must be cleared on person-only document {href}"
        );
    }

    // Control: on an ordinary HTTPS document, every init script runs with classic script semantics
    // (strict mode preserved where declared, sloppy mode where omitted, top-level const/let visible
    // to later scripts) and the binding installs normally.
    let res = run_in_document("https://site.synthetic.test/", &[], false)?;
    assert_eq!(res.blocked_throws, 0);
    assert!(
        res.init_ran
            && res.ctx_init_ran
            && res.string_init_ran
            && res.asi_bang_ran
            && res.ineq_ran
            && res.strict_ineq_ran
    );
    assert!(res.ctx_strict, "context strict-mode directive preserved");
    assert!(res.page_strict, "page strict-mode directive preserved");
    assert!(
        res.asi_bang_strict,
        "newline before unary `!` must preserve `'use strict'` directive"
    );
    assert!(
        !res.ineq_strict,
        "`'use strict'\\n!= ...` must remain a non-directive sloppy expression"
    );
    assert!(
        !res.strict_ineq_strict,
        "`'use strict'\\n!== ...` must remain a non-directive sloppy expression"
    );
    assert!(
        res.sloppy_is_global,
        "sloppy-mode script remains non-strict"
    );
    assert_eq!(
        res.later_ctx_type, "number",
        "subsequent script must see context init script's top-level const"
    );
    assert_eq!(
        res.later_page_type, "number",
        "subsequent script must see page init script's top-level const"
    );
    assert_eq!(
        res.later_asi_bang_type, "number",
        "subsequent script must see unary-bang strict init script's top-level const"
    );
    assert_eq!(
        res.later_ineq_type, "number",
        "subsequent script must see `!=` continuation init script's top-level const"
    );
    assert_eq!(
        res.later_strict_ineq_type, "number",
        "subsequent script must see `!==` continuation init script's top-level const"
    );
    assert_eq!(
        res.later_sloppy_type, "string",
        "subsequent script must see sloppy init script's top-level let"
    );
    assert!(res.binding_present);
    assert!(res.raw_binding_present);

    harness.shutdown().await;
    Ok(())
}
