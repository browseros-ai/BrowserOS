//! Drive the desktop MCP route and real script realm against a synthetic page.
//! Only the CDP replies are scripted, including a high-density viewport.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use claw_server::{ids::SessionId, services::help::HelpOpenParams};

const EXAMPLE: &str = "return await neo.annotatedScreenshot({ page })";

async fn desktop(picture: Result<String, String>) -> anyhow::Result<(DesktopHarness, String)> {
    let mut world = World::new(
        vec![profile("default", "Default", "Default", true)],
        vec![normal_window(10, "default", Some("Default"), true)],
        vec![tab(
            101,
            10,
            Some("default"),
            Some("Default"),
            "https://fixture.test/",
        )],
    );
    world.screenshot = Some(ScreenshotFixture {
        picture,
        scroll_y: 0.0,
    });
    let mut harness = DesktopHarness::start(world, false).await?;
    harness.base_url.push_str("?structured=1");
    let session = harness.connect("test-annotations").await?;
    Ok((harness, session))
}

fn overlay_scripts(cdp: &SyntheticCdp) -> Vec<String> {
    cdp.calls("Runtime.evaluate")
        .into_iter()
        .filter_map(|call| call.params["expression"].as_str().map(str::to_owned))
        .filter(|script| script.contains(SCREENSHOT_OVERLAY))
        .collect()
}

fn assert_removed(cdp: &SyntheticCdp) -> anyhow::Result<()> {
    let scripts = overlay_scripts(cdp);
    assert_eq!(scripts.len(), 2, "{scripts:?}");
    let token = scripts[0]
        .split_once("var token = ")
        .and_then(|(_, tail)| tail.split_once(';'))
        .map(|(token, _)| token)
        .ok_or_else(|| anyhow::anyhow!("overlay token missing"))?;
    assert!(scripts[1].contains(token) && scripts[1].contains(".remove()"));
    Ok(())
}

