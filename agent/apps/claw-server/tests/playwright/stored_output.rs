//! The real desktop MCP, SDK and task store with the synthetic CDP peer.

use std::{env, process::Command};

use super::desktop::{
    DesktopHarness, SavedFixture, ScreenshotFixture, World, normal_window, profile, tab,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

/// Execute the same advice given to a caller of a retired tool. Supply only
/// the bindings that came back from the earlier run.
fn example(encoding: &str, output_id: &Value, part: &Value) -> anyhow::Result<String> {
    let ledger: Value = serde_json::from_str(include_str!(
        "../../../../resources/skills/browserclaw/run-coverage.json"
    ))?;
    let code = ledger["read_output"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["action"] == encoding))
        .and_then(|row| row["example"].as_str())
        .ok_or_else(|| anyhow::anyhow!("missing {encoding} example"))?;
    Ok(format!(
        "const outputId = {output_id}, part = {part}; {code}"
    ))
}

#[tokio::test]
async fn stored_bytes_round_trip_across_runs() -> anyhow::Result<()> {
    // The public server reads its output root from the process environment.
    // Keep the test independent of both the user's store and concurrent tests.
    const CHILD: &str = "STORED_OUTPUT_FIXTURE";
    if env::var_os(CHILD).is_none() {
        let home = tempfile::tempdir()?;
        let result = Command::new(env::current_exe()?)
            .args([
                "--exact",
                "stored_output::stored_bytes_round_trip_across_runs",
                "--nocapture",
            ])
            .env_clear()
            .env(CHILD, "1")
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("BROWSEROS_OUTPUT_DIR", home.path().join("outputs"))
            .output()?;
        anyhow::ensure!(
            result.status.success() && home.path().join("outputs").exists(),
            "fixture failed:\n{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return Ok(());
    }
    let mut world = World::new(
        vec![profile("default", "Default", "Default", true)],
        vec![normal_window(10, "default", Some("Default"), true)],
        vec![tab(
            101,
            10,
            Some("default"),
            Some("Default"),
            "https://output.test/",
        )],
    );
    world.saved = Some(SavedFixture {
        loader: Some("initial"),
        malformed: false,
    });
    let mut harness = DesktopHarness::start(world, false).await?;
    harness.base_url.push_str("?structured=1");
    let description = harness.state.neo.tool_snapshot().description;
    let usage = description.split("\n\n").next().unwrap_or_default();
    assert!(usage.contains("Buffer.from(text)") && usage.contains("neo.readOutput"));
    let session = harness.connect("output-author").await?;
    let refused = harness.run(&session, "return 'x'.repeat(300000)").await?;
    let error = &refused["structuredContent"]["error"];
    assert_eq!(error["code"], "result_too_large", "{refused}");
    for hint in ["Buffer.from(text)", "neo.readOutput", "nextOffset"] {
        assert!(
            error["message"].as_str().is_some_and(|s| s.contains(hint)),
            "{error}"
        );
    }

    // Check both the static detector and native methods discovered at runtime.
    // No part, including an unpublished one, may reach the fresh store.
    for code in [
        "const password = 'synthetic'; return Buffer.from(password)",
        "await neo['listPay'+'mentCards']({}); return Buffer.alloc(300000)",
        "await neo.listCredentials({}); return Buffer.concat([Buffer.from('89504e470d0a1a0a', 'hex'), Buffer.alloc(300000)])",
    ] {
        let private = harness.run(&session, code).await?;
        let reply = &private["structuredContent"];
        assert_ne!(private["isError"], true, "{}", reply["error"]);
        assert!(reply.get("output").is_none());
        assert!(reply["value"].get("outputId").is_none());
        assert!(
            reply["outputError"]
                .as_str()
                .is_some_and(|s| s.contains("Sensitive runs"))
        );
        assert!(
            private["content"]
                .as_array()
                .is_some_and(|blocks| blocks.iter().any(|block| block["text"]
                    .as_str()
                    .is_some_and(|s| s.contains("Sensitive runs"))))
        );
    }
    assert!(!harness.cdp.calls("Payments.listCards").is_empty());
    let root = std::path::PathBuf::from(env::var("BROWSEROS_OUTPUT_DIR")?);
    assert!(!root.exists() || root.read_dir()?.next().is_none());

    let result = harness
        .run(
            &session,
            "return { note: Buffer.from('a界'.repeat(262144)), raw: Buffer.from([255,0,128,42,1]) }",
        )
        .await?;
    let value = &result["structuredContent"]["value"];
    let id = &value["note"]["outputId"];
    assert!(id.is_string(), "{result}");
    assert_eq!(value["raw"]["outputId"], *id);
    assert_ne!(value["note"]["part"], value["raw"]["part"]);
    assert_eq!(value["note"]["bytes"], 1024 * 1024);
    assert!(!result.to_string().contains("Blob bytes are not available"));
    assert_eq!(DesktopHarness::run_json(&result), *value);

    let list = format!("return await neo.readOutput({{ outputId: {id} }})");
    let listed = harness.run(&session, &list).await?;
    assert_eq!(
        listed["structuredContent"]["value"]["output"]["parts"],
        result["structuredContent"]["output"]["parts"]
    );
    let other = harness.connect("other-output-reader").await?;
    for (reader, code) in [
        (&other, list.as_str()),
        (
            &session,
            "return await neo.readOutput({ outputId: 'unknown' })",
        ),
    ] {
        let failed = harness.run(reader, code).await?;
        assert_eq!(failed["isError"], true, "{failed}");
        assert!(failed.to_string().contains("expired"), "{failed}");
    }
    // Each group is four bytes. A 65535-byte read ends inside a three-byte
    // character and must return the previous complete character instead.
    let mut text = String::new();
    let mut code = example("text", id, &value["note"]["part"])?;
    loop {
        let page = harness.run(&session, &code).await?;
        let chunk = &page["structuredContent"]["value"];
        let piece = chunk["text"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing text chunk: {page}"))?;
        assert!(piece.len() <= 65535 && !piece.is_empty());
        text.push_str(piece);
        if chunk["nextOffset"].is_null() {
            assert_eq!(chunk["eof"], true);
            break;
        }
        assert_eq!(chunk["nextOffset"], text.len());
        assert!(text.len() < 1024 * 1024);
        let args = json!({
            "outputId": id, "part": value["note"]["part"],
            "offset": chunk["nextOffset"], "limit": 65535,
        });
        code = format!("return await neo.readOutput({args})");
    }
    assert_eq!(text.len(), 1024 * 1024);
    assert!(
        text == "a界".repeat(262144),
        "the full UTF-8 result must survive paging"
    );

    let code = example("base64", id, &value["raw"]["part"])?;
    let whole = harness.run(&session, &code).await?;
    assert_eq!(whole["structuredContent"]["value"]["data"], "/wCAKgE=");
    let args = json!({"outputId":id, "part":value["raw"]["part"], "limit":1});
    let binary = harness
        .run(&session, &format!("return await neo.readOutput({args})"))
        .await?;
    let chunk = &binary["structuredContent"]["value"];
    assert_eq!(chunk["data"], "/wCAKg==");
    assert_eq!(chunk["nextOffset"], 4);
    let rest = json!({"outputId":id, "part":value["raw"]["part"], "offset":chunk["nextOffset"], "encoding":"base64"});
    let end = harness
        .run(&session, &format!("return await neo.readOutput({rest})"))
        .await?;
    assert_eq!(end["structuredContent"]["value"]["data"], "AQ==");
    assert_eq!(end["structuredContent"]["value"]["eof"], true);

    {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.resize(300_000, 42);
        let mut world = harness
            .cdp
            .world
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        world.saved = None;
        world.screenshot = Some(ScreenshotFixture {
            picture: Ok(STANDARD.encode(png)),
            scroll_y: 0.0,
        });
    }
    let picture = harness
        .run(&session, "return await neo.annotatedScreenshot({ page })")
        .await?;
    assert_eq!(
        picture["structuredContent"]["value"]["labels"][0]["name"],
        "Apply"
    );
    let output = &picture["structuredContent"]["output"];
    assert_eq!(output["parts"][0]["bytes"], 300_000);
    let code = example("image", &output["outputId"], &output["parts"][0]["name"])?;
    let read = harness.run(&session, &code).await?;
    assert!(
        read["structuredContent"].get("output").is_none(),
        "reading a picture must not publish another copy"
    );
    assert_eq!(
        read["structuredContent"]["value"]["outputId"],
        output["outputId"]
    );
    assert_eq!(read["content"][1]["mimeType"], "image/png");
    assert_eq!(read["content"][1], picture["content"][1]);
    assert_eq!(
        read["structuredContent"]["value"]["image"],
        "[image at content[1] (image/png)]"
    );
    harness.shutdown().await;
    Ok(())
}
