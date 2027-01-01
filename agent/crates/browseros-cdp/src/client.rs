use crate::discovery::discover_websocket_url;
use crate::inbound::{self, Envelope, Inbound, Unreadable};
use crate::limits::CdpLimits;
use crate::raw_reply::UNREADABLE_REPLY;
use crate::targeted::{TargetedReceiver, TargetedStats, event_bytes};
use crate::{CdpError, CdpEvent, ConnectionLoss, EventStream, RawReply, SessionId, TargetedEvents};
use futures_util::future::BoxFuture;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use serde_json::{Value, json};
use socket2::SockRef;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, Notify, broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::error::CapacityError;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Message, Utf8Bytes};
use tokio_tungstenite::{WebSocketStream, client_async_with_config};
use tracing::{debug, info, warn};
use url::{Host, Url};

type WsStream = WebSocketStream<TcpStream>;
type WsSink = SplitSink<WsStream, Message>;
type WsReader = SplitStream<WsStream>;
type PendingSender = oneshot::Sender<Result<RawReply, CdpError>>;

/// A request waiting for its reply, with the flattened session it was sent on. Chromium never
/// answers a command whose session detached before it replied, so the reader fails those
/// requests itself when the session's `Target.detachedFromTarget` arrives (see
/// [`reject_detached`]).
struct Pending {
    /// The command method, so a typed `TooLarge` refusal names the request it cut off.
    method: String,
    session: Option<SessionId>,
    reply: PendingSender,
}

/// Snapshot of a CDP client's protocol bounds and counters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CdpStats {
    pub pending: usize,
    pub pending_limit: usize,
    pub pending_rejected_total: u64,
    pub broadcast_retained_events: usize,
    pub broadcast_retained_bytes: usize,
    pub broadcast_capacity: usize,
    pub broadcast_bytes_limit: usize,
    pub broadcast_suppressed_total: u64,
    pub broadcast_suppressed_bytes_total: u64,
    pub max_control_frame_bytes: usize,
    pub max_reply_message_bytes: usize,
    pub frames_rejected_total: u64,
    pub messages_received_total: u64,
    pub replies_received_bytes_total: u64,
    pub replies_received_max_bytes: u64,
    pub events_received_bytes_total: u64,
    pub events_received_max_bytes: u64,
    pub targeted: TargetedStats,
}

/// One published socket's outbound frame queue. Dispatch validates epoch and connection under
/// the publication lock, then queues on this sender; a dedicated writer task owns the socket
/// and serializes writes without making every command wait on the previous command's write.
struct Sink {
    frames: mpsc::Sender<Message>,
}

/// Frames queued for one socket before dispatch backpressures on the queue. The writer drains
/// them in order; dispatching never waits for another command's socket write.
const WRITE_QUEUE: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectPolicy {
    Exit(i32),
    KeepTrying,
}

#[derive(Debug, Clone)]
pub struct ConnectOptions {
    pub port: u16,
    pub host: Option<String>,
    pub connect_timeout: Duration,
    pub connect_retry_delay: Duration,
    pub reconnect_delay: Duration,
    pub keepalive_interval: Duration,
    pub keepalive_timeout: Duration,
    /// How often the link supervisor re-reads whether the socket should be up.
    /// Bounds how long a lost wake-up can delay recovery.
    pub link_check_interval: Duration,
    pub request_timeout: Duration,
    pub connect_max_retries: usize,
    pub reconnect_max_retries: usize,
    pub reconnect_policy: ReconnectPolicy,
}

impl ConnectOptions {
    #[must_use]
    pub fn new(port: u16) -> Self {
        Self {
            port,
            ..Self::default()
        }
    }
}

impl Default for ConnectOptions {
    fn default() -> Self {
        Self {
            port: 9000,
            host: None,
            connect_timeout: Duration::from_secs(10),
            connect_retry_delay: Duration::from_secs(1),
            reconnect_delay: Duration::from_secs(5),
            keepalive_interval: Duration::from_secs(30),
            keepalive_timeout: Duration::from_secs(10),
            link_check_interval: Duration::from_secs(1),
            request_timeout: Duration::from_secs(60),
            connect_max_retries: 3,
            reconnect_max_retries: 3,
            reconnect_policy: ReconnectPolicy::Exit(1),
        }
    }
}

#[derive(Clone)]
pub struct CdpClient {
    inner: Arc<Inner>,
}

struct Inner {
    opts: ConnectOptions,
    /// Frame, reply, broadcast, targeted-channel and pending-request bounds for this connection.
    limits: CdpLimits,
    next_id: AtomicU64,
    /// Never held across an await: insertion and removal are synchronous map operations, so
    /// the reader loop and concurrent senders do not queue on a timer-driven lock.
    pending: std::sync::Mutex<HashMap<u64, Pending>>,
    /// Serializes socket publication with dispatch. An epoch-bound request must
    /// validate under this guard so reused browser IDs cannot reach a replacement.
    sink: Mutex<Option<Sink>>,
    /// Every event no targeted subscriber took, for [`CdpClient::events`] and the
    /// [`EventStream`]s. A broadcast receiver clones what it carries, and cloning a `CdpEvent`
    /// copies its whole params tree, a megabyte for a large console message, once per
    /// receiver. Behind the `Arc` each receiver gets a pointer to the one event instead: a
    /// reader checks the method through it and copies only an event it keeps.
    events_tx: broadcast::Sender<Arc<CdpEvent>>,
    /// How many events the reader has put on `events_tx`, ever. The reader handles one message
    /// at a time, so once a command's reply arrived, every event that came before it is
    /// counted: a consumer that numbers what its receiver took can tell when it has seen them.
    /// A std mutex, held only for the count and the non-blocking send together, so
    /// [`CdpClient::events_counted`] subscribes between two broadcasts, never during one.
    events_broadcast: std::sync::Mutex<u64>,
    /// Approximate bytes currently retained in the broadcast ring, its capacity mirror, and
    /// suppression totals for events that did not fit the byte budget.
    broadcast: std::sync::Mutex<BroadcastState>,
    /// The methods consumers took with [`CdpClient::events_targeted`]. The reader offers every
    /// event here first, and broadcasts only what no subscriber took. Kept across reconnects,
    /// so a subscription outlives the socket it started on.
    targeted: TargetedEvents,
    pending_rejected: AtomicU64,
    frames_rejected: AtomicU64,
    messages_received: AtomicU64,
    replies_received_bytes: AtomicU64,
    replies_received_max: AtomicU64,
    events_received_bytes: AtomicU64,
    events_received_max: AtomicU64,
    connected: AtomicBool,
    disconnecting: AtomicBool,
    epoch: AtomicU64,
    /// When the link went down, so an outage can be reported and logged. `None`
    /// while the link is up. Never held across an await.
    down_since: std::sync::Mutex<Option<Instant>>,
    /// Why the link went down most recently. Kept after the link is restored, so a caller that
    /// got [`CdpError::ConnectionLost`] can still learn why. Never held across an await.
    last_loss: std::sync::Mutex<Option<ConnectionLoss>>,
    /// Prompts the link supervisor to look again. Losing a wake-up only costs
    /// `link_check_interval`, because the supervisor also re-reads on a timer.
    link_wake: Notify,
    last_host: Mutex<Option<String>>,
    reader_task: Mutex<Option<JoinHandle<()>>>,
    writer_task: Mutex<Option<JoinHandle<()>>>,
    keepalive_task: Mutex<Option<JoinHandle<()>>>,
    link_task: Mutex<Option<JoinHandle<()>>>,
}

