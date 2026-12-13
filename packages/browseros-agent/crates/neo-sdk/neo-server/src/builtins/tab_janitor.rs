//! Closing agent tabs nobody uses any more.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use browseros_cdp::browser;
use browseros_core::{ProtocolSession, TabId};
use neo_http::Settings;
use neo_takeover::TabHold;
use neo_trace::{Delivery, RunId, RunStatus};
use serde_json::json;
use tokio::time::{self, Instant};

use crate::browser::{BrowserLink, IntentReason, PageRef, TabRegistry, TabsScope};
use crate::dispatch::{Call, Caller, Dispatcher, OpReply, RunCtx, RunEnd, RunStart, StopReason};
use crate::host::HostHolds;

/// What one sweep did, as its run's result records it: the tabs it closed and the idle ones it
/// kept (refused by the door, the browser's last, or past the sweep's budget). A plain data bag.
struct Swept {
    closed: Vec<i64>,
    kept: Vec<i64>,
}

/// The method the janitor submits for each idle tab.
const CLOSE: &str = "page.close";
/// The `code` a sweep's run records, so the trace says who closed the tabs and why.
const SWEEP_CODE: &str = "// Neo's tab janitor: page.close on each idle agent-opened tab";
/// One sweep's budget. Each close is one CDP round trip, so this only bounds a browser that
/// stopped answering; the next sweep tries again.
const SWEEP_BUDGET: Duration = Duration::from_secs(30);

/// Closes the agent's tabs once nobody used them for the host's `tabs.idleCloseSeconds`
/// (decision 5; 30 minutes by default). With no sessions nothing else ever frees them, and a
/// hosted Neo runs for weeks.
///
/// A tab is in use, and left alone, while any of these holds (the settings design, section 2):
///
/// - a run that used it is still in flight (`TabRegistry::run_started` to `run_ended`);
/// - a lock holds it, which is how a host keeps the agent off a tab the owner is using;
/// - a fit is on it, which is how the host's handoff shows the tab to the owner, with no lock;
/// - a host keep protects it while it waits, without blocking any agent operation.
///
/// Its idle clock restarts when the last of them ends, so "idle" means that both the agent and
/// the owner stopped using it, and no host keep remains. Only `TabOrigin::Agent` tabs are candidates (the agent's own
/// and their popups), so the owner's own tabs are never closed.
///
/// One more kind of candidate, added for the about:blank leak (agent34, Issue 12): a `Found`
/// tab a fresh browser listing still shows on `about:blank`, no task owns, no run in flight
/// used, the host does not hold, and nothing has touched for the same idle time. A failed or
/// abandoned open leaves exactly that shape when nothing ever named the tab to the registry,
/// which the agent rule above can then never reach. An untouched `about:blank` tab with no
/// owner is reaped after the idle time; a tab with a task owner, a host hold, or any recent
/// use is left alone, and the listing is re-read right before each close, so a tab navigated
/// to a real page in between is kept.
///
/// Neo's blank tab (`NeoTab`) keeps the browser open, so every idle agent tab may close; each
/// close first makes sure of that tab (`PlaywrightFacade::keep_blank_tab`). The janitor still
/// never closes the browser's last tab (`TabJanitor::leaves_another`), as a fallback for a
/// browser that would not open Neo's tab and for the Node-hosted embedding, which keeps none:
/// closing it ends the browser and Neo's server. "Last" counts every tab the browser lists, the
/// owner's and the one it opened at launch included. When the idle tabs are all that is left,
/// the one used most recently stays.
///
/// Each close is a `page.close` op that Neo submits through the dispatcher, in a run of its own
/// with no `requestId` and no `taskId` (synthesis graft 8), so the trace records what Neo closed.
/// A held tab is skipped rather than refused, which keeps a long takeover from leaving a refused
/// close in the trace every minute. A lock taken between the skip and the close is still the
/// door's to refuse: the close is an op like any other. Tab telemetry counts each such close as
/// the janitor's (`close_reason="janitor"`): the janitor takes its close intent before it
/// submits the op, so it outranks the op's own `script` one, and its runs are internal, so they
/// never count as agent runs.
pub(crate) struct TabJanitor {
    dispatcher: Arc<Dispatcher>,
    link: Arc<BrowserLink>,
    tabs: Arc<TabRegistry>,
    holds: Arc<HostHolds>,
    settings: Settings,
}

impl TabJanitor {
    /// The janitor over the app's one dispatcher, whose trace records its runs, and the app's
    /// link, tab registry, the host's claims on tabs, and the host's settings, read at every
    /// pass so a changed idle time applies at the next one.
    #[must_use]
    pub(crate) fn new(
        dispatcher: Arc<Dispatcher>,
        link: Arc<BrowserLink>,
        tabs: Arc<TabRegistry>,
        holds: Arc<HostHolds>,
        settings: Settings,
    ) -> Self {
        Self {
            dispatcher,
            link,
            tabs,
            holds,
            settings,
        }
    }

