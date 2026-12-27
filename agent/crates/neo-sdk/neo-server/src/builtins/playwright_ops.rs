//! neo-playwright's ops, served through the door (sdk-skeleton decision 23, and the
//! Playwright adapter contract in the program's CONTEXT.md).
//!
//! ```text
//!  prelude ─ __neo.invoke(op, json) ─ Dispatcher::submit ─ OpInput: the brand at `page` or
//!    `target.page` ─ the door resolves it to one tab and runs its rules on that tab
//!      ─ PlaywrightOp::call: the resolved page written back into the input
//!          ─ a close or open intent for tab telemetry's ledger, before the browser is asked
//!          ─ Playwright::invoke(OpCtxEnv, op, json), raced with the run's stop
//!              ├─ recheck, mark_sent, note ─▶ OpCtx
//!              └─ PlaywrightError ─ leaf_error ─▶ LeafError: owner, code, timeout, answer
//!          ─ opened, navigated and closed pages reported to the door
//!          ─ an event pull's events: each one's tabs through the rules (event_release.rs)
//! ```
//!
//! The crate owns what each op does and how its failures read; the door keeps its own chores
//! (the trace, the rules, delivery and page facts). This file only translates between
//! the two. An op that [`OpMarks`] holds is the exception: its name answers a refusal, and the
//! crate never sees the call.

use std::future::{self, Future};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use browseros_core::{BrowserView, CoreError, TabId, TargetId};
use futures_util::future::BoxFuture;
use neo_http::Settings;
use neo_playwright::url_scheme::RefusedPage;
use neo_playwright::{
    Answer, ErrorCode as PlaywrightCode, FileAccess, Op, OpEnv, OpTarget, OverlayGuard,
    PlaywrightError, Refusal, RunState, TimedOut, url_scheme,
};
use neo_trace::{DiagnosticCode, ErrorOwner};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};

use super::event_release::EventRelease;
use super::op_marks::{self, Hold, OpMarks};
use super::{PlaywrightFacade, navigated};
use crate::browser::{IntentReason, NeoTab, OpenFor, OpenIntent, PageRef, Sight};
use crate::dispatch::{
    ErrorCode, LeafError, Method, MethodSpec, OpCtx, OperationError, PageChange, PageTarget,
    RegistryBuilder, RegistryError, RunCtx,
};
use crate::host::AgentFront;
#[cfg(feature = "hosted-run")]
use crate::hosted::{ClosePermit, HostBinding};
use crate::navigation_scheme;
#[cfg(feature = "hosted-run")]
use browseros_core::SessionId;

/// neo-playwright's prelude, which the agent realm evaluates after its bootstrap: the
/// `page`, `context`, `browser` and `expect` parameters of the agent's function, over these ops.
/// Here so that `runtime/`, which never names a browser crate (STYLE.md P2), can install it.
pub(crate) const PLAYWRIGHT_PRELUDE: &str = neo_playwright::PRELUDE_JS;

/// The `run` description's one item for every served Playwright op: the families, where Neo
/// differs as a sublist, and last each op [`OpMarks`] holds and why ([`op_marks::held_clause`]),
/// so a model does not spend a call finding out. Built once, when the first op registers; a
/// `static`, so `Listing::Grouped` gets the `&'static str` it takes without a leak.
static PLAYWRIGHT_LINE: LazyLock<String> = LazyLock::new(|| {
    let mut line = PLAYWRIGHT_API.to_owned();
    if let Some(held) = op_marks::held_clause(Op::all().map(Op::spec)) {
        line.push_str("\n  - ");
        line.push_str(&held);
    }
    line
});

/// What [`PLAYWRIGHT_LINE`] says whatever is held. A model knows Playwright, so the line names
/// the families and leaves the methods to it: every member Neo lacks fails `method_unavailable`
/// with what to use instead (the prelude's `unsupported.ts`). It keeps a clause only for a
/// difference a script would meet without being told: one that goes wrong silently (a context's
/// init script missing from a popup's first document, a binding call answered after its op,
/// media and viewport left on the tab) or fails with an error that names no fix (a result too
/// deep for the realm's stack, `Defaults::JS_STACK_BYTES`; a `javascript:` URL that ran before
/// it failed; a directory upload on a background tab). The rest is in neo-server's README and
/// `agent.d.ts`. The main-world scripts are each named: a test requires it of every op that
/// reaches past the isolated world. The hosted console's silence is the owner's decision
/// (#3518), so the line says it is by design.
const PLAYWRIGHT_API: &str = r"Playwright 1.64's API on `page`, `context` and `browser`: locators, actions, reads, navigation, frames, `keyboard`, `mouse`, `screenshot`, `pdf`, events, downloads and `expect`.
  A method Neo lacks fails `method_unavailable` and names what to use instead.
  Where Neo differs:
  - Scripts run in the page's main world as in Playwright: `evaluate`, `evaluateAll`, `$eval` (`evalOnSelector`), `waitForFunction`, `setContent`, `addScriptTag` and `addStyleTag`.
    A result nested more than about 50 objects deep fails `Maximum call stack size exceeded`.
  - `addInitScript` and `exposeBinding` (answered through `bindingCall.resolve`) last until the run ends.
    A context's reaches each tab at the run's first write to it, so not a popup's first document or a cross-site iframe.
    A call the page does not await may run after the op that caused it returned.
  - `emulateMedia` and `setViewportSize` stay on the tab in later runs.
  - `goto('javascript:…')` runs the script, then fails `net::ERR_ABORTED`.
  - `setInputFiles` and `drop` read files only inside the host's `files.readDirs` (the downloads folder by default); a `{ name, mimeType, buffer }` payload needs none.
    A directory upload needs its tab in front, which the tabs Neo opens for a script never are.
  - By design, hosted BrowserOS gives a script no console messages and no page errors: `console` and `pageerror` listeners stay silent.";

/// At a run's end, after its ops drained: starts removing the init scripts and bindings its ops
/// registered from every tab, awaiting none (neo-playwright's `RunState::remove_init_scripts`).
/// The run service calls it before it answers. Each removal fences its tab, so the next op on
/// that tab, in any run, waits for it, and a script still ends with the run that registered it.
pub(crate) fn remove_init_scripts(run: &RunCtx) {
    run.slot::<RunState>().remove_init_scripts();
}

/// Schemes shared by goto and reload. Goto additionally passes JavaScript URLs to Chromium; a
/// `file:` URL or cockpit document is refused by decision ([`refused_page`]), and other
/// browser-specific schemes remain unsupported.
const NAVIGABLE_SCHEMES: [&str; 4] = url_scheme::NAVIGABLE_SCHEMES;

/// Registers every neo-playwright op as a script method, as [`OpMarks`] decides from its
/// declarations: a held op as its refusal alone, every other one as a [`PlaywrightOp`]. Called
/// once at startup; a duplicate name fails the start.
pub(super) fn playwright_ops(
    builder: &mut RegistryBuilder,
    facade: &Arc<PlaywrightFacade>,
    settings: &Settings,
) -> Result<(), RegistryError> {
    for op in Op::all() {
        let OpMarks { spec, hold } = OpMarks::of(&op.spec(), PLAYWRIGHT_LINE.as_str());
        match hold {
            Some(hold) => builder.define(HeldOp { spec, hold })?,
            None => builder.define(PlaywrightOp {
                op,
                spec,
                facade: Arc::clone(facade),
                settings: settings.clone(),
                pages: PageEffect::of(spec.name),
                events: EventRelease::of(spec.name),
            })?,
        }
    }
    Ok(())
}

/// A held op's name, served by its refusal alone: the crate's op never runs. It names no page,
/// so the door refuses it before it would open the run's lazy page, and it reads no input, so the
/// answer is the hold whatever the script sent. Its spec is the crate op's own, as [`OpMarks`]
/// derived it, so the trace records the attempt as the op it stands for; unlisted, since the
/// `run` description names the hold.
struct HeldOp {
    spec: MethodSpec,
    hold: Hold,
}