/// Only passive root attaches outlive the configured request timeout. Their
/// reply identifies a browser resource the observer must eventually release.
enum ReplyDeadline {
    Request,
    Disconnect,
}

#[derive(Debug, Default)]
struct BroadcastState {
    /// Approximate bytes of each event currently in the broadcast ring, oldest first. Mirrors
    /// the ring's overwrite order so a new event's retention can be measured before sending.
    ring: VecDeque<usize>,
    retained_bytes: usize,
    suppressed_total: u64,
    suppressed_bytes_total: u64,
}

impl CdpClient {
    /// Connects with the protocol bounds from [`CdpLimits::from_env`]. [`ConnectOptions`] stays
    /// byte-for-byte source-compatible with struct literals that list only its original fields;
    /// callers that need explicit per-connection limits use [`Self::connect_with_limits`].
    pub async fn connect(opts: ConnectOptions) -> Result<Self, CdpError> {
        Self::connect_with_limits(opts, CdpLimits::from_env()).await
    }

    /// Connects with explicit [`CdpLimits`] instead of reading the `NEO_CDP_*` environment.
    pub async fn connect_with_limits(
        opts: ConnectOptions,
        limits: CdpLimits,
    ) -> Result<Self, CdpError> {
        let capacity = limits.broadcast_capacity();
        let targeted = TargetedEvents::new(limits.clone());
        let (events_tx, _) = broadcast::channel(capacity);
        let inner = Arc::new(Inner {
            opts,
            limits,
            next_id: AtomicU64::new(1),
            pending: std::sync::Mutex::new(HashMap::new()),
            sink: Mutex::new(None),
            events_tx,
            events_broadcast: std::sync::Mutex::new(0),
            broadcast: std::sync::Mutex::new(BroadcastState::default()),
            targeted,
            pending_rejected: AtomicU64::new(0),
            frames_rejected: AtomicU64::new(0),
            messages_received: AtomicU64::new(0),
            replies_received_bytes: AtomicU64::new(0),
            replies_received_max: AtomicU64::new(0),
            events_received_bytes: AtomicU64::new(0),
            events_received_max: AtomicU64::new(0),
            connected: AtomicBool::new(false),
            disconnecting: AtomicBool::new(false),
            epoch: AtomicU64::new(0),
            down_since: std::sync::Mutex::new(None),
            last_loss: std::sync::Mutex::new(None),
            link_wake: Notify::new(),
            last_host: Mutex::new(None),
            reader_task: Mutex::new(None),
            writer_task: Mutex::new(None),
            keepalive_task: Mutex::new(None),
            link_task: Mutex::new(None),
        });

        open_socket(inner.clone()).await?;
        start_keepalive(inner.clone()).await;
        start_link_supervisor(inner.clone()).await;
        Ok(Self { inner })
    }

