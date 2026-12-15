//! The SDK capability spike: a composed Playwright flow sent to a real Neo SDK server, over its
//! fake browser, through the same engine wire the host uses.

use crate::services::{
    flow::{
        compose::{Mode, compose},
        store::{Effects, Engine, FlowDoc, FlowMeta, FlowStep, MAX_STEP_BYTES},
    },
    neo::{NeoEngine, RunCall},
};
use serde_json::json;

fn playwright_doc(steps: Vec<FlowStep>) -> FlowDoc {
    FlowDoc {
        meta: FlowMeta {
            name: "neo-shop-add".to_string(),
            flow_version: 1,
            engine: Engine::Playwright,
            effects: Effects::Write,
            hosts: vec![],
            inputs: Default::default(),
            output: Default::default(),
            examples: vec![],
            source_session: None,
            prose_hash: None,
        },
        steps,
    }
}

/// The SDK capability spike: a composed Playwright flow sent to a real Neo SDK server, over its
/// fake browser, through the same engine wire the host uses. It proves the SDK realm compiles
/// steps with the AsyncFunction constructor, that the guard drives the SDK's own Page, Locator
/// and BrowserContext objects (private fields and all), and that a flow at the size limits
/// (every example's worth of 16 KiB steps) fits one run. It also proves a commit step that runs
/// page code is refused while verifying, before the SDK sends anything to the browser.
#[test]
fn a_composed_flow_runs_in_the_sdk_realm() -> anyhow::Result<()> {
    neo_server::App::runtime()?.block_on(async {
        let dir = tempfile::tempdir()?;
        let fake = neo_server::test_support::FakeCdp::new();
        let browser = fake.clone();
        let app = neo_server::App::start_with_fake_browser(
            neo_server::test_support::test_config(dir.path()),
            fake,
        )
        .await?;
        let port = app.local_addr()?.port();
        tokio::spawn(app.serve());
        let engine = NeoEngine::for_test_endpoint(port)?;
        let run = |code: String| {
            let engine = engine.clone();
            async move {
                let call = RunCall {
                    args: json!({ "code": code })
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                    task: None,
                    host_data: json!({ "session": "spike" }),
                    withheld: browseros_core::WithheldFeatures::none(),
                    access: None,
                };
                let mut last = None;
                for _ in 0..100 {
                    match engine.run(call_clone(&call)).await {
                        Ok(outcome) => return Ok(outcome),
                        Err(error) => last = Some(error),
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                Err(anyhow::anyhow!("the SDK never answered: {last:?}"))
            }
        };

        let live = playwright_doc(vec![
            FlowStep {
                n: 1,
                commit: false,
                src: r##"async ({ context, state }) => { state.page = await context.newPage(); state.locator = state.page.getByRole("button", { name: "Add" }).first() }"##.to_string(),
            },
            FlowStep {
                n: 2,
                commit: false,
                src: "async ({ context, state }) => ({ tab: typeof state.page.tabId, listed: context.pages().length > 0, locator: String(state.locator).length > 0, url: state.page.url() })".to_string(),
            },
        ]);
        let script = compose(
            &live,
            &serde_json::Map::new(),
            Mode::Live,
            None,
            browseros_mcp::RunPolicy::default(),
        );
        let outcome = run(script).await?;
        let value = outcome
            .reply
            .structured_content
            .clone()
            .unwrap_or_default();
        assert_eq!(value["value"]["status"], "done", "{value}");
        assert_eq!(
            value["value"]["output"],
            json!({ "tab": "number", "listed": true, "locator": true, "url": "about:blank" }),
            "{value}"
        );

        let padding = "x".repeat(MAX_STEP_BYTES - 64);
        let big = playwright_doc(
            (1..=8)
                .map(|n| FlowStep {
                    n,
                    commit: false,
                    src: format!("async () => {{ const pad = '{padding}'; return pad.length }}"),
                })
                .collect(),
        );
        let script = compose(
            &big,
            &serde_json::Map::new(),
            Mode::Parse,
            None,
            browseros_mcp::RunPolicy::default(),
        );
        let outcome = run(script).await?;
        let value = outcome
            .reply
            .structured_content
            .clone()
            .unwrap_or_default();
        assert_eq!(value["value"], json!({ "status": "parsed", "steps": 8 }), "{value}");

        // Verifying a commit step that runs page code hands back before the SDK sends any of
        // it to the browser.
        let marker = "ultrafast-commit-marker";
        let unsafe_commit = playwright_doc(vec![
            FlowStep {
                n: 1,
                commit: false,
                src: "async ({ context, state }) => { state.page = await context.newPage() }"
                    .to_string(),
            },
            FlowStep {
                n: 2,
                commit: true,
                src: format!(
                    "async ({{ state }}) => {{ await state.page.waitForFunction(() => {{ window['{marker}'] = 1; return true }}) }}"
                ),
            },
        ]);
        let script = compose(
            &unsafe_commit,
            &serde_json::Map::new(),
            Mode::Verify,
            None,
            browseros_mcp::RunPolicy::default(),
        );
        let outcome = run(script).await?;
        let value = outcome
            .reply
            .structured_content
            .clone()
            .unwrap_or_default();
        assert_eq!(value["value"]["status"], "needs_agent", "{value}");
        assert_eq!(value["value"]["kind"], "unsafe_commit", "{value}");
        assert!(
            !browser
                .calls()
                .iter()
                .any(|call| call.params.to_string().contains(marker)),
            "the predicate never reached the browser"
        );
        Ok(())
    })
}

fn call_clone(call: &RunCall) -> RunCall {
    RunCall {
        args: call.args.clone(),
        task: call.task.clone(),
        host_data: call.host_data.clone(),
        withheld: call.withheld,
        access: call.access,
    }
}
