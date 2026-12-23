//! Exercise saved-flow upgrades and repairs through the desktop run host with synthetic CDP.
#[allow(dead_code)]
#[path = "support/desktop.rs"]
mod desktop;

use claw_server::services::{
    flow::{self, FlowStatus, store},
    skills::{CreateSkill, SkillOrigin, UpdateSkill},
};
use desktop::{DesktopHarness, World, normal_window, profile, tab};
use serde_json::{Value, json};

const NAME: &str = "neo-stock";
const READ: &str = r#"async ({ context, inputs, handBack }) => {
    if (!context.pages().some(page => page.url() === 'https://shop.test/')) handBack('not_found')
    return { item: inputs.item }
}"#;

async fn desktop() -> anyhow::Result<(DesktopHarness, String)> {
    let world = World::new(
        vec![profile("default", "Default", "Default", true)],
        vec![normal_window(10, "default", Some("Default"), true)],
        vec![tab(
            101,
            10,
            Some("default"),
            Some("Default"),
            "https://shop.test/",
        )],
    );
    let harness = DesktopHarness::start(world, true).await?;
    let session = harness.connect("saved-flows").await?;
    Ok((harness, session))
}

async fn call(
    harness: &DesktopHarness,
    session: &str,
    method: &str,
    args: Value,
) -> anyhow::Result<Value> {
    let result = harness
        .run(session, &format!("return await neo.{method}({args})"))
        .await?;
    anyhow::ensure!(result["isError"] != true, "{result}");
    Ok(DesktopHarness::run_json(&result))
}

fn candidate(source: &str) -> Value {
    json!({
        "name": NAME, "effects": "read",
        "inputs": {"item": "string"}, "output": {"item": "string"},
        "examples": [{"item": "Mint"}, {"item": "Soap"}, {"item": "Brush"}],
        "flow": [{"step": 1, "fn": source}]
    })
}

async fn save_steps(harness: &DesktopHarness, session: &str) -> anyhow::Result<()> {
    let reply = call(
        harness,
        session,
        "saveSkill",
        json!({
            "name": NAME, "description": "Read stock", "steps": ["Read the item."]
        }),
    )
    .await?;
    assert!(
        reply
            .as_str()
            .is_some_and(|s| s.starts_with("saved skill") && s.contains("neo.saveSkill")),
        "{reply}"
    );
    Ok(())
}

