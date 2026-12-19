//! Per-page renderer setup. Each cross-site child needs its own focus emulation and media
//! settings. Only media requires a debugger pause before page scripts run. For focus the
//! synchronization point is the first frame operation, which can outrun auto-attachment.
//! Endpoint bindings expire on detach or reconnect. Page state outlives the socket.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use browseros_core::frames::FrameInitializer;
use browseros_core::{BrowserSession, CoreError, PageId, ProtocolSession, SessionId};
use futures_util::future::BoxFuture;
use serde_json::json;

use crate::page::{OpPage, PageState, frame_tree, media_emulation};

/// One renderer's inherited page state and whether its initial configuration has completed.
#[derive(Clone)]
struct Binding {
    session: ProtocolSession,
    state: Arc<PageState>,
    ready: Arc<AtomicBool>,
    /// Only the root can certify that descendants predating its binding were found.
    input_tree_known: Arc<AtomicBool>,
}

impl Binding {
    fn new(session: &ProtocolSession, state: Arc<PageState>) -> Self {
        Self {
            session: session.at_connection_epoch(),
            state,
            ready: Arc::default(),
            input_tree_known: Arc::default(),
        }
    }
}

#[derive(Clone)]
struct Root {
    page: PageId,
    state: Arc<PageState>,
}

#[derive(Default)]
struct Bindings {
    sessions: HashMap<SessionId, Binding>,
    roots: HashMap<PageId, Root>,
}

/// Weak browser ownership avoids a cycle through core's initializer registry. Losing the
/// transport epoch discards endpoint identities while retaining `PageState`'s preferences.
struct RendererBindings {
    browser: Weak<BrowserSession>,
    epoch: AtomicU64,
    bindings: Mutex<Bindings>,
}

impl RendererBindings {
    fn current(&self) -> MutexGuard<'_, Bindings> {
        let mut bindings = self.bindings.lock().unwrap_or_else(PoisonError::into_inner);
        let epoch = self
            .browser
            .upgrade()
            .map_or(0, |browser| browser.connection().connection_epoch());
        if self.epoch.swap(epoch, Ordering::Relaxed) != epoch {
            bindings.sessions.clear();
            // Core page identities survive reconnects; retain their preferences for root reattachment.
        }
        bindings
    }

    fn remember(&self, session: &ProtocolSession, state: Arc<PageState>) -> Binding {
        let mut bindings = self.current();
        let Some(id) = session.session_id() else {
            return Binding::new(session, state);
        };
        // An earlier walk can finish after another task has advanced this cache.
        // Its pinned endpoint may fail its own request but must not replace a live binding.
        if session.connection_epoch() != self.epoch.load(Ordering::Relaxed) {
            return Binding::new(session, state);
        }
        if let Some(binding) = bindings.sessions.get(id)
            && Arc::ptr_eq(&binding.state, &state)
        {
            return binding.clone();
        }
        let binding = Binding::new(session, state);
        bindings.sessions.insert(id.clone(), binding.clone());
        binding
    }

    async fn ensure(
        &self,
        session: &ProtocolSession,
        state: &Arc<PageState>,
        kind: Renderer,
    ) -> Result<(), CoreError> {
        let session = session.at_connection_epoch();
        let binding = self.remember(&session, Arc::clone(state));
        // The media lock serializes the first-use fallback with the attach hook.
        let guard = Arc::clone(state.media()).lock_owned().await;
        if !binding.ready.load(Ordering::Acquire) {
            if !matches!(kind, Renderer::Root) && state.focus_lease().is_none() {
                // Core already enabled the root. A frame renderer has its own document
                // focus, and enabling it never changes native tab or window selection.
                session
                    .send_value(
                        "Emulation.setFocusEmulationEnabled",
                        json!({"enabled": true}),
                    )
                    .await?;
            }
            if guard.is_emulated() {
                if !matches!(kind, Renderer::AttachedChild)
                    && let Some(browser) = self.browser.upgrade()
                {
                    browser.frames().enable_initialization(&session).await?;
                }
                guard.replay(&session).await?;
            }
            binding.ready.store(true, Ordering::Release);
        }
        Ok(())
    }
}

/// Core arms recursive auto-attach before invoking the child hook. Re-arming
/// there can strand a navigating child in the debugger.
enum Renderer {
    Root,
    AttachedChild,
    DiscoveredChild,
}

/// The facade owns this lease. Core keeps only a weak initializer, so dropping Playwright
/// releases all renderer bindings without leaving a browser task or a strong ownership cycle.
pub(crate) struct RendererSessions {
    inner: Arc<RendererBindings>,
    _initializer: Arc<dyn FrameInitializer>,
}

