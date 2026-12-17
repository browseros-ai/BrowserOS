//! The host side of an op for unit tests: an [`OpEnv`] that records what the crate asked of
//! it, over a browser view whose CDP connection is never there.

use std::collections::HashSet;
use std::future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use browseros_cdp::{CdpError, CdpEvent, TargetedEvents};
use browseros_core::{
    BrowserSession, BrowserSessionHooks, BrowserView, CdpConnection, ProtocolSession, SessionId,
    TabId, TargetId,
};
use futures_util::future::BoxFuture;
use serde_json::{Map, Value};
use tokio::sync::{broadcast, mpsc, watch};

use crate::{FileAccess, OpEnv, Refusal, RunState};

/// One request the crate made of its host, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EnvCall {
    Recheck,
    MarkSent,
    /// The op said it is about to send script into a page's main world.
    MainWorld,
    /// The op said its frame-tree read is not whole.
    FramesIncomplete,
    Note(String),
    /// The close evidence handed to the host with a delivered event.
    ReportClose(TabId, TargetId, u64),
}

/// An `OpEnv` that records every call and refuses `recheck` when built with a refusal. Needs a tokio runtime, because the browser session it holds starts its
/// listener task.
pub(crate) struct TestEnv {
    view: BrowserView,
    pub(crate) draws_cursor: bool,
    pub(crate) overlay_session: Option<ProtocolSession>,
    run_state: Arc<RunState>,
    abort: watch::Sender<Option<String>>,
    refusal: Mutex<Option<Refusal>>,
    file_access: Option<FileAccess>,
    /// How many `recheck`s pass before `refusal` applies; 0 refuses from the first.
    passing_rechecks: usize,
    calls: Mutex<Vec<EnvCall>>,
    /// Each tab an op asked to bring forward (`OpEnv::bring_forward`), in order. Apart from
    /// `calls`, which tests compare whole.
    forwarded: Mutex<Vec<TabId>>,
    /// The tabs [`OpEnv::hides_tab`] answers true for ([`TestEnv::hide`]).
    hidden: Mutex<HashSet<TabId>>,
    /// Each tab an op said it opened (`OpEnv::opened_tab`), in order. Apart from `calls` too.
    opened: Mutex<Vec<TabId>>,
}

impl TestEnv {
    pub(crate) fn new() -> Self {
        Self::over(offline_view())
    }

    /// An env whose ops admit their pages through `view`, such as an unbound view of a live
    /// browser.
    pub(crate) fn over(view: BrowserView) -> Self {
        Self {
            view,
            draws_cursor: false,
            overlay_session: None,
            run_state: Arc::default(),
            abort: watch::channel(None).0,
            refusal: Mutex::default(),
            file_access: None,
            passing_rechecks: 0,
            calls: Mutex::default(),
            forwarded: Mutex::default(),
            hidden: Mutex::default(),
            opened: Mutex::default(),
        }
    }

    pub(crate) fn refusing(refusal: Refusal) -> Self {
        Self::new().with_refusal(refusal)
    }

    pub(crate) fn with_file_access(self, file_access: FileAccess) -> Self {
        Self {
            file_access: Some(file_access),
            ..self
        }
    }

    /// The same env, refusing every `recheck` with `refusal`.
    pub(crate) fn with_refusal(self, refusal: Refusal) -> Self {
        self.with_refusal_after(0, refusal)
    }

    /// The same env, letting `passing` rechecks through and refusing every later one with
    /// `refusal`: a host that took the tab while an op was between two sends.
    pub(crate) fn with_refusal_after(self, passing: usize, refusal: Refusal) -> Self {
        Self {
            refusal: Mutex::new(Some(refusal)),
            passing_rechecks: passing,
            ..self
        }
    }

    pub(crate) fn refuse_rechecks(&self, refusal: Option<Refusal>) {
        *lock(&self.refusal) = refusal;
    }

    /// What the crate asked of the host so far.
    pub(crate) fn calls(&self) -> Vec<EnvCall> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// From now on the host hides `tab` from the run, as neo-server hides another task's tab
    /// from a run bound to its own.
    pub(crate) fn hide(&self, tab: TabId) {
        lock(&self.hidden).insert(tab);
    }

    /// Each tab an op said it opened, in order.
    pub(crate) fn opened(&self) -> Vec<TabId> {
        lock(&self.opened).clone()
    }

    /// Each tab an op asked the host to bring forward, in order.
    pub(crate) fn forwarded(&self) -> Vec<TabId> {
        self.forwarded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn abort(&self, reason: &str) {
        self.abort.send_replace(Some(reason.to_owned()));
    }

    fn record(&self, call: EnvCall) {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call);
    }
}

impl OpEnv for TestEnv {
    fn abort_reason(&self) -> Option<String> {
        self.abort.borrow().clone()
    }

