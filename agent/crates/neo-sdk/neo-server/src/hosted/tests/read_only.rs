//! A host can opt just one embedded invocation into read access.
use super::*;

#[tokio::test]
async fn read_only() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let fake = FakeCdp::new();
    let engine = callbacks_with(&dir, Arc::clone(&fake), EmbeddedOptions::default()).await?;
    let ordinary = Arc::new(HostFixture {
        root: "test",
        ..HostFixture::default()
    });
    let prior = prepare_navigable_tab(&engine, &fake, Arc::clone(&ordinary)).await?;
    let fresh = TabId(prior.0 + 1);
    fake.answer(
        "Page.getFrameTree",
        json!({"frameTree":{"frame":{
            "id":format!("target-{}", fresh.0),"url":"about:blank","loaderId":"initial"
        }}}),
    );
    fake.answer("Target.getTargetInfo", json!({ "targetInfo": {} }));
    fake.serve("https://shop.example/cart", "Cart");
    let _responder = spawn_navigation_responder(Arc::clone(&fake), fresh);
    let barrier = Arc::<WriteBarrier>::default();
    let reader = Arc::new(HostFixture {
        root: "test",
        read_only: true,
        barrier: Some(Arc::clone(&barrier)),
        ..HostFixture::default()
    });
    let reply = engine
        .run_with_host(
            serde_json::from_value(json!({"code":r"
            const prior = context.pages()[0]
            const tab = await context.newPage()
            const errors = []
            for (const act of [
                () => prior.goto('https://shop.example/'),
                () => prior.close(),
                () => tab.goto('data:text/plain,wrong'),
                () => tab.locator('button').click(),
                () => tab.evaluate(() => 1),
                () => tab.keyboard.press('Enter')
            ]) {
                try { await act() } catch (e) { errors.push([e.code, e.delivery]) }
            }
            await tab.goto('https://shop.example/cart')
            const opener = await tab.opener()
            await tab.close()
            return [typeof neo.signal, typeof neo.change, errors, opener]
        ", "timeout":10000}))?,
            Some("test"),
            json!({"access":null}),
            WithheldFeatures::none(),
            reader,
        )
        .await?;
    assert_eq!(
        reply.meta.ok_or("missing metadata")?.0[RUN_META_KEY]["access"],
        "read"
    );
    let result = reply.structured_content.ok_or("missing result")?;
    assert_eq!(
        result["value"],
        json!([
            "undefined",
            "undefined",
            vec![json!(["read_only_run", "not_sent"]); 6],
            null
        ]),
        "{result}"
    );
    assert_eq!(barrier.refused(), Some("page.goto"));
    assert_eq!(fake.tabs(), [prior]);
    assert_eq!(fake.count("Page.navigate"), 1);
    assert!(
        fake.calls()
            .iter()
            .any(|call| call.method == "Page.navigate"
                && call.params["url"] == "https://shop.example/cart")
    );
    assert_eq!(fake.count("Input.dispatchKeyEvent"), 0);
    assert_eq!(fake.count("Input.dispatchMouseEvent"), 0);

    // Host data is just data. An ordinary invocation can still reach its host.
    let reply = engine
        .run_with_host(
            serde_json::from_value(json!({"code":"return await neo.signal('ordinary')"}))?,
            Some("test"),
            json!({"access":"read"}),
            WithheldFeatures::none(),
            ordinary,
        )
        .await?;
    assert!(
        reply.meta.ok_or("missing metadata")?.0[RUN_META_KEY]
            .get("access")
            .is_none()
    );
    assert_eq!(
        reply.structured_content.ok_or("missing reply")?["value"],
        "ordinary"
    );
    engine.close().await?;
    Ok(())
}