struct RendererInitializer {
    inner: Weak<RendererBindings>,
}

impl RendererSessions {
    pub(crate) fn new(browser: &Arc<BrowserSession>) -> Self {
        let inner = Arc::new(RendererBindings {
            browser: Arc::downgrade(browser),
            epoch: AtomicU64::new(browser.connection().connection_epoch()),
            bindings: Mutex::default(),
        });
        let initializer: Arc<dyn FrameInitializer> = Arc::new(RendererInitializer {
            inner: Arc::downgrade(&inner),
        });
        browser.frames().register_initializer(&initializer);
        Self {
            inner,
            _initializer: initializer,
        }
    }

    /// Root identities are retained for proactive recovery of a missed attach, including
    /// between runs when no caller is reading the frame tree.
    pub(crate) async fn ensure_root(
        &self,
        page: &PageId,
        session: &ProtocolSession,
        state: &Arc<PageState>,
    ) -> Result<(), CoreError> {
        self.inner.current().roots.insert(
            page.clone(),
            Root {
                page: page.clone(),
                state: Arc::clone(state),
            },
        );
        self.inner.ensure(session, state, Renderer::Root).await
    }

    pub(crate) fn remember(&self, session: &ProtocolSession, state: Arc<PageState>) {
        self.inner.remember(session, state);
    }

    pub(crate) async fn ensure_child(
        &self,
        session: &ProtocolSession,
        state: &Arc<PageState>,
    ) -> Result<(), CoreError> {
        self.inner
            .ensure(session, state, Renderer::DiscoveredChild)
            .await?;
        // An adopted tab can already have a binding from an earlier read. Only
        // borrow focus during input or a focus assertion, even for that cached binding.
        if let Some(focus) = state.focus_lease() {
            focus.include_child(session).await?;
        }
        Ok(())
    }

