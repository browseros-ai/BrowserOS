//! Run authored steps against a scripted shop. Resolution is deliberately mutable:
//! once a handle is pinned the locator would resolve to a different item.
mod parity;

use super::*;
use crate::services::flow::{
    FlowExec,
    consent::{self, AlwaysWith},
    outcome::{self, Outcome},
    store::{self, Example},
    verify,
};
use futures_util::future::BoxFuture;

const CASES: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../contracts/claw-mcp/fixtures/write-safety-cases.json"
));
const SCOPED: &str = r#"async ({page, inputs, commit}) => {
    const card = page.getByRole('article').filter({ hasText: inputs.title })
    await commit(card.getByRole('button', {name: 'Add to cart'}), {identifiedBy: [inputs.title]})
}"#;
const POSITION: &str = r#"async ({page, inputs, commit}) =>
    commit(page.getByRole('button').nth(1), {identifiedBy: [inputs.title]})"#;
const CONFIRM: &str = r#"async ctx => {
    if (Object.keys(ctx).sort().join(',') !== 'context,inputs,page') throw Error('leaked state')
    const tab = await ctx.context.newPage()
    try {
        await tab.goto('https://shop.example/cart')
        return await tab.locator('div').allInnerTexts()
    } finally { await tab.close() }
}"#;

fn shop_flow(write: &str, confirm: &str) -> FlowDoc {
    let mut doc = flow(
        Dialect::Playwright,
        vec![
            FlowStep {
                n: 1,
                src: "async ({ state }) => { state.visited = true }".into(),
                commit: false,
                confirm: false,
            },
            FlowStep {
                n: 2,
                src: write.into(),
                commit: true,
                confirm: false,
            },
            FlowStep {
                n: 3,
                src: confirm.into(),
                commit: false,
                confirm: true,
            },
        ],
    );
    doc.meta.inputs.insert("title".into(), "string".into());
    doc.meta.examples = ["Mint", "Soap", "Brush"]
        .into_iter()
        .enumerate()
        .map(|(i, title)| Example {
            input: Map::from_iter([("title".into(), json!(title))]),
            source: if i == 0 { "original" } else { "agent" }.into(),
            expect: "done".into(),
        })
        .collect();
    doc
}

const SHOP: &str = r#"
    const events = []
    let blocked = readOnly
    const neo = { beginReadOnly: async () => { blocked = true } }
    const setTimeout = () => 0, clearTimeout = () => {}, console = {}
    const write = title => {
        if (blocked) throw { code: 'read_only_run', delivery: 'not_sent', toString: () => 'read_only_run' }
        events.push(title)
    }
    const frame = {}
    const locator = (titles, owner = frame) => ({
        _frame: owner,
        getByRole: () => locator(titles),
        filter: options => {
            if (options.has && options.has._frame !== frame) throw Error('has requires same frame')
            if (options.hasNot && options.hasNot._frame !== frame) throw Error('hasNot requires same frame')
            return options.hasText ? locator(titles.filter(t => t === options.hasText)) : locator(titles)
        },
        nth: i => locator(titles.slice(i, i + 1)),
        click: () => write('unchecked'),
        elementHandles: async () => {
            const result = titles.map(title => ({
                $: async selector => {
                    const item = {
                        innerText: async () => (collision ? 'Book Add Extra' : title.toUpperCase().replace(/ /g, '   ')) + ' Add to cart',
                        $: async () => item,
                    }
                    if (selector === 'xpath=..') return item
                    if (selector.startsWith('xpath=self::')) return selector.includes('self::button') ? {} : null
                    if (!selector.includes('ancestor-or-self') || !selector.endsWith('[1]')) throw Error('nearest item')
                    return ownName ? null : item
                },
                getAttribute: async key => {
                    if (key === 'aria-labelledby' && title === 'Fresh Mint') return 'brand flavour'
                    return key === 'aria-label' ? (title === 'Fresh Mint' ? 'Add' : title) : null
                },
                $$: async selector => {
                    if (selector.startsWith('xpath=preceding-sibling::') && selector.includes('self::button'))
                        return collision ? [{innerText: async () => 'Book Add to cart'}] : []
                    if (selector !== 'xpath=id(@aria-labelledby)') throw Error('expected label lookup')
                    return title.split(' ').map(part => ({innerText: async () => part}))
                },
                click: async () => write(title)
            }))
            titles.reverse()
            return result
        }
    })
    const page = {
        locator: (key, opts) => opts ? locator(rows).filter(opts) : locator(rows, key === 'foreign' ? {} : frame),
        getByRole: () => locator(rows),
        click: async () => write('unchecked'),
    }
    const context = { newPage: async () => ({
        goto: async url => events.push(url),
        locator: () => ({ allInnerTexts: async () => records }),
        close: async () => events.push('closed')
    }) }
