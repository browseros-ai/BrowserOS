//! The one path BrowserOS takes to run JavaScript in a page.
//!
//! Every script goes through [`PageJs`], and its constructor names the world the script runs in:
//!
//! - [`PageJs::isolated`] is for scripts that only touch the DOM: settle probes, the agent
//!   pointer, element geometry, screenshot overlays. They run in BrowserOS's isolated world, which
//!   shares the page's DOM but not its JavaScript, so the page cannot see their globals or patch
//!   the built-ins they call.
//! - [`PageJs::page_world`] is for scripts that need the page's own JavaScript: the agent's
//!   `evaluate_in_page`, site globals, handlers the page assigned. They always run in the page's
//!   main world.
//!
//! An isolated script must behave the same in either world. With the rollout switch
//! ([`set_isolated_world_enabled`]) off every script runs in the page world, and with it on a
//! single call still falls back there when Chromium cannot give its frame a world or its node
//! lives in another document. `tests/page_js_guard.rs` fails on page JavaScript sent elsewhere.
//!
//! ```text
//! eval(expr)                          call(node, fn, args)
//!   isolated, new world:                isolated, new world:
//!     Page.createIsolatedWorld            Page.createIsolatedWorld
//!     Runtime.evaluate (installs token)   DOM.resolveNode {executionContextId}
//!                                         Runtime.callFunctionOn (guards token)
//!   isolated, cached world:             isolated, cached world:
//!     Runtime.evaluate (checks token)     DOM.resolveNode {executionContextId}
//!                                         Runtime.callFunctionOn (guards token)
//!   page world: Runtime.evaluate        page world: the same calls without a context
//! ```
//!
//! An isolated context id is a per-renderer counter, so reusing one blindly after a cross-process
//! navigation can point at another world (possibly a page-controlled main world). The cache
//! therefore pairs each context with a random token installed in that world. Every reused call
//! checks the token inside the world and treats a missing or different token as a stale world,
//! creating a fresh world before running page-facing code; a fresh `createIsolatedWorld` can
//! install the token because Chromium just made that world for this frame. Node calls also pass
//! the resolved node into a call whose receiver is the same world, so Chromium refuses a node
//! from another world before the guarded function can run.

use crate::{CdpConnection, CoreError, FrameId, ProtocolSession, SessionId};
use browseros_cdp::CdpError;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use uuid::Uuid;

/// Chromium reuses an isolated world by name, so every script in a document shares this one and
/// state a script leaves there (the pointer, the settle counters) lasts as long as the document.
/// An empty name would create a fresh world on every call.
pub(crate) const WORLD_NAME: &str = "browseros";

/// Returned by a guarded isolated call whose node is not in the document of the world it was
/// resolved into. The call is then repeated in the page world.
const OTHER_DOCUMENT: &str = "__browserosOtherDocument";

/// Marker thrown by a guarded script when the cached context no longer holds the world token.
/// The UUID inside the marker is unique to the world, so page output cannot collide with it.
const WORLD_MISMATCH: &str = "__browserosWorldGone";

/// Top-frame ids are a property of a session (a page target's main frame id is its target id),
/// so they are looked up once per session. `NEO_PAGE_JS_TOP_FRAMES` (default 4096; `0`
/// disables the cap); entries are also dropped when the session is forgotten.
const DEFAULT_TOP_FRAME_CACHE_LIMIT: usize = 4096;

/// Isolated contexts are cached per exact connection, session and frame.
/// `NEO_PAGE_JS_WORLDS` (default 4096; `0` disables the cap); dead connection entries are
/// pruned and sessions clean their entries when forgotten.
const DEFAULT_ISOLATED_WORLD_CACHE_LIMIT: usize = 4096;

static CACHE_CLOCK: AtomicU64 = AtomicU64::new(0);

fn next_cache_tick() -> u64 {
    CACHE_CLOCK.fetch_add(1, Ordering::Relaxed)
}