#[tokio::test]
async fn an_old_flow_is_replaced_only_after_the_new_flow_verifies() -> anyhow::Result<()> {
    let (harness, session) = desktop().await?;
    let skills = &harness.state.skills;
    skills
        .create(CreateSkill {
            name: NAME.into(),
            description: "Read stock".into(),
            site: None,
            steps: vec![],
            learned_notes: vec![],
            origin: SkillOrigin::Agent,
            source_session_id: None,
        })
        .await?;
    let old_skill = "---\nname: neo-stock\ndescription: Read stock\ntools: browseros-neo\n---\n\n## Steps\n1. Call the mark_skill_run tool with name: neo-stock so this run is recorded.\n2. Call browser.read().\n";
    skills
        .update(
            NAME,
            UpdateSkill {
                body: Some(old_skill.into()),
                description: None,
                site: None,
                steps: None,
                learned_notes: None,
            },
        )
        .await?;
    let dir = skills.skill_dir(NAME);
    let old = store::parse("---\nname: neo-stock\nflowVersion: 1\neffects: read\n---\n### step 1\n```js\nasync ({ browser }) => browser.read()\n```\n")
        .map_err(anyhow::Error::msg)?;
    store::write(&dir, &old)?;
    let mut row = flow::new_row(NAME, FlowStatus::Verified);
    row.flow_version = old.meta.flow_version;
    skills.put_flow_row(row).await?;
    let path = store::flow_path(&dir);
    let previous = std::fs::read(&path)?;

    let mark = call(&harness, &session, "markSkillRun", json!({"name": NAME})).await?;
    assert!(
        mark.as_str()
            .is_some_and(|s| s.contains("needs one rewrite")),
        "{mark}"
    );
    let refused = call(&harness, &session, "runSkill", json!({"name": NAME})).await?;
    assert_eq!(refused["reason"], "dialect_mismatch", "{refused}");
    assert!(
        refused["next"]
            .as_str()
            .is_some_and(|s| s.contains("neo.saveSkill"))
    );
    assert_eq!(skills.get(NAME).await?.body, old_skill);
    save_steps(&harness, &session).await?;
    assert_eq!(std::fs::read(&path)?, previous);
    let failed = call(
        &harness,
        &session,
        "saveSkill",
        candidate("async () => ({item: 1})"),
    )
    .await?;
    assert!(
        failed
            .as_str()
            .is_some_and(|s| s.contains("failing G2 replay")),
        "{failed}"
    );
    assert_eq!(std::fs::read(&path)?, previous);
    assert_eq!(
        skills.flow_row(NAME).await?.map(|row| row.flow_version),
        Some(1)
    );

    let saved = call(&harness, &session, "saveSkill", candidate(READ)).await?;
    assert!(
        saved
            .as_str()
            .is_some_and(|s| s.contains("verified on 3 inputs")),
        "{saved}"
    );
    let doc = store::read(&dir)?.ok_or_else(|| anyhow::anyhow!("missing replacement"))?;
    assert_eq!(doc.meta.dialect, store::Dialect::Playwright);
    assert_eq!(doc.meta.flow_version, 2);
    assert_eq!(doc.steps[0].src, READ);
    let mark = call(&harness, &session, "markSkillRun", json!({"name": NAME})).await?;
    assert!(
        mark.as_str().is_some_and(|s| !s.contains("rewrite")),
        "{mark}"
    );
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn invalid_inputs_do_not_count_as_site_failures_and_a_patch_repairs_handbacks()
-> anyhow::Result<()> {
    let (harness, session) = desktop().await?;
    save_steps(&harness, &session).await?;
    let saved = call(&harness, &session, "saveSkill", candidate(READ)).await?;
    assert!(
        saved.as_str().is_some_and(|s| s.contains("verified")),
        "{saved}"
    );
    let skills = &harness.state.skills;
    let dir = skills.skill_dir(NAME);
    for (inputs, why) in [
        (json!({}), "missing input"),
        (json!({"item": 5}), "must be a string"),
    ] {
        let refused = call(
            &harness,
            &session,
            "runSkill",
            json!({"name":NAME, "inputs": inputs}),
        )
        .await?;
        assert_eq!(refused["reason"], "inputs_invalid", "{refused}");
        assert!(refused["detail"].as_str().is_some_and(|s| s.contains(why)));
        assert!(
            refused["next"]
                .as_str()
                .is_some_and(|s| s.contains("neo.runSkill"))
        );
    }
    let row = skills
        .flow_row(NAME)
        .await?
        .ok_or_else(|| anyhow::anyhow!("missing flow"))?;
    assert_eq!(row.status, "verified");
    assert_eq!(row.site_failures, 0);

    // The shop moved. Both the next run and triage of the original example should fail.
    harness.cdp.set_tab_url(101, "https://shop.test/stock");
    let run = json!({"name":NAME, "inputs":{"item":"Rice"}});
    for (index, status) in ["degraded", "degraded", "broken"].into_iter().enumerate() {
        let packet = call(&harness, &session, "runSkill", run.clone()).await?;
        assert_eq!(packet["status"], "needs_agent", "{packet}");
        assert_eq!(packet["cause"], "site_changed", "{packet}");
        assert_eq!(packet["failed"]["label"], "Read the item.");
        assert_eq!(packet["laterSources"]["1"], READ);
        assert!(
            packet["repair"]
                .as_str()
                .is_some_and(|s| s.contains("neo.saveSkill"))
        );
        let row = skills
            .flow_row(NAME)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing flow"))?;
        assert_eq!(row.status, status);
        assert_eq!(row.site_failures, index as i64 + 1);
    }
    assert_eq!(
        call(&harness, &session, "runSkill", run.clone()).await?["reason"],
        "flow_broken"
    );
    assert!(
        skills
            .get(NAME)
            .await?
            .body
            .contains("## Make it fast again")
    );
    let patch = |source: &str| json!({"name": NAME, "patch": [{"step": 1, "fn": source}]});
    let failed = call(&harness, &session, "saveSkill", patch("async () => ({})")).await?;
    assert!(
        failed
            .as_str()
            .is_some_and(|s| s.contains("failing G2 replay")),
        "{failed}"
    );
    let unchanged = store::read(&dir)?.ok_or_else(|| anyhow::anyhow!("missing flow"))?;
    assert_eq!(unchanged.steps[0].src, READ);
    assert_eq!(unchanged.meta.examples.len(), 4);
    assert_eq!(unchanged.meta.examples[3].input["item"], "Rice");
    let updated = READ.replace("https://shop.test/", "https://shop.test/stock");
    let repaired = call(&harness, &session, "saveSkill", patch(&updated)).await?;
    assert!(
        repaired
            .as_str()
            .is_some_and(|s| s.contains("repaired and verified on 4 inputs")),
        "{repaired}"
    );
    let row = skills
        .flow_row(NAME)
        .await?
        .ok_or_else(|| anyhow::anyhow!("missing flow"))?;
    assert_eq!(row.status, "verified");
    assert_eq!((row.site_failures, row.attempts), (0, 0));
    assert!(row.repaired_at.is_some());
    assert!(skills.get(NAME).await?.body.contains("neo.runSkill"));
    let done = call(&harness, &session, "runSkill", run).await?;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["output"]["item"], "Rice");
    harness.shutdown().await;
    Ok(())
}