impl Method for HeldOp {
    type Input = Value;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        self.spec
    }

    fn target(_input: &Value) -> Option<&PageTarget> {
        None
    }

    fn call(
        &self,
        _op: &OpCtx<Self>,
        _input: Value,
    ) -> impl Future<Output = Result<Value, LeafError>> + Send {
        future::ready(Err(LeafError::definite(self.hold.refusal(self.spec.name))))
    }
}

/// One neo-playwright op as a dispatcher method. Every op is this one type: the op is
/// data (`Op`), and so is all the door reads about it, so the crate's op table is the only list.
struct PlaywrightOp {
    op: Op,
    /// The crate's spec with the door's marks, derived once by [`OpMarks`].
    spec: MethodSpec,
    facade: Arc<PlaywrightFacade>,
    settings: Settings,
    /// What the op does to pages that the door keeps books on.
    pages: PageEffect,
    /// Whether its result carries events, whose tabs the door's rules clear before release.
    events: EventRelease,
}

impl PlaywrightOp {
    /// `page.close`, and `page.close({ runBeforeUnload: true })`'s `page.runBeforeUnload`, which
    /// the door does not track as a close but which closes the tab all the same.
    fn closes_tab(&self) -> bool {
        self.pages == PageEffect::Closes || self.spec.name == "page.runBeforeUnload"
    }

    async fn check_cached_crash(
        &self,
        op: &OpCtx<Self>,
        playwright: &neo_playwright::Playwright,
        env: &OpCtxEnv<'_, Self>,
        page: Option<&PageRef>,
        input: &OpInput,
    ) -> Result<(), LeafError> {
        if self.closes_tab() || self.spec.name == "page.opener" {
            return Ok(());
        }
        let Some(page) = page else {
            return Ok(());
        };
        let api = input
            .json
            .get("call")
            .and_then(|call| call.get("api"))
            .and_then(Value::as_str);
        op.race_classified(playwright.check_cached_crash(env, self.op, page.tab, api))
            .await?
            .map_err(|error| leaf_error(&error))
    }

    async fn enter_overlay(
        &self,
        op: &OpCtx<Self>,
        page: Option<&PageRef>,
        allows_cockpit_departure: bool,
    ) -> Result<Option<Box<dyn OverlayGuard>>, LeafError> {
        let (Some(overlay), Some(page), Some(action)) =
            (self.facade.overlay.get(), page, self.op.overlay())
        else {
            return Ok(None);
        };
        if allows_cockpit_departure
            && op
                .tabs()
                .tab_url(page.tab)
                .as_deref()
                .is_some_and(url_scheme::refuses_page)
        {
            return Ok(None);
        }
        let data = op.run().host_data.as_ref().unwrap_or(&Value::Null);
        let guard = op
            .race_classified(Arc::clone(overlay).enter(page.tab, data, action))
            .await?;
        op.recheck()?;
        Ok(guard)
    }
}

impl Method for PlaywrightOp {
    type Input = OpInput;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        self.spec
    }

    fn target(input: &OpInput) -> Option<&PageTarget> {
        input.page.as_ref()
    }

    async fn call(&self, op: &OpCtx<Self>, input: OpInput) -> Result<Value, LeafError> {
        if self.pages == PageEffect::Navigates
            && let Some(refusal) = input.refused_navigation()
        {
            return Err(LeafError::definite(refusal));
        }
        let page = match &input.page {
            Some(_) => Some(op.page()?),
            None => None,
        };
        // The page rules cover the ops the crate declares as acting on a page. Two kinds skip
        // them: the event and locator-handler ops, which name a page the door resolves but read
        // the events it raised (and must answer once it closed, as `waitForEvent('close')`
        // racing `page.close()` does); and a close, which reads and opens nothing, so a script
        // can always clean up a tab.
        let ruled = page.is_some()
            && matches!(self.op.spec().target, OpTarget::Field(_))
            && self.pages != PageEffect::Closes;
        let allows_cockpit_departure = input.allows_cockpit_departure(self.spec.name);
        let playwright = self.facade.get().await;
        let mut env = OpCtxEnv {
            settings: Some(&self.settings),
            blank_tab: self.facade.blank_tab().cloned(),
            playwright: Some(Arc::clone(playwright)),
            allows_file: self.pages == PageEffect::Closes,
            allows_cockpit: self.pages == PageEffect::Closes || allows_cockpit_departure,
            ..OpCtxEnv::new(
                op,
                self.facade.hosted_mode(),
                Arc::clone(self.facade.front()),
                Arc::clone(self.facade.file_access()),
            )
        };
        // The door already ran host policy. A remembered renderer crash must answer before
        // our URL/file guard refreshes native tab facts, which may fail with the crashed tab.
        // Return the refusal now: skipping a guard and continuing could admit work after a
        // concurrent recovery without ever enforcing that guard. Browser-only close/opener
        // and every operation without remembered crash evidence retain their ordinary path.
        if ruled {
            self.check_cached_crash(op, playwright, &env, page, &input)
                .await?;
            if let Some(refusal) =
                refused_page(op, self.spec.name, self.pages, allows_cockpit_departure).await?
            {
                return Err(LeafError::definite(refusal));
            }
        }
        if let Some(closing) = page.filter(|_| self.closes_tab()) {
            env.protect_close(&self.facade, closing.tab).await?;
        }
        env.overlay = self
            .enter_overlay(op, page, allows_cockpit_departure)
            .await?;
        let input = input.resolved(page);
        // A bound run's other ops wait for this open before they judge a tab they do not know,
        // until the engine names its tab (`OpEnv::opened_tab`) or this op ends.
        let _open = if self.pages == PageEffect::Opens {
            op.run().opening(op.id())
        } else {
            None
        };
        // Tab telemetry's intents, taken before the browser is asked: the tab watch may list the
        // new tab before the engine names it (which claims it, so it is born `agent`), and may
        // confirm a close before this op answers (so it closes as `script`).
        if self.pages == PageEffect::Opens {
            env.opening = Mutex::new(Some(op.tabs().life().expect_open(OpenFor::Agent)));
        }
        let closing = page.filter(|_| self.closes_tab()).map(|closing| {
            let life = op.tabs().life();
            if self.pages == PageEffect::Closes {
                life.intend_close(closing.tab, IntentReason::Script)
            } else {
                // `page.runBeforeUnload`: the page's beforeunload may still refuse.
                life.intend_asked_close(closing.tab)
            }
        });
        let result = op
            .race_classified(playwright.invoke(&env, self.op, input))
            .await;
        // A close never sent leaves the tab open, so its later close is whoever's makes it.
        // Once sent, the intent stays even if the op then failed or stopped: a close that lands
        // late is still this script's.
        if let Some(closing) = closing
            && !env.sent()
        {
            closing.withdraw();
        }
        // Read once the op ended, failed or not: by then the pump replies that carry the events
        // before it are counted (`Playwright::events_before_reply`).
        op.answer_after_pump(env.run_state().pump_replies());
        // SDK readiness → method facts → OpReply → runtime; the bridge never reads SDK state.
        op.report_publications(env.run_state().completed_navigation_loads());
        let result = result?;
        #[cfg(feature = "hosted-run")]
        if let Some(permit) = &mut env.close {
            if let Some(error) = permit.failure.take() {
                return Err(error);
            }
            if (result.is_ok() && self.pages == PageEffect::Closes)
                || matches!(&result, Err(error) if error.answer() == Answer::Definite)
            {
                permit.lease.settled();
            }
        }
        self.pages.report(op, page, &result);
        // Only a navigation the browser was sent: a refusal before it navigated nothing, and the
        // run's stop returned above.
        if env.sent()
            && let Some(navigation) = navigated::navigated(self.spec.name, &result)
        {
            op.run().telemetry().navigated(navigation);
        }
        // A page can step itself onto a `file:` or cockpit entry of its tab's history while an op
        // waits on it (its own `history.back()`, measured), and the op then reads the new
        // document. What it took there, a value or a call log that previews elements, never reaches
        // the script. A main-frame `goto` that failed while departing a cockpit tab keeps its own
        // navigation error since nothing was read from the cockpit.
        if ruled && !(allows_cockpit_departure && result.is_err()) {
            withhold_if_moved_to_refused(op).await?;
        }
        let value = result.map_err(|error| leaf_error(&error))?;
        self.events.release(op, value)
    }
}