fn top_frame_cache_limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("NEO_PAGE_JS_TOP_FRAMES")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .unwrap_or(DEFAULT_TOP_FRAME_CACHE_LIMIT)
    })
}

fn isolated_world_cache_limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("NEO_PAGE_JS_WORLDS")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .unwrap_or(DEFAULT_ISOLATED_WORLD_CACHE_LIMIT)
    })
}

static ISOLATED_WORLD_ENABLED: AtomicBool = AtomicBool::new(false);

/// Process-wide rollout switch for [`PageJs::isolated`], set once at startup by the host. Off
/// runs every script in the page world, which is how BrowserOS behaved before isolated worlds.
pub fn set_isolated_world_enabled(enabled: bool) {
    ISOLATED_WORLD_ENABLED.store(enabled, Ordering::Relaxed);
}

#[must_use]
pub fn isolated_world_enabled() -> bool {
    ISOLATED_WORLD_ENABLED.load(Ordering::Relaxed)
}

/// A script's result as CDP reports it: `value` when the result serialized, and `description`
/// for what does not (functions, DOM nodes, symbols) or is `undefined`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteValue {
    pub value: Option<Value>,
    pub description: Option<String>,
}

/// Runs JavaScript in one page session. Cheap to build per call; see the module docs for the
/// contract each constructor carries.
#[derive(Debug, Clone, Copy)]
pub struct PageJs<'a> {
    session: &'a ProtocolSession,
    frame: Option<&'a FrameId>,
    isolated: bool,
    /// Never falls back to the page world: see [`PageJs::isolated_only`].
    strict: bool,
    user_gesture: bool,
    timeout: Option<Duration>,
    /// Observations may recover from a stale world; non-idempotent calls must
    /// surface the failure because the script may have run before navigation.
    retry_stale_context: bool,
}

impl<'a> PageJs<'a> {
    /// DOM-only scripts. Runs in BrowserOS's isolated world while the rollout switch is on, and in
    /// the page world otherwise or when the frame cannot get one.
    #[must_use]
    pub fn isolated(session: &'a ProtocolSession) -> Self {
        Self::new(session, isolated_world_enabled())
    }

    /// Scripts whose answer the page must not be able to forge, such as BrowserOS's own check of
    /// what the page reports. Always the isolated world, whatever the rollout switch; a frame that
    /// cannot get one is an error, never the page world.
    #[must_use]
    pub fn isolated_only(session: &'a ProtocolSession) -> Self {
        Self {
            strict: true,
            ..Self::new(session, true)
        }
    }

    /// Scripts that need the page's own JavaScript. Always the page's main world.
    #[must_use]
    pub fn page_world(session: &'a ProtocolSession) -> Self {
        Self::new(session, false)
    }

    fn new(session: &'a ProtocolSession, isolated: bool) -> Self {
        Self {
            session,
            frame: None,
            isolated,
            strict: false,
            user_gesture: false,
            timeout: None,
            retry_stale_context: true,
        }
    }

    /// Targets a frame of this session other than its top document, such as a same-process
    /// iframe. Without it, scripts run in the session's top document.
    #[must_use]
    pub fn in_frame(mut self, frame: &'a FrameId) -> Self {
        self.frame = Some(frame);
        self
    }

    /// Runs as if the user had activated the page, so gesture-gated APIs work.
    #[must_use]
    pub fn user_gesture(mut self) -> Self {
        self.user_gesture = true;
        self
    }

    /// Chromium terminates an [`eval`](Self::eval) that runs longer. `call` has no such limit,
    /// and neither has a page-world `eval` in a same-process child frame: that frame's main-world
    /// context has no id to evaluate in, so it runs as a call on the frame's document.
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Evaluates an expression, awaiting a returned promise, and decodes its value. A missing
    /// value (`undefined`) decodes as JSON `null`; a thrown exception is
    /// [`CoreError::PageScript`].
    pub async fn eval<T: DeserializeOwned>(self, expression: &str) -> Result<T, CoreError> {
        decode(self.eval_value(expression).await?.value)
    }

