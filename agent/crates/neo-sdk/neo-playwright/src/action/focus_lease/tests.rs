use std::error::Error;
use std::sync::Arc;

use browseros_core::testing::{self, TestConnection};
use browseros_core::{ProtocolSession, SessionId};
use serde_json::{Value, json};
use tokio::task;

use super::FocusLease;

const FOCUS: &str = "Emulation.setFocusEmulationEnabled";

/// Lets the guards' spawned releases run.
async fn settle() {
    for _ in 0..20 {
        task::yield_now().await;
    }
}

fn settings(
    wire: &TestConnection,
    session: &ProtocolSession,
) -> Result<Vec<Value>, Box<dyn Error>> {
    Ok(wire
        .calls()?
        .into_iter()
        .filter(|call| call.method == FOCUS && call.session.as_ref() == session.session_id())
        .map(|call| call.params["enabled"].clone())
        .collect())
}

#[tokio::test]
async fn a_cancelled_child_enable_is_retried_by_the_next_holder_and_restored_once()
-> Result<(), Box<dyn Error>> {
    use futures_util::FutureExt;

    let wire = TestConnection::new([(FOCUS, json!({})), (FOCUS, testing::cdp_pending())]);
    wire.always(FOCUS, json!({}))?;
    let root =
        ProtocolSession::for_session(Arc::<TestConnection>::clone(&wire), SessionId::from("root"));
    let child = ProtocolSession::for_session(
        Arc::<TestConnection>::clone(&wire),
        SessionId::from("child"),
    );
    let lease = Arc::new(FocusLease::default());
    let first = lease.acquire(&root).await?;
    let second = lease.acquire(&root).await?;
    // Dropping the pending request loses the acknowledgement, even if the browser applied it.
    assert!(
        lease.include_child(&child).now_or_never().is_none(),
        "drop the enable before the renderer acknowledges it"
    );
    drop(first);
    lease.include_child(&child).await?;
    lease.include_child(&child).await?;
    drop(second);
    settle().await;
    assert_eq!(
        settings(&wire, &child)?,
        [json!(true), json!(true), json!(false)],
        "retry a lost acknowledgement, share the confirmed setting and restore only once"
    );
    Ok(())
}