    pub async fn disconnect(&self) {
        self.inner.disconnecting.store(true, Ordering::SeqCst);
        self.inner.connected.store(false, Ordering::SeqCst);

        if let Some(sink) = self.inner.sink.lock().await.take() {
            let _ = sink
                .frames
                .send(Message::Close(Some(CloseFrame {
                    code:
                        tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Normal,
                    reason: "disconnect".into(),
                })))
                .await;
            drop(sink);
        }
        if let Some(mut handle) = self.inner.writer_task.lock().await.take() {
            let _ = timeout(Duration::from_secs(1), &mut handle).await;
            handle.abort();
        }

        if let Some(handle) = self.inner.reader_task.lock().await.take() {
            handle.abort();
        }
        if let Some(handle) = self.inner.keepalive_task.lock().await.take() {
            handle.abort();
        }
        // The supervisor is asked to stop rather than aborted. Aborting it can land
        // between a reopen installing its sink and registering its reader, which
        // leaves a live socket and reader behind with the client marked connected,
        // and skips the teardown below. It exits cooperatively instead, closing any
        // socket it opened, so teardown finishes a moment after this returns.
        self.inner.link_wake.notify_one();
        reject_all_pending(&self.inner, CdpError::NotConnected).await;
    }

    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.inner.connected.load(Ordering::SeqCst)
    }

    /// Identifies this client's WebSocket incarnation. Each successfully installed socket
    /// advances it so consumers can invalidate and reseed connection-scoped state.
    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.inner.epoch.load(Ordering::SeqCst)
    }

    /// Why the link went down most recently, or `None` if it never has. A request the loss cut
    /// off fails with [`CdpError::ConnectionLost`]; its cause is recorded here first, and stays
    /// until the next loss replaces it, after the link is restored too.
    #[must_use]
    pub fn last_connection_loss(&self) -> Option<ConnectionLoss> {
        self.inner
            .last_loss
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// How long the link has been down, or `None` while it is up.
    #[must_use]
    pub fn down_for(&self) -> Option<Duration> {
        self.inner
            .down_since
            .lock()
            .ok()
            .and_then(|since| since.map(|at| at.elapsed()))
    }

    /// Sends one command and returns its result as a `Value`, decoded in the caller's task from
    /// the text the reader loop kept ([`RawReply`]).
    pub async fn send(
        &self,
        method: &str,
        params: Value,
        session: Option<&SessionId>,
    ) -> Result<Value, CdpError> {
        self.send_with_epoch(None, method, params, session, ReplyDeadline::Request)
            .await?
            .decode()
    }

    /// Sends only on the socket incarnation used to resolve the caller's IDs.
    /// Validation happens at dispatch, after lock waits; an epoch change rejects
    /// the request before writing and never retries it on the replacement socket.
    pub async fn send_at_epoch(
        &self,
        expected_epoch: u64,
        method: &str,
        params: Value,
        session: Option<&SessionId>,
    ) -> Result<Value, CdpError> {
        self.send_with_epoch(
            Some(expected_epoch),
            method,
            params,
            session,
            ReplyDeadline::Request,
        )
        .await?
        .decode()
    }

    /// Sends one command and returns its result as the text the browser wrote, for a caller
    /// that decodes it into its own type ([`RawReply::decode`]). A large result is then never
    /// built as a `Value`, and its decode runs in the caller's task, not on the reader loop that
    /// every other reply and event on the connection waits for.
    pub async fn send_raw(
        &self,
        method: &str,
        params: Value,
        session: Option<&SessionId>,
    ) -> Result<RawReply, CdpError> {
        self.send_with_epoch(None, method, params, session, ReplyDeadline::Request)
            .await
    }

    /// [`Self::send_raw`] on the socket incarnation `expected_epoch`, as [`Self::send_at_epoch`].
    pub async fn send_raw_at_epoch(
        &self,
        expected_epoch: u64,
        method: &str,
        params: Value,
        session: Option<&SessionId>,
    ) -> Result<RawReply, CdpError> {
        self.send_with_epoch(
            Some(expected_epoch),
            method,
            params,
            session,
            ReplyDeadline::Request,
        )
        .await
    }

    /// Attach once per target on a background task. The caller must keep
    /// polling until the session can be detached or its socket is gone.
    pub async fn attach_observer_at_epoch(
        &self,
        expected_epoch: u64,
        target: &str,
    ) -> Result<Value, CdpError> {
        self.send_with_epoch(
            Some(expected_epoch),
            "Target.attachToTarget",
            json!({"targetId": target, "flatten": true}),
            None,
            ReplyDeadline::Disconnect,
        )
        .await?
        .decode()
    }

    async fn send_with_epoch(
        &self,
        expected_epoch: Option<u64>,
        method: &str,
        params: Value,
        session: Option<&SessionId>,
        deadline: ReplyDeadline,
    ) -> Result<RawReply, CdpError> {
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let mut frame = String::with_capacity(96 + method.len());
        write_frame_head(&mut frame, id, method);
        serde_json::to_writer(FrameWriter(&mut frame), &params)?;
        finish_frame(&mut frame, session);
        self.send_frame(
            expected_epoch,
            id,
            method,
            session,
            Message::Text(frame.into()),
            deadline,
        )
        .await
    }

    /// Sends one command and decodes its result straight into `R`, in the caller's task.
    pub async fn send_typed<P, R>(
        &self,
        method: &str,
        params: P,
        session: Option<&SessionId>,
    ) -> Result<R, CdpError>
    where
        P: Serialize,
        R: DeserializeOwned,
    {
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let mut frame = String::with_capacity(96 + method.len());
        write_frame_head(&mut frame, id, method);
        serde_json::to_writer(FrameWriter(&mut frame), &params)?;
        finish_frame(&mut frame, session);
        self.send_frame(
            None,
            id,
            method,
            session,
            Message::Text(frame.into()),
            ReplyDeadline::Request,
        )
        .await?
        .decode()
    }

    /// Sends parameters already encoded as JSON, and returns the result as the browser's text,
    /// with only lone UTF-16 halves repaired ([`RawReply::into_json`]). The text is not parsed, so
    /// a result serde cannot read (nesting past its limit) fails the caller's own parse.
    pub async fn send_raw_json(
        &self,
        method: &str,
        params_json: &str,
        session: Option<&SessionId>,
    ) -> Result<String, CdpError> {
        self.send_raw_json_with_epoch(None, method, params_json, session)
            .await
    }

    /// Like [`Self::send_at_epoch`], retaining the caller's serialized parameters
    /// in the outgoing frame. Stale root and session requests are both rejected
    /// before any bytes are written to a replacement socket.
    pub async fn send_raw_json_at_epoch(
        &self,
        expected_epoch: u64,
        method: &str,
        params_json: &str,
        session: Option<&SessionId>,
    ) -> Result<String, CdpError> {
        self.send_raw_json_with_epoch(Some(expected_epoch), method, params_json, session)
            .await
    }

    async fn send_raw_json_with_epoch(
        &self,
        expected_epoch: Option<u64>,
        method: &str,
        params_json: &str,
        session: Option<&SessionId>,
    ) -> Result<String, CdpError> {
        // Check the caller's JSON without building a `Value` tree for it: the text goes into
        // the frame untouched, so only well-formedness is needed before writing.
        let _validated: IgnoredAny = serde_json::from_str(params_json)?;
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let mut frame = String::with_capacity(
            96 + method.len() + params_json.len() + session.map_or(0, |id| id.as_str().len()),
        );
        write_frame_head(&mut frame, id, method);
        frame.push_str(params_json);
        finish_frame(&mut frame, session);
        let response = self
            .send_frame(
                expected_epoch,
                id,
                method,
                session,
                Message::Text(frame.into()),
                ReplyDeadline::Request,
            )
            .await?;
        Ok(response.into_json())
    }

    /// Every event no targeted subscriber took, shared with every other receiver. Check
    /// `method` through the `Arc` and read params by reference; `Arc::unwrap_or_clone` takes an
    /// owned event, copying it only while another receiver still holds it.
    pub fn events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
        self.inner.events_tx.subscribe()
    }

    /// How many events [`Self::events`] has carried since the client started, across
    /// reconnects. Read after a reply, it covers every event that arrived before that reply.
    pub fn events_broadcast(&self) -> u64 {
        *self
            .inner
            .events_broadcast
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A receiver of [`Self::events`] and the count of events broadcast before it subscribed,
    /// which it will never receive. Taken under the broadcast's lock, so an event is either in
    /// the count or in the receiver, never both and never neither.
    pub fn events_counted(&self) -> (broadcast::Receiver<Arc<CdpEvent>>, u64) {
        let count = self
            .inner
            .events_broadcast
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (self.inner.events_tx.subscribe(), *count)
    }

    pub fn on_event(&self, method: &str) -> EventStream {
        EventStream::new(method, self.inner.events_tx.subscribe())
    }

    /// Subscribes to one event method on a dedicated, unbounded channel, for events too large
    /// and frequent for the 4096-slot broadcast ring (`Page.screencastFrame`) or too important
    /// to lose when a reader falls behind it (`Runtime.bindingCalled`).
    ///
    /// Every subscriber of a method gets each of its events: two journals read the same binding
    /// calls (see [`TargetedEvents`]). While any receiver of the method is live, the broadcast
    /// does not carry it, so another reader of the method must subscribe here as well. Once
    /// every receiver is dropped, the broadcast carries the method again.
    #[must_use]
    pub fn events_targeted(&self, method: &str) -> mpsc::UnboundedReceiver<CdpEvent> {
        self.inner.targeted.subscribe(method)
    }

    /// [`Self::events_targeted`], with the count of `method`'s events subscribers took before
    /// it, which it will never receive ([`TargetedEvents::subscribe_counted`]).
    #[must_use]
    pub fn events_targeted_counted(
        &self,
        method: &str,
    ) -> (mpsc::UnboundedReceiver<CdpEvent>, u64) {
        self.inner.targeted.subscribe_counted(method)
    }

    /// How many of `method`'s events the targeted subscribers took. The reader routes each
    /// message before it reads the next, so read after a reply it covers every such event that
    /// arrived before that reply ([`TargetedEvents::delivered`]).
    #[must_use]
    pub fn events_targeted_delivered(&self, method: &str) -> u64 {
        self.inner.targeted.delivered(method)
    }

    /// A bounded targeted subscriber for `method`. When the configured queue event/byte budget
    /// is exceeded the subscriber closes with a typed [`crate::TargetedRecvError::Lagged`]
    /// instead of growing, so the reader loop never blocks. When
    /// `NEO_CDP_TARGETED_BOUNDED=off` this returns the legacy unbounded channel wrapped in
    /// [`TargetedReceiver`].
    #[must_use]
    pub fn events_targeted_bounded(&self, method: &str) -> TargetedReceiver {
        self.inner.targeted.subscribe_bounded(method)
    }

    /// [`Self::events_targeted_bounded`] with the count of `method`'s events subscribers took
    /// before this one, which it will never receive.
    #[must_use]
    pub fn events_targeted_bounded_counted(&self, method: &str) -> (TargetedReceiver, u64) {
        self.inner.targeted.subscribe_bounded_counted(method)
    }

    /// The limits this client was configured with.
    #[must_use]
    pub fn limits(&self) -> &CdpLimits {
        &self.inner.limits
    }

    /// In-flight requests waiting for a reply on the current connection.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.inner
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Requests refused because the pending map was at its configured cap, since start.
    #[must_use]
    pub fn pending_rejected_total(&self) -> u64 {
        self.inner.pending_rejected.load(Ordering::Relaxed)
    }

    /// A snapshot of the targeted router's retained queues and drops.
    #[must_use]
    pub fn targeted_stats(&self) -> TargetedStats {
        self.inner.targeted.stats()
    }

    /// A snapshot of pending, broadcast, message-size and targeted counters.
    #[must_use]
    pub fn stats(&self) -> CdpStats {
        let pending = self.pending_count();
        let broadcast = self
            .inner
            .broadcast
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        CdpStats {
            pending,
            pending_limit: self.inner.limits.max_pending,
            pending_rejected_total: self.inner.pending_rejected.load(Ordering::Relaxed),
            broadcast_retained_events: broadcast.ring.len(),
            broadcast_retained_bytes: broadcast.retained_bytes,
            broadcast_capacity: self.inner.limits.broadcast_capacity(),
            broadcast_bytes_limit: self.inner.limits.broadcast_bytes,
            broadcast_suppressed_total: broadcast.suppressed_total,
            broadcast_suppressed_bytes_total: broadcast.suppressed_bytes_total,
            max_control_frame_bytes: self.inner.limits.max_control_frame_bytes,
            max_reply_message_bytes: self.inner.limits.max_reply_message_bytes,
            frames_rejected_total: self.inner.frames_rejected.load(Ordering::Relaxed),
            messages_received_total: self.inner.messages_received.load(Ordering::Relaxed),
            replies_received_bytes_total: self.inner.replies_received_bytes.load(Ordering::Relaxed),
            replies_received_max_bytes: self.inner.replies_received_max.load(Ordering::Relaxed),
            events_received_bytes_total: self.inner.events_received_bytes.load(Ordering::Relaxed),
            events_received_max_bytes: self.inner.events_received_max.load(Ordering::Relaxed),
            targeted: self.inner.targeted.stats(),
        }
    }

    async fn send_frame(
        &self,
        expected_epoch: Option<u64>,
        id: u64,
        method: &str,
        session: Option<&SessionId>,
        message: Message,
        deadline: ReplyDeadline,
    ) -> Result<RawReply, CdpError> {
        let control_limit = self.inner.limits.max_control_frame_bytes;
        if control_limit > 0 {
            let bytes = message_bytes(&message);
            if bytes > control_limit {
                self.inner.frames_rejected.fetch_add(1, Ordering::Relaxed);
                return Err(CdpError::TooLarge {
                    method: method.to_string(),
                    bytes,
                    limit: control_limit,
                });
            }
        }
        let (reply, rx) = oneshot::channel();
        let pending = Pending {
            method: method.to_string(),
            session: session.cloned(),
            reply,
        };
        {
            let mut map = self
                .inner
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let limit = self.inner.limits.max_pending;
            if limit > 0 && map.len() >= limit {
                self.inner.pending_rejected.fetch_add(1, Ordering::Relaxed);
                return Err(CdpError::TooManyPending);
            }
            map.insert(id, pending);
        }
        let _slot = PendingSlot {
            inner: Arc::clone(&self.inner),
            id,
        };

        let send_result = {
            let guard = self.inner.sink.lock().await;
            // Admission before either lock wait cannot bind a request to a socket.
            // Publication takes this same guard and publishes a new queue; cloning the
            // queue while holding it binds this frame to the socket it was admitted on, and
            // the writer task serializes actual socket writes off the dispatch path.
            let actual_epoch = self.epoch();
            if let Some(expected) = expected_epoch
                && expected != actual_epoch
            {
                Err(CdpError::ConnectionEpochChanged {
                    expected,
                    actual: actual_epoch,
                })
            } else if !self.is_connected() {
                Err(CdpError::NotConnected)
            } else {
                match guard.as_ref() {
                    Some(sink) => Ok(sink.frames.clone()),
                    None => Err(CdpError::NotConnected),
                }
            }
        };
        match send_result {
            Ok(frames) => frames
                .send(message)
                .await
                .map_err(|_| CdpError::ConnectionLost)?,
            Err(error) => return Err(error),
        };
        if let ReplyDeadline::Disconnect = deadline {
            return rx.await.unwrap_or(Err(CdpError::ConnectionLost));
        }
        match timeout(self.inner.opts.request_timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_closed)) => Err(CdpError::ConnectionLost),
            Err(_elapsed) => Err(CdpError::Timeout {
                method: method.to_string(),
            }),
        }
    }
}