    /// [`eval`](Self::eval) for callers that report results: keeps CDP's description of values
    /// that do not serialize.
    pub async fn eval_value(self, expression: &str) -> Result<RemoteValue, CoreError> {
        if self.isolated {
            match self.eval_isolated(expression).await? {
                Some(result) => return Ok(result),
                None if self.strict => return Err(CoreError::IsolatedWorldUnavailable),
                None => {}
            }
        }
        match self.frame {
            Some(frame) if self.top_frame().await? != *frame => {
                // A child frame's main-world context has no id we can name, but its document's
                // wrapper does belong to it: a function called on the document runs there.
                let document = self.frame_document(frame).await?;
                let function = format!("function(){{return (\n{expression}\n);}}");
                self.call_node(None, document, &function, &[])
                    .await?
                    .ok_or_else(element_not_found)
            }
            _ => self.evaluate(None, expression).await,
        }
    }

    /// Calls `function` with the node as `this` and `args` as its arguments, awaiting a returned
    /// promise, and decodes its value.
    pub async fn call<T: DeserializeOwned>(
        self,
        backend_node_id: i64,
        function: &str,
        args: &[Value],
    ) -> Result<T, CoreError> {
        if self.isolated {
            // The node might sit in another document than the frame whose world resolves it (a
            // same-process child frame), where `document` and `window` would be the wrong ones.
            match self.call_isolated(backend_node_id, function, args).await? {
                IsolatedCall::Value(remote) => return decode(remote.value),
                IsolatedCall::OtherDocument | IsolatedCall::Unavailable if self.strict => {
                    return Err(CoreError::IsolatedWorldUnavailable);
                }
                IsolatedCall::OtherDocument | IsolatedCall::Unavailable => {}
            }
        }
        let remote = self
            .call_node(None, backend_node_id, function, args)
            .await?
            .ok_or_else(element_not_found)?;
        decode(remote.value)
    }

    /// Like `call`, but never reissues a function after an execution-context
    /// failure. Use for non-idempotent actions. World-selection fallback remains
    /// possible only before the requested function runs (including its document guard).
    pub async fn call_once<T: DeserializeOwned>(
        self,
        backend_node_id: i64,
        function: &str,
        args: &[Value],
    ) -> Result<T, CoreError> {
        Self {
            retry_stale_context: false,
            ..self
        }
        .call(backend_node_id, function, args)
        .await
    }

    /// Calls `function` on an object this call already holds. It runs in the world that object
    /// belongs to, whichever constructor built this `PageJs`.
    async fn call_on_object(
        &self,
        object_id: &str,
        function: &str,
        args: &[Value],
    ) -> Result<RemoteValue, CoreError> {
        let mut params = json!({
            "functionDeclaration": function,
            "objectId": object_id,
            "awaitPromise": true,
            "returnByValue": true,
        });
        if !args.is_empty() {
            params["arguments"] = args.iter().map(|value| json!({ "value": value })).collect();
        }
        if self.user_gesture {
            params["userGesture"] = json!(true);
        }
        let reply: Reply = self.session.send("Runtime.callFunctionOn", params).await?;
        reply.into_result()
    }

