//! Neo's link to Chromium, and what Neo remembers about its tabs.
//!
//! ```text
//!  BrowserLink ── connect loop: the first connect retried 1 s → 30 s, then the CDP client
//!     │           reconnects by itself (KeepTrying, no retry limit)
//!     │  on the first success, once: the BrowserSession (isolated
//!     │  world on), core's detach hook ─▶ TabRegistry::closed, and the tab_watch task
//!     ├─ view() / capture_view() ─▶ RunView: unbound or profile-scoped BrowserView + CDP epoch
//!     ├─ status() / is_ready() / is_current(epoch) ─▶ health, readiness, the door's gates
//!     └─ linked() / viewports() / tab_events() / watched_listing() ─▶ the host API, once the
//!        first connect lands
//!  TabRegistry ── per-tab facts: origin, idle clock, feature slots, each host task's last tab
//!     ├─ TaskBook: named tasks, their families and ordered tab holders, retired by the same
//!     │           close hook; each change goes out as a BookChange, a restart comes back in
//!     │           as SavedTasks
//!     └─ sight(RunScope, tab) ─▶ Sight: whether a run, bound to a task family or not, reaches
//!        a tab: its family holds it, or it is a popup of one that no task holds yet
//!  tab_watch ── per epoch: Target.setDiscoverTargets, then each page target's tab, a listing
//!               after every burst of target events, and a TabEvent for each tab that opened
//!               or closed, in order; the listing fires core's detach hook promptly; a popup's
//!               opener is noted at its announcement, before any listing
//!  NeoTab ── Neo's one blank tab (TabOrigin::Neo), kept open on every watch start and after
//!            each close of it, so no other close ends the browser (the sidecar only)
//!  TabLife ── tab telemetry's ledger, owned by TabRegistry: every listed tab by birth origin
//!             (the neo_tab_count gauge), each open and close once with one reason, each
//!             renderer crash; fed only by tab_watch, told of Neo's own opens and closes first
//!             by intents (the newPage and page.close wrappers, the janitor, NeoTab)
//! ```
//!
//! Runs capture either an unbound view (`RunTarget::Unbound`, used by hosted Neo and internal
//! maintenance with zero admission round trips) or a profile-scoped view (`RunTarget::Scoped`,
//! used by embedded Desktop hosts to enforce Default-first and explicit profile routing). Each run
//! keeps the CDP connection epoch its view was taken at so the dispatcher refuses once the socket
//! changes; handles carry only the browser tab id and never outlive their run.

mod book_change;
mod browser_link;
mod neo_tab;
mod page_ref;
mod run_scope;
mod run_target;
mod tab_life;
mod tab_registry;
mod tab_watch;
mod task_book;
#[cfg(test)]
mod tests;

pub(crate) use book_change::{BookChange, BookSink, SavedTask};
#[cfg(unix)]
pub(crate) use browser_link::LinkStatus;
pub(crate) use browser_link::{BrowserLink, RunView};
#[cfg(test)]
pub(crate) use neo_tab::Adopt;
pub(crate) use neo_tab::NeoTab;
pub(crate) use page_ref::PageRef;
pub(crate) use run_scope::{RunScope, Sight, TabsScope};
#[cfg(feature = "hosted-run")]
pub use run_target::RunTarget;
#[cfg(not(feature = "hosted-run"))]
pub(crate) use run_target::RunTarget;
pub(crate) use tab_life::{IntentReason, OpenFor, OpenIntent};
pub(crate) use tab_registry::{Seen, TabRegistry, TaskPage};
pub(crate) use tab_watch::{TabEvent, TabListing, Watched};
pub(crate) use task_book::{Holder, TaskError, TaskOrigin, TaskRecord};