/// A Playwright op's input as the door decodes it: the one fact the door needs, the page the op
/// acts on, and the rest left as JSON for the crate, which decodes it once itself, with
/// `deny_unknown_fields`.
struct OpInput {
    /// The page brand `{"$neo":"page","tab"}` the op acts on (adapter contract, point 1).
    page: Option<PageTarget>,
    json: Map<String, Value>,
}

/// A page brand in an op's input and the field it sits in, so a brand that does not decode is
/// refused by name. A plain data bag.
struct FoundBrand<'a> {
    /// `page` or `target.page`.
    field: &'static str,
    brand: &'a Value,
}

/// The brand an op acts on (adapter contract, point 1): at `page` for page, keyboard, mouse,
/// dialog and `expect.page` ops, a page's event listeners and waits, and screenshots (whose
/// `target` is an element on that same page); else at `target.page`, the page a locator or an
/// element handle belongs to. A context-wide listener sends `page: null`, which names no page.
/// Read for every op, the event ops included, though their `OpSpec` names no target: the crate
/// decodes their page as a checked handle too, so it must never see the lazy page there either.
fn page_brand(input: &Map<String, Value>) -> Option<FoundBrand<'_>> {
    match input.get("page") {
        Some(brand) if !brand.is_null() => Some(FoundBrand {
            field: "page",
            brand,
        }),
        Some(_) | None => input
            .get("target")
            .and_then(|target| target.get("page"))
            .map(|brand| FoundBrand {
                field: "target.page",
                brand,
            }),
    }
}

impl<'de> Deserialize<'de> for OpInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;

        let json = Map::<String, Value>::deserialize(deserializer)?;
        let page = match page_brand(&json) {
            None => None,
            Some(FoundBrand { field, brand }) => Some(
                PageTarget::deserialize(brand)
                    .map_err(|error| D::Error::custom(format_args!("`{field}`: {error}")))?,
            ),
        };
        Ok(Self { page, json })
    }
}

impl OpInput {
    /// Rejects unsupported URL schemes, `file:` and cockpit documents among them, before sending
    /// a navigation. `frame.goto` uses the same op; reload checks the current URL instead, and a
    /// history step the entry it opens ([`refused_page`]).
    fn refused_navigation(&self) -> Option<OperationError> {
        let url = self.json.get("url")?.as_str()?;
        if let Some(kind) = url_scheme::refused_page_kind(url) {
            let which = match kind {
                RefusedPage::File => "Neo does not open this URL, a `file:` one",
                RefusedPage::Cockpit => "Neo does not open this URL",
            };
            return Some(refused_page_error(kind, which));
        }
        let which = match navigation_scheme::navigation_scheme(url) {
            Some(scheme)
                if NAVIGABLE_SCHEMES.contains(&scheme.as_str()) || scheme == "javascript" =>
            {
                return None;
            }
            Some(scheme) => format!("this one is `{scheme}:`"),
            None => {
                "this one has no scheme; write it whole, such as https://example.com/".to_owned()
            }
        };
        Some(not_navigable(&which))
    }

    /// Whether this call is a main-frame `page.goto` leaving a cockpit tab for an allowed
    /// non-`javascript:` URL. Scripts may navigate an already-open new-tab page away to a web URL
    /// (or close it), while `frame.goto` and `javascript:` URLs on a cockpit tab stay refused.
    fn allows_cockpit_departure(&self, name: &str) -> bool {
        if name != "page.goto" {
            return false;
        }
        if !self.json.get("frame").is_none_or(Value::is_null) {
            return false;
        }
        let Some(url) = self.json.get("url").and_then(Value::as_str) else {
            return false;
        };
        if url_scheme::refused_page_kind(url).is_some() {
            return false;
        }
        navigation_scheme::navigation_scheme(url)
            .is_some_and(|scheme| NAVIGABLE_SCHEMES.contains(&scheme.as_str()))
    }

    /// The input as the crate gets it (adapter contract, point 2; decision 25, input 2). The
    /// lazy brand `{"$neo":"page","tab": null}` names the run's page wherever it sits, so once the
    /// door resolved that page for this op, every one of them becomes it: `dragTo`'s `to.page`,
    /// a screenshot's `page` and `target.page`. The crate refuses `tab: null` on purpose: it acts
    /// on the very tab the door's rules checked, which a second lookup of its own could disagree
    /// with (two lazy pages, a tab that changed in between). For the same reason a lazy brand
    /// beside another page's target is left for the crate to refuse: the door checked that other
    /// tab, not the run's page. A target that names its tab needs nothing written back, since
    /// the door resolves it to the same tab.
    fn resolved(self, page: Option<&PageRef>) -> Value {
        let Self { page: target, json } = self;
        let mut json = Value::Object(json);
        if let (Some(target), Some(page)) = (target, page)
            && target.is_run_default()
        {
            replace_lazy_brands(&mut json, &json!(page));
        }
        json
    }
}

/// The door's rules on the page an op acts on, by what the tab shows now (owner's decision,
/// 2026-11-12: a script must not read Neo's own disk, so it never opens or reads a `file:` page).
///
/// - A tab showing a `file:` page is refused for every op. It can only be one the owner opened
///   (or a page reached from one), since [`OpInput::refused_navigation`] refuses a script's goto
///   and Chromium refuses a web page's own navigation, redirect, popup or iframe to a local file.
///   A read there is a read of the owner's disk, and an act could step it to another file (a
///   `file:` page can show other files in iframes, and directory listings).
/// - A reload reloads only a navigable scheme.
/// - A step through history never opens a `file:` entry, which the owner's own browsing can
///   leave behind a web page in a tab.
///
/// The tab is read fresh ([`shown_url`]) before the op, and again once it ends
/// ([`moved_to_file`]): the door's two browser reads per page op.
async fn refused_page<M>(
    op: &OpCtx<M>,
    name: &str,
    effect: PageEffect,
    allows_cockpit: bool,
) -> Result<Option<OperationError>, LeafError> {
    // The tab closed since the door resolved it, so it shows nothing to read; the crate's own
    // admission fails the op as Playwright fails one on a closed page, as it did before this
    // read (an op racing the script's own `page.close`).
    let Some(url) = shown_url(op).await? else {
        return Ok(None);
    };
    if let Some(kind) = url_scheme::refused_page_kind(&url) {
        if kind == RefusedPage::Cockpit && allows_cockpit {
            return Ok(None);
        }
        let which = match kind {
            RefusedPage::File => "Neo does not act on this tab, which shows a `file:` page",
            RefusedPage::Cockpit => "Neo does not act on this tab",
        };
        return Ok(Some(refused_page_error(kind, which)));
    }
    let scheme = url_scheme::url_scheme(&url);
    if effect == PageEffect::Reloads {
        return Ok(match scheme {
            Some(scheme) if NAVIGABLE_SCHEMES.contains(&scheme.as_str()) => None,
            Some(scheme) => Some(not_navigable(&format!(
                "this page is on a `{scheme}:` one, so Neo does not reload it"
            ))),
            None => Some(not_navigable(
                "this page's URL has no scheme Neo can read, so Neo does not reload it",
            )),
        });
    }
    let step = match name {
        "page.goBack" => -1,
        "page.goForward" => 1,
        _ => return Ok(None),
    };
    let reply = op
        .race(op.run().view().cdp_json_for_page(
            op.core_page()?.clone(),
            "Page.getNavigationHistory",
            "{}",
        ))
        .await?;
    let history: History = serde_json::from_str(&reply).map_err(|error| {
        LeafError::definite(OperationError::neo(
            ErrorCode::INTERNAL_ERROR,
            format_args!("the tab's history did not read as CDP's: {error}"),
        ))
    })?;
    let opens = history
        .current_index
        .checked_add(step)
        .and_then(|index| usize::try_from(index).ok())
        .and_then(|index| history.entries.get(index));
    Ok(opens
        .and_then(|entry| url_scheme::refused_page_kind(&entry.url))
        .map(|kind| {
            let which = match kind {
                RefusedPage::File => {
                    "Neo does not take this step, whose history entry is a `file:` page"
                }
                RefusedPage::Cockpit => {
                    "Neo does not take this step, whose history entry is a cockpit page"
                }
            };
            refused_page_error(kind, which)
        }))
}