    /// One pass, for the app's housekeeping to call every minute with `Instant::now()`. Returns
    /// the sweep's run, or `None` when nothing idle is free to close or the browser is not
    /// linked (no run is recorded then; the next pass tries again).
    pub(crate) async fn sweep(&self, now: Instant) -> Option<RunId> {
        // Asked before the registry's lock is taken: the host's parts have locks of their own.
        let holds: HashMap<TabId, TabHold> = self
            .tabs
            .agent_tabs()
            .into_iter()
            .filter_map(|tab| self.holds.hold(tab).map(|hold| (tab, hold)))
            .collect();
        let idle_time = self.settings.tab_idle_close();
        let idle: Vec<PageRef> = self.tabs.idle_agent_tabs(idle_time, now, &holds);
        let Some(view) = self.link.view() else {
            tracing::debug!(
                tabs = idle.len(),
                "idle agent tabs wait for the browser link"
            );
            return None;
        };
        // Nothing would close when the idle tabs are all the browser has and only one is left
        // to keep: no run then, so an idle keeper tab does not leave a run in the trace every
        // minute.
        let listed = time::timeout(SWEEP_BUDGET, self.browser_tabs_with_urls())
            .await
            .ok()
            .flatten()?;
        let open: Vec<TabId> = listed.iter().map(|(tab, _)| *tab).collect();
        // Orphaned about:blank tabs the agent rule cannot reach (agent34, Issue 12): still
        // `Found`, still blank on this listing, ownerless and untouched for the idle time.
        let blanks: HashSet<TabId> = listed
            .iter()
            .filter(|(_, url)| url == "about:blank")
            .map(|(tab, _)| *tab)
            .collect();
        let mut orphan_holds = holds.clone();
        for tab in &blanks {
            if !orphan_holds.contains_key(tab)
                && let Some(hold) = self.holds.hold(*tab)
            {
                orphan_holds.insert(*tab, hold);
            }
        }
        let orphans = self
            .tabs
            .orphan_blank_tabs(idle_time, now, &orphan_holds, &blanks);
        let mut idle = idle;
        for page in &orphans {
            if !idle.contains(page) {
                idle.push(page.clone());
            }
        }
        if idle.is_empty() {
            return None;
        }
        let orphan_tabs: HashSet<TabId> = orphans.iter().map(|page| page.tab).collect();
        let closable = idle.iter().filter(|page| open.contains(&page.tab)).count();
        let others = open
            .iter()
            .filter(|tab| {
                !idle.iter().any(|page| page.tab == **tab) && !self.tabs.has_closed(**tab)
            })
            .count();
        if closable == 0 || (others == 0 && closable == 1) {
            return None;
        }
        let deadline = Instant::now() + SWEEP_BUDGET;
        let (run, guard) = RunCtx::start(
            &self.dispatcher,
            RunStart {
                id: RunId::new(),
                code: SWEEP_CODE.to_owned(),
                request_id: None,
                task_id: None,
                host_data: None,
                view,
                deadline,
                default_page: None,
                tabs_scope: TabsScope::Browser,
                access: None,
                // Neo's own run: not in the run metrics; its closes still count as ops.
                telemetry: self.tabs.telemetry().internal_run(),
            },
        );
        let Swept { closed, kept } =
            self.close_each(&run, &idle, idle_time, now, deadline, &orphan_tabs).await;
        // The ops' tasks end right after answering; drained so their records precede the run's.
        let mut ops = run.close_ops();
        while ops.join_next().await.is_some() {}
        let status = if run.stop_reason() == Some(StopReason::Deadline) {
            RunStatus::Timeout
        } else {
            RunStatus::Ok
        };
        guard.finish(RunEnd {
            status,
            error: None,
            result: Some(json!({ "closed": closed, "kept": kept })),
            replay: None,
        });
        Some(run.id())
    }

