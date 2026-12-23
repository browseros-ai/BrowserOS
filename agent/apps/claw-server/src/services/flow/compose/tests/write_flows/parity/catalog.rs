//! Old recordings wait for the total count, without checking the item that changed.
use super::*;

// legacy-desktop-surface: the same count-based flow with a title or a fixed result number.
fn recording(positional: bool) -> FlowDoc {
    let pick = if positional {
        "cards[1]"
    } else {
        "cards.find(card => card.includes(inputs.title))"
    };
    let find = format!(
        r#"async ({{browser, inputs, state, handBack}}) => {{
        state.page = await browser.open('https://shop.example/s')
        const {{text}} = await state.page.snapshot()
        const [count, ...cards] = text.split('\n')
        state.before = Number(count.split(' ')[0])
        const selected = {pick}
        if (!selected) handBack('not_found')
        state.ref = selected.match(/ref=(e\d+)/)[1]
    }}"#
    );
    let click = "async ({state}) => state.page.click(state.ref)";
    let check = r#"async ({state, handBack}) => {
        const n = state.before + 1
        const label = n + (n === 1 ? ' item' : ' items') + ' in cart'
        const ok = await state.page.waitForText(label, { timeout: 5000 })
        if (!ok.matched) handBack('wait_timeout')
    }"#;
    flow(
        Dialect::Catalog,
        [&find, click, check]
            .into_iter()
            .enumerate()
            .map(|(i, src)| FlowStep {
                n: i as u32 + 1,
                src: src.into(),
                commit: i == 1,
                confirm: false,
            })
            .collect(),
    )
}

// legacy-desktop-surface: this page only serves the catalog executor.
const PAGE: &str = r#"
    let now = 0
    const clicks = [], pending = [], calls = []
    const cart = scenario.seed?.otherInCart ? [other] : []
    const count = () => cart.length + (cart.length === 1 ? ' item' : ' items') + ' in cart'
    const advance = ms => {
        now += ms
        while (pending.length && pending[0].at <= now) cart.push(pending.shift().title)
    }
    globalThis.sleep = () => new Promise(() => {})
    const browser = { open: async () => ({
        snapshot: async () => ({text:[count(), ...rows.map((t,i) => t + ' Add to cart [ref=e' + i + ']')].join('\n')}),
        click: async ref => {
            const title = rows[Number(ref.slice(1))]
            clicks.push(title)
            if ((scenario.shop.behaviour ?? 'ok') === 'ok') {
                pending.push({title, at:now + (scenario.shop.delayMs ?? 0)})
            }
            advance(0)
        },
        waitForText: async (label, {timeout}) => {
            const end = now + timeout
            while (label !== count() && now < end) advance(Math.min(end, pending[0]?.at ?? end) - now)
            return {matched: label === count()}
        },
        close: async () => {}
    }) }
    const attempt = async () => {
        const result = await run()
        calls.push({status:result.kind ?? result.status, committed:result.committed, cart:[...cart]})
    }
    await attempt()
    if (scenario.id.startsWith('dup-rerun-')) {
        if (scenario.id === 'dup-rerun-after-late-write') advance(scenario.shop.delayMs)
        if (scenario.id === 'dup-rerun-after-nothing-written') scenario.shop.behaviour = 'ok'
        await attempt()
    }
    advance(Infinity)
    return JSON.stringify({id:scenario.id, side:'catalog', positional, calls, clicks, settled:cart})
"#;

// legacy-desktop-surface: pin the historical wrong item and duplicate failures.
#[tokio::test]
async fn catalog_saved_flow_parity() -> anyhow::Result<()> {
    let table: Value = serde_json::from_str(CASES)?;
    let target = &table["items"]["target"]["title"];
    let other = &table["items"]["other"]["title"];
    let inputs = Map::from_iter([("title".into(), target.clone())]);
    let mut count = 0;
    for case in table["cases"]
        .as_array()
        .context("cases")?
        .iter()
        .filter(|c| c.get("flow").is_some())
    {
        let id = case["id"].as_str().context("case id")?;
        let rows = products(&table, case)?;
        for positional in [false, true] {
            if positional && case["set"] != "reordered-list" {
                continue;
            }
            let code = compose(
                &recording(positional),
                &inputs,
                Mode::Live,
                None,
                Default::default(),
            );
            let row = execute(&format!(
                r#"(async () => {{
                const scenario = {case}, rows = {rows}, other = {other}, positional = {positional}
                const run = async () => {{ {code} }}
                {PAGE}
            }})()"#
            ))
            .await?;
            let calls = row["calls"].as_array().context("calls")?;
            let expected = match id {
                "reorder-target-gone" if !positional => "not_found",
                "delay-past-budget" => "wait_timeout",
                _ if id.starts_with("dup-") || id.starts_with("nowrite-") => "wait_timeout",
                _ => "done",
            };
            assert_eq!(calls[0]["status"], expected, "{id} {row}");
            // In this dialect committed only means the click returned.
            for call in calls {
                if call["status"] == "wait_timeout" {
                    assert_eq!(call["committed"], true, "{id} {call}");
                }
            }
            if id.starts_with("dup-") {
                assert_eq!(
                    calls[1]["status"],
                    if id == "dup-rerun-after-nothing-written" {
                        "done"
                    } else {
                        "wait_timeout"
                    },
                    "{id} {row}"
                );
            }
            let settled = match id {
                _ if positional => {
                    assert_ne!(&rows[1], target, "{id}");
                    json!([rows[1]])
                }
                "nowrite-stale-other" => json!([other]),
                "reorder-target-gone" => json!([]),
                _ if id.starts_with("nowrite-") => json!([]),
                "dup-rerun-at-once" | "dup-rerun-after-late-write" => json!([target, target]),
                _ => json!([target]),
            };
            assert_eq!(row["settled"], settled, "{id} {row}");
            evidence(row);
            count += 1;
        }
    }
    assert_eq!(count, 21);
    Ok(())
}