/// The URL the op's tab shows now, read through `Browser.getTabInfo`: core's cached URL trails a
/// navigation the page or the owner made. `None` once the browser no longer has the tab. Any
/// other failure of the read fails the op, since the door cannot tell what the tab shows.
async fn shown_url<M>(op: &OpCtx<M>) -> Result<Option<String>, LeafError> {
    match op
        .race_answer(op.run().view().page(op.core_page()?.clone()))
        .await?
    {
        Ok(shown) => {
            if let Ok(page) = op.page() {
                op.tabs().note_url(page.tab, &shown.url);
            }
            Ok(Some(shown.url))
        }
        Err(CoreError::UnknownPage(_) | CoreError::UnknownPageShort(_)) => Ok(None),
        Err(CoreError::Target(target)) => Err(LeafError::definite(OperationError::neo(
            ErrorCode::UNSUPPORTED,
            neo_playwright::format_target_error(&target),
        ))),
        Err(error) => Err(LeafError::definite(OperationError::neo(
            ErrorCode::CDP_ERROR,
            error,
        ))),
    }
}

/// Whether the op's tab shows a `file:` or cockpit page now that the op ended. The rule before
/// the op cannot see a navigation the page makes while the op waits on it.
async fn withhold_if_moved_to_refused<M>(op: &OpCtx<M>) -> Result<(), LeafError> {
    let Some(kind) = shown_url(op)
        .await?
        .and_then(|url| url_scheme::refused_page_kind(&url))
    else {
        return Ok(());
    };
    let which = match kind {
        RefusedPage::File => {
            "Neo withholds this call's answer, since its tab moved to a `file:` page while it ran"
        }
        RefusedPage::Cockpit => {
            "Neo withholds this call's answer, since its tab moved to a cockpit page while it ran"
        }
    };
    Err(LeafError::definite(refused_page_error(kind, which)))
}

/// `Page.getNavigationHistory`'s reply, as much of it as [`refused_page`] reads: the crate's own
/// step (`navigation.rs`) picks its entry the same way, by the current index and the step.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct History {
    current_index: i64,
    entries: Vec<HistoryEntry>,
}

#[derive(Deserialize)]
struct HistoryEntry {
    url: String,
}

/// A navigation the door does not send: `script / invalid_input`, delivery `not_sent`.
fn not_navigable(which: &str) -> OperationError {
    OperationError::script(
        ErrorCode::INVALID_INPUT,
        format_args!("Neo does not open this URL: {which}."),
    )
}

/// What every refusal of a `file:` page says after its `which`, whatever the route: what is
/// blocked, and what a script uses instead.
#[cfg(test)]
pub(super) const FILE_PAGES: &str = url_scheme::FILE_PAGES;

/// What every refusal of a cockpit/new-tab page says after its `which`, whatever the route.
#[cfg(test)]
pub(super) const COCKPIT_PAGES: &str = url_scheme::COCKPIT_PAGES;

/// A `file:` or cockpit page the door does not open or act on: `script / invalid_input`,
/// delivery `not_sent`, as for the other schemes Neo does not open.
fn refused_page_error(kind: RefusedPage, which: &str) -> OperationError {
    OperationError::script(ErrorCode::INVALID_INPUT, kind.refusal_message(which))
}

