//! Core serves both the image-pixel catalog and the CSS-pixel script interface.
use super::*;
use crate::{
    CdpConnection, SessionId,
    testing::{TestConnection, cdp_pending},
};

#[test]
fn document_offsets_and_density_apply_only_to_the_image_box() {
    let rect = Rect {
        x: 12.5,
        y: 42.0,
        width: 50.0,
        height: 24.0,
    };
    let raw = RawAnnotation {
        ref_id: "e9".into(),
        number: 9,
        role: "button".into(),
        name: Some("Apply".into()),
        rect,
    };
    let scroll = PointOffset { x: 2.0, y: 800.0 };
    let annotations = project_annotations(&[raw], Some(scroll), Some(2.0));
    assert_eq!(annotations[0].viewport_box, rect);
    assert_eq!(
        annotations[0].box_,
        ScreenshotAnnotationBox {
            x: 29,
            y: 1684,
            width: 100,
            height: 48
        }
    );
    assert_eq!(annotations[0].ref_id, "e9");
}

/// Simulate a run dropped after injection while the renderer stalls on removal.
/// The shared queue must stay locked during cleanup but recover from a lost reply.
#[tokio::test(start_paused = true)]
async fn cancellation_holds_the_capture_queue_until_bounded_cleanup()
-> Result<(), Box<dyn std::error::Error>> {
    let connection = TestConnection::new([
        (
            "Page.getFrameTree",
            json!({"frameTree":{"frame":{"id":"main"}}}),
        ),
        ("Page.createIsolatedWorld", json!({"executionContextId":1})),
        ("Runtime.evaluate", cdp_pending()),
    ]);
    let session = ProtocolSession::for_session(
        Arc::clone(&connection) as Arc<dyn CdpConnection>,
        SessionId::from("annotation-cleanup"),
    );
    let queue = screenshot_mutex(&session);
    drop(AnnotationGuard {
        session,
        queue: Some(queue.clone().lock_owned().await),
        changes: AnnotationChanges {
            token: Some("test-labels".into()),
            ..Default::default()
        },
    });
    tokio::task::yield_now().await;
    assert!(connection.calls()?.iter().any(|call| {
        call.method == "Runtime.evaluate"
            && call.params["expression"]
                .as_str()
                .is_some_and(|js| js.contains("test-labels") && js.contains(".remove()"))
    }));
    assert!(queue.try_lock().is_err());
    tokio::time::advance(Duration::from_secs(6)).await;
    tokio::task::yield_now().await;
    assert!(queue.try_lock().is_ok());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn lost_hide_reply_restores_only_the_interrupted_capture_once()
-> Result<(), Box<dyn std::error::Error>> {
    for overlay in [true, false] {
        for cancel in [true, false] {
            let connection = TestConnection::new([
                ("Runtime.evaluate", cdp_pending()),
                ("Runtime.evaluate", json!({"result":{"value":true}})),
            ]);
            connection.always(
                "Page.getFrameTree",
                json!({"frameTree":{"frame":{"id":"main"}}}),
            )?;
            connection.always("Page.createIsolatedWorld", json!({"executionContextId":1}))?;
            let session =
                ProtocolSession::for_session(connection.clone(), SessionId::from("capture-hide"));
            let queue = screenshot_mutex(&session);
            let mut guard = AnnotationGuard::new(&session, queue.clone().lock_owned().await);
            let token = create_overlay_token();
            let layer = if overlay {
                Layer::Overlay(token.clone())
            } else {
                Layer::Pointer(token.clone())
            };
            if cancel {
                let task = tokio::spawn(async move {
                    guard.hide_layer(layer).await;
                    guard.finish().await;
                });
                tokio::task::yield_now().await;
                assert!(!task.is_finished());
                task.abort();
                assert!(task.await.is_err());
            } else {
                guard.hide_layer(layer).await;
                guard.finish().await;
            }
            let _next = timeout(Duration::from_secs(6), queue.clone().lock_owned()).await?;
            let calls = connection.calls()?;
            let js: Vec<_> = calls
                .iter()
                .filter_map(|call| call.params["expression"].as_str())
                .collect();
            assert_eq!(js.len(), 2);
            assert!(js[0].contains("p.hide()"));
            assert!(js[1].contains(if overlay { "p.reveal()" } else { "p.show()" }));
            assert!(js.iter().all(|script| script.contains(&token)));
        }
    }
    Ok(())
}