#[tokio::test]
async fn tests_that_overlapping_holds_turn_emulation_on_once_and_off_after_the_last()
-> Result<(), Box<dyn Error>> {
    let wire = TestConnection::new([]);
    wire.always(FOCUS, json!({}))?;
    let session =
        ProtocolSession::for_session(Arc::<TestConnection>::clone(&wire), SessionId::from("tab"));
    let lease = Arc::new(FocusLease::default());

    let first = lease.acquire(&session).await?;
    let second = lease.acquire(&session).await?;
    assert_eq!(
        settings(&wire, &session)?,
        [json!(true)],
        "the first turns it on"
    );
    drop(first);
    settle().await;
    assert_eq!(
        settings(&wire, &session)?,
        [json!(true)],
        "a holder is left"
    );
    drop(second);
    settle().await;
    assert_eq!(
        settings(&wire, &session)?,
        [json!(true), json!(false)],
        "the last release restores it"
    );

    let again = lease.acquire(&session).await?;
    drop(again);
    settle().await;
    assert_eq!(
        settings(&wire, &session)?,
        [json!(true), json!(false), json!(true), json!(false)],
        "a later op leases it afresh"
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_stalled_child_restore_does_not_block_the_root_or_the_next_lease()
-> Result<(), Box<dyn Error>> {
    use std::time::Duration;
    use tokio::time;

    // Give each renderer its own script so the child alone stalls, in either
    // drain order. Its first disable reaches the wire but never acknowledges.
    let healthy = TestConnection::new([]);
    let stalled = TestConnection::new([(FOCUS, json!({})), (FOCUS, testing::cdp_pending())]);
    healthy.always(FOCUS, json!({}))?;
    stalled.always(FOCUS, json!({}))?;
    let root = ProtocolSession::for_session(
        Arc::<TestConnection>::clone(&healthy),
        SessionId::from("root"),
    );
    let child = ProtocolSession::for_session(
        Arc::<TestConnection>::clone(&stalled),
        SessionId::from("child"),
    );
    let lease = Arc::new(FocusLease::default());
    let first = lease.acquire(&root).await?;
    lease.include_child(&child).await?;
    drop(first);
    settle().await;
    assert_eq!(
        settings(&stalled, &child)?,
        [json!(true), json!(false)],
        "the child's disable is awaiting its missing reply"
    );
    assert_eq!(
        settings(&healthy, &root)?,
        [json!(true), json!(false)],
        "the root must restore while the child is still stalled"
    );
    let next = time::timeout(Duration::from_millis(50), lease.acquire(&root)).await??;
    time::timeout(Duration::from_millis(50), lease.include_child(&child)).await??;
    settle().await;
    assert_eq!(
        settings(&stalled, &child)?,
        [json!(true), json!(false), json!(true)],
        "the old restore cannot overtake the new enable, even if the reply never comes"
    );
    drop(next);
    settle().await;
    for (wire, session) in [(&healthy, &root), (&stalled, &child)] {
        assert_eq!(
            settings(wire, session)?,
            [json!(true), json!(false), json!(true), json!(false)],
            "both renderers regain their normal state after the next operation"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_reconnected_renderer_with_a_reused_id_gets_its_own_lease() -> Result<(), Box<dyn Error>>
{
    use crate::test_support::{ProbeAnswer, ScriptedTab, TabScript};

    struct Browser;
    impl TabScript for Browser {
        fn probe(&self, _frame: &str, _request: &Value) -> ProbeAnswer {
            ProbeAnswer::unexpected()
        }
    }
    let wire = ScriptedTab::new(Browser);
    let root = ProtocolSession::for_session(
        Arc::<ScriptedTab<Browser>>::clone(&wire),
        SessionId::from("root"),
    );
    let child = ProtocolSession::for_session(
        Arc::<ScriptedTab<Browser>>::clone(&wire),
        SessionId::from("child"),
    );
    let lease = Arc::new(FocusLease::default());
    let first = lease.acquire(&root).await?;
    lease.include_child(&child).await?;
    wire.reconnect();
    let next = lease.acquire(&root).await?;
    lease.include_child(&child).await?;
    drop(first);
    settle().await;
    assert_eq!(
        wire.sent(FOCUS),
        4,
        "a reconnect needs two fresh enables even while the previous holder unwinds"
    );
    drop(next);
    settle().await;
    assert_eq!(
        wire.sent(FOCUS),
        6,
        "only the new socket's two restores may be sent on this connection"
    );
    let last = lease.acquire(&root).await?;
    lease.include_child(&child).await?;
    drop(last);
    wire.reconnect();
    settle().await;
    assert_eq!(
        wire.sent(FOCUS),
        8,
        "queued restores from a cancelled op must not cross another reconnect"
    );
    Ok(())
}

#[tokio::test]
async fn cancellation_while_reacquiring_a_stalled_renderer_keeps_its_cleanup_obligation()
-> Result<(), Box<dyn Error>> {
    use futures_util::FutureExt;

    let wire = TestConnection::new([(FOCUS, json!({})), (FOCUS, testing::cdp_pending())]);
    wire.always(FOCUS, json!({}))?;
    let root =
        ProtocolSession::for_session(Arc::<TestConnection>::clone(&wire), SessionId::from("root"));
    let lease = Arc::new(FocusLease::default());
    drop(lease.acquire(&root).await?);
    settle().await;
    assert_eq!(
        settings(&wire, &root)?,
        [json!(true), json!(false)],
        "the first restore is waiting for a reply"
    );
    // On the current-thread runtime, cancelling the restore cannot finish
    // until the new acquisition yields to it. Drop the new op at that handoff.
    assert!(
        lease.acquire(&root).now_or_never().is_none(),
        "the second holder must wait until the previous send cannot race it"
    );
    settle().await;
    assert_eq!(
        settings(&wire, &root)?,
        [json!(true), json!(false), json!(false)],
        "cancelling a restore also requires cleanup if its replacement never enabled focus"
    );
    let next = lease.acquire(&root).await?;
    settle().await;
    assert_eq!(
        settings(&wire, &root)?.last(),
        Some(&json!(true)),
        "no stale restore can turn off the next holder's focus"
    );
    drop(next);
    settle().await;
    assert_eq!(
        settings(&wire, &root)?.last(),
        Some(&json!(false)),
        "the interrupted acquisition must not leak a holder"
    );
    Ok(())
}