/// Puts `resolved` in place of every lazy page brand in `value`.
fn replace_lazy_brands(value: &mut Value, resolved: &Value) {
    let lazy = value.is_object()
        && PageTarget::deserialize(&*value).is_ok_and(|page| page.is_run_default());
    if lazy {
        resolved.clone_into(value);
        return;
    }
    match value {
        Value::Object(fields) => {
            for field in fields.values_mut() {
                replace_lazy_brands(field, resolved);
            }
        }
        Value::Array(items) => {
            for item in items {
                replace_lazy_brands(item, resolved);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

/// What an op does to a page that the door keeps books on (`PageChange`): agent-opened marks
/// for the idle-tab janitor and the task's tab, a refresh of core's cached URL and title after a
/// navigation, and the pages this run closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PageEffect {
    /// Nothing the door tracks.
    Untracked,
    /// `context.newPage`: the tab in the result is agent-opened.
    Opens,
    /// The result names a related tab whose current fact belongs in the reply.
    Links,
    /// A navigation: the target's URL may have changed, whatever the outcome.
    Navigates,
    /// `page.reload`: a navigation too, to the URL the target is on, which the door checks
    /// first ([`refused_page`]).
    Reloads,
    /// `page.close` with nothing that can veto it: once it succeeds, the target is gone by this
    /// run's hand.
    Closes,
}

impl PageEffect {
    /// The crate's op names, as the prelude sends them; a test checks each is an op.
    fn of(name: &str) -> Self {
        match name {
            "context.newPage" => Self::Opens,
            "page.opener" => Self::Links,
            // A successful navigation wait observes a URL change started by another op or
            // the page. Refresh core's cache too, so a later ordinary reply cannot restore
            // the pre-navigation URL over the wait's fresh frame facts.
            "page.goto"
            | "page.goBack"
            | "page.goForward"
            | "page.waitForNavigation"
            | "page.waitForURL"
            | "page.waitForLoadState"
            | "page.evaluate" => Self::Navigates,
            "page.reload" => Self::Reloads,
            "page.close" => Self::Closes,
            // `page.runBeforeUnload` stays untracked: Chromium takes the request before its
            // dialog can veto it. Only the tab watcher may mark that page closed and emit it.
            _ => Self::Untracked,
        }
    }

    fn report<M>(
        self,
        op: &OpCtx<M>,
        target: Option<&PageRef>,
        result: &Result<Value, PlaywrightError>,
    ) {
        match (self, result, target) {
            (Self::Opens, Ok(value), _) => match OpenedPage::deserialize(value) {
                Ok(opened) => op.report_page(&opened.page(), PageChange::Opened),
                Err(error) => tracing::warn!(
                    %error,
                    "context.newPage returned no page brand; the janitor will never close its tab"
                ),
            },
            (Self::Links, Ok(value), _) => {
                #[derive(Deserialize)]
                struct Linked {
                    opener: Option<OpenedBrand>,
                }
                if let Ok(Linked { opener: Some(page) }) = Linked::deserialize(value) {
                    op.report_page(
                        &PageRef {
                            tab: TabId(page.tab),
                        },
                        PageChange::Linked,
                    );
                    if let Some(popup) = target {
                        op.report_page(
                            popup,
                            PageChange::Popup {
                                opener: PageRef {
                                    tab: TabId(page.tab),
                                },
                            },
                        );
                    }
                }
            }
            (Self::Navigates | Self::Reloads, _, Some(page)) => {
                op.report_page(page, PageChange::Navigated);
            }
            (Self::Closes, Ok(_), Some(page)) => op.report_page(page, PageChange::Closed),
            (Self::Untracked, ..)
            | (Self::Opens | Self::Links | Self::Closes, Err(_), _)
            | (Self::Navigates | Self::Reloads | Self::Closes, _, None) => {}
        }
    }
}

/// `context.newPage`'s result, `{ page: {"$neo":"page","tab"}, url }`: the tab it opened.
#[derive(Deserialize)]
struct OpenedPage {
    page: OpenedBrand,
}

#[derive(Deserialize)]
struct OpenedBrand {
    tab: i64,
}

impl OpenedPage {
    fn page(&self) -> PageRef {
        PageRef {
            tab: TabId(self.page.tab),
        }
    }
}

/// `OpEnv` for one op, over the door's `OpCtx`: the crate reports facts through it, and the door
/// decides what they mean. Generic over the method only so that tests can build one over an op
/// of their own.
pub(super) struct OpCtxEnv<'a, M> {
    op: &'a OpCtx<M>,
    settings: Option<&'a Settings>,
    hosted: bool,
    front: Arc<AgentFront>,
    file_access: Arc<FileAccess>,
    overlay: Option<Box<dyn OverlayGuard>>,
    /// The run's one `RunState`, shared by all of its ops and dropped when the run ends.
    run_state: Arc<RunState>,
    /// Neo's blank tab, which the engine keeps out of the op's listings and events.
    blank_tab: Option<Arc<NeoTab>>,
    /// The process's Playwright facade, for live refused-tab checks during `recheck`.
    playwright: Option<Arc<neo_playwright::Playwright>>,
    /// Whether this op may proceed on a `file:` tab (`page.close` only).
    allows_file: bool,
    /// Whether this op may proceed on a cockpit tab (`page.close` or main-frame non-js `goto`).
    allows_cockpit: bool,
    /// `context.newPage`'s open intent, claimed when the engine names the tab it opened
    /// (`OpEnv::opened_tab`); dropped unclaimed with the env when the open named none.
    opening: Mutex<Option<OpenIntent>>,
    /// The engine marked the op sent (`OpEnv::mark_sent`): its write may have reached the
    /// browser, so a close intent stays.
    sent: AtomicBool,
    #[cfg(feature = "hosted-run")]
    close: Option<ClosePermit>,
}

impl<'a, M> OpCtxEnv<'a, M> {
    /// The env for the op that `op` runs.
    pub(super) fn new(
        op: &'a OpCtx<M>,
        hosted: bool,
        front: Arc<AgentFront>,
        file_access: Arc<FileAccess>,
    ) -> Self {
        Self {
            op,
            hosted,
            front,
            file_access,
            overlay: None,
            run_state: op.run().slot::<RunState>(),
            blank_tab: None,
            playwright: None,
            allows_file: false,
            allows_cockpit: false,
            settings: None,
            opening: Mutex::new(None),
            sent: AtomicBool::new(false),
            #[cfg(feature = "hosted-run")]
            close: None,
        }
    }

    // The sidecar protects its own blank. Desktop checks the admitted
    // target after Playwright has resolved the page or session.
    async fn protect_close(
        &mut self,
        facade: &PlaywrightFacade,
        tab: TabId,
    ) -> Result<(), LeafError> {
        #[cfg(feature = "hosted-run")]
        if let Some(desktop) = facade.desktop.get() {
            self.close = Some(desktop.reserve(vec![tab]).await?);
            return Ok(());
        }
        if !facade.keep_blank_tab(tab).await {
            return Err(LeafError::definite(OperationError::neo(
                ErrorCode::CDP_ERROR,
                "Neo could not open its blank tab, and this tab may be the browser's last: \
                 closing it would quit the browser; try again",
            )));
        }
        Ok(())
    }

    /// Whether the engine marked the op sent.
    fn sent(&self) -> bool {
        self.sent.load(Ordering::Relaxed)
    }
}

impl<M> OpEnv for OpCtxEnv<'_, M> {
    fn overlay_session(&self) -> Option<&browseros_core::ProtocolSession> {
        self.overlay.as_ref().map(|guard| guard.session())
    }

    fn draws_cursor(&self) -> bool {
        self.settings.is_some_and(Settings::draws_cursor)
    }

    fn hosted_mode(&self) -> bool {
        self.hosted
    }

    fn file_access(&self) -> Option<&FileAccess> {
        Some(&self.file_access)
    }

    /// What the engine leaves out of listings, `opener()` and events: Neo's blank tab for every
    /// run, and for a run bound to its task, any tab outside its family. A family tab that closed
    /// stays visible, so the run learns it closed. For a run that is not bound this is Neo's
    /// blank tab alone, as before task scope.
    fn hides_tab(&self, tab: TabId) -> bool {
        matches!(self.op.run().sight(tab), Sight::Reserved | Sight::Foreign)
    }

    /// Neo's blank tab marked (and one the owner browsed in handed back), then, for a bound run,
    /// every other open of the run named: a tab it is opening is then its own, not hidden. The
    /// opens end as their tabs are named or their ops end, the run's deadline included.
    fn tabs_settled<'b>(&'b self, listed: &'b [(TabId, &'b str)]) -> BoxFuture<'b, ()> {
        Box::pin(async move {
            if let Some(blank_tab) = &self.blank_tab {
                blank_tab.settle(listed).await;
            }
            self.op.tabs().wait_host_reserves().await;
            self.op.run().others_opened(self.op.id()).await;
        })
    }

    /// The run's own from the moment the browser names it, while `newPage` still readies it,
    /// and the agent's for tab telemetry, whether or not the op then readies it.
    fn opened_tab(&self, tab: TabId) {
        self.op.run().named(self.op.id(), tab);
        #[cfg(feature = "hosted-run")]
        HostBinding::tab_opened(self.op.run(), tab);
        // Taken out first: the claim reports to telemetry, never under the env's lock.
        let opening = self
            .opening
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(opening) = opening {
            opening.claim(tab);
        }
    }

    /// Noted again as the engine judges the popup: the tab watch notes it at the browser's
    /// announcement, which may reach Neo after the event the engine reads.
    fn popup_opened(&self, popup: TabId, opener: TabId) {
        self.op.tabs().note_opener(popup, opener);
    }

    fn view(&self) -> &BrowserView {
        self.op.run().view()
    }

    fn run_state(&self) -> &Arc<RunState> {
        &self.run_state
    }

    fn recheck(&self) -> Result<(), Refusal> {
        // The door keeps a refusal standing as the op's error (`ending_of`), so whatever the
        // crate returns after it, the script sees the rule's own error.
        self.op
            .recheck()
            .map_err(|refused| refusal(refused.error()))?;
        if let Ok(page) = self.op.page() {
            let live = self
                .playwright
                .as_deref()
                .and_then(|pw| pw.refused_tab(page.tab))
                .or_else(|| {
                    self.op
                        .tabs()
                        .tab_url(page.tab)
                        .as_deref()
                        .and_then(url_scheme::refused_page_kind)
                });
            if let Some(kind) = live {
                let allowed = match kind {
                    RefusedPage::File => self.allows_file,
                    RefusedPage::Cockpit => self.allows_cockpit,
                };
                if !allowed {
                    let error = refused_page_error(kind, "Neo does not act on this tab");
                    return Err(refusal(&error));
                }
            }
        }
        Ok(())
    }

    #[cfg(feature = "hosted-run")]
    fn prepare_close<'a>(
        &'a self,
        target: &'a TargetId,
        unload: Option<&'a SessionId>,
    ) -> BoxFuture<'a, Result<bool, Refusal>> {
        Box::pin(async move {
            let Some(permit) = &self.close else {
                return Ok(false);
            };
            if let Err(error) = permit.prepare(self.op, target, unload).await {
                let refused = refusal(error.error());
                let _ = permit.failure.set(error);
                return Err(refused);
            }
            Ok(true)
        })
    }

    fn mark_sent(&self) {
        #[cfg(feature = "hosted-run")]
        if let Some(permit) = &self.close {
            permit.lease.sent();
        }
        self.sent.store(true, Ordering::Relaxed);
        self.op.mark_sent();
    }

    fn main_world(&self) {
        self.op.mark_main_world();
    }

    fn frames_incomplete(&self) {
        self.op.mark_frames_incomplete();
    }

    fn note(&self, line: String) {
        self.op.note(line);
    }

    fn report_target(&self, tab: TabId, target: &TargetId) {
        self.op.report_page(
            &PageRef { tab },
            PageChange::Acted {
                target: target.clone(),
            },
        );
    }

    fn report_close(&self, tab: TabId, target: &TargetId, seq: u64) {
        self.op.report_page(
            &PageRef { tab },
            PageChange::Gone {
                target: target.clone(),
                seq,
            },
        );
    }

    fn report_navigation(&self, tab: TabId) {
        self.op.report_page(&PageRef { tab }, PageChange::Navigated);
    }

    fn abort_reason(&self) -> Option<String> {
        self.op.abort_reason()
    }

    fn aborted(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.op.aborted())
    }

    fn bring_forward(&self, tab: TabId) -> BoxFuture<'_, ()> {
        let run = self.op.run();
        Box::pin(Arc::clone(&self.front).bring_forward(
            #[cfg(feature = "hosted-run")]
            run.view().clone(),
            tab,
            run.task_id().cloned(),
        ))
    }
}

