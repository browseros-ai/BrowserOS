//! `EmbeddedEngine` runs scripts with QuickJS. `HostedRuntime` lets Node own JavaScript.
//!
//! `HostedRuntime` owns a private Tokio runtime and the sidecar's stack without listeners.
//! `open_run` seeds the prelude; `HostedRun::invoke` admits synchronously through `Bridge`,
//! then returns its asynchronous envelope. Stop, deadline and drop converge on one task
//! that drains operations and records the run's end. `close` flushes before shutting down
//! the private executor, including core's otherwise process-long browser tasks.
//! Node leaves the camera off. An embedded engine can hand replay JPEGs to its host.

mod desktop_close;
mod embedded_engine;
mod embedded_options;
mod host_method;
mod hosted_error;
mod hosted_options;
mod hosted_run;
mod hosted_runtime;
mod hosted_stack;
#[cfg(test)]
mod tests;

pub use crate::browser::RunTarget;
pub use crate::dispatch::WriteBarrier;
pub use crate::runtime::HostArgs;
pub(crate) use desktop_close::{ClosePermit, DesktopClose};
pub use embedded_engine::{EmbeddedEngine, EmbeddedReply, TabCensusRow};
pub use embedded_options::EmbeddedOptions;
pub(crate) use host_method::HostBinding;
pub use host_method::{HostError, HostHandler, HostMethod, HostOperation, HostReservation};
pub use hosted_error::HostedError;
pub use hosted_options::HostedOptions;
pub use hosted_run::HostedRun;
pub use hosted_runtime::HostedRuntime;
pub use neo_playwright::{
    OverlayGuard, OverlayOp, WorkingOverlay, format_target_error, url_scheme,
};
pub use neo_takeover::HostLock;
