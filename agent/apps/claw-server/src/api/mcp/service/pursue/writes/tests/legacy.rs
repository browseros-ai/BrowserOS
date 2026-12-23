//! The catalog adapter shares today's loop. Only the fixed capture can
//! represent the loop before proof was introduced.
use super::*;

// legacy-desktop-surface: the catalog tool has no proof arguments.
#[tokio::test]
async fn catalog_pursue_without_proof() -> anyhow::Result<()> {
    let shared: Value = serde_json::from_str(shop::SHARED)?;
    let before: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../contracts/claw-mcp/fixtures/pursue-before.json"
    )))?;
    let mut count = 0;
    for case in shared["cases"]
        .as_array()
        .context("shared cases")?
        .iter()
        .filter(|case| case.get("pursue").is_some())
    {
        let id = case["id"].as_str().context("case id")?;
        let capture = &before["cases"][count];
        assert_eq!(capture["id"], id);
        // Preserve the earlier loop's failures as evidence even though the
        // shared implementation can no longer reproduce them on demand.
        let first = &capture["calls"][0];
        if case["set"] == "reordered-list" {
            assert_eq!(first["status"], "satisfied", "{id}");
            let item = first["atReply"]["cart"][0].as_str().context("wrong row")?;
            assert!(!item.contains(TARGET), "{id}");
        }
        if case["set"] == "nothing-written" {
            let reported = if matches!(id, "nowrite-noop" | "nowrite-stall") {
                "unverifiable"
            } else {
                "satisfied"
            };
            assert_eq!(first["status"], reported, "{id}");
            assert_eq!(capture["settled"]["newOrders"], 0, "{id}");
        }
        if case["set"] == "delayed-completion" {
            assert_eq!(first["status"], "satisfied", "{id}");
            assert_eq!(first["atReply"]["newOrders"], 0, "{id}");
            assert_eq!(capture["settled"]["newOrders"], 1, "{id}");
        }
        if id == "dup-rerun-at-once" {
            assert_eq!(capture["settled"]["newOrders"], 2);
        }
        let dir = tempfile::tempdir()?;
        let store = Arc::new(Store::new(
            Database::open(dir.path().join(DATABASE_FILENAME)).await?,
        ));
        let add = case["pursue"]["write"] == "add";
        let mut browser = Browser {
            shop: Shop::new(case, SPEED),
            url: format!("{SITE}/{}", if add { "s" } else { "checkout" }),
            unreadable: false,
            interrupted: None,
        };
        let goal = &shared["engines"]["pursue"][if add { "goalAdd" } else { "goalOrder" }];
        let args = json!({"page":7,"goal":goal});
        let initial = browser.shop.truth();
        let mut statuses = Vec::new();
        for attempt in 0..=usize::from(id.starts_with("dup-rerun-")) {
            if attempt == 1 && id == "dup-rerun-after-nothing-written" {
                browser.shop.behaviour = "ok".into();
            }
            let used = attempt == 1 && id == "dup-rerun-at-once";
            let reply = invoke(
                &store,
                &browser,
                &args,
                used,
                shop::shared_script(case),
                PageNaming::HostPage,
            )
            .await?;
            assert_eq!(
                reply["status"],
                if used {
                    "already_handed_back"
                } else {
                    "proof_required"
                },
                "{id} {reply}"
            );
            assert_eq!(reply["confirmed"], false, "{id}");
            assert_eq!(browser.shop.truth(), initial, "{id}");
            statuses.push(reply["status"].clone());
        }
        assert_eq!(
            capture["calls"].as_array().context("original calls")?.len(),
            statuses.len(),
            "{id}"
        );
        browser.shop.drain().await;
        assert_eq!(browser.shop.truth(), initial, "{id}");
        evidence(
            json!({"id":id,"side":"catalog","statuses":statuses,"settled":browser.shop.truth()}),
        );
        count += 1;
    }
    assert_eq!(count, 19);
    Ok(())
}