#[tokio::test]
async fn inline_and_large_images_keep_one_picture_with_clickable_labels() -> anyhow::Result<()> {
    for size in [8, 300_000] {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.resize(size, 42);
        let data = STANDARD.encode(bytes);
        let (harness, session) = desktop(Ok(data.clone())).await?;
        let script = format!(
            r"
            const shot = await (async () => {{ {EXAMPLE} }})()
            if (!(shot.image instanceof Uint8Array) || shot.image.length !== {size})
                throw new Error('expected screenshot bytes')
            return shot
        "
        );
        let result = harness.run(&session, &script).await?;
        assert_ne!(result["isError"], true, "{}", result["content"][0]);
        let content = result["content"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("missing content"))?;
        let mut images = content
            .iter()
            .enumerate()
            .filter(|(_, block)| block["type"] == "image");
        let (index, image) = images
            .next()
            .ok_or_else(|| anyhow::anyhow!("missing image"))?;
        assert!(images.next().is_none());
        assert_eq!(image["mimeType"], "image/png");
        assert!(image["data"] == data);
        let value = &result["structuredContent"]["value"];
        assert_eq!(
            value["image"],
            format!("[image at content[{index}] (image/png)]")
        );
        assert_eq!(DesktopHarness::run_json(&result), *value);
        let n = value["labels"][0]["n"]
            .as_i64()
            .ok_or_else(|| anyhow::anyhow!("missing label in {value}"))?;
        assert!(n > 0);
        assert_eq!(
            value["labels"],
            json!([{
                "n":n, "role":"button", "name":"Apply", "x":23.5, "y":70, "width":100, "height":28
            }])
        );
        assert_removed(&harness.cdp)?;
        assert!(overlay_scripts(&harness.cdp)[0].contains(&format!("\"number\":{n}")));
        harness.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn mouse_click_uses_the_visible_centre_before_and_after_scroll() -> anyhow::Result<()> {
    let (harness, session) = desktop(Ok("iVBORw0KGgo=".into())).await?;
    let script = r"
        for (const delta of [0, 80]) {
            if (delta) await page.mouse.wheel(0, delta)
            const { labels } = await neo.annotatedScreenshot({ page })
            const { x, y, width, height } = labels.find(l => l.name === 'Apply')
            await page.mouse.click(x + width / 2, y + height / 2)
        }
        return true
    ";
    let result = harness.run(&session, script).await?;
    assert_eq!(DesktopHarness::run_json(&result), true, "{result}");
    let presses = harness
        .cdp
        .calls("Input.dispatchMouseEvent")
        .into_iter()
        .filter(|event| event.params["type"] == "mousePressed")
        .map(|event| (event.params["x"].as_f64(), event.params["y"].as_f64()))
        .collect::<Vec<_>>();
    // The second box straddles the top edge. Its visible portion spans y = 0..18.
    assert_eq!(presses, [(Some(73.5), Some(84.0)), (Some(73.5), Some(9.0))]);
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn capture_failure_and_run_timeout_remove_the_overlay() -> anyhow::Result<()> {
    for cancel in [false, true] {
        let (harness, session) = desktop(Err("synthetic capture failure".into())).await?;
        let hold = cancel.then(|| harness.cdp.hold_next("Page.captureScreenshot"));
        let result = harness.run_with_timeout(&session, EXAMPLE, 2000).await?;
        assert_eq!(result["isError"], true, "{result}");
        if let Some((entered, release)) = hold {
            assert!(
                result["content"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("run_timeout"),
                "{result}"
            );
            tokio::time::timeout(Duration::from_secs(1), entered.notified()).await?;
            // Even with no CDP answer the dropped run must clean up independently.
            tokio::time::timeout(Duration::from_secs(3), async {
                while overlay_scripts(&harness.cdp).len() < 2 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await?;
            release.notify_one();
        }
        assert_removed(&harness.cdp)?;
        harness.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn refuses_unowned_forged_and_taken_over_pages_before_capture() -> anyhow::Result<()> {
    let (harness, session) = desktop(Err("must not capture".into())).await?;
    let check = |options: &str| {
        format!(
            r"
            try {{ await neo.annotatedScreenshot({options}) }}
            catch (e) {{ return [e.code, e.delivery] }}
            return 'accepted'
            "
        )
    };
    for (options, code) in [
        (
            "{ page: context.pages().find(p => p.tabId === 101) }",
            "page_not_in_task",
        ),
        ("{ page: 101 }", "invalid_input"),
        ("{ page, tabId: 101 }", "invalid_input"),
    ] {
        let result = harness.run(&session, &check(options)).await?;
        assert_eq!(
            DesktopHarness::run_json(&result),
            json!([code, "not_sent"]),
            "{result}"
        );
    }
    let opened = harness
        .run(
            &session,
            "const p = await context.newPage(); return p.tabId",
        )
        .await?;
    let tab = DesktopHarness::run_json(&opened)
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("missing page: {opened}"))?;
    let options = format!("{{ page: context.pages().find(p => p.tabId === {tab}) }}");
    let other = harness.connect("another-task").await?;
    let foreign = harness.run(&other, &check(&options)).await?;
    assert_eq!(
        DesktopHarness::run_json(&foreign),
        json!(["page_not_in_task", "not_sent"]),
        "{foreign}"
    );
    harness
        .state
        .help
        .open(
            &SessionId::new(&session),
            HelpOpenParams {
                request_id: "test".into(),
                reason: "test".into(),
                details: None,
                resume_hint: None,
                kind: None,
                browser_tab_id: Some(tab),
                url: None,
                title: None,
            },
        )
        .await;
    let result = harness.run(&session, &check(&options)).await?;
    assert_eq!(
        DesktopHarness::run_json(&result),
        json!(["owner_has_control", "not_sent"]),
        "{result}"
    );
    assert!(overlay_scripts(&harness.cdp).is_empty());
    assert!(
        harness
            .cdp
            .calls("Page.captureScreenshot")
            .iter()
            .all(|c| c.params["format"] != "png")
    );
    harness.shutdown().await;
    Ok(())
}
