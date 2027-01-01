//! claw-sdk is hosted BrowserOS Neo's sidecar: the server an agent talks to instead of the
//! desktop claw-server. It exposes one MCP tool, `run`, which executes an agent's script against
//! the browser. Every SDK operation that script performs goes through one dispatcher, so policy,
//! delivery and the trace have a single front door (STYLE.md P2).
//!
//! The optional `hosted-run` feature exposes the same bridge, dispatcher and trace without
//! listeners. The host can use QuickJS or supply its own JavaScript engine. Each connection
//! owns a runtime with the same worker stack size as the sidecar. Closing it drains runs and
//! releases browser tasks. Only the Unix sidecar binds listeners and handles process signals.

#[cfg(unix)]
mod app;
mod app_runtime;
mod browser;
mod builtins;
mod config;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        unused_imports,
        reason = "notes, background ops, own listings and policy fields serve the methods and \
                  rules still to land"
    )
)]
mod dispatch;
mod host;
#[cfg(feature = "hosted-run")]
pub mod hosted;
#[cfg(unix)]
mod http;
mod logging;
mod mcp;
mod memory_sampler;
mod navigation_scheme;
#[cfg(test)]
mod read_only_live;
mod run;
mod runtime;
#[cfg(test)]
mod surrogate_page_values_live;
#[cfg(test)]
mod telemetry_rig;
#[cfg(test)]
mod test_rig;
#[cfg(feature = "test-support")]
pub mod test_support;

#[cfg(unix)]
pub use app::App;
pub use app_runtime::StartError;
pub use config::{AppConfig, ConfigError};
pub use logging::Logging;
