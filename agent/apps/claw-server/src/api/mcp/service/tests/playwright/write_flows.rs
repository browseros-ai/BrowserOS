//! Saved writes with the desktop SDK transport intercepted at each invocation.
mod repeat;

use super::*;
use crate::api::mcp::test_support;
use crate::services::{
    flow::{FlowStatus, new_row, store},
    skills::{CreateSkill, SkillOrigin},
};

#[tokio::test]
async fn old_playwright_writes_request_a_rewrite_without_touching_the_file() -> anyhow::Result<()> {
    let call = desktop_playwright_call("run", json!({})).await?;
    let state = call.state;
    state.ultrafast.set(true);
    let name = "neo-save-book";
    state
        .skills
        .create(CreateSkill {
            name: name.into(),
            description: "Save a book".into(),
            steps: vec!["Click Save.".into()],
            site: None,
            learned_notes: vec![],
            origin: SkillOrigin::Agent,
            source_session_id: None,
        })
        .await?;
    let path = store::flow_path(&state.skills.skill_dir(name));
    let old = r#"---
name: neo-save-book
dialect: playwright
flowVersion: 1
effects: write
---
### step 1 (commit)
```js
async ({ page }) => page.getByRole('button').click()
```
"#;
    std::fs::write(&path, old)?;
    state
        .skills
        .put_flow_row(new_row(name, FlowStatus::Verified))
        .await?;
    let service = ClawMcpService::new(state);
    let started = service
        .ensure_session_started(SessionId::new("old-write"))
        .await?;
    let reply = service
        .page_actions()
        .run_skill(
            &started,
            &json!({"name":name}),
            CancellationToken::new(),
            || Ok(()),
        )
        .await;
    let packet = reply.structured_content.unwrap_or_default();
    assert_eq!(packet["reason"], "dialect_mismatch", "{packet}");
    assert!(
        packet["next"]
            .as_str()
            .is_some_and(|s| s.contains("neo.saveSkill"))
    );
    assert_eq!(std::fs::read_to_string(path)?, old);
    Ok(())
}

async fn saved_cart() -> anyhow::Result<crate::AppState> {
    use crate::services::flow::{consent, prose};
    let state = desktop_playwright_call("run", json!({})).await?.state;
    let name = "neo-cart";
    state
        .skills
        .create(CreateSkill {
            name: name.into(),
            description: "Add a book to a cart".into(),
            steps: vec!["Add the book.".into(), "Read the cart.".into()],
            site: None,
            learned_notes: vec![],
            origin: SkillOrigin::Agent,
            source_session_id: None,
        })
        .await?;
    let doc = store::parse(
        r#"---
name: neo-cart
dialect: playwright
flowVersion: 1
effects: write
---
### step 1 (commit)
```js
async ({page,commit}) => commit(page.getByRole('button'), {identifiedBy:['Book']})
```
### step 2 (confirm)
```js
async ({page}) => page.locator('li').allInnerTexts()
```
"#,
    )
    .map_err(anyhow::Error::msg)?;
    let labels = prose::prose_steps(&state.skills.get(name).await?.body);
    let mut row = new_row(name, FlowStatus::Verified);
    row.write_approved = true;
    row.approved_commit = consent::commit_fingerprint(&doc, &labels);
    store::write(&state.skills.skill_dir(name), &doc)?;
    state.skills.put_flow_row(row).await?;
    Ok(state)
}

type Runs = tokio::sync::mpsc::UnboundedReceiver<crate::services::neo::TestRun>;

async fn attach(mut state: crate::AppState) -> (ClawMcpService, Runs) {
    state.ultrafast.set(true);
    let browser = test_support::current_session(
        test_support::ProfileConnection::new().with_default_profile(),
    );
    state.browser.set_session_for_testing(browser).await;
    let runs = state.neo.intercept_runs();
    (ClawMcpService::new(state), runs)
}

/// Returning None from the interceptor drops the caller with the run still in flight.
async fn run_cart(
    service: &ClawMcpService,
    runs: &mut Runs,
    input: Value,
    mut intercept: impl FnMut(bool) -> Option<Value>,
) -> anyhow::Result<Option<Value>> {
    use crate::services::neo::{Effects, RunOutcome, RunStatus};
    let started = service
        .ensure_session_started(SessionId::new("cart-write"))
        .await?;
    let actions = service.page_actions();
    let result = actions.run_skill(&started, &input, CancellationToken::new(), || Ok(()));
    tokio::pin!(result);
    let reply = loop {
        tokio::select! {
            reply = &mut result => break reply,
            Some((call, sender)) = runs.recv() => {
                let value = if let Some(host) = call.host {
                    let read = host.read_only();
                    let code = call.args["code"].as_str().unwrap_or_default();
                    assert_eq!(code.contains("page.locator('li')"), read);
                    assert_eq!(code.contains("commit(page.getByRole"), !read);
                    let Some(value) = intercept(read) else { return Ok(None) };
                    value
                } else {
                    json!([]) // SDK tab census
                };
                let mut reply = rmcp::model::CallToolResult::success(vec![]);
                reply.structured_content = Some(json!({"value":value}));
                assert!(sender.send(RunOutcome {
                    pictures:None, page_states:Default::default(), reply,
                    run_id:"fixture".into(),status:RunStatus::Ok,effects:Effects::None,tasks:vec![],
                }).is_ok());
            }
        }
    };
    Ok(Some(reply.structured_content.unwrap_or_default()))
}

#[tokio::test]
async fn only_the_two_record_reads_get_restricted_hosts_and_prove_the_reply() -> anyhow::Result<()>
{
    let (service, mut runs) = attach(saved_cart().await?).await;
    let mut expected = [
        (true, json!({"status":"done","output":["Book x1"]})),
        (
            false,
            json!({"status":"submitted","output":{"item":"Book"},"done":[{"n":1}]}),
        ),
        (true, json!({"status":"done","output":["Book x2"]})),
    ]
    .into_iter();
    let packet = run_cart(&service, &mut runs, json!({"name":"neo-cart"}), |read| {
        let (expected_read, value) = expected.next()?;
        assert_eq!(read, expected_read);
        Some(value)
    })
    .await?
    .ok_or_else(|| anyhow::anyhow!("extra invocation"))?;
    assert_eq!(packet["status"], "done", "{packet}");
    assert!(expected.next().is_none());
    assert_eq!(packet["confirmedBy"], json!(["Book x2"]));
    assert_eq!(packet["effects"]["committed"], true);
    assert_eq!(packet["output"]["item"], "Book");
    Ok(())
}