/// Frees a request's reply slot however its send ends: on a failed write, on the client's own
/// timeout, and when the caller drops the future. Callers drop sends routinely (a run that
/// times out, an evaluation that gives up on its promise, input raced against a dialog), and a
/// request the browser never answers would otherwise hold its slot until the connection
/// closes. After a reply the reader has already taken the slot, so removal is a no-op.
struct PendingSlot {
    inner: Arc<Inner>,
    id: u64,
}

impl Drop for PendingSlot {
    fn drop(&mut self) {
        let id = self.id;
        // The map is never held across an await, so removal is always immediate here; a
        // blocking standard lock guarantees an abandoned send frees its slot on every thread.
        self.inner
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id);
    }
}

fn open_socket(inner: Arc<Inner>) -> BoxFuture<'static, Result<(), CdpError>> {
    Box::pin(async move {
        let last_host = inner.last_host.lock().await.clone();
        let (url, host) = discover_websocket_url(&inner.opts, last_host).await?;
        let ws = connect_websocket(&url, inner.opts.connect_timeout, &inner.limits).await?;
        *inner.last_host.lock().await = Some(host);

        if let Some(handle) = inner.reader_task.lock().await.take() {
            handle.abort();
        }
        if let Some(handle) = inner.writer_task.lock().await.take() {
            handle.abort();
        }

        let (sink, reader) = ws.split();
        let (frames, pending_frames) = mpsc::channel::<Message>(WRITE_QUEUE);
        let epoch = {
            let mut guard = inner.sink.lock().await;
            // Publishing the queue separately would let a stale request validate the
            // old epoch and enqueue on the new socket. Dispatch observes all three
            // values under this guard, even if it queued before the reconnect.
            *guard = Some(Sink { frames });
            let epoch = inner.epoch.fetch_add(1, Ordering::SeqCst) + 1;
            inner.connected.store(true, Ordering::SeqCst);
            epoch
        };
        let writer = tokio::spawn(writer_loop(inner.clone(), sink, pending_frames, epoch));
        *inner.writer_task.lock().await = Some(writer);
        // Logged at info, and with the outage, because "did it come back" is the
        // only question a disconnect report actually asks.
        let outage = inner
            .down_since
            .lock()
            .ok()
            .and_then(|mut since| since.take())
            .map(|at| at.elapsed());
        match outage {
            Some(outage) => info!(
                epoch,
                down_ms = outage.as_millis(),
                "CDP link restored after outage"
            ),
            None => info!(epoch, "CDP link established"),
        }

        let reader_inner = inner.clone();
        let handle = tokio::spawn(async move {
            reader_loop(reader_inner, reader).await;
        });
        *inner.reader_task.lock().await = Some(handle);
        Ok(())
    })
}

