pub mod annotate;
pub mod apply;
pub mod conflict;
pub mod dirty;
pub mod extract;
pub mod lock;
pub mod progress;
pub mod state;

/// A deliberate safety stop that the CLI distinguishes from a Git or I/O failure.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct Refusal(pub String);
