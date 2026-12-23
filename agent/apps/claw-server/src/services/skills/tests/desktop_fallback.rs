//! Coverage specific to the desktop rollback switch and the old tool names.
use super::*;
use crate::services::flow::{FlowStatus, new_row};

// legacy-desktop-surface: Only the old template numbers the recording instruction as a step.
#[test]
fn catalog_prose_renders_exactly_as_before() {
    let steps = vec!["Open the search.".to_string(), "Add it.".to_string()];
    let notes = vec!["The grid fills late.".to_string()];
    assert_eq!(
        render_skill_markdown("neo-shop", "Add to cart", &steps, &notes, false),
        "---\nname: neo-shop\ndescription: \"Add to cart\"\ntools: browseros-neo\n---\n\n## Steps\n1. Call the mark_skill_run tool with name: neo-shop so this run is recorded.\n2. Open the search.\n3. Add it.\n\n## Learned from past runs\n- The grid fills late.\n"
    );
}

// legacy-desktop-surface: Only the fallback directs agents to the individual skill tools.
#[test]
fn catalog_ultrafast_skill_says_how_to_run_fast_and_keeps_its_steps() {
    let steps = vec!["Open the search.".to_string(), "Add it.".to_string()];
    let notes = vec!["The grid fills late.".to_string()];
    let fast = RunItFast {
        status: "verified",
        inputs: vec![
            ("query".to_string(), "string".to_string()),
            ("match".to_string(), "string".to_string()),
        ],
    };
    let plain = render_skill_markdown("neo-shop", "Add to cart", &steps, &notes, false);
    let body = sync_flow_guidance("neo-shop", &plain, SkillMd::Fast(&fast), false);
    assert!(body.contains("ultrafast: verified\n"));
    assert!(body.contains(
        "Call the run_skill tool with name: neo-shop and inputs { query: string, match: string }."
    ));
    assert!(body.contains("call the mark_skill_run tool with name: neo-shop, then follow"));
    assert!(body.contains("## Steps\n1. Open the search.\n2. Add it.\n"));
    // Steps and notes survive a round trip, so the skill can drop back to plain prose.
    assert_eq!(prose_steps(&body), steps);
    assert_eq!(learned_notes(&body), notes);
}

// legacy-desktop-surface: Switching back to the individual tools must preserve personal instructions.
#[tokio::test]
async fn a_surface_switch_leaves_a_personal_recording_instruction_alone() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = skill_service(dir.path()).await?;
    let name = "neo-shop";
    let view = service
        .upsert(create(name, 1, crate::services::skills::SkillOrigin::Agent))
        .await?;
    let personal = service
        .get(name)
        .await?
        .body
        .replace("To record this run", "After checkout");
    tokio::fs::write(&view.model.body_path, &personal).await?;
    let catalog = service.with_playwright_run(false);
    catalog.sync_run_instructions().await?;
    let current = catalog.get(name).await?;
    assert_eq!(current.body, personal);
    assert_eq!(current.view.model.version, view.model.version);
    Ok(())
}

// legacy-desktop-surface: A rollback must restore the old flow's exact tool instructions.
#[tokio::test]
async fn rollback_restores_old_flow_guidance() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let name = "neo-shop";
    let service = skill_service(dir.path()).await?;
    seed_old_flow(&service).await?;
    let service = service.with_playwright_run(false);
    service.sync_skill_md(true).await?;
    let catalog = service.get(name).await?.body;
    assert!(catalog.contains("Call the run_skill tool"));
    let service = service.with_playwright_run(true);
    service.sync_run_instructions().await?;
    service.sync_skill_md(true).await?;
    assert!(
        service
            .get(name)
            .await?
            .body
            .contains("new Playwright flow")
    );
    let service = service.with_playwright_run(false);
    service.sync_run_instructions().await?;
    service.sync_skill_md(true).await?;
    assert_eq!(service.get(name).await?.body, catalog);
    Ok(())
}

// legacy-desktop-surface: Only rollback hides a Playwright flow behind catalog recording guidance.
#[tokio::test]
async fn rollback_hides_playwright_flow_guidance_until_run_returns() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let name = "neo-shop";
    let mut service = skill_service(dir.path()).await?;
    seed_playwright_flow(&service).await?;
    for status in [FlowStatus::Verified, FlowStatus::Broken] {
        service.put_flow_row(new_row(name, status)).await?;
        service.sync_skill_md(true).await?;
        let saved = service.get(name).await?.body;
        service = service.with_playwright_run(false);
        service.sync_run_instructions().await?;
        service.sync_skill_md(true).await?;
        let rollback = service.get(name).await?.body;
        assert!(rollback.contains("mark_skill_run") && rollback.contains("owner: shop"));
        assert!(rollback.contains("1. Read the page.\n   Keep this continuation."));
        assert!(!rollback.contains("run_skill") && !rollback.contains("neo."));
        assert!(!rollback.contains("save_skill"));
        assert!(!rollback.contains("Make it fast again"));
        assert!(!service.needs_playwright_resave(name).await?);

        service = service.with_playwright_run(true);
        service.sync_run_instructions().await?;
        service.sync_skill_md(true).await?;
        assert_eq!(service.get(name).await?.body, saved);
    }
    Ok(())
}

// legacy-desktop-surface: Switching tool sets must preserve edits within the generated guidance.
#[tokio::test]
async fn personal_lines_survive_legacy_guidance_resave_and_rollback() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let name = "neo-shop";
    let service = skill_service(dir.path()).await?;
    let fast = resave_with_personal_notes(&service).await?;
    let service = service.with_playwright_run(false);
    service.rerender(name, SkillMd::Plain).await?;
    let plain = service.get(name).await?.body;
    assert!(!plain.contains("neo.runSkill") && !plain.contains("store: string"));
    assert!(!plain.contains("browseros:flow") && !plain.contains("Make it fast again"));
    let service = service.with_playwright_run(true);
    service.rerender(name, SkillMd::Fast(&fast)).await?;
    let again = service.get(name).await?.body;
    assert!(again.contains("neo.runSkill") && again.contains("store: string"));
    service.rerender(name, SkillMd::Fast(&fast)).await?;
    assert_eq!(service.get(name).await?.body, again);
    for body in [plain, again] {
        for personal in [
            PERSONAL_NOTES,
            "- Confirm the price.",
            "- done: keep the receipt.",
            "metadata:\n  owner: shop",
            "browseros-run: playwright",
        ] {
            assert_eq!(body.matches(personal).count(), 1, "{body}");
        }
        assert_eq!(prose_steps(&body), ["Step 1."]);
    }
    Ok(())
}