    async fn evaluate(
        &self,
        context: Option<i64>,
        expression: &str,
    ) -> Result<RemoteValue, CoreError> {
        let mut params = json!({
            "expression": expression,
            "awaitPromise": true,
            "returnByValue": true,
        });
        if let Some(context) = context {
            params["contextId"] = json!(context);
        }
        if self.user_gesture {
            params["userGesture"] = json!(true);
        }
        if let Some(timeout) = self.timeout {
            params["timeout"] = json!(u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX));
        }
        let reply: Reply = self.session.send("Runtime.evaluate", params).await?;
        reply.into_result()
    }

    /// `None` when the node has no wrapper in `context`'s world, which Chromium reports for a node
    /// from a document that world cannot reach.
    async fn call_node(
        &self,
        context: Option<i64>,
        backend_node_id: i64,
        function: &str,
        args: &[Value],
    ) -> Result<Option<RemoteValue>, CoreError> {
        let Some(object_id) = self.resolve_node(context, backend_node_id).await? else {
            return Ok(None);
        };
        self.call_node_id(&object_id, function, args)
            .await
            .map(Some)
    }

    async fn resolve_node(
        &self,
        context: Option<i64>,
        backend_node_id: i64,
    ) -> Result<Option<String>, CoreError> {
        let mut params = json!({ "backendNodeId": backend_node_id });
        if let Some(context) = context {
            params["executionContextId"] = json!(context);
        }
        let resolved: Resolved = self.session.send("DOM.resolveNode", params).await?;
        Ok(resolved.object.and_then(|object| object.object_id))
    }

    async fn call_node_id(
        &self,
        object_id: &str,
        function: &str,
        args: &[Value],
    ) -> Result<RemoteValue, CoreError> {
        let wrapper = NodeWrapper {
            session: self.session,
            object_id: Some(object_id.to_owned()),
        };
        let result = self.call_on_object(wrapper.id(), function, args).await;
        // Release runs concurrently: the wrapper is local to this call, and its reply must not
        // hold the caller's result for another round trip. Drop spawns the release task.
        drop(wrapper);
        tokio::task::yield_now().await;
        result
    }

    /// Evaluates in this frame's isolated world. `Ok(None)` means the page world should run the
    /// script instead: Chromium refused the world, or its context kept going stale (the document
    /// was replaced twice in a row).
    async fn eval_isolated(&self, expression: &str) -> Result<Option<RemoteValue>, CoreError> {
        let frame = self.target_frame().await?;
        let (key, connection) = self.world_cache_key(&frame);
        if let Some(token) = lookup_world(&key) {
            match self.evaluate_world(&token, expression, false).await {
                Ok(remote) => return Ok(Some(remote)),
                Err(error) if is_world_mismatch_error(&error, &token) => {
                    forget_world(&key, &token);
                }
                Err(error) if self.retry_stale_context && is_stale_context(&error) => {
                    forget_world(&key, &token);
                }
                Err(error) => return Err(error),
            }
        }
        for _ in 0..2 {
            let Some(token) = self.create_isolated_world(&frame).await? else {
                return Ok(None);
            };
            match self.evaluate_world(&token, expression, true).await {
                Ok(remote) => {
                    remember_world(key.clone(), token.clone(), connection.clone());
                    return Ok(Some(remote));
                }
                Err(error) if is_world_mismatch_error(&error, &token) => continue,
                Err(error) if is_stale_context(&error) => {
                    if self.retry_stale_context {
                        continue;
                    }
                    return Err(error);
                }
                Err(error) => {
                    // A throwing expression ran after the token was installed; keep the world.
                    if matches!(error, CoreError::PageScript(_)) {
                        remember_world(key.clone(), token.clone(), connection.clone());
                    }
                    return Err(error);
                }
            }
        }
        tracing::debug!("isolated world context kept going stale; running in the page world");
        Ok(None)
    }

    /// Calls in this frame's isolated world, reusing its cached context when its token confirms
    /// the world, and otherwise creating a fresh world. See [`eval_isolated`](Self::eval_isolated).
    async fn call_isolated(
        &self,
        backend_node_id: i64,
        function: &str,
        args: &[Value],
    ) -> Result<IsolatedCall, CoreError> {
        let frame = self.target_frame().await?;
        let (key, connection) = self.world_cache_key(&frame);
        if let Some(token) = lookup_world(&key) {
            let guarded = world_guard_call(function, &token, false)?;
            // Resolving the node comes before the guarded function can run, so a stale cached
            // context here is safe to replace even for `call_once`: nothing was dispatched yet.
            match self
                .resolve_node(Some(token.context_id), backend_node_id)
                .await
            {
                Ok(Some(object_id)) => match self.call_node_id(&object_id, &guarded, args).await {
                    Ok(remote) if is_other_document(&remote) => {
                        return Ok(IsolatedCall::OtherDocument);
                    }
                    Ok(remote) => return Ok(IsolatedCall::Value(remote)),
                    Err(error) if is_world_mismatch_error(&error, &token) => {
                        forget_world(&key, &token);
                    }
                    Err(error) if self.retry_stale_context && is_stale_context(&error) => {
                        forget_world(&key, &token);
                    }
                    Err(error) => return Err(error),
                },
                // A cached id that cannot resolve the node might name another world: retry in a
                // fresh world before deciding the page world should run it.
                Ok(None) => forget_world(&key, &token),
                Err(error) if is_stale_context(&error) => forget_world(&key, &token),
                Err(error) => return Err(error),
            }
        }
        for _ in 0..2 {
            let Some(token) = self.create_isolated_world(&frame).await? else {
                return Ok(IsolatedCall::Unavailable);
            };
            let guarded = world_guard_call(function, &token, true)?;
            let resolved = match self
                .resolve_node(Some(token.context_id), backend_node_id)
                .await
            {
                Ok(resolved) => resolved,
                Err(error) if is_stale_context(&error) => continue,
                Err(error) => return Err(error),
            };
            let Some(object_id) = resolved else {
                return Ok(IsolatedCall::Unavailable);
            };
            match self.call_node_id(&object_id, &guarded, args).await {
                Ok(remote) => {
                    remember_world(key.clone(), token.clone(), connection.clone());
                    return Ok(if is_other_document(&remote) {
                        IsolatedCall::OtherDocument
                    } else {
                        IsolatedCall::Value(remote)
                    });
                }
                Err(error) if is_world_mismatch_error(&error, &token) => continue,
                Err(error) if is_stale_context(&error) => {
                    if self.retry_stale_context {
                        continue;
                    }
                    return Err(error);
                }
                Err(error) => {
                    if matches!(error, CoreError::PageScript(_)) {
                        remember_world(key.clone(), token.clone(), connection.clone());
                    }
                    return Err(error);
                }
            }
        }
        tracing::debug!("isolated world context kept going stale; running in the page world");
        Ok(IsolatedCall::Unavailable)
    }

    async fn evaluate_world(
        &self,
        token: &WorldToken,
        expression: &str,
        install: bool,
    ) -> Result<RemoteValue, CoreError> {
        let guarded = world_guard_expression(expression, token, install)?;
        self.evaluate(Some(token.context_id), &guarded).await
    }

    async fn create_isolated_world(
        &self,
        frame: &FrameId,
    ) -> Result<Option<Arc<WorldToken>>, CoreError> {
        let world: CreatedWorld = match self
            .session
            .send(
                "Page.createIsolatedWorld",
                json!({ "frameId": frame.as_str(), "worldName": WORLD_NAME }),
            )
            .await
        {
            Ok(world) => world,
            Err(error) if is_protocol_refusal(&error) => {
                tracing::debug!(%error, "isolated world unavailable; running in the page world");
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        Ok(Some(Arc::new(WorldToken::new(world.execution_context_id))))
    }

    async fn target_frame(&self) -> Result<FrameId, CoreError> {
        match self.frame {
            Some(frame) => Ok(frame.clone()),
            None => self.top_frame().await,
        }
    }

    fn world_cache_key(&self, frame: &FrameId) -> (WorldKey, Weak<dyn CdpConnection>) {
        let (connection, weak) = self.session.cache_connection();
        (
            WorldKey {
                connection,
                epoch: self.session.connection_epoch(),
                session: self.session.session_id().cloned(),
                frame: frame.clone(),
            },
            weak,
        )
    }

    async fn top_frame(&self) -> Result<FrameId, CoreError> {
        let key = self.session.session_id();
        if let Some(frame) = key.and_then(cached_top_frame) {
            return Ok(frame);
        }
        let tree: FrameTree = self.session.send("Page.getFrameTree", json!({})).await?;
        let frame = FrameId(tree.frame_tree.frame.id);
        if let Some(key) = key {
            remember_top_frame(key, &frame);
        }
        Ok(frame)
    }

    async fn frame_document(&self, frame: &FrameId) -> Result<i64, CoreError> {
        let owner: FrameOwner = self
            .session
            .send("DOM.getFrameOwner", json!({ "frameId": frame.as_str() }))
            .await?;
        let described: Described = self
            .session
            .send(
                "DOM.describeNode",
                json!({ "backendNodeId": owner.backend_node_id }),
            )
            .await?;
        described
            .node
            .content_document
            .and_then(|document| document.backend_node_id)
            .ok_or_else(|| {
                CoreError::Message(format!("Frame {frame} has no document in this session"))
            })
    }
}

/// A node wrapper resolved for one call. It would otherwise live until its document goes away, so
/// it is released after the call, and also when a caller's timeout drops the call mid-script, which
/// skips the awaited release.
struct NodeWrapper<'a> {
    session: &'a ProtocolSession,
    object_id: Option<String>,
}