    /// Closes `idle`, the longest idle first, in `run`. One close at a time, each decided on a
    /// listing taken after the previous close was answered: the sweep's own closes can never
    /// take the last two tabs together, and the tab it keeps last is the one used most recently.
    /// Each tab is checked again right before its close, since a run may have used it, or a host
    /// fitted it, while earlier closes ran: such a tab is no longer idle and is left alone.
    async fn close_each(
        &self,
        run: &Arc<RunCtx>,
        idle: &[PageRef],
        idle_time: Duration,
        now: Instant,
        deadline: Instant,
        orphans: &HashSet<TabId>,
    ) -> Swept {
        let mut closed: Vec<TabId> = Vec::new();
        let mut kept = Vec::new();
        for page in idle {
            if run.stop_reason().is_some() {
                kept.push(page.tab.0);
                continue;
            }
            let Ok(Some(listed)) = time::timeout_at(deadline, self.browser_tabs_with_urls()).await
            else {
                kept.push(page.tab.0);
                continue;
            };
            let open: Vec<TabId> = listed.iter().map(|(tab, _)| *tab).collect();
            if !open.contains(&page.tab) {
                continue;
            }
            // After the listing's round trip, right before the close: a run may have used the
            // tab, or a host fitted it, since the sweep chose it. An orphan must also still be
            // on about:blank in this listing: one navigated to a real page since the sweep
            // chose it is a page somebody wanted, not a leak.
            let hold = self.holds.hold(page.tab);
            let still_blank = listed
                .iter()
                .any(|(tab, url)| tab == &page.tab && url == "about:blank");
            let closable = self.tabs.still_idle(page.tab, idle_time, now, hold)
                || (orphans.contains(&page.tab)
                    && still_blank
                    && self.tabs.still_orphan_blank(page.tab, idle_time, now, hold));
            if !closable {
                tracing::debug!(run = %run.id(), tab = page.tab.0, "a sweep candidate tab was used again before its close; left open");
                continue;
            }
            if !self.leaves_another(&open, page.tab, &closed) {
                tracing::info!(run = %run.id(), tab = page.tab.0, "kept an idle agent tab: it is the browser's last, and closing it would end the browser and Neo");
                kept.push(page.tab.0);
                continue;
            }
            let call = Call {
                name: CLOSE.to_owned(),
                input: json!({ "page": page }),
                caller: Caller::Neo,
                site: None,
                abort: None,
            };
            // Before the submit: the tab watch may confirm the close before the op answers, and
            // the earliest intent names a close, so this one outranks the op's own.
            let intent = self
                .tabs
                .life()
                .intend_close(page.tab, IntentReason::Janitor);
            let reply = self.dispatcher.submit(run, call).wait();
            tokio::pin!(reply);
            // Every op answers on every path, so after the stop its reply still arrives, as
            // `neo / run_timeout`.
            let reply: OpReply = tokio::select! {
                reply = &mut reply => reply,
                () = time::sleep_until(deadline) => {
                    run.stop(StopReason::Deadline);
                    reply.await
                }
            };
            match reply.outcome {
                Ok(_) => {
                    tracing::info!(run = %run.id(), tab = page.tab.0, "closed an idle agent tab");
                    closed.push(page.tab);
                }
                Err(failure) => {
                    tracing::info!(run = %run.id(), tab = page.tab.0, error = %failure.error, "kept an idle agent tab");
                    // Refused, or failed before the browser was asked: the tab stays open, and
                    // its later close is whoever's makes it. A close that may have landed (sent,
                    // then timed out) stays the janitor's.
                    match failure.delivery {
                        Delivery::NotSent => intent.withdraw(),
                        Delivery::Done | Delivery::Unknown => {}
                    }
                    kept.push(page.tab.0);
                }
            }
        }
        Swept {
            closed: closed.iter().map(|tab| tab.0).collect(),
            kept,
        }
    }

    /// Every tab the browser has open with the URL it shows, from its own inventory
    /// (`Browser.getTabs`), internal pages included, which core's page list leaves out in
    /// part. The URL is what tells an orphaned about:blank leak from a tab somebody is
    /// using (agent34, Issue 12). `None` when the browser did not answer; the janitor then
    /// closes nothing, since it cannot tell which tab is the last.
    async fn browser_tabs_with_urls(&self) -> Option<Vec<(TabId, String)>> {
        let session = self.link.linked().await;
        let listed: Result<browser::GetTabsResult, _> = ProtocolSession::root(session.connection())
            .send("Browser.getTabs", json!({}))
            .await;
        match listed {
            Ok(listed) => Some(
                listed
                    .tabs
                    .iter()
                    .map(|tab| (TabId(tab.tab_id), tab.url.clone()))
                    .collect(),
            ),
            Err(error) => {
                tracing::debug!(%error, "the browser did not list its tabs; no idle tab closed");
                None
            }
        }
    }

    /// Whether closing `tab` leaves the browser another tab. The browser quits when its last tab
    /// closes, and Neo's server with it: the browser restarts both a few seconds later with a
    /// new browser id. A host that keeps one tab of its own would see that
    /// every idle time. So another tab must be in `open`, a
    /// listing taken just now, and must not be one this sweep closed (`closed`) or one Neo saw
    /// close: Chromium answers a close before the tab leaves its listing, so a listing can
    /// still show a tab that is already gone.
    ///
    /// What this cannot rule out is someone else closing that other tab in the round trip
    /// between the listing and this close: the owner closing their own tab, or a script's
    /// `page.close()`, at that same moment.
    fn leaves_another(&self, open: &[TabId], tab: TabId, closed: &[TabId]) -> bool {
        open.iter()
            .any(|other| *other != tab && !closed.contains(other) && !self.tabs.has_closed(*other))
    }
}
