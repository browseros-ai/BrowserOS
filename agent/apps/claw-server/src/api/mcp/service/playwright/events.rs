//! The SDK calls the host synchronously on its own runtime. One worker on the
//! host runtime handles each run's events in order, including the final census.
//! Dropping a script drains its events. Only session shutdown cancels that work.

use std::{
    collections::HashSet,
    sync::{Arc, OnceLock},
};

use browseros_core::{BrowserSession, TabId, WindowId, pages::PageInfo, target::BrowserView};
use serde_json::json;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use super::super::{ExecutionTarget, PageActions, StartedSession};
use super::after_run::naming;
use crate::{
    api::mcp::{
        dispatch::{CreatedPageCapture, ToolCall, ToolIdentity},
        effects::{ownership_claims, tab_groups},
    },
    services::{
        cockpit::RecordToolInput,
        sessions::{ClawTargetStore, ScriptTab, Session},
    },
};

/// A census is the final event. Its timestamps are fallbacks for tabs without
/// an observed open, derived from the SDK's operation trace.
enum Event {
    Opened(TabId),
    Named {
        name: String,
        version: u64,
        pending: watch::Sender<()>,
    },
    Census(Vec<(TabId, i64)>),
}

/// The reply waits for admission only. Placing includes waiting for another
/// run's lock or a name. In either case the worker finishes independently.
#[derive(Clone, Copy, PartialEq)]
enum Progress {
    Admitting,
    Placing,
    Reconciled,
}

struct Placement {
    page: PageInfo,
    name_pending: Option<watch::Receiver<()>>,
}

/// The synchronous sender lives on RunHost. Its receiver owns no reference
/// back to the host, so a cancelled script can still drain and drop cleanly.
pub(super) struct RunEvents {
    pub(super) started_at: i64,
    task_name: OnceLock<(String, watch::Receiver<()>)>,
    sender: mpsc::UnboundedSender<Event>,
    progress: watch::Receiver<Progress>,
}

impl RunEvents {
    pub(super) fn new(actions: PageActions, started: StartedSession, started_at: i64) -> Self {
        let (sender, receiver) = mpsc::unbounded_channel();
        let (report, progress) = watch::channel(Progress::Admitting);
        tokio::spawn(process(actions, started, started_at, receiver, report));
        Self {
            started_at,
            task_name: OnceLock::new(),
            sender,
            progress,
        }
    }

    /// Reserve the first usable name at enqueue time. The script can finish
    /// while an earlier open is still waiting on a native group write.
    pub(super) fn named(&self, session: &Session, raw: &str) {
        if let Some(name) = naming::task_label(raw) {
            self.task_name.get_or_init(|| {
                let (pending, ready) = watch::channel(());
                let _ = self.sender.send(Event::Named {
                    name: name.clone(),
                    version: session.declare_sdk_name(),
                    pending,
                });
                (name, ready)
            });
        }
    }

    pub(super) fn task_name(&self) -> Option<&str> {
        self.task_name.get().map(|(name, _)| name.as_str())
    }

    pub(super) fn opened(&self, session: &Session, tab: TabId) {
        // A native opening is proof even if newPage subsequently fails to settle.
        session.remember_script_tab(
            tab,
            ScriptTab::Opened {
                started_at: self.started_at,
                name_pending: self.task_name.get().map(|(_, ready)| ready.clone()),
            },
        );
        let _ = self.sender.send(Event::Opened(tab));
    }

    #[cfg(test)]
    pub(super) async fn drained(&self) {
        self.sender.closed().await;
    }

    pub(super) async fn reconcile(&self, held: Vec<(TabId, i64)>) {
        if self.sender.send(Event::Census(held)).is_err() {
            return;
        }
        // Ordinarily publish claims before audit enrichment. Never hold the
        // script reply behind a group write. The worker still drains the census.
        let _ = self
            .progress
            .clone()
            .wait_for(|state| *state != Progress::Admitting)
            .await;
    }
}

async fn process(
    actions: PageActions,
    started: StartedSession,
    started_at: i64,
    mut receiver: mpsc::UnboundedReceiver<Event>,
    progress: watch::Sender<Progress>,
) {
    let cancel = started.session.child_token();
    let binding = match &actions.execution_target {
        ExecutionTarget::Frozen(binding) => binding.as_ref(),
        ExecutionTarget::LiveSession => None,
    };
    let mut counted = HashSet::new();
    loop {
        let event = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            event = receiver.recv() => match event {
                Some(event) => event,
                None => return,
            },
        };
        let (mut tabs, census) = match event {
            Event::Named {
                name,
                version,
                pending,
            } => {
                progress.send_replace(Progress::Placing);
                naming::apply_name(&actions.state, &started, name, version, binding).await;
                drop(pending);
                progress.send_replace(Progress::Admitting);
                continue;
            }
            Event::Opened(tab) => (vec![(tab, started_at)], false),
            Event::Census(held) => (held, true),
        };
        tabs.retain(|(tab, _)| !counted.contains(tab));
        let placement = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            work = admit(&actions, &started, tabs, &mut counted, &progress) => work,
        };
        if census {
            progress.send_replace(Progress::Reconciled);
        }
        if let Some((call, browser, pages)) = placement {
            if !census {
                progress.send_replace(Progress::Placing);
            }
            let pin = binding.and_then(tab_groups::pinned_window);
            for Placement { page, name_pending } in pages {
                // A concurrent census can win admission. Wait outside the
                // group lock for the opener to publish its scoped title.
                if let Some(mut pending) = name_pending {
                    tokio::select! {
                        () = cancel.cancelled() => return,
                        _ = pending.changed() => {}
                    }
                }
                if cancel.is_cancelled() {
                    return;
                }
                group_new_claim(&call, &browser, &page, pin).await;
            }
        }
        if census {
            return;
        }
        progress.send_replace(Progress::Admitting);
    }
}