/// One of the door's refusals (a rule, a stopped run, a replaced connection) as the crate
/// carries it: owner, code and message unchanged. claw-sdk's errors carry no host code yet.
fn refusal(error: &OperationError) -> Refusal {
    Refusal {
        owner: error.owner(),
        code: error.code().as_str().to_owned(),
        message: error.message().to_owned(),
        host_code: None,
    }
}

/// The crate's failure as the door's. The crate's one error table already decided its owner,
/// whether it is a Playwright timeout (the bootstrap then throws `TimeoutError`) and whether Neo
/// can vouch for what happened, from which the door derives delivery once the op is sent.
pub(super) fn leaf_error(error: &PlaywrightError) -> LeafError {
    let code = match error.error_code() {
        Some(code) => Some(error_code(code)),
        None => refusal_code(error),
    };
    let message = error.message();
    let failure = match code {
        Some(code) => match error.owner() {
            ErrorOwner::Neo => OperationError::neo(code, message),
            ErrorOwner::Script => OperationError::script(code, message),
            ErrorOwner::Website => OperationError::website(code, message),
            ErrorOwner::Host => OperationError::host(code, message),
        },
        // Neo and its crate disagree on the codes, whoever the refusal named.
        None => OperationError::neo(ErrorCode::INTERNAL_ERROR, message),
    };
    let failure = failure.with_diagnostic(
        (error.error_code() == Some(PlaywrightCode::TargetCrashed))
            .then_some(DiagnosticCode::TargetCrashed),
    );
    let failure = match error.timed_out() {
        TimedOut::Yes => failure.timed_out(),
        TimedOut::No => failure,
    };
    let failure = match error.matcher_details() {
        Some(facts) => failure.with_matcher(facts.clone()),
        None => failure,
    };
    let failure = match error.cover_details() {
        Some(cover) => failure.with_cover(cover.clone()),
        None => failure,
    };
    match error.answer() {
        Answer::Definite => LeafError::definite(failure),
        Answer::Ambiguous => LeafError::ambiguous(failure),
    }
}

/// The crate's codes in claw-sdk's one list. Internal failures and crash diagnostics keep
/// the compatible primary `internal_error` code; the diagnostic is projected separately.
fn error_code(code: PlaywrightCode) -> ErrorCode {
    match code {
        PlaywrightCode::StrictModeViolation => ErrorCode::STRICT_MODE_VIOLATION,
        PlaywrightCode::NoMatch => ErrorCode::NO_MATCH,
        PlaywrightCode::NotActionable => ErrorCode::NOT_ACTIONABLE,
        PlaywrightCode::Covered => ErrorCode::COVERED,
        PlaywrightCode::AssertionFailed => ErrorCode::ASSERTION_FAILED,
        PlaywrightCode::ElementDetached => ErrorCode::ELEMENT_DETACHED,
        PlaywrightCode::NotFocused => ErrorCode::NOT_FOCUSED,
        PlaywrightCode::PageError => ErrorCode::PAGE_ERROR,
        PlaywrightCode::NavigationFailed => ErrorCode::NAVIGATION_FAILED,
        PlaywrightCode::DownloadFailed => ErrorCode::DOWNLOAD_FAILED,
        PlaywrightCode::WaitTimeout => ErrorCode::WAIT_TIMEOUT,
        PlaywrightCode::NavigationObservationTimeout => ErrorCode::NAVIGATION_OBSERVATION_TIMEOUT,
        PlaywrightCode::InvalidInput => ErrorCode::INVALID_INPUT,
        PlaywrightCode::Unsupported => ErrorCode::UNSUPPORTED,
        PlaywrightCode::TargetClosed => ErrorCode::TARGET_CLOSED,
        PlaywrightCode::BrowserDisconnected => ErrorCode::BROWSER_DISCONNECTED,
        PlaywrightCode::Aborted => ErrorCode::ABORTED,
        PlaywrightCode::Internal | PlaywrightCode::TargetCrashed => ErrorCode::INTERNAL_ERROR,
    }
}

