//! The host API of hosted BrowserOS Neo (claw-sdk): the `/v1` routes of the `neo-sdk-api`
//! contract, the host auth in front of them, and the event stream behind `GET /v1/events`.
//!
//! A host reaches Neo over a Unix socket that the app binds;
//! the app builds one [`Service`] from values it already holds (the trace store and sink, the
//! host's [`Settings`],
//! the agent's browser session and viewports, the writer's screenshot jobs, Xvnc's
//! address and home size, and Chromium's CDP port) and serves [`Service::router`] on that socket
//! through `host_service` on Unix:
//!
//! ```text
//!  HostListener (app) ─ bind ─▶ axum::serve(listener, host_service(routes, auth))
//!                                  │ PeerInfo per connection; peer rule, then bearer token
//!                                  ▼
//!                                router ─ x-request-id ─▶ records, screenshots, locks, fits
//!                                  │                       └▶ TraceStore, Locks, Fits
//!                                  ├▶ /v1/takeovers ─▶ Takeovers ─ the flow over the parts above
//!                                  ├▶ GET /v1/events ◀── EventLog ◀── TraceSink's events,
//!                                  │                     lock and takeover changes, tab.closed
//!                                  ├▶ /v1/tabs/{id}/screencast, /video ◀── CaptureHub ◀── Chromium,
//!                                  │                                             on its own CDP socket
//!                                  ├▶ /v1/tabs/{id}/fill, /fill/check ─▶ the app's FillDoor
//!                                  │    (armed by the app: the host's private typing)
//!                                  ├▶ GET /v1/display ─ WebSocket, RFB ─▶ Displays ─▶ Xvnc
//!                                  │    release=<takeover> binds a control display to it
//!                                  ├▶ /v1/settings ─▶ Settings ─ saved beside trace.db; the app's
//!                                  │    janitor and retention sweep read it on every pass
//!                                  └▶ GET /v1/metrics ◀── MetricsText ◀── the app's telemetry,
//!                                       rendered as Prometheus text at each scrape
//!
//!  trace writer ─ ShotJobs ─▶ camera (screenshot_taker) ─ agent's BrowserSession ─▶ JPEG file
//!                              (never of a tab the app's private typing marked: private_tabs)
//!       ▲                                  │
//!       └──────── ShotAnswer ◀─────────────┘
//!
//!  Fits ─ RFB ─▶ Xvnc (the screen's size)    Fits ─ agent's BrowserSession ─▶ window, viewport
//!
//!  dispatcher lock policy (app) ─▶ Service::locks().check, synchronous
//!  dispatcher door, page.bringToFront (app) ─▶ Service::front(): check (synchronous), and
//!                                              bring_to_front through the front turn
//!  browser link tab events (app) ─▶ Service::tab_closed, retain_tabs
//!       a reconcile's fence (app) ─▶ Service::tab_fence, before its listing; the routes that
//!                                    change a tab stamp it first (tab_stamps)
//!  idle-tab janitor (app) ─▶ Service::tab_hold: a lock, fit or host keep, now or until when
//!  PUT, DELETE /v1/tabs/{id}/keep ─▶ TabKeeps, in memory; never the agent's lock policy
//! ```
//!
//! The app implements no trait for this crate; it arms the fill routes with a closure
//! ([`Service::arm_fill`]), since what a fill does lives beside its dispatcher. The takeover parts themselves live in
//! `neo-takeover`, which knows nothing of HTTP; this crate builds them once and serves
//! their routes.

#![deny(missing_docs)]
#![deny(
    clippy::wildcard_imports,
    clippy::missing_panics_doc,
    clippy::needless_for_each,
    clippy::fn_params_excessive_bools,
    clippy::string_add
)]

mod api_error;
mod display_route;
mod event_log;
mod event_resume;
mod events_route;
mod fill_route;
mod fit_routes;
#[cfg(unix)]
mod host_auth;
#[cfg(unix)]
mod host_service;
mod keep_routes;
mod limits;
mod live_tabs;
mod metrics_route;
mod part_routes;
mod private_tabs;
mod query;
mod record_routes;
mod response_id;
mod router;
mod screenshot_taker;
mod service;
mod setting;
mod settings;
mod settings_routes;
mod tab_keeps;
mod tab_routes;
mod tab_stamps;
mod takeover_routes;
mod wire;

pub use fill_route::{FillAsk, FillDoor, FillRefusal, FillReply, FillVerb};
#[cfg(unix)]
pub use host_auth::{HostAuth, HostToken, PeerRule, TokenError};
#[cfg(unix)]
pub use host_service::{PeerInfo, host_router, host_service};
pub use private_tabs::TookPrivateText;
pub use screenshot_taker::spawn_replay_camera;
pub use service::{MetricsText, Service, ServiceInputs, TabOpener, TabOwner, TabTask};
pub use settings::{Settings, SettingsDefaults, TabsScope};
pub use tab_stamps::TabFence;