/// An open and the authoritative holder census share the same admission rule.
/// The conversation lock spans ownership and the one-time placement decision.
/// The group effect takes the same lock again after this function returns.
async fn admit(
    actions: &PageActions,
    started: &StartedSession,
    tabs: Vec<(TabId, i64)>,
    counted: &mut HashSet<TabId>,
    progress: &watch::Sender<Progress>,
) -> Option<(ToolCall, Arc<BrowserSession>, Vec<Placement>)> {
    let state = &actions.state;
    let browser = state.browser.session().await?;
    let pages = resolve(&browser, tabs).await;
    if pages.is_empty() {
        return None;
    }
    let session = &started.session;
    let convo = session.convo_id();
    let identity = ToolIdentity {
        session: session.clone(),
        agent: session.agent().clone(),
        ownership_key: convo.clone(),
        agent_label: started.agent_label.clone(),
    };
    let ownership = state.sessions.ownership();
    let operation_lock = ownership.group_operation_lock(convo).await;
    let guard = match operation_lock.try_lock() {
        Ok(guard) => guard,
        Err(_) => {
            // Another run may still be waiting on the native browser.
            progress.send_replace(Progress::Placing);
            operation_lock.lock().await
        }
    };
    let mut place = Vec::new();
    for (page, fallback) in pages {
        let (claimed_at, name_pending) = match session.take_script_tab(page.tab_id) {
            Some(ScriptTab::Replay) => continue,
            Some(ScriptTab::Opened {
                started_at,
                name_pending,
            }) => (started_at, name_pending),
            None => (fallback, None),
        };
        if !counted.insert(page.tab_id) {
            continue;
        }
        if ownership.owner_of_page(&page.page_id).await.as_ref() == Some(convo) {
            state
                .tab_activity
                .record_tool(RecordToolInput {
                    target_id: page.target_id.clone(),
                    tab_id: page.tab_id.0,
                    page_id: page.page_id.0,
                    session_id: session.id().as_str().to_owned(),
                    agent_id: convo.as_str().to_owned(),
                    slug: session.agent().slug().to_owned(),
                    tool_name: "run".to_owned(),
                })
                .await;
            if !ownership.take_popup_placement(convo, &page.page_id).await {
                continue;
            }
        } else {
            // This records the creation activity as well as the ownership interval.
            ownership_claims::record_new_page(
                state,
                &identity,
                Some(&browser),
                session.id().as_str(),
                page.page_id.0,
                claimed_at,
            )
            .await;
        }
        if page.group_id.is_none() {
            place.push(Placement { page, name_pending });
        }
    }
    drop(guard);
    if place.is_empty() || !state.config.behavior.tab_grouping.is_automatic() {
        return None;
    }
    // The effect needs the captured call context, independent of agent discovery.
    let call = ToolCall::new(
        Arc::new(vec![tab_groups::cached_tab_groups_tool().clone()]),
        0,
        json!({}),
        session.id().clone(),
        Some(identity),
        Some(browser.clone()),
        Some(BrowserView::unbound(browser.clone(), None)),
        Arc::new(ClawTargetStore {
            bindings: state.targets.clone(),
            session: session.id().clone(),
        }),
        session.child_token(),
        CancellationToken::new(),
        CancellationToken::new(),
        None,
        state.clone(),
        actions.output_files.clone(),
    );
    Some((call, browser, place))
}

/// The SDK and host see separate CDP streams. Refresh at most once per batch.
/// An unresolved open remains eligible for the census, with its original start.
async fn resolve(browser: &BrowserSession, tabs: Vec<(TabId, i64)>) -> Vec<(PageInfo, i64)> {
    let mut refreshed = false;
    let mut pages = Vec::new();
    for (tab, stamp) in tabs {
        let mut page = browser.pages.get_info_by_tab(tab).await;
        if page.is_none() && !refreshed {
            refreshed = true;
            if browser.pages.list().await.is_ok() {
                page = browser.pages.get_info_by_tab(tab).await;
            }
        }
        if let Some(page) = page {
            pages.push((page, stamp));
        }
    }
    pages
}

/// Retains first-claim identity and placement through the existing group's async handoff.
pub(super) async fn group_new_claim(
    call: &ToolCall,
    browser: &Arc<BrowserSession>,
    page: &PageInfo,
    pinned_window: Option<WindowId>,
) {
    // A script can place its tab before its first claim reaches the host.
    // Refresh native placement and retain this incarnation through browser awaits.
    let current = tokio::select! {
        biased;
        () = call.cancel.cancelled() => return,
        result = browser.pages.refresh(page.page_id.clone()) => result,
    };
    let Ok(Some(current)) = current else {
        return;
    };
    if current.tab_id != page.tab_id
        || current.target_id != page.target_id
        || current.group_id.is_some()
        || pinned_window.is_some_and(|pin| current.window_id != Some(pin))
    {
        return;
    }
    let Ok(view) = BrowserView::unbound(browser.clone(), None).with_expected_created_page(&current)
    else {
        return;
    };
    // The captured path rechecks placement after taking its operation lock.
    // The legacy path can overwrite an explicit group placed while it waits.
    let window_id = current.window_id;
    let mut page_call = call.clone();
    page_call.created_page_snapshots.lock().await.insert(
        page.page_id.0,
        CreatedPageCapture {
            page: current,
            view: view.clone(),
            pinned_window,
        },
    );
    page_call.view = Some(view);
    tab_groups::run_tab_group_work(
        page_call,
        Some(tab_groups::CreatedPage {
            page_id: page.page_id.0,
            window_id,
        }),
    )
    .await;
}