/// The code of one of Neo's own refusals, coming back through the crate as a string, or `None`
/// when claw-sdk does not know it. The door's rules refuse through `OpEnv::recheck`, whose
/// refusal the door keeps standing as the op's error whatever this returns; each keeps its code,
/// so the agent reads who must act.
fn refusal_code(error: &PlaywrightError) -> Option<ErrorCode> {
    ErrorCode::known(error.code())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::error::Error;

    use browseros_core::TabId;
    use neo_playwright::{ErrorCode as PlaywrightCode, Op, OpWire, PlaywrightError, Refusal};
    use neo_trace::{DiagnosticCode, ErrorOwner};
    use serde_json::{Value, json};

    use super::{Hold, OpInput, PLAYWRIGHT_LINE, PageEffect, error_code, leaf_error, op_marks};
    use crate::browser::PageRef;
    use crate::builtins::event_release::EventRelease;
    use crate::dispatch::{ErrorCode, MethodSpec, PageTarget};

    fn decoded(input: Value) -> Result<OpInput, serde_json::Error> {
        serde_json::from_value(input)
    }

    fn brand(input: &Value) -> Result<PageTarget, serde_json::Error> {
        serde_json::from_value(input.clone())
    }

    /// The door deliberately decodes just the fields it needs for policy and page facts.
    /// Check those reads against the handler-owned declarations, rather than introducing a
    /// second host schema. Look in the named declaration, so an unrelated reachable type's
    /// `page` or `url` cannot accidentally satisfy a root-field assertion.
    fn assert_wire_fields(
        wire: &OpWire,
        name: &str,
        fields: &[&str],
    ) -> Result<(), Box<dyn Error>> {
        let ty = wire
            .types
            .iter()
            .find(|ty| ty.name == name)
            .ok_or_else(|| format!("the wire has no declaration for {name}"))?;
        let text = ty.text.as_ref().map_err(ToOwned::to_owned)?;
        let (_, declaration) = text
            .split_once(&format!("export type {name} = "))
            .ok_or_else(|| format!("the wire has no type body for {name}"))?;
        for field in fields {
            assert!(
                declaration.contains(field),
                "the door reads `{field}` in {name}, but the wire declares {declaration}"
            );
        }
        Ok(())
    }

    #[test]
    fn tests_that_door_reads_are_in_the_wire() -> Result<(), Box<dyn Error>> {
        for (name, input, fields) in [
            (
                "page.goto",
                true,
                &["page: PageHandle,", "url: string,"][..],
            ),
            ("locator.click", true, &["target: Target,"][..]),
            ("page.close", true, &["page: PageHandle,"][..]),
            ("page.runBeforeUnload", true, &["page: PageHandle,"][..]),
            ("context.newPage", false, &["page: PageBrand,"][..]),
            ("page.opener", false, &["opener: PageBrand | null,"][..]),
            (
                "events.next",
                false,
                &["events: Array<EventRecord>,", "lost: number,"][..],
            ),
        ] {
            let op = Op::from_name(name).ok_or_else(|| format!("no op named {name}"))?;
            let wire = op.wire();
            let root = if input { &wire.input } else { &wire.output };
            assert_wire_fields(&wire, root, fields)?;
        }

        // page_brand follows both target variants, then PageTarget reads the same brand
        // discriminant and tab as the result readers OpenedPage and Linked do.
        let wire = Op::from_name("locator.click")
            .ok_or("locator.click is registered")?
            .wire();
        assert_wire_fields(&wire, "Target", &["LocatorTarget", "ElementTarget"])?;
        assert_wire_fields(&wire, "LocatorTarget", &["page: PageHandle,"])?;
        assert_wire_fields(&wire, "ElementTarget", &["page: PageBrand,"])?;
        assert_wire_fields(
            &wire,
            "PageHandle",
            &["$neo: 'page',", "tab: number | null,"],
        )?;
        assert_wire_fields(&wire, "PageBrand", &["$neo: 'page',", "tab: TabId,"])?;
        assert_wire_fields(&wire, "TabId", &["number"])?;

        // EventRelease filters the pump before releasing its payload. It follows all page
        // brands and settles withheld closes by event kind and sequence; these must remain
        // fields of the delivered record, not merely fields of some unrelated event payload.
        let wire = Op::from_name("events.next")
            .ok_or("events.next is registered")?
            .wire();
        assert_wire_fields(
            &wire,
            "EventRecord",
            &[
                "seq: number,",
                "at: number,",
                "\"event\": \"close\", page: PageBrand,",
            ],
        )?;
        assert_wire_fields(&wire, "PageBrand", &["$neo: 'page',", "tab: TabId,"])?;
        Ok(())
    }

    #[test]
    fn the_run_description_explains_hosted_console_and_pageerror_limits() {
        let description = PLAYWRIGHT_LINE.as_str();
        assert!(description.contains(
            "By design, hosted BrowserOS gives a script no console messages and no page errors: \
             `console` and `pageerror` listeners stay silent."
        ));
    }

    #[test]
    fn the_page_is_read_from_page_or_from_the_targets_page() -> Result<(), Box<dyn Error>> {
        let page = json!({ "$neo": "page", "tab": 1007 });
        let lazy = json!({ "$neo": "page", "tab": null });
        let locator = |page: &Value| json!({ "$neo": "locator", "page": page, "frame": null, "chunks": [], "display": "x" });
        let cases = [
            (json!({ "page": page }), Some(&page)),
            (json!({ "target": locator(&lazy) }), Some(&lazy)),
            // A screenshot names its page and the element on it: the page is the target.
            (
                json!({ "page": page, "target": locator(&lazy) }),
                Some(&page),
            ),
            // A context-wide listener, and an op with no page at all.
            (json!({ "page": null, "event": "page" }), None),
            (json!({ "call": { "api": "browserContext.newPage" } }), None),
        ];
        for (input, expected) in cases {
            let found = decoded(input.clone())?.page;
            let expected = expected.map(brand).transpose()?;
            assert_eq!(found, expected, "{input}");
        }
        Ok(())
    }

    #[test]
    fn a_page_that_is_not_a_full_brand_is_refused_where_it_sits() {
        for (input, place) in [
            // A locator nests the whole page brand (adapter contract), never a bare id.
            (
                json!({ "target": { "$neo": "locator", "page": 7 } }),
                "`target.page`",
            ),
            (json!({ "page": { "$neo": "page", "id": 7 } }), "`page`"),
            (json!(["not", "an", "object"]), "map"),
        ] {
            let refused = decoded(input.clone()).err().map(|error| error.to_string());
            assert!(
                refused
                    .as_deref()
                    .is_some_and(|error| error.contains(place)),
                "{input} is refused naming {place}: {refused:?}"
            );
        }
    }

    #[test]
    fn the_resolved_page_replaces_the_scripts_brand_and_nothing_else() -> Result<(), Box<dyn Error>>
    {
        let resolved = PageRef { tab: TabId(1009) };
        let brand = json!({ "$neo": "page", "tab": 1009 });
        let lazy = json!({ "$neo": "page", "tab": null });
        let input = json!({
            "call": { "api": "locator.click", "timeoutMs": 5000 },
            "target": { "$neo": "locator", "page": lazy, "frame": null, "chunks": [], "display": "x" },
            "strict": "strict",
        });
        let mut expected = input.clone();
        expected["target"]["page"] = brand.clone();
        assert_eq!(
            decoded(input)?.resolved(Some(&resolved)),
            expected,
            "the crate acts on the tab the door's rules checked"
        );
        let input = json!({ "page": lazy, "url": "https://example.com/", "waitUntil": "load" });
        let mut expected = input.clone();
        expected["page"] = brand;
        assert_eq!(decoded(input)?.resolved(Some(&resolved)), expected);
        Ok(())
    }

    #[test]
    fn every_lazy_brand_in_the_input_becomes_the_page_the_door_resolved()
    -> Result<(), Box<dyn Error>> {
        let resolved = PageRef { tab: TabId(1009) };
        let brand = json!({ "$neo": "page", "tab": 1009 });
        let lazy = json!({ "$neo": "page", "tab": null });
        let locator = |page: &Value| json!({ "$neo": "locator", "page": page, "frame": null, "chunks": [], "display": "x" });
        // `locator.dragTo`: the locator dragged and the one it is dropped on.
        let drag = json!({ "target": locator(&lazy), "to": locator(&lazy), "strict": "strict" });
        let mut expected = drag.clone();
        expected["target"]["page"] = brand.clone();
        expected["to"]["page"] = brand.clone();
        assert_eq!(
            decoded(drag)?.resolved(Some(&resolved)),
            expected,
            "the crate refuses `tab: null`, so the drop target needs the tab too"
        );
        // An element screenshot names the page, and the element on it.
        let shot = json!({ "page": lazy, "target": locator(&lazy), "type": "png" });
        let mut expected = shot.clone();
        expected["page"] = brand.clone();
        expected["target"]["page"] = brand.clone();
        assert_eq!(decoded(shot)?.resolved(Some(&resolved)), expected);
        // Wherever it sits, in a list too.
        let listed = json!({ "page": lazy, "mask": [locator(&lazy)] });
        let mut expected = listed.clone();
        expected["page"] = brand.clone();
        expected["mask"][0]["page"] = brand;
        assert_eq!(decoded(listed)?.resolved(Some(&resolved)), expected);
        Ok(())
    }

    #[test]
    fn a_lazy_brand_beside_another_pages_target_is_left_for_the_crate_to_refuse()
    -> Result<(), Box<dyn Error>> {
        // The run's page has no tab yet, so the lazy brand names a page the door did not resolve
        // for this op; the target's tab would be the wrong page for it.
        let other = PageRef { tab: TabId(1004) };
        let lazy = json!({ "$neo": "page", "tab": null });
        let locator = |page: &Value| json!({ "$neo": "locator", "page": page, "frame": null, "chunks": [], "display": "x" });
        let drag = json!({
            "target": locator(&json!({ "$neo": "page", "tab": 1004 })),
            "to": locator(&lazy),
        });
        assert_eq!(
            decoded(drag.clone())?.resolved(Some(&other)),
            drag,
            "the crate refuses the lazy brand rather than act on a tab the door never checked"
        );
        Ok(())
    }

    #[test]
    fn a_navigation_is_allowed_by_its_scheme_however_it_is_spelled() -> Result<(), Box<dyn Error>> {
        let page = json!({ "$neo": "page", "tab": 1007 });
        for (url, allowed) in [
            ("https://bank.example/file:///etc/hosts", true),
            ("HTTP://bank.example/", true),
            ("data:text/html,<script>document.title = 'x'</script>", true),
            ("about:blank", true),
            // A script cannot open file: pages, however the scheme is spelled (decision of
            // 2026-11-12).
            ("file:///etc/hosts", false),
            ("FILE:///etc/hosts", false),
            ("JavaScript:void(0)", true),
            // The browser drops what surrounds a URL, and tabs and newlines inside it.
            (" \u{1}fi\tl\ne:///etc/hosts", false),
            (" \u{1}java\tscr\nipt:void(0)", true),
            ("view-source:https://bank.example/", false),
            // No scheme the URL Standard reads, so none to allow.
            ("/etc/hosts", false),
            ("java script:void(0)", false),
        ] {
            let input = decoded(json!({ "page": page, "url": url, "waitUntil": "load" }))?;
            assert_eq!(input.refused_navigation().is_none(), allowed, "{url:?}");
        }
        let reload = decoded(json!({ "page": page, "waitUntil": "load" }))?;
        assert!(
            reload.refused_navigation().is_none(),
            "a reload names no URL: the door checks the one the page is on (refused_page)"
        );
        Ok(())
    }

    /// Every crate op that `text` names in backticks, by its wire name.
    fn ops_named(text: &str) -> BTreeSet<&str> {
        text.split('`')
            .skip(1)
            .step_by(2)
            .filter(|name| Op::from_name(name).is_some())
            .collect()
    }

    /// A model reads which ops are held before it writes a call, so the line names each one the
    /// op table holds and no other, and nowhere else offers one. With none held, as on this door,
    /// the clause is empty.
    #[test]
    fn the_description_names_each_held_op_and_only_those() {
        let held: BTreeSet<&str> = Op::all()
            .map(Op::spec)
            .filter(|spec| Hold::of(spec).is_some())
            .map(|spec| spec.name)
            .collect();
        let clause = op_marks::held_clause(Op::all().map(Op::spec)).unwrap_or_default();
        let line: &str = &PLAYWRIGHT_LINE;
        assert!(line.contains(&clause), "the line says what is held: {line}");
        assert_eq!(
            ops_named(&clause),
            held,
            "the clause names each held op and only those: {clause}"
        );
        let rest = line.replacen(&clause, "", 1);
        let offered = ops_named(&rest);
        assert!(
            offered.is_disjoint(&held),
            "the rest of the line offers no held op: {offered:?}"
        );
        let served = Op::all()
            .map(Op::spec)
            .filter(|spec| Hold::of(spec).is_none());
        assert_eq!(
            op_marks::held_clause(served),
            None,
            "with nothing held, the line adds nothing"
        );
    }

    /// A model calls only what the line offers, so outside the held clause it names each op the
    /// door serves that reaches past the page's isolated world: by its wire name, or by the method a
    /// script calls (`pdf`, `setInputFiles`).
    #[test]
    fn the_line_offers_every_served_op_that_reaches_past_the_isolated_world() {
        let line: &str = &PLAYWRIGHT_LINE;
        let offered = match op_marks::held_clause(Op::all().map(Op::spec)) {
            Some(clause) => line.replacen(&clause, "", 1),
            None => line.to_owned(),
        };
        for spec in Op::all()
            .map(Op::spec)
            .filter(|spec| !spec.capabilities.is_empty() && Hold::of(spec).is_none())
        {
            let method = spec
                .name
                .rsplit_once('.')
                .map_or(spec.name, |(_, method)| method);
            assert!(
                offered.contains(&format!("`{}`", spec.name))
                    || offered.contains(&format!("`{method}`")),
                "{} is served, so the line offers it: {offered}",
                spec.name
            );
        }
    }

    #[test]
    fn every_page_effect_names_an_op() {
        for name in [
            "context.newPage",
            "page.goto",
            "page.reload",
            "page.goBack",
            "page.goForward",
            "page.close",
        ] {
            assert!(Op::from_name(name).is_some(), "{name} is a crate op");
            assert_ne!(PageEffect::of(name), PageEffect::Untracked, "{name}");
        }
        assert_eq!(PageEffect::of("page.title"), PageEffect::Untracked);
        assert!(Op::from_name("page.runBeforeUnload").is_some());
        assert_eq!(
            PageEffect::of("page.runBeforeUnload"),
            PageEffect::Untracked
        );
    }

    #[test]
    fn every_crate_code_keeps_its_name_but_internal() {
        for &code in PlaywrightCode::ALL {
            let expected = match code {
                PlaywrightCode::Internal | PlaywrightCode::TargetCrashed => "internal_error",
                other => other.as_str(),
            };
            assert_eq!(error_code(code).as_str(), expected, "{code:?}");
        }
    }

    #[test]
    fn target_crashed_leaf_retains_legacy_code_and_typed_detail() {
        let leaf = leaf_error(&PlaywrightError::new(
            PlaywrightCode::TargetCrashed,
            "renderer crashed".to_owned(),
        ));
        assert_eq!(leaf.error().code(), ErrorCode::INTERNAL_ERROR);
        assert_eq!(
            leaf.error().diagnostic_code(),
            Some(DiagnosticCode::TargetCrashed)
        );
        assert!(!leaf.error().is_timeout());
    }

    #[test]
    fn a_failure_keeps_the_owner_and_timeout_the_crates_table_gave_it() {
        let cases = [
            (PlaywrightCode::NotActionable, ErrorOwner::Website, true),
            (PlaywrightCode::NoMatch, ErrorOwner::Script, true),
            (PlaywrightCode::WaitTimeout, ErrorOwner::Website, true),
            (
                PlaywrightCode::StrictModeViolation,
                ErrorOwner::Script,
                false,
            ),
            (PlaywrightCode::Internal, ErrorOwner::Neo, false),
        ];
        for (code, owner, timed_out) in cases {
            let message = "locator.click: Timeout 5000ms exceeded.\nCall log:\n  - waiting for x\n";
            let leaf = leaf_error(&PlaywrightError::new(code, message.to_owned()));
            let error = leaf.error();
            assert_eq!(error.owner(), owner, "{code:?}");
            assert_eq!(error.code(), error_code(code), "{code:?}");
            assert_eq!(
                error.is_timeout(),
                timed_out,
                "{code:?}: a Playwright timeout throws TimeoutError"
            );
            assert_eq!(error.message(), message, "the call log reaches the script");
        }
    }

    /// A refusal the crate hands back reads as whoever refused made it, so the agent learns who
    /// must act and why, never a bug in Neo.
    #[test]
    fn a_refusal_the_crate_hands_back_keeps_its_owner_and_code() {
        let cases = [
            // The crate's own, for a Playwright feature Neo does not support here.
            (
                ErrorOwner::Neo,
                "unsupported",
                "Neo refused this call: the popup opened as a window",
            ),
            // The door's rules, through `OpEnv::recheck`.
            (
                ErrorOwner::Host,
                "owner_has_control",
                "the owner has control of this tab",
            ),
            (
                ErrorOwner::Script,
                "method_unavailable",
                "this method is not available here",
            ),
        ];
        let read: Vec<_> = cases
            .iter()
            .map(|&(owner, code, message)| {
                let leaf = leaf_error(&PlaywrightError::from(Refusal {
                    owner,
                    code: code.to_owned(),
                    message: message.to_owned(),
                    host_code: None,
                }));
                let error = leaf.error();
                (
                    error.owner(),
                    error.code().as_str(),
                    error.is_timeout(),
                    error.message().to_owned(),
                )
            })
            .collect();
        let made: Vec<_> = cases
            .iter()
            .map(|&(owner, code, message)| (owner, code, false, message.to_owned()))
            .collect();
        assert_eq!(read, made, "the agent reads each refusal as it was made");
    }

    /// A code claw-sdk does not know means Neo and its Playwright disagree on the list: a bug in
    /// Neo, whoever the refusal named.
    #[test]
    fn a_refusal_under_a_code_neo_does_not_know_reads_as_a_bug_in_neo() {
        let leaf = leaf_error(&PlaywrightError::from(Refusal {
            owner: ErrorOwner::Host,
            code: "not_a_neo_code".to_owned(),
            message: "refused".to_owned(),
            host_code: None,
        }));
        let error = leaf.error();
        assert_eq!(
            (error.owner(), error.code()),
            (ErrorOwner::Neo, ErrorCode::INTERNAL_ERROR),
            "the host did not make that code, so it is not the host's to fix"
        );
    }

    /// `$eval` (`page.evalOnSelector`) and `locator.evaluate` both run the agent's function on an
    /// element in the main world: the door derives the same method from both declarations
    /// (effect, lifetime, main-world script, listing) and the same hold, and its name tables treat
    /// both alike.
    #[test]
    fn tests_that_eval_on_selector_has_the_door_policy_of_locator_evaluate()
    -> Result<(), Box<dyn Error>> {
        let spec = |name: &str| {
            Op::from_name(name)
                .map(Op::spec)
                .ok_or(format!("{name} is an op"))
        };
        let (dollar_eval, evaluate) = (spec("page.evalOnSelector")?, spec("locator.evaluate")?);
        let line = "the run description's line";
        let (marked, as_evaluate) = (
            op_marks::OpMarks::of(&dollar_eval, line),
            op_marks::OpMarks::of(&evaluate, line),
        );
        assert_eq!(
            marked.spec,
            MethodSpec {
                name: dollar_eval.name,
                ..as_evaluate.spec
            }
        );
        assert_eq!(marked.hold, as_evaluate.hold);
        assert_eq!(
            (
                dollar_eval.target,
                dollar_eval.capabilities,
                dollar_eval.policed
            ),
            (evaluate.target, evaluate.capabilities, evaluate.policed)
        );
        assert_eq!(
            PageEffect::of(dollar_eval.name),
            PageEffect::of(evaluate.name)
        );
        assert_eq!(
            EventRelease::of(dollar_eval.name),
            EventRelease::of(evaluate.name)
        );
        Ok(())
    }
}