/// The host to open the WebSocket's TCP connection to. `Url::host_str` keeps an IPv6
/// literal's brackets (`[::1]`), which address resolution refuses, so an IPv6 host is taken
/// bare from the typed host. The URL itself keeps the brackets for the handshake.
fn tcp_host(url: &Url) -> Result<String, CdpError> {
    match url.host() {
        Some(Host::Ipv6(ip)) => Ok(ip.to_string()),
        Some(host) => Ok(host.to_string()),
        None => Err(CdpError::Transport(
            "websocket URL missing host".to_string(),
        )),
    }
}

async fn connect_websocket(
    url: &Url,
    connect_timeout: Duration,
    limits: &CdpLimits,
) -> Result<WsStream, CdpError> {
    if url.scheme() != "ws" {
        return Err(CdpError::Transport(format!(
            "unsupported CDP websocket scheme {}",
            url.scheme()
        )));
    }
    let host = tcp_host(url)?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| CdpError::Transport("websocket URL missing port".to_string()))?;
    let stream = timeout(connect_timeout, TcpStream::connect((host.as_str(), port)))
        .await
        .map_err(|_| CdpError::Transport(format!("timed out connecting websocket {url}")))?
        .map_err(|err| CdpError::Transport(err.to_string()))?;
    stream
        .set_nodelay(true)
        .map_err(|err| CdpError::Transport(err.to_string()))?;
    let std_stream = stream
        .into_std()
        .map_err(|err| CdpError::Transport(err.to_string()))?;
    SockRef::from(&std_stream)
        .set_keepalive(true)
        .map_err(|err| CdpError::Transport(err.to_string()))?;
    std_stream
        .set_nonblocking(true)
        .map_err(|err| CdpError::Transport(err.to_string()))?;
    let stream =
        TcpStream::from_std(std_stream).map_err(|err| CdpError::Transport(err.to_string()))?;

    let request = url
        .as_str()
        .into_client_request()
        .map_err(|err| CdpError::Transport(err.to_string()))?;
    let mut config = WebSocketConfig::default();
    // Set the ceiling to the largest allowed message (the reply cap) so tungstenite rejects an
    // oversized frame from its header before allocating its payload.
    let ceiling = limits.websocket_message_limit();
    config.max_message_size = ceiling;
    config.max_frame_size = ceiling;
    let (ws, _response) = client_async_with_config(request, stream, Some(config))
        .await
        .map_err(|err| CdpError::Transport(err.to_string()))?;
    Ok(ws)
}