    fn aborted(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            let mut signal = self.abort.subscribe();
            let _aborted = signal.wait_for(Option::is_some).await;
        })
    }

    fn draws_cursor(&self) -> bool {
        self.draws_cursor
    }

    fn overlay_session(&self) -> Option<&ProtocolSession> {
        self.overlay_session.as_ref()
    }

    fn file_access(&self) -> Option<&FileAccess> {
        self.file_access.as_ref()
    }

    fn view(&self) -> &BrowserView {
        &self.view
    }

    fn run_state(&self) -> &Arc<RunState> {
        &self.run_state
    }

    fn recheck(&self) -> Result<(), Refusal> {
        self.record(EnvCall::Recheck);
        let rechecks = self
            .calls()
            .iter()
            .filter(|call| matches!(call, EnvCall::Recheck))
            .count();
        if rechecks <= self.passing_rechecks {
            return Ok(());
        }
        lock(&self.refusal).clone().map_or(Ok(()), Err)
    }

    fn mark_sent(&self) {
        self.record(EnvCall::MarkSent);
    }

    fn main_world(&self) {
        self.record(EnvCall::MainWorld);
    }

    fn frames_incomplete(&self) {
        self.record(EnvCall::FramesIncomplete);
    }

    fn report_close(&self, tab: TabId, target: &TargetId, seq: u64) {
        self.record(EnvCall::ReportClose(tab, target.clone(), seq));
    }

    fn note(&self, line: String) {
        self.record(EnvCall::Note(line));
    }

    fn bring_forward(&self, tab: TabId) -> BoxFuture<'_, ()> {
        self.forwarded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(tab);
        Box::pin(future::ready(()))
    }

    fn hides_tab(&self, tab: TabId) -> bool {
        lock(&self.hidden).contains(&tab)
    }

    fn opened_tab(&self, tab: TabId) {
        lock(&self.opened).push(tab);
    }
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A CDP connection that refuses every call and never delivers an event.
#[derive(Default)]
struct Offline {
    targeted: TargetedEvents,
}

impl CdpConnection for Offline {
    fn send<'a>(
        &'a self,
        _method: &'a str,
        _params: Value,
        _session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<Value, CdpError>> {
        Box::pin(async { Err(CdpError::NotConnected) })
    }

    fn send_raw_json<'a>(
        &'a self,
        _method: &'a str,
        _params_json: &'a str,
        _session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<String, CdpError>> {
        Box::pin(async { Err(CdpError::NotConnected) })
    }

    fn events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
        // The sender drops at once, so every listener sees the stream closed and ends.
        broadcast::channel(1).1
    }

    fn events_targeted(&self, method: &str) -> mpsc::UnboundedReceiver<CdpEvent> {
        // Unlike the broadcast, open for as long as the connection lives, as the trait requires.
        self.targeted.subscribe(method)
    }

    fn is_connected(&self) -> bool {
        false
    }

    fn connection_epoch(&self) -> u64 {
        0
    }
}

/// A browser session over [`Offline`].
pub(crate) fn offline_session() -> Arc<BrowserSession> {
    BrowserSession::new(Arc::new(Offline::default()), BrowserSessionHooks::default())
}

fn offline_view() -> BrowserView {
    BrowserView::unbound(offline_session(), None)
}

/// A CDP connection that answers every call with `{}` and records each `(method, params)` with
/// the session it went out on, for unit tests of what the crate sends.
#[derive(Debug, Default)]
pub(crate) struct Recording {
    sent: Mutex<Vec<Call>>,
    targeted: TargetedEvents,
}

/// One recorded call: its method, its params, and its session (`None`: the browser's own).
#[derive(Clone, Debug)]
struct Call {
    method: String,
    params: Value,
    session: Option<String>,
}

impl Recording {
    /// A session on this connection.
    pub(crate) fn session(self: &Arc<Self>, id: &str) -> ProtocolSession {
        ProtocolSession::for_session(
            Arc::clone(self) as Arc<dyn CdpConnection>,
            SessionId::from(id),
        )
    }

    /// Every call so far, in order.
    pub(crate) fn sent(&self) -> Vec<(String, Value)> {
        self.calls()
            .into_iter()
            .map(|call| (call.method, call.params))
            .collect()
    }

    /// Every call so far, in order, as `(method, params, session)`.
    pub(crate) fn sent_on(&self) -> Vec<(String, Value, Option<String>)> {
        self.calls()
            .into_iter()
            .map(|call| (call.method, call.params, call.session))
            .collect()
    }

    fn calls(&self) -> Vec<Call> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl CdpConnection for Recording {
    fn send<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<Value, CdpError>> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Call {
                method: method.to_owned(),
                params,
                session: session.map(|session| session.as_str().to_owned()),
            });
        Box::pin(async { Ok(Value::Object(Map::new())) })
    }

    fn send_raw_json<'a>(
        &'a self,
        _method: &'a str,
        _params_json: &'a str,
        _session: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<String, CdpError>> {
        Box::pin(async { Ok("{}".to_owned()) })
    }

    fn events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
        broadcast::channel(1).1
    }

    fn events_targeted(&self, method: &str) -> mpsc::UnboundedReceiver<CdpEvent> {
        self.targeted.subscribe(method)
    }

    fn is_connected(&self) -> bool {
        true
    }

    fn connection_epoch(&self) -> u64 {
        1
    }
}