impl NodeWrapper<'_> {
    fn id(&self) -> &str {
        self.object_id.as_deref().unwrap_or_default()
    }
}

impl Drop for NodeWrapper<'_> {
    fn drop(&mut self) {
        let Some(object_id) = self.object_id.take() else {
            return;
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let session = self.session.clone();
        drop(handle.spawn(async move { release_object(&session, object_id).await }));
    }
}

async fn release_object(session: &ProtocolSession, object_id: String) {
    let _ = session
        .send::<_, Value>("Runtime.releaseObject", json!({ "objectId": object_id }))
        .await;
}

/// One isolated world's execution context and the random token installed in its global.
struct WorldToken {
    context_id: i64,
    key: String,
    value: String,
    marker: String,
}

impl WorldToken {
    fn new(context_id: i64) -> Self {
        Self {
            context_id,
            key: format!("__browseros_world_{}", Uuid::new_v4().simple()),
            value: Uuid::new_v4().to_string(),
            marker: Uuid::new_v4().to_string(),
        }
    }
}

struct CachedWorld {
    connection: Weak<dyn CdpConnection>,
    token: Arc<WorldToken>,
    last_used: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct WorldKey {
    connection: usize,
    epoch: u64,
    session: Option<SessionId>,
    frame: FrameId,
}

enum IsolatedCall {
    Value(RemoteValue),
    OtherDocument,
    Unavailable,
}

fn isolated_worlds() -> &'static Mutex<HashMap<WorldKey, CachedWorld>> {
    static WORLDS: OnceLock<Mutex<HashMap<WorldKey, CachedWorld>>> = OnceLock::new();
    WORLDS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lookup_world(key: &WorldKey) -> Option<Arc<WorldToken>> {
    let mut worlds = isolated_worlds().lock().ok()?;
    let entry = worlds.get_mut(key)?;
    if entry.connection.strong_count() == 0 {
        worlds.remove(key);
        return None;
    }
    entry.last_used = next_cache_tick();
    Some(entry.token.clone())
}

fn remember_world(key: WorldKey, token: Arc<WorldToken>, connection: Weak<dyn CdpConnection>) {
    let Ok(mut worlds) = isolated_worlds().lock() else {
        return;
    };
    let limit = isolated_world_cache_limit();
    if limit > 0 && worlds.len() >= limit {
        worlds.retain(|_, entry| entry.connection.strong_count() > 0);
        while worlds.len() >= limit {
            let Some(oldest) = worlds
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            worlds.remove(&oldest);
        }
    }
    worlds.insert(
        key,
        CachedWorld {
            connection,
            token,
            last_used: next_cache_tick(),
        },
    );
}

/// Drops cached worlds and top-frame ids for a forgotten session. Called from
/// `BrowserSession::forget_session` so closed sessions do not linger until the cap evicts them.
pub(crate) fn forget_session_cache(session: &SessionId) {
    if let Ok(mut worlds) = isolated_worlds().lock() {
        worlds.retain(|key, _| key.session.as_ref() != Some(session));
    }
    if let Ok(mut frames) = top_frames().lock() {
        frames.remove(session);
    }
}

/// Cached isolated-world and top-frame entry counts (for lifecycle tests and memory gauges).
#[doc(hidden)]
#[must_use]
pub fn cache_entry_counts() -> (usize, usize) {
    let worlds = isolated_worlds()
        .lock()
        .map_or(0, |worlds| worlds.len());
    let frames = top_frames().lock().map_or(0, |frames| frames.len());
    (worlds, frames)
}

fn forget_world(key: &WorldKey, token: &WorldToken) {
    let Ok(mut worlds) = isolated_worlds().lock() else {
        return;
    };
    if worlds.get(key).is_some_and(|entry| {
        entry.token.context_id == token.context_id && entry.token.key == token.key
    }) {
        worlds.remove(key);
    }
}

fn json_literal(value: &str) -> Result<String, CoreError> {
    serde_json::to_string(value).map_err(|error| CoreError::Message(error.to_string()))
}

fn token_guard_prefix(token: &WorldToken, install: bool) -> Result<String, CoreError> {
    let key = json_literal(&token.key)?;
    let value = json_literal(&token.value)?;
    // Throwing a string literal needs no page-reachable globals even if a stale context id
    // happens to point at the page's main world, and keeps the marker in the exception value.
    let marker = json_literal(&format!("{WORLD_MISMATCH}:{}", token.marker))?;
    let on_missing = if install {
        format!("if(t!==undefined)throw {marker};Object.defineProperty(g,{key},{{value:{value}}});")
    } else {
        format!("throw {marker};")
    };
    Ok(format!(
        "const g=globalThis,t=g[{key}];if(t!=={value}){{{on_missing}}}"
    ))
}

/// Wraps an isolated expression so a cached context first proves it holds this world's token.
/// `(0, eval)` keeps `Runtime.evaluate`'s global-script semantics (directives, statements,
/// completion value, global declarations) while running only after the token check; `install` is
/// true only on a context Chromium just created for this frame.
fn world_guard_expression(
    expression: &str,
    token: &WorldToken,
    install: bool,
) -> Result<String, CoreError> {
    let check = token_guard_prefix(token, install)?;
    let expression = json_literal(expression)?;
    Ok(format!("(()=>{{{check}return (0,eval)({expression});}})()"))
}

/// Wraps `function` with the world-token check and the other-document guard. The token check runs
/// before touching the node or running page-facing code, so a context that now names another
/// world returns [`WORLD_MISMATCH`] instead of executing there. The trailing newline keeps a line
/// comment at the end of `function` from swallowing the call.
fn world_guard_call(
    function: &str,
    token: &WorldToken,
    install: bool,
) -> Result<String, CoreError> {
    let check = token_guard_prefix(token, install)?;
    Ok(format!(
        "function(...args){{{check}if((this.ownerDocument||this)!==document)return {{{OTHER_DOCUMENT}:true}};return (\n{function}\n).apply(this,args);}}"
    ))
}

fn is_world_mismatch_error(error: &CoreError, token: &WorldToken) -> bool {
    matches!(
        error,
        CoreError::PageScript(message)
            if message
                .strip_prefix(WORLD_MISMATCH)
                .and_then(|rest| rest.strip_prefix(':'))
                == Some(token.marker.as_str())
    )
}

fn is_other_document(remote: &RemoteValue) -> bool {
    remote
        .value
        .as_ref()
        .and_then(|value| value.get(OTHER_DOCUMENT))
        .is_some()
}

/// Chromium answered but would not do it (no such frame, a frame mid-navigation, a node outside
/// the world's reach). Transport loss and target admission errors are not refusals: the page
/// world would fail the same way, so they surface instead.
fn is_protocol_refusal(error: &CoreError) -> bool {
    matches!(error, CoreError::Cdp(CdpError::Protocol { .. }))
}

/// Whether `error` is Chromium saying that the execution context a call named is gone, because
/// its document navigated away or was replaced. Context ids are never reused, so the old id can
/// only fail again. A caller that owns a world recreates it before it retries, and retries only calls
/// that are safe to repeat, because "Execution context was destroyed" can arrive after the
/// script began. [`PageJs`] does both.
#[must_use]
pub fn is_stale_context(error: &CoreError) -> bool {
    match error {
        CoreError::Cdp(CdpError::Protocol { message, .. }) => {
            message.contains("Cannot find context with specified id")
                || message.contains("does not belong to the document")
                || message.contains("Execution context was destroyed")
        }
        _ => false,
    }
}

fn element_not_found() -> CoreError {
    CoreError::Message("Element not found in DOM. Take a new snapshot.".to_string())
}

fn decode<T: DeserializeOwned>(value: Option<Value>) -> Result<T, CoreError> {
    serde_json::from_value(value.unwrap_or(Value::Null)).map_err(|error| {
        CoreError::Message(format!("page script returned an unexpected value: {error}"))
    })
}

struct TopFrameEntry {
    frame: FrameId,
    last_used: u64,
}

fn top_frames() -> &'static Mutex<HashMap<SessionId, TopFrameEntry>> {
    static TOP_FRAMES: OnceLock<Mutex<HashMap<SessionId, TopFrameEntry>>> = OnceLock::new();
    TOP_FRAMES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_top_frame(session: &SessionId) -> Option<FrameId> {
    let mut frames = top_frames().lock().ok()?;
    let entry = frames.get_mut(session)?;
    entry.last_used = next_cache_tick();
    Some(entry.frame.clone())
}

fn remember_top_frame(session: &SessionId, frame: &FrameId) {
    if let Ok(mut frames) = top_frames().lock() {
        let limit = top_frame_cache_limit();
        if limit > 0 && frames.len() >= limit {
            while frames.len() >= limit {
                let Some(oldest) = frames
                    .iter()
                    .min_by_key(|(_, entry)| entry.last_used)
                    .map(|(key, _)| key.clone())
                else {
                    break;
                };
                frames.remove(&oldest);
            }
        }
        frames.insert(
            session.clone(),
            TopFrameEntry {
                frame: frame.clone(),
                last_used: next_cache_tick(),
            },
        );
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reply {
    result: Option<RemoteValue>,
    exception_details: Option<ExceptionDetails>,
}

impl Reply {
    fn into_result(self) -> Result<RemoteValue, CoreError> {
        if let Some(details) = self.exception_details {
            let message = details
                .exception
                .and_then(|exception| {
                    exception.description.or_else(|| {
                        exception
                            .value
                            .and_then(|value| value.as_str().map(str::to_owned))
                    })
                })
                .unwrap_or(details.text);
            return Err(CoreError::PageScript(message));
        }
        Ok(self.result.unwrap_or_default())
    }
}

#[derive(Deserialize)]
struct ExceptionDetails {
    #[serde(default)]
    text: String,
    exception: Option<ExceptionObject>,
}

#[derive(Deserialize)]
struct ExceptionObject {
    description: Option<String>,
    value: Option<Value>,
}

#[derive(Deserialize)]
struct Resolved {
    object: Option<ResolvedObject>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolvedObject {
    object_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreatedWorld {
    execution_context_id: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrameTree {
    frame_tree: FrameTreeNode,
}

#[derive(Deserialize)]
struct FrameTreeNode {
    frame: FrameInfo,
}

#[derive(Deserialize)]
struct FrameInfo {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrameOwner {
    backend_node_id: i64,
}

#[derive(Deserialize)]
struct Described {
    node: DescribedNode,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DescribedNode {
    content_document: Option<DescribedDocument>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DescribedDocument {
    backend_node_id: Option<i64>,
}

#[cfg(test)]
mod tests;
