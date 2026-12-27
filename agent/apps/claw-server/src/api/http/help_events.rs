//! Help- and connector-request change stream (Server-Sent Events). Tells a listener, the
//! extension's background worker, the moment open human-help requests or connector connect
//! requests change, so it can alert the person without polling. Events carry no request details:
//! the listener re-reads `GET /api/v1/sessions?status=live` and `GET /api/v1/connectors`, which
//! stay the one place each request is shaped.

use crate::AppState;
use axum::{
    extract::State,
    response::sse::{Event, KeepAlive, Sse},
};
use futures_util::Stream;
use serde_json::json;
use std::convert::Infallible;

/// The event name every change is sent under.
const HELP_EVENT: &str = "help";

/// GET /api/v1/help/events
pub(super) async fn events(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let help = state.help.subscribe();
    let connectors = state.connectors.subscribe_requests();
    // The first event goes out at once, so a listener that connects mid-request reads straight
    // away; later events follow each change in either human help or connector connect requests.
    let stream = futures_util::stream::unfold(
        (help, connectors, true),
        |(mut help, mut connectors, first)| async move {
            if !first {
                tokio::select! {
                    res = help.changed() => {
                        if res.is_err() {
                            return None;
                        }
                    }
                    res = connectors.changed() => {
                        if res.is_err() {
                            return None;
                        }
                    }
                }
            }
            let version = (*help.borrow_and_update()).wrapping_add(*connectors.borrow_and_update());
            let event = Event::default()
                .event(HELP_EVENT)
                .data(json!({ "version": version }).to_string());
            Some((Ok(event), (help, connectors, false)))
        },
    );
    Sse::new(stream).keep_alive(KeepAlive::default())
}