"#;

async fn scripted(
    doc: &FlowDoc,
    inputs: &Map<String, Value>,
    mode: Mode,
    rows: &Value,
    own: bool,
) -> anyhow::Result<Value> {
    scripted_cart(doc, inputs, mode, rows, own, &json!([]), false).await
}

#[tokio::test]
async fn nested_locator_options_are_copied_and_unwrapped() -> anyhow::Result<()> {
    let doc = shop_flow(
        r#"async ({page, inputs, commit}) => {
            const opts = Object.freeze({ has: page.getByRole('button') })
            const target = page.locator('article', opts).filter({
                has: page.getByRole('button'),
                hasNot: page.getByRole('link'),
            })
            if (typeof opts.has._frame !== 'function') throw Error('raw handle exposed')
            await commit(target.getByRole('button'), {identifiedBy: [inputs.title]})
        }"#,
        CONFIRM,
    );
    let inputs = Map::from_iter([("title".into(), json!("Mint"))]);
    let ran = scripted(&doc, &inputs, Mode::Live, &json!(["Mint"]), false).await?;
    assert_eq!(ran["result"]["status"], "submitted", "{ran}");
    assert_eq!(ran["events"], json!(["Mint"]));
    Ok(())
}

#[tokio::test]
async fn nested_locators_retain_frame_checks_and_the_write_barrier() -> anyhow::Result<()> {
    for (key, selector, expected) in [
        ("has", "foreign", "exception"),
        ("hasNot", "foreign", "exception"),
        ("has", "same", "commit_required"),
    ] {
        let src = format!(
            r#"async ({{page, commit}}) => {{
            const opts = {{ {key}: page.locator('{selector}') }}
            page.locator('article').filter(opts)
            await opts.{key}.click()
        }}"#
        );
        let ran = scripted(
            &shop_flow(&src, CONFIRM),
            &Map::new(),
            Mode::Live,
            &json!(["Mint"]),
            false,
        )
        .await?;
        assert_eq!(ran["result"]["kind"], expected, "{ran}");
        assert_eq!(ran["events"], json!([]));
    }
    Ok(())
}

#[tokio::test]
async fn identified_item_with_a_closer_same_role_control_is_refused() -> anyhow::Result<()> {
    let doc = shop_flow(POSITION, CONFIRM);
    let inputs = Map::from_iter([("title".into(), json!("Book"))]);
    let ran = scripted_cart(
        &doc,
        &inputs,
        Mode::Live,
        &json!(["Book", "Extra"]),
        false,
        &json!([]),
        true,
    )
    .await?;
    assert_eq!(ran["result"]["kind"], "target_ambiguous", "{ran}");
    assert_eq!(ran["events"], json!([]));
    Ok(())
}

async fn scripted_cart(
    doc: &FlowDoc,
    inputs: &Map<String, Value>,
    mode: Mode,
    rows: &Value,
    own: bool,
    records: &Value,
    collision: bool,
) -> anyhow::Result<Value> {
    let script = compose(doc, inputs, mode, None, browseros_mcp::RunPolicy::default());
    let read = mode == Mode::Confirm;
    execute(&format!(
        r#"(async () => {{
        const rows = {rows}, records = {records}, ownName = {own}, readOnly = {read}, collision = {collision}
        {SHOP}
        const result = await (async () => {{ {script} }})()
        return JSON.stringify({{result,events}})
    }})()"#
    ))
    .await
}

