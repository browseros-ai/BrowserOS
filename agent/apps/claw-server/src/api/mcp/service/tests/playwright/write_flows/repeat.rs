//! The server can lose a dispatch reply after sending the write. Rebuild all
//! server state from the same directory, without ever answering that dispatch.
use super::*;

#[tokio::test]
async fn interrupted_cart_write_survives_restart_and_only_rechecks_after_acknowledgment()
-> anyhow::Result<()> {
    let state = saved_cart().await?;
    let config = state.config.clone();
    let home = config.browserclaw_dir.with_file_name("home");
    let (service, mut runs) = attach(state).await;
    let first = run_cart(
        &service,
        &mut runs,
        json!({"name":"cart", "inputs":{"title":"Book", "count":1}}),
        |read| read.then(|| json!({"status":"done","output":["Book x1"]})),
    )
    .await?;
    assert!(first.is_none());
    drop(service);
    drop(runs);

    let state = crate::AppState::new_with_home(config, home).await?;
    let store = state.open_skill_writes.clone();
    let (service, mut runs) = attach(state).await;
    let mut input = json!({"name":"neo-cart", "inputs":{"count":1, "title":"Book"}});
    // A restarted process cannot distinguish a crash from a second
    // server still sending the original write. Even an explicit recheck waits.
    for check in [json!(false), json!("true"), json!(true)] {
        input["afterCheck"] = check;
        let packet = run_cart(&service, &mut runs, input.clone(), |_| {
            panic!("refusal invoked the browser")
        })
        .await?
        .unwrap_or_default();
        assert_eq!(packet["status"], "refused", "{packet}");
        assert_eq!(packet["reason"], "write_unconfirmed");
        let next = packet["next"].as_str().unwrap_or_default();
        assert!(
            next.contains("Read the cart.") && next.contains("afterCheck: true"),
            "{next}"
        );
    }

    assert_eq!(store.age_owner_deadlines().await?, 1);
    input["afterCheck"] = json!(true);
    let mut reads = 0;
    let packet = run_cart(&service, &mut runs, input, |read| {
        assert!(read, "a late record must prevent the second click");
        reads += 1;
        Some(json!({"status":"done","output":["Book x1","Book x2"]}))
    })
    .await?
    .unwrap_or_default();
    assert_eq!(reads, 1);
    assert_eq!(packet["status"], "needs_agent", "{packet}");
    assert_eq!(packet["failed"]["kind"], "already_done");
    assert_eq!(packet["effects"]["committed"], true);
    assert_eq!(packet["confirmedBy"], json!(["Book x2"]));
    assert_eq!(packet["remaining"], json!([]));
    Ok(())
}

#[tokio::test]
async fn unconfirmed_reply_refuses_a_repeat_then_a_checked_retry_can_write_once()
-> anyhow::Result<()> {
    let (service, mut runs) = attach(saved_cart().await?).await;
    let input = json!({"name":"cart"});
    // A live script that claims success without submission evidence is unconfirmed.
    let first = run_cart(&service, &mut runs, input.clone(), |_| {
        Some(json!({"status":"done", "output":[]}))
    })
    .await?
    .unwrap_or_default();
    assert_eq!(first["failed"]["kind"], "unconfirmed", "{first}");
    assert_eq!(first["effects"]["committed"], "unknown");
    let refused = run_cart(&service, &mut runs, input.clone(), |_| {
        panic!("unexpected run")
    })
    .await?
    .unwrap_or_default();
    assert_eq!(refused["reason"], "write_unconfirmed");

    let mut writes = 0;
    let retry = run_cart(
        &service,
        &mut runs,
        json!({"name":"cart", "afterCheck":true}),
        |read| {
            Some(if !read {
                writes += 1;
                json!({"status":"submitted"})
            } else if writes == 0 {
                json!({"status":"done","output":[]})
            } else {
                json!({"status":"done","output":["Book x1"]})
            })
        },
    )
    .await?
    .unwrap_or_default();
    assert_eq!(writes, 1);
    assert_eq!(retry["status"], "done", "{retry}");
    assert_eq!(retry["confirmedBy"], json!(["Book x1"]));
    // A later legitimate call must reach its own baseline.
    assert!(
        run_cart(&service, &mut runs, input, |read| {
            assert!(read);
            None
        })
        .await?
        .is_none()
    );
    Ok(())
}