async fn reader_loop(inner: Arc<Inner>, mut reader: WsReader) {
    let mut too_large: Option<CdpError> = None;
    let loss = loop {
        let Some(message) = reader.next().await else {
            break ConnectionLoss::Ended;
        };
        match message {
            Ok(Message::Text(text)) => handle_text_message(&inner, &text).await,
            Ok(Message::Binary(bytes)) => match Utf8Bytes::try_from(bytes) {
                Ok(text) => handle_text_message(&inner, &text).await,
                Err(err) => debug!("ignoring non-utf8 CDP binary frame: {err}"),
            },
            Ok(Message::Close(frame)) => break closed(frame),
            Ok(Message::Ping(_)) | Ok(Message::Pong(_)) | Ok(Message::Frame(_)) => {}
            Err(err) => {
                if let tokio_tungstenite::tungstenite::Error::Capacity(
                    CapacityError::MessageTooLong { size, max_size },
                ) = &err
                {
                    inner.frames_rejected.fetch_add(1, Ordering::Relaxed);
                    too_large = Some(CdpError::TooLarge {
                        method: String::new(),
                        bytes: *size,
                        limit: *max_size,
                    });
                    break ConnectionLoss::MessageTooLarge {
                        bytes: *size,
                        limit: *max_size,
                    };
                }
                break ConnectionLoss::Read(err.to_string());
            }
        }
    };

    if inner.disconnecting.load(Ordering::SeqCst) {
        reject_all_pending(&inner, CdpError::NotConnected).await;
        return;
    }
    // The loss is recorded before pending callers are failed, so a caller that observes the
    // typed refusal can read `last_connection_loss` and see `MessageTooLarge`.
    mark_connection_lost(inner, loss, too_large).await;
}

/// Owns one socket's write half and writes queued frames in dispatch order. Holding the write
/// await here keeps every command's dispatch lock short: concurrent commands queue their
/// frames without waiting for the previous command's socket write to finish.
async fn writer_loop(
    inner: Arc<Inner>,
    mut sink: WsSink,
    mut frames: mpsc::Receiver<Message>,
    epoch: u64,
) {
    while let Some(message) = frames.recv().await {
        if let Err(err) = sink.send(message).await {
            mark_writer_lost(&inner, epoch, err.to_string()).await;
            break;
        }
    }
}

/// A write failed on the socket published at `epoch`. Only that socket's loss is recorded;
/// a writer torn down by a newer reconnect must not disturb the replacement link.
async fn mark_writer_lost(inner: &Arc<Inner>, epoch: u64, error: String) {
    let mut sink = inner.sink.lock().await;
    if inner.epoch.load(Ordering::SeqCst) != epoch || !inner.connected.load(Ordering::SeqCst) {
        return;
    }
    sink.take();
    let loss = ConnectionLoss::Write(error);
    if inner.connected.swap(false, Ordering::SeqCst) {
        warn!(epoch, "CDP link lost: {loss}");
        *inner
            .last_loss
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(loss);
        if let Ok(mut since) = inner.down_since.lock() {
            since.get_or_insert_with(Instant::now);
        }
    }
    drop(sink);
    reject_all_pending(inner, CdpError::ConnectionLost).await;
    inner.link_wake.notify_one();
}

/// The loss a close frame reports. The public type stays free of the WebSocket library's.
fn closed(frame: Option<CloseFrame>) -> ConnectionLoss {
    match frame {
        Some(frame) => ConnectionLoss::Closed {
            code: frame.code.into(),
            reason: frame.reason.to_string(),
        },
        None => ConnectionLoss::Closed {
            code: 1005,
            reason: String::new(),
        },
    }
}

/// Routes one message from the browser: a reply to its pending request, an event to its
/// targeted subscribers or else the broadcast.
///
/// This runs on the reader loop, so every other reply and event on the connection waits while
/// it does. A reply's result is handed over as the browser's text and decoded by its caller
/// ([`RawReply`]); an event's params are parsed here and move into the event whole.
async fn handle_text_message(inner: &Arc<Inner>, text: &Utf8Bytes) {
    let message_bytes = text.len();
    inner.messages_received.fetch_add(1, Ordering::Relaxed);
    let control_limit = inner.limits.max_control_frame_bytes;
    let reply_limit = inner.limits.max_reply_message_bytes;
    let exceeds_control = control_limit > 0 && message_bytes > control_limit;
    let exceeds_reply = reply_limit > 0 && message_bytes > reply_limit;
    if exceeds_control || exceeds_reply {
        // Classify the oversized message from its top-level envelope without parsing its
        // payload: a reply may exceed the control limit up to the reply limit; events and other
        // control messages are refused past the control limit before their payload is built.
        match inbound::envelope(text) {
            Envelope::Reply(id) => {
                if exceeds_reply {
                    reject_oversized_reply(inner, id, message_bytes, reply_limit).await;
                    return;
                }
            }
            Envelope::Event(method) => {
                if exceeds_control {
                    inner.frames_rejected.fetch_add(1, Ordering::Relaxed);
                    warn!(
                        method,
                        bytes = message_bytes,
                        limit = control_limit,
                        "dropped oversized CDP event frame"
                    );
                    return;
                }
            }
            Envelope::Unknown => {
                if exceeds_control {
                    inner.frames_rejected.fetch_add(1, Ordering::Relaxed);
                    warn!(
                        bytes = message_bytes,
                        limit = control_limit,
                        "dropped oversized CDP control frame"
                    );
                    return;
                }
            }
        }
    }
    let event = match inbound::read(text) {
        Ok(Inbound::Reply { id, outcome }) => {
            inner
                .replies_received_bytes
                .fetch_add(message_bytes as u64, Ordering::Relaxed);
            inner
                .replies_received_max
                .fetch_max(message_bytes as u64, Ordering::Relaxed);
            let pending = inner
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id);
            if let Some(pending) = pending {
                let _ = pending.reply.send(outcome);
            }
            return;
        }
        Ok(Inbound::Event(event)) => event,
        Ok(Inbound::Neither) => {
            if exceeds_control {
                inner.frames_rejected.fetch_add(1, Ordering::Relaxed);
            }
            return;
        }
        Err(unreadable) => return fail_unreadable(inner, message_bytes, unreadable).await,
    };
    inner
        .events_received_bytes
        .fetch_add(message_bytes as u64, Ordering::Relaxed);
    inner
        .events_received_max
        .fetch_max(message_bytes as u64, Ordering::Relaxed);
    if event.method == "Target.detachedFromTarget"
        && let Some(detached) = event.params.get("sessionId").and_then(Value::as_str)
    {
        reject_detached(inner, detached).await;
    }
    let bytes = event_bytes(&event);
    let Some(event) = inner.targeted.deliver_sized(event, bytes) else {
        return;
    };
    broadcast_event(inner, event, bytes);
}