#[tokio::test]
async fn reordered_shop_clicks_only_the_pinned_item() -> anyhow::Result<()> {
    let table: Value = serde_json::from_str(CASES)?;
    let target = &table["engines"]["flow"]["identifiedBy"][0];
    let other = &table["items"]["other"]["title"];
    let inputs = Map::from_iter([("title".into(), target.clone())]);
    let regular = json!(["Sponsored", target, other, "Soap"]);
    for src in [POSITION, SCOPED] {
        let doc = shop_flow(src, CONFIRM);
        let saved = scripted(&doc, &inputs, Mode::Verify, &regular, false).await?;
        assert_eq!(saved["result"]["status"], "verified_to_commit", "{saved}");
        assert_eq!(saved["events"], json!([]));
        for case in table["cases"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["set"] == "reordered-list")
        {
            let mut rows = regular.as_array().cloned().unwrap_or_default();
            match case["shop"]["order"].as_str() {
                Some("reversed") => rows.reverse(),
                Some("rotated") => rows.rotate_left(1),
                Some("without-target") => rows.retain(|t| t != target),
                _ => anyhow::bail!("unexpected case {case}"),
            }
            let missing = !rows.contains(target);
            let ran = scripted(&doc, &inputs, Mode::Live, &Value::Array(rows), false).await?;
            if src == POSITION || missing {
                let kind = if src == POSITION {
                    "target_mismatch"
                } else {
                    "target_ambiguous"
                };
                assert_eq!(ran["result"]["kind"], kind, "{case}: {ran}");
                assert_eq!(ran["result"]["committed"], false);
                assert_eq!(ran["events"], json!([]));
            } else {
                assert_eq!(ran["result"]["status"], "submitted", "{ran}");
                assert_eq!(ran["events"], json!([target]));
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn identity_requires_one_match_and_all_nonblank_parts() -> anyhow::Result<()> {
    let doc = shop_flow(
        "async ({page, inputs, commit}) => commit(page.getByRole('button'), { identifiedBy: inputs.parts })",
        CONFIRM,
    );
    for (parts, rows, kind) in [
        (json!(["mint"]), json!(["Mint", "Mint"]), "target_ambiguous"),
        (json!(["mint", "soap"]), json!(["Mint"]), "target_mismatch"),
        (json!([]), json!(["Mint"]), "target_mismatch"),
        (json!(["  "]), json!(["Mint"]), "target_mismatch"),
        (json!(["mint", "fresh"]), json!(["Fresh Mint"]), "ok"),
    ] {
        let inputs = Map::from_iter([("parts".into(), parts)]);
        let ran = scripted(&doc, &inputs, Mode::Live, &rows, true).await?;
        if kind == "ok" {
            assert_eq!(ran["events"], rows);
        } else {
            assert_eq!(ran["result"]["kind"], kind, "{ran}");
            assert_eq!(ran["events"], json!([]));
        }
    }
    Ok(())
}

struct Examples;

impl FlowExec for Examples {
    fn exec<'a>(
        &'a self,
        doc: &'a FlowDoc,
        inputs: &'a Map<String, Value>,
        mode: Mode,
        _: Option<u32>,
    ) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let rows = json!([inputs["title"]]);
            match scripted(doc, inputs, mode, &rows, false).await {
                Ok(report) => {
                    let expected = if mode == Mode::Confirm
                        && report["result"]["status"] == "done"
                        && doc.steps[2].src == CONFIRM
                    {
                        json!(["https://shop.example/cart", "closed"])
                    } else {
                        json!([])
                    };
                    assert_eq!(report["events"], expected, "{report}");
                    outcome::parse(&report["result"])
                }
                Err(err) => Outcome::RunFailed(err.to_string()),
            }
        })
    }
}

#[tokio::test]
async fn save_checks_every_target_and_runs_only_confirm_with_read_access() -> anyhow::Result<()> {
    let doc = shop_flow(SCOPED, CONFIRM);
    let rendered = store::render(&doc);
    assert!(rendered.contains("### step 3 (confirm)"));
    assert_eq!(store::parse(&rendered).map_err(anyhow::Error::msg)?, doc);
    assert_eq!(
        verify::verify(&Examples, &doc, &[]).await.map(|p| p.runs),
        Ok(3)
    );
    assert_eq!(consent::always_with_agent(&doc, &[]), None);
    let order = shop_flow(&SCOPED.replace("Add to cart", "Place order"), CONFIRM);
    assert_eq!(
        consent::always_with_agent(&order, &[]),
        Some(AlwaysWith::Order)
    );
    let mut extra = doc.clone();
    extra.steps[2].confirm = false;
    extra.steps.push(FlowStep {
        n: 4,
        ..doc.steps[2].clone()
    });
    let constant = SCOPED.replace("[inputs.title]", "['Add to cart']");
    let mismatch = SCOPED.replace(
        "[inputs.title]",
        "[inputs.title === 'Brush' ? 'Missing' : inputs.title]",
    );
    for (bad, reason) in [
        (extra, "only a final confirm"),
        (
            shop_flow(
                "async ({page}) => page.getByRole('button').click()",
                CONFIRM,
            ),
            "commit(",
        ),
        (shop_flow(SCOPED, "async () => true"), "list"),
        (shop_flow(SCOPED, "async () => ({ok:true})"), "list"),
        (shop_flow(SCOPED, "async () => ['  ']"), "list"),
        (
            shop_flow(
                SCOPED,
                "async ({page}) => { await page.click('Save'); return [] }",
            ),
            "read-only confirm",
        ),
        (shop_flow(&constant, CONFIRM), "identifiedBy must vary"),
        (shop_flow(&mismatch, CONFIRM), "Brush"),
    ] {
        let error = verify::verify(&Examples, &bad, &[])
            .await
            .err()
            .ok_or_else(|| anyhow::anyhow!("accepted {reason}"))?;
        assert!(error.describe().contains(reason), "{reason}: {error:?}");
    }
    Ok(())
}
