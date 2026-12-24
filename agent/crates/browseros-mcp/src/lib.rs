//! Browser handlers and shared output types for the desktop host and legacy scripts.

pub mod constants;
pub mod format;
pub mod framework;
pub mod output_file;
pub mod output_store;
pub mod response;
pub mod run_policy;
mod settle;
pub mod token_estimate;
pub mod tools;
pub mod trust_boundary;

#[cfg(test)]
mod evaluate_in_page_tests;
#[cfg(test)]
mod targeting_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod viewport_tests;

pub use run_policy::RunPolicy;

pub use framework::{
    AuditHints, BrowserToolDefaults, BrowserToolOptions, InnerCallHook, InnerCallRecord,
    OutputFileAccess, StaticTargetStore, TargetStore, ToolCtx, ToolDef, ToolMetadata, ToolResult,
    catalog, execute_tool, extract_page_id, result_page_id, unapplied_target_note,
};