/// Routes one event to the shared broadcast ring while respecting its approximate byte budget.
/// An event above the per-event threshold, or one that would push the retained ring past its
/// byte budget, is suppressed with counters instead of evicting another receiver's capacity
/// beyond the ring's natural overwrite order. The broadcast count is incremented for every
/// event admitted to the broadcast under the count's lock so `events_counted` still subscribes
/// between two broadcasts.
fn broadcast_event(inner: &Arc<Inner>, event: CdpEvent, bytes: usize) {
    let limits = &inner.limits;
    let mut count = inner
        .events_broadcast
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut state = inner
        .broadcast
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let capacity = limits.broadcast_capacity();
    let oversized_event =
        limits.max_broadcast_event_bytes > 0 && bytes > limits.max_broadcast_event_bytes;
    let freed = if state.ring.len() >= capacity {
        state.ring.front().copied().unwrap_or(0)
    } else {
        0
    };
    let prospective = state
        .retained_bytes
        .saturating_sub(freed)
        .saturating_add(bytes);
    let over_budget =
        limits.broadcast_bytes > 0 && !oversized_event && prospective > limits.broadcast_bytes;
    if oversized_event || over_budget {
        state.suppressed_total = state.suppressed_total.saturating_add(1);
        state.suppressed_bytes_total = state.suppressed_bytes_total.saturating_add(bytes as u64);
        debug!(
            method = %event.method,
            bytes,
            event_limit = limits.max_broadcast_event_bytes,
            byte_budget = limits.broadcast_bytes,
            "CDP event suppressed by broadcast budget"
        );
        return;
    }
    let sent = inner.events_tx.send(Arc::new(event)).is_ok();
    *count += 1;
    if sent {
        if state.ring.len() >= capacity {
            if let Some(evicted) = state.ring.pop_front() {
                state.retained_bytes = state.retained_bytes.saturating_sub(evicted);
            }
        }
        state.ring.push_back(bytes);
        state.retained_bytes = state.retained_bytes.saturating_add(bytes);
    }
}

async fn reject_oversized_reply(inner: &Arc<Inner>, id: u64, bytes: usize, limit: usize) {
    inner.frames_rejected.fetch_add(1, Ordering::Relaxed);
    let pending = inner
        .pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&id);
    match pending {
        Some(pending) => {
            warn!(
                id,
                method = %pending.method,
                bytes,
                limit,
                "CDP reply exceeded the reply size limit"
            );
            let _ = pending.reply.send(Err(CdpError::TooLarge {
                method: pending.method,
                bytes,
                limit,
            }));
        }
        None => warn!(
            id,
            bytes, limit, "dropped oversized CDP reply with no pending request"
        ),
    }
}

/// Byte length of an outbound WebSocket message, for the control frame cap.
fn message_bytes(message: &Message) -> usize {
    match message {
        Message::Text(text) => text.len(),
        Message::Binary(bytes) => bytes.len(),
        Message::Ping(bytes) | Message::Pong(bytes) => bytes.len(),
        Message::Close(frame) => frame.as_ref().map_or(0, |frame| frame.reason.len() + 2),
        Message::Frame(frame) => frame.payload().len(),
    }
}

/// A message that stays unreadable after [`inbound::read`]'s repair cannot be delivered. Its
/// request fails now, with serde's reason, instead of waiting out its timeout for an answer
/// that already came; an event is dropped with a warning that names its method. Neither logs
/// the text: it is page content, and can be megabytes.
async fn fail_unreadable(inner: &Arc<Inner>, bytes: usize, unreadable: Unreadable<'_>) {
    let Unreadable { error, envelope } = unreadable;
    match envelope {
        Envelope::Reply(id) => {
            warn!(id, bytes, "CDP reply could not be read: {error}");
            let pending = inner
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id);
            if let Some(pending) = pending {
                let _ = pending.reply.send(Err(CdpError::Protocol {
                    code: UNREADABLE_REPLY,
                    message: format!("the browser's reply could not be read: {error}"),
                }));
            }
        }
        Envelope::Event(method) => {
            warn!(
                method,
                bytes, "dropped a CDP event that could not be read: {error}"
            );
        }
        Envelope::Unknown => {
            warn!(
                bytes,
                "dropped a CDP message that could not be read: {error}"
            );
        }
    }
}

async fn start_keepalive(inner: Arc<Inner>) {
    let mut guard = inner.keepalive_task.lock().await;
    if guard.is_some() {
        return;
    }
    let task_inner = inner.clone();
    let handle = tokio::spawn(async move {
        loop {
            sleep(task_inner.opts.keepalive_interval).await;
            if task_inner.disconnecting.load(Ordering::SeqCst) {
                break;
            }
            if !task_inner.connected.load(Ordering::SeqCst) {
                continue;
            }
            let client = CdpClient {
                inner: task_inner.clone(),
            };
            let keepalive = async {
                client.send("Browser.getVersion", json!({}), None).await?;
                let frames = {
                    let guard = task_inner.sink.lock().await;
                    guard
                        .as_ref()
                        .map(|sink| sink.frames.clone())
                        .ok_or(CdpError::NotConnected)?
                };
                frames
                    .send(Message::Ping(Vec::new().into()))
                    .await
                    .map_err(|_| CdpError::ConnectionLost)
            };
            if timeout(task_inner.opts.keepalive_timeout, keepalive)
                .await
                .is_err()
            {
                mark_connection_lost(task_inner.clone(), ConnectionLoss::KeepaliveTimeout, None)
                    .await;
            }
        }
    });
    *guard = Some(handle);
}

