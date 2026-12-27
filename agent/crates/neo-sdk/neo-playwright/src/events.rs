//! Page and context events (popups, closes, dialogs, console messages, page errors, downloads)
//! for `page.on`, `context.on('page')` and `waitForEvent`.
//!
//! ```text
//!  CDP events ─▶ TargetWatcher (one task per Playwright) ─▶ EventWriter ─▶ EventHub log
//!                 raw facts: target ids, never PageIds         one writer   a ring per tab
//!                 holds dialogs for listening runs (DialogTable)            + Notify
//!                 tracks each download to its end (DownloadTable)              │
//!                                                                              │
//!  events.wait  (waitForEvent) ── reads from the script's `since` ─────────────┤ many readers,
//!  events.next  (the pump)     ── reads from each listener's own place ────────┘ none writes
//!      └─ event_reader: target ids to native tab handles, through the run's own view
//! ```
//!
//! Frame lifecycle records preserve event-time metadata for page/context callbacks. Internal
//! navigation records keep loader identity and renderer swaps for `waitForNavigation`.
//!
//! **One writer.** Only the watcher appends, through the one `EventWriter` the hub hands out,
//! so the log has a single order and needs nothing beyond a short std mutex and a `Notify`. A
//! window lookup for a popup runs in its own task and reports back to the watcher, which writes.
//!
//! **A cursor per reader.** Readers never write the log and never share a position. A
//! `waitForEvent` reads from the `Date.now()` the prelude stamped when the script called it, so
//! `const p = page.waitForEvent('popup'); await click(); await p` cannot miss the popup,
//! whichever of the two ops the host admits first: the popup is recorded after the click, which
//! came after the stamp. The pump keeps one position per listener in the run's `RunState`, so a
//! listener attached after the pump read past an event still gets it if it is newer than the
//! listener's own stamp. Run state is the host's (`OpEnv::run_state`) and dies with the run.
//!
//! **Raw facts, mapped per run.** Records name tabs by CDP target id. A reader maps a new tab to
//! a tab id through its run's view, so a run only ever sees tabs its view admits, and a popup
//! that opened as a separate window fails `waitForEvent('popup')` with `neo / unsupported` (D9).
//! The one exception is a popup of a page the view admits that closed before the view could list
//! it: the reader hands it out by the native tab id its record carries, already closed, as
//! upstream emits it.
//!
//! **Reporting on demand.** Console messages, page errors and binding calls need `Runtime`, and
//! the browser's own log entries need `Log`, which Neo leaves off until a run asks: a listener or
//! wait takes leases for exactly as long as it listens (`event_op::lease_runtime`, `log_lease.rs`).

mod dialog_table;
mod download_table;
pub(crate) mod event_hub;
pub(crate) mod event_op;
mod event_reader;
mod file_chooser;
mod frame_lifecycle;
mod log_lease;
mod navigation_event;
mod page_event;
mod recorded_reports;
mod refused_tabs;
mod run_downloads;
mod run_events;
mod subscription;
pub(crate) mod tab_frames;
mod target_watcher;
mod watcher_progress;
pub(crate) mod worker_table;

pub(crate) use event_hub::EventHub;
pub(crate) use event_op::EventOp;
pub(crate) use navigation_event::NavigationEvent;
pub(crate) use page_event::PageEvent;
pub(crate) use refused_tabs::RefusedTabs;
// A queued binding call holds an op's event wait while a pump is in flight: the snapshot rows
// hold it with one (`snapshot/snapshot_text/tests.rs`).
#[cfg(test)]
pub(crate) use page_event::BindingCalled;
pub(crate) use run_downloads::RunDownloads;
#[cfg(test)]
pub(crate) use run_events::QueuedCall;
pub(crate) use run_events::RunEvents;
pub(crate) use subscription::{ListenerKey, PageEventKind, Subscription};
pub use target_watcher::EventFence;
pub(crate) use target_watcher::{BINDING_CALLED, BINDING_NAME, TargetWatcher, WatcherHandle};
pub use watcher_progress::EventScope;
pub(crate) use watcher_progress::{Fence, Held, WatcherProgress};
