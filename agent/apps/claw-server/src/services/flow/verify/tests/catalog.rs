use super::*;

// legacy-desktop-surface: The catalog verifier tracks state.page, unchecked waits and direct writes.
#[test]
fn catalog_steps_use_the_tracked_page_and_check_waits() {
    const OPEN: &str = "async ({ browser, inputs, state }) => { state.page = await browser.open('http://shop/s?k=' + inputs.query) }";
    let flow = |effects, source: &str| {
        let mut flow = doc(
            effects,
            vec![(OPEN, false), (source, effects == Effects::Write)],
        );
        flow.meta.dialect = Dialect::Catalog;
        flow
    };
    for (source, reason) in [
        (
            "async ({ state }) => state.page.click('e12')",
            "literal ref",
        ),
        ("async () => sleep(4000)", "fixed pause of 4000"),
        (
            "async ({ state }) => {\n  await state.page.waitForText('Added')\n}",
            "ignored",
        ),
        (
            "async ({ state }) => state.page.waitForSelector('.a-x7f3')",
            "generated CSS class",
        ),
    ] {
        assert!(
            static_message(&flow(Effects::Read, source), 2).contains(reason),
            "{source}"
        );
    }
    for selector in ["[data-result]", ".s-result-item"] {
        let checked = format!(
            "async ({{ state, handBack }}) => {{ const ok = await state.page.waitForSelector('{selector}'); if (!ok.matched) handBack('wait_timeout'); return {{ price: '1' }} }}"
        );
        assert_eq!(
            static_check(&flow(Effects::Read, &checked), &labels(2)),
            Ok(())
        );
    }
    for source in [
        "async ({ state }) => state.page.press('Enter')",
        "async ({ state }) => state.page.click(state.card.ref)",
    ] {
        assert_eq!(
            static_check(&flow(Effects::Write, source), &labels(2)),
            Ok(())
        );
    }
    for (source, reason) in [
        (
            "async ({ state }) => state.raw.click(state.ref)",
            "only through state.page",
        ),
        (
            "async ({ state }) => state.page.evaluateInPage(() => document.forms[0].submit())",
            "calls evaluateInPage",
        ),
    ] {
        assert!(
            static_message(&flow(Effects::Write, source), 2).contains(reason),
            "{source}"
        );
    }
}
