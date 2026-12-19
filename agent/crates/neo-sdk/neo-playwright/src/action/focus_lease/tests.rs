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