/// Records that the link is down and why, and asks the supervisor to look.
///
/// It deliberately decides nothing else. The previous version armed the repair
/// here, guarded by a flag that meant both "a repair loop is running" and "a
/// further attempt is guaranteed". Those come apart when a freshly opened socket
/// fails before the arming path clears the flag: both sides then believe the
/// other owns the retry, and the link stays down with nothing retrying it.
///
/// Only the first report of a loss counts: the keepalive and the reader can both see one
/// socket die, on different threads, and the later report would only repeat it. Each report
/// takes the cause's lock before it reads `connected`, and the first stores its cause under
/// that lock. So no report fails the cut-off requests before the cause is stored, and a
/// caller that asks as soon as it gets [`CdpError::ConnectionLost`] reads this loss, not the
/// one before.
async fn mark_connection_lost(
    inner: Arc<Inner>,
    loss: ConnectionLoss,
    pending_error: Option<CdpError>,
) {
    {
        let mut last_loss = inner
            .last_loss
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if inner.connected.swap(false, Ordering::SeqCst) {
            warn!(
                epoch = inner.epoch.load(Ordering::SeqCst),
                "CDP link lost: {loss}"
            );
            *last_loss = Some(loss);
            if let Ok(mut since) = inner.down_since.lock() {
                since.get_or_insert_with(Instant::now);
            }
        }
    }
    *inner.sink.lock().await = None;
    if let Some(handle) = inner.writer_task.lock().await.take() {
        handle.abort();
    }
    reject_all_pending(&inner, pending_error.unwrap_or(CdpError::ConnectionLost)).await;
    inner.link_wake.notify_one();
}

/// Drops a socket this client should no longer be holding.
async fn close_socket(inner: &Arc<Inner>) {
    inner.connected.store(false, Ordering::SeqCst);
    *inner.sink.lock().await = None;
    if let Some(handle) = inner.reader_task.lock().await.take() {
        handle.abort();
    }
    if let Some(handle) = inner.writer_task.lock().await.take() {
        handle.abort();
    }
    reject_all_pending(inner, CdpError::NotConnected).await;
}

async fn start_link_supervisor(inner: Arc<Inner>) {
    let mut guard = inner.link_task.lock().await;
    if guard.is_some() {
        return;
    }
    let task_inner = inner.clone();
    *guard = Some(tokio::spawn(async move {
        link_supervisor(task_inner).await;
    }));
}

/// Keeps the socket open for the life of the client.
///
/// Level triggered on purpose: every pass re-reads whether the link should be up
/// and whether it is, so no ordering of loss and recovery events can leave it
/// down with nobody retrying. A reopened socket that dies immediately is just the
/// next pass's work.
async fn link_supervisor(inner: Arc<Inner>) {
    let mut consecutive_failures: usize = 0;
    loop {
        if inner.disconnecting.load(Ordering::SeqCst) {
            return;
        }
        if inner.connected.load(Ordering::SeqCst) {
            consecutive_failures = 0;
            tokio::select! {
                () = inner.link_wake.notified() => {}
                () = sleep(inner.opts.link_check_interval) => {}
            }
            continue;
        }

        sleep(inner.opts.reconnect_delay).await;
        if inner.disconnecting.load(Ordering::SeqCst) {
            return;
        }
        if inner.connected.load(Ordering::SeqCst) {
            continue;
        }
        match open_socket(inner.clone()).await {
            Ok(()) => {
                consecutive_failures = 0;
                if inner.disconnecting.load(Ordering::SeqCst) {
                    close_socket(&inner).await;
                    return;
                }
            }
            Err(err) => {
                consecutive_failures = consecutive_failures.saturating_add(1);
                warn!(
                    attempt = consecutive_failures,
                    max = inner.opts.reconnect_max_retries,
                    "CDP reconnect failed: {err}"
                );
                if consecutive_failures >= inner.opts.reconnect_max_retries {
                    match inner.opts.reconnect_policy {
                        ReconnectPolicy::KeepTrying => consecutive_failures = 0,
                        ReconnectPolicy::Exit(code) => std::process::exit(code),
                    }
                }
            }
        }
    }
}

async fn reject_all_pending(inner: &Arc<Inner>, error: CdpError) {
    let pending = {
        let mut map = inner
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::take(&mut *map)
    };
    for request in pending.into_values() {
        let _ = request.reply.send(Err(error.clone()));
    }
}

/// Fails every request still waiting on the flattened session `detached`, as
/// [`CdpError::SessionGone`]: the error Chromium returns for a command sent a moment later.
/// Chromium drops a detached session's unanswered commands without a reply (Playwright's and
/// Puppeteer's sessions reject their callbacks on detach for the same reason). Without this,
/// each such request holds its caller for the whole `request_timeout`. A frame that detaches
/// while core is setting it up then blocks the frame registry's event loop, and with it the
/// release of every out-of-process frame attached paused after it, so their pages never load.
/// The detach event is read on the same socket after any reply the session sent, so no reply
/// can still arrive for these requests.
async fn reject_detached(inner: &Arc<Inner>, detached: &str) {
    let mut pending = inner
        .pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let gone: Vec<u64> = pending
        .iter()
        .filter(|(_, request)| {
            request
                .session
                .as_ref()
                .is_some_and(|session| session.as_str() == detached)
        })
        .map(|(id, _)| *id)
        .collect();
    for id in gone {
        if let Some(request) = pending.remove(&id) {
            let _ = request.reply.send(Err(CdpError::SessionGone));
        }
    }
}

/// Appends `{"id":<id>,"method":"<method>","params":` to `frame`, leaving the value to follow.
fn write_frame_head(frame: &mut String, id: u64, method: &str) {
    let _ = write!(frame, "{{\"id\":{id},\"method\":");
    push_json_string(frame, method);
    frame.push_str(",\"params\":");
}

/// Appends the optional session and closes the frame.
fn finish_frame(frame: &mut String, session: Option<&SessionId>) {
    if let Some(session) = session {
        frame.push_str(",\"sessionId\":");
        push_json_string(frame, session.as_str());
    }
    frame.push('}');
}

/// Appends `value` as a JSON string. Commands and session ids are almost always plain ASCII
/// without escapes, which goes straight into the frame; anything else takes serde's escaping.
fn push_json_string(out: &mut String, value: &str) {
    if value
        .bytes()
        .all(|byte| byte >= 0x20 && byte != b'"' && byte != b'\\')
    {
        out.push('"');
        out.push_str(value);
        out.push('"');
        return;
    }
    if let Ok(encoded) = serde_json::to_string(value) {
        out.push_str(&encoded);
    }
}

/// Writes serde_json's output straight into a `String` instead of a temporary one or a `Value` tree.
struct FrameWriter<'a>(&'a mut String);

impl io::Write for FrameWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let text = std::str::from_utf8(buf)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        self.0.push_str(text);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