    /// Page keyboard and mouse calls have no locator. The browser routes the
    /// burst from the root to the focused or hit-tested frame, which may have
    /// returned its previous lease. Include this page's bound renderers only
    /// for the lifetime of the new input operation.
    pub(crate) async fn include_input_frames(&self, page: &OpPage<'_>) -> Result<(), CoreError> {
        let state = page.state();
        let Some(lease) = state.focus_lease() else {
            return Ok(());
        };
        let root = page.root_session().at_connection_epoch();
        let binding = self.inner.remember(&root, Arc::clone(state));
        // An adopted tab can already have attached its children before the
        // initializer knew their parent. Reconcile once per root attachment.
        // Later children inherit the binding. Retry incomplete reads on the next burst.
        if !binding.input_tree_known.load(Ordering::Acquire) {
            let tree = frame_tree::read_for_input(page.browser(), page.core_page(), &root).await?;
            for id in tree.ids() {
                if let Some(endpoint) = tree.endpoint(id) {
                    self.remember(endpoint, Arc::clone(state));
                }
            }
            binding
                .input_tree_known
                .store(tree.is_whole(), Ordering::Release);
        }
        for child in self.sessions(state) {
            if child.same_session(&root) {
                continue;
            }
            match lease.include_child(&child).await {
                Ok(()) => {}
                Err(error) if media_emulation::child_closed(&error) => self.forget(&child),
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Include renderers initialized while discovery ran. Holding the page lock at this point
    /// orders this snapshot against initialization, so a new child gets this update or replays
    /// the committed value before resume. Epoch pruning excludes endpoints from old sockets.
    pub(crate) fn sessions(&self, state: &Arc<PageState>) -> Vec<ProtocolSession> {
        self.inner
            .current()
            .sessions
            .values()
            .filter(|binding| Arc::ptr_eq(&binding.state, state))
            .map(|binding| binding.session.clone())
            .collect()
    }

    pub(crate) fn forget(&self, session: &ProtocolSession) {
        if let Some(id) = session.session_id() {
            self.inner.current().sessions.remove(id);
        }
    }
}

impl FrameInitializer for RendererInitializer {
    /// Focus can wait for the first operation, so only pages emulating media need to
    /// pause new frames. The page lock is also taken by every op
    /// that admits the page, so a held lock reads as nothing to install: a needless pause can
    /// leave a frame stalled for good, while emulation that is changing at this instant still
    /// reaches the frame through that change's own broadcast.
    fn configures(&self, parent: &SessionId) -> bool {
        let Some(inner) = self.inner.upgrade() else {
            return false;
        };
        let Some(state) = inner
            .current()
            .sessions
            .get(parent)
            .map(|binding| Arc::clone(&binding.state))
        else {
            return false;
        };
        state
            .media()
            .try_lock()
            .is_ok_and(|state| state.is_emulated())
    }

    fn detached(&self, session: &SessionId) {
        if let Some(inner) = self.inner.upgrade() {
            inner.current().sessions.remove(session);
        }
    }

    fn initialize<'a>(
        &'a self,
        session: &'a ProtocolSession,
        parent: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<(), CoreError>> {
        Box::pin(async move {
            let Some(inner) = self.inner.upgrade() else {
                return Ok(());
            };
            let inherited = {
                let bindings = inner.current();
                parent
                    .and_then(|parent| bindings.sessions.get(parent))
                    .cloned()
                    .or_else(|| {
                        session
                            .session_id()
                            .and_then(|id| bindings.sessions.get(id))
                            .cloned()
                    })
            };
            if let Some(binding) = inherited {
                inner
                    .ensure(session, &binding.state, Renderer::AttachedChild)
                    .await?;
            }
            Ok(())
        })
    }

    fn page_attached<'a>(
        &'a self,
        session: &'a ProtocolSession,
        page: &'a PageId,
    ) -> BoxFuture<'a, Result<(), CoreError>> {
        Box::pin(async move {
            let Some(inner) = self.inner.upgrade() else {
                return Ok(());
            };
            let saved = inner.current().roots.get(page).cloned();
            if let Some(root) = saved {
                let binding = inner.remember(session, Arc::clone(&root.state));
                let guard = Arc::clone(root.state.media()).lock_owned().await;
                guard.replay(session).await?;
                binding.ready.store(true, Ordering::Release);
            }
            Ok(())
        })
    }

    fn recover(&self) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            let Some(inner) = self.inner.upgrade() else {
                return Ok(());
            };
            let Some(browser) = inner.browser.upgrade() else {
                return Ok(());
            };
            let roots: Vec<_> = inner.current().roots.values().cloned().collect();
            let mut failure = None;
            for root in roots {
                let root_session = match browser.pages.get_session(root.page.clone()).await {
                    Ok(attached) => attached.session.at_connection_epoch(),
                    Err(error) => {
                        failure = Some(error);
                        continue;
                    }
                };
                match frame_tree::read(&browser, &root.page, &root_session).await {
                    Ok(tree) => {
                        for frame in tree.ids() {
                            if let Some(session) = tree.endpoint(frame)
                                && !session.same_session(&root_session)
                                && let Err(error) = inner
                                    .ensure(session, &root.state, Renderer::DiscoveredChild)
                                    .await
                                && !media_emulation::child_closed(&error)
                            {
                                failure = Some(error);
                            }
                        }
                    }
                    Err(error) if media_emulation::child_closed(&error) => {
                        inner.current().roots.remove(&root.page);
                    }
                    Err(error) => {
                        failure = Some(error);
                    }
                }
            }
            failure.map_or(Ok(()), Err)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::RendererSessions;
    use crate::input::Platform;
    use crate::page::PageState;
    use crate::world::{FrameSeq, FrameWorlds};
    use browseros_core::testing::TestConnection;
    use browseros_core::{
        BrowserSession, BrowserSessionHooks, CdpConnection, ProtocolSession, SessionId,
    };
    use serde_json::json;
    use std::error::Error;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::{task, time};

    #[tokio::test]
    async fn core_detach_releases_child_binding_without_another_media_update()
    -> Result<(), Box<dyn Error>> {
        let connection = TestConnection::new([]);
        let transport = Arc::clone(&connection) as Arc<dyn CdpConnection>;
        let browser = BrowserSession::new(Arc::clone(&transport), BrowserSessionHooks::default());
        let renderers = RendererSessions::new(&browser);
        let state = Arc::new(PageState::new(
            FrameWorlds::new(FrameSeq(0)),
            Platform::Linux,
            None,
        ));
        let root = ProtocolSession::for_session(Arc::clone(&transport), SessionId::from("root"));
        let child = ProtocolSession::for_session(transport, SessionId::from("child"));
        renderers.remember(&root, Arc::clone(&state));
        renderers.remember(&child, Arc::clone(&state));
        connection.emit(
            "Target.detachedFromTarget",
            json!({"sessionId":"child","targetId":"child-frame"}),
            root.session_id().cloned(),
        );
        time::timeout(Duration::from_secs(1), async {
            while renderers.sessions(&state).len() != 1 {
                task::yield_now().await;
            }
        })
        .await?;
        assert_eq!(
            renderers.sessions(&state)[0].session_id(),
            root.session_id(),
            "detaching a child must preserve its parent for subsequent input and new frames"
        );
        assert!(
            connection.calls()?.is_empty(),
            "detachment must release the binding without probing its dead endpoint"
        );
        Ok(())
    }
}
