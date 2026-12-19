//! Pages and the browser context: navigation, page state and content, the frame tree,
//! main-world scripts through their one gateway, screenshots and PDFs,
//! and the context's tab list.
//!
//! Every page op admits its page once through the run's view, then sends its calls on a raw
//! session for the admitted session id (decisions.md: admission per op, not per send). Tab
//! lifecycle (listing, opening, closing) and captures go through core's view, so core's tab
//! registry stays the one owner of native tab admission. Every tab an op acts on also gets one
//! [`PageState`] in the instance's [`PageRegistry`]: its isolated worlds and seqs, input and focus.
//!
//! ```text
//!  page.goto ─ navigation ─ DocumentWatch (commits, lifecycle per loader) ─ timing entry
//!  page.frames ─ frame_tree ─ getFrameTree per session, OOPIFs via core's FrameRegistry
//!  page.screenshot / page.pdf ─ page admission ─ the capture
//!  page.evaluate / waitForFunction ─ EvaluateGuard: the host's recheck before every script; the
//!                                    answer read in Playwright's format (page_value)
//!  locator.evaluate / evaluateAll ─ element_evaluate: the elements found, then the same guard,
//!                                   in the frame they are in
//!  page.title / page.content ─ document_op: the isolated world's document read
//!  page.setContent ─ document_op: the same gateway for a write from the isolated world, the
//!                    frame's seq kept, then the load state; the HTML's scripts run in the main
//!                    world
//!  page.waitForNavigation ─ journal cursor ─ URL match ─ DocumentWatch lifecycle ─ timing entry
//!  page.waitForURL ─ wait_for_url: each navigation matched in the isolated world, the load state
//!  page.addInitScript, context.addInitScript ─ init_script: main-world scripts every new
//!                    document of a tab runs, registered for the run and removed when it ends;
//!                    removal_fences: the tab's next op, by any run, waits for that removal
//! ```

mod add_tag;
pub(crate) mod context_op;
pub(crate) mod document_op;
mod document_watch;
mod element_evaluate;
mod evaluate;
mod evaluate_guard;
mod frame_routes;
pub(crate) mod frame_tree;
mod known_host;
pub(crate) use frame_routes::FrameRoutes;
pub(crate) mod init_script;
mod load_state;
mod media_emulation;
mod navigation;
mod op_page;
mod page_handle;
pub(crate) mod page_op;
mod page_registry;
mod page_state;
mod page_value;
mod renderer_sessions;
// Probe text and main-world values share this proven cap; the pure scanner is neo-trace’s.
pub(crate) use neo_trace::json_value_depth as json_depth;
pub(crate) use page_value::MAX_DEPTH as MAX_VALUE_DEPTH;
mod pdf;
mod removal_fences;
mod save_screenshot;
mod screenshot;
mod screenshot_document;
mod screenshot_geometry;
mod screenshot_masks;
mod screenshot_png;
mod screenshot_preparation;
pub(crate) mod serialized_value;
mod subtree_load;
mod viewport_size;
mod wait_for_navigation;
mod wait_for_url;
mod web_storage;

// The storage runner owns this decoded probe payload; generation uses the same declaration.
pub(crate) use web_storage::StorageValue;
pub(crate) mod worker_evaluate;
pub(crate) mod world_call;

pub(crate) use context_op::ContextOp;
pub(crate) use init_script::InitScripts;
pub(crate) use load_state::LoadState;
pub(crate) use media_emulation::MediaState;
pub(crate) use op_page::OpPage;
pub(crate) use page_handle::PageHandle;
pub(crate) use page_op::PageOp;
pub(crate) use page_registry::PageRegistry;
pub(crate) use page_state::{LastCover, PageState};
pub(crate) use removal_fences::{RemovalFences, TabFence};
pub(crate) use renderer_sessions::RendererSessions;
