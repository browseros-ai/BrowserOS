//! One op's page: the tab it admitted, the tab's state, and the endpoints its worlds live on.

use std::sync::Arc;

use browseros_core::{BrowserSession, FrameId, PageId, ProtocolSession, TabId, TargetId};

use crate::op_scope::{AdmittedPage, OpScope};
use crate::page::PageState;
use crate::probe::{self, ProbeFailure};
use crate::target::PageRef;
use crate::world::{Endpoint, FrameSeq, FrameWorlds, Installer, IsolatedWorld, Place, SeqLookup};
use crate::{ErrorCode, Playwright, PlaywrightError};

/// The page an op acts on. Admission (the run view's profile and window check) happens once,
/// in [`OpPage::admit`]; every call after it goes to a raw `ProtocolSession` for the same
/// session id (decisions.md). On a bound view an admitted session checks the page's scope
/// around every message, about 7 CDP messages per call, which a 6-message click cannot afford.
pub(crate) struct OpPage<'op> {
    pw: &'op Playwright,
    scope: &'op OpScope<'op>,
    admitted: &'op AdmittedPage,
    state: Arc<PageState>,
}

impl<'op> OpPage<'op> {
    /// Admits `page` for this op and finds its state, creating it on the tab's first op.
    pub(crate) async fn admit(
        pw: &'op Playwright,
        scope: &'op OpScope<'_>,
        page: TabId,
    ) -> Result<Self, PlaywrightError> {
        let admitted = scope.admit(pw.browser(), page).await?;
        let state = pw.pages().page(pw.browser(), admitted).await;
        let session = pw
            .browser()
            .protocol_session(admitted.session.session_id.clone());
        scope
            .protocol_request(
                &session,
                pw.renderers()
                    .ensure_root(&admitted.core_page, &session, &state),
            )
            .await
            .map_err(|error| scope.core_error(&error))?;
        Ok(Self {
            pw,
            scope,
            admitted,
            state,
        })
    }

    /// A page already checked through the run's view, for an event batch's read-only work.
    /// This does not select an action target in the scope; several chooser records can be
    /// adopted by one pump operation without weakening the single-tab write invariant.
    pub(crate) async fn observed(
        pw: &'op Playwright,
        scope: &'op OpScope<'op>,
        admitted: &'op AdmittedPage,
    ) -> Self {
        Self {
            pw,
            scope,
            admitted,
            state: pw.pages().page(pw.browser(), admitted).await,
        }
    }

    /// Admits the native tab named by a target's page brand.
    pub(crate) async fn admit_handle(
        pw: &'op Playwright,
        scope: &'op OpScope<'_>,
        handle: &PageRef,
    ) -> Result<Self, PlaywrightError> {
        let page = handle.tab();
        Self::admit(pw, scope, page).await
    }

    /// The tab.
    pub(crate) fn tab(&self) -> TabId {
        self.admitted.tab
    }

    /// The core cache id, held only for this operation and passed directly to core.
    pub(crate) fn core_page(&self) -> &PageId {
        &self.admitted.core_page
    }

    /// The tab's isolated worlds.
    pub(crate) fn frames(&self) -> &FrameWorlds {
        self.state.frames()
    }

    /// The tab's state, for what outlives the op: its input lock, its focus lease.
    pub(crate) fn state(&self) -> &Arc<PageState> {
        &self.state
    }

    /// The tab's CDP target.
    pub(crate) fn target_id(&self) -> &TargetId {
        &self.admitted.session.target_id
    }

    /// The tab's root session, where all input goes.
    pub(crate) fn root_session(&self) -> ProtocolSession {
        self.pw
            .browser()
            .protocol_session(self.admitted.session.session_id.clone())
    }

    /// The browser session, for core's frame registry.
    pub(crate) fn browser(&self) -> &BrowserSession {
        self.pw.browser()
    }

    /// The main frame on the page's own session. A page target's main frame id is its target
    /// id, and stays so across cross-process navigations (measured).
    pub(crate) fn main_endpoint(&self) -> Endpoint {
        Endpoint {
            session: self
                .pw
                .browser()
                .protocol_session(self.admitted.session.session_id.clone()),
            frame: FrameId(self.admitted.session.target_id.as_str().to_owned()),
        }
    }

    /// Only a receiving tab that took a private fill searches for foreign field prototypes.
    /// Local prototypes and a read's explicit field root are guarded on every tab.
    pub(crate) fn took_private_text(&self) -> bool {
        self.pw.private_tabs().took(self.tab())
    }

    pub(crate) async fn protect_replay(
        &self,
        target: probe::ReplayTarget<'_>,
    ) -> Result<(), PlaywrightError> {
        if !self.pw.protects_replay() || self.state.withholds_replay() {
            return Ok(());
        }
        let check = probe::allows_input_replay(self.scope, self, target);
        match self.scope.within(check).await {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false) | Err(_)) => {
                self.state.withhold_replay();
                Ok(())
            }
            Err(_expired) => {
                self.state.withhold_replay();
                Err(self.scope.timed_out(ErrorCode::NotActionable))
            }
        }
    }

    /// The world of `endpoint`'s frame, installed on first use; concurrent first uses share one
    /// install (`FrameWorlds::world`). The op's own timeout bounds it.
    pub(crate) async fn world(
        &self,
        endpoint: &Endpoint,
        place: Place,
    ) -> Result<IsolatedWorld, ProbeFailure> {
        if let Some(kind) = self
            .pw
            .refused_tabs()
            .of_target(self.target_id())
            .or_else(|| self.pw.refused_tabs().of_tab(self.tab()))
        {
            return Err(ProbeFailure::RefusedPage(kind));
        }
        // A new OOPIF may be discovered before its attachment event is replayed. Synchronize
        // its page preferences before its first frame query or main-world script.
        if !endpoint.session.same_session(&self.root_session()) {
            let setup = self.scope.begin_protocol(&endpoint.session);
            self.pw
                .renderers()
                .ensure_child(&endpoint.session, &self.state)
                .await
                .map_err(ProbeFailure::from_core)
                .inspect_err(|failure| setup.probe_failure(failure))?;
        }
        let installer = Installer {
            browser: self.pw.browser(),
            epoch: self.pw.epoch(),
        };
        let install = self.scope.begin_protocol(&endpoint.session);
        // Engine installation and its cache belong to the document. Only
        // the returned clone belongs to this run, whose host can withhold
        // features independently of the run that installed the engine.
        let mut world = self
            .state
            .frames()
            .world(installer, endpoint, place)
            .await
            .inspect_err(|failure| install.probe_failure(failure))?;
        world.set_agent_popup_policy(self.scope.view().native());
        Ok(world)
    }

    /// A ref can skip installation and resolve straight to cached worlds.
    /// Parent hit checks must use the same policy as the target frame.
    pub(crate) fn world_by_seq(&self, seq: FrameSeq) -> SeqLookup {
        let mut lookup = self.frames().by_seq(seq);
        if let SeqLookup::Live { world, parents } = &mut lookup {
            let native = self.scope.view().native();
            world.set_agent_popup_policy(native);
            for parent in parents {
                parent.world.set_agent_popup_policy(native);
            }
        }
        lookup
    }
}
