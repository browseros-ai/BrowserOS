//! Size and count bounds for one CDP connection.
//!
//! The protocol is read and written on a single connection shared by every tab and session in
//! the browser. Before these bounds, one oversized WebSocket message, one slow event subscriber,
//! or one stalled request map could allocate without limit before any higher layer saw it. The
//! values here are generous enough for large DOM snapshots, screenshots and data-URL replies
//! (tens of MiB) while keeping every retained structure bounded. Every limit has an environment
//! override; `0` disables that individual cap as an explicit legacy escape hatch.

use tracing::warn;

/// Largest outgoing command (or non-reply inbound message) accepted by default.
pub const DEFAULT_CONTROL_FRAME_BYTES: usize = 16 * 1024 * 1024;
/// Largest reply message accepted by default.
pub const DEFAULT_REPLY_MESSAGE_BYTES: usize = 64 * 1024 * 1024;
/// Hard ceiling for the reply cap override, so one deployment cannot disable the guard by typo.
pub const MAX_REPLY_MESSAGE_BYTES: usize = 256 * 1024 * 1024;
/// Number of broadcast slots (kept as the broadcast channel capacity).
pub const DEFAULT_BROADCAST_CAPACITY: usize = 4096;
/// Approximate payload bytes retained in the shared broadcast ring.
pub const DEFAULT_BROADCAST_BYTES: usize = 32 * 1024 * 1024;
/// A single event larger than this is not placed in the shared broadcast ring.
pub const DEFAULT_BROADCAST_EVENT_BYTES: usize = 8 * 1024 * 1024;
/// Events queued for one bounded targeted subscriber.
pub const DEFAULT_TARGETED_QUEUE_EVENTS: usize = 256;
/// Approximate payload bytes queued for one bounded targeted subscriber.
pub const DEFAULT_TARGETED_QUEUE_BYTES: usize = 8 * 1024 * 1024;
/// Approximate payload bytes queued across every bounded targeted subscriber.
pub const DEFAULT_TARGETED_TOTAL_BYTES: usize = 64 * 1024 * 1024;
/// In-flight requests waiting for a reply on one connection.
pub const DEFAULT_MAX_PENDING: usize = 1024;

/// Bounds for one CDP client connection. Cloned into the client, its broadcast accounting and
/// its targeted event router. See the module docs for the `0`/legacy semantics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdpLimits {
    /// Largest command frame sent (and non-reply inbound message parsed).
    pub max_control_frame_bytes: usize,
    /// Largest reply message accepted from the browser.
    pub max_reply_message_bytes: usize,
    /// Broadcast ring capacity in events.
    pub broadcast_capacity: usize,
    /// Approximate bytes retained in the broadcast ring.
    pub broadcast_bytes: usize,
    /// Events above this size bypass the shared broadcast ring.
    pub max_broadcast_event_bytes: usize,
    /// Count cap for one bounded targeted subscriber; `0` disables the cap.
    pub targeted_queue_events: usize,
    /// Byte cap for one bounded targeted subscriber; `0` disables the cap.
    pub targeted_queue_bytes: usize,
    /// Byte cap across all bounded targeted subscribers; `0` disables the cap.
    pub targeted_total_bytes: usize,
    /// When false, `events_targeted_bounded*` falls back to the legacy unbounded channel.
    pub targeted_bounded: bool,
    /// In-flight request cap; `0` disables the cap.
    pub max_pending: usize,
}

impl Default for CdpLimits {
    fn default() -> Self {
        Self {
            max_control_frame_bytes: DEFAULT_CONTROL_FRAME_BYTES,
            max_reply_message_bytes: DEFAULT_REPLY_MESSAGE_BYTES,
            broadcast_capacity: DEFAULT_BROADCAST_CAPACITY,
            broadcast_bytes: DEFAULT_BROADCAST_BYTES,
            max_broadcast_event_bytes: DEFAULT_BROADCAST_EVENT_BYTES,
            targeted_queue_events: DEFAULT_TARGETED_QUEUE_EVENTS,
            targeted_queue_bytes: DEFAULT_TARGETED_QUEUE_BYTES,
            targeted_total_bytes: DEFAULT_TARGETED_TOTAL_BYTES,
            targeted_bounded: true,
            max_pending: DEFAULT_MAX_PENDING,
        }
    }
}

impl CdpLimits {
    /// Reads the `NEO_CDP_*` environment overrides. Malformed values are ignored with a warning
    /// and leave the default in place, so a bad deploy variable cannot silently disable a bound.
    #[must_use]
    pub fn from_env() -> Self {
        let mut limits = Self::default();
        if let Some(frame) = env_usize("NEO_CDP_MAX_FRAME_BYTES") {
            if frame == 0 {
                // Explicit legacy escape hatch: unlimited frames and replies unless the reply
                // variable names a cap of its own.
                limits.max_control_frame_bytes = 0;
                limits.max_reply_message_bytes = env_usize("NEO_CDP_MAX_REPLY_BYTES").unwrap_or(0);
            } else {
                limits.max_control_frame_bytes = frame;
            }
        }
        if let Some(reply) = env_usize("NEO_CDP_MAX_REPLY_BYTES") {
            if reply > MAX_REPLY_MESSAGE_BYTES {
                warn!(
                    requested = reply,
                    max = MAX_REPLY_MESSAGE_BYTES,
                    "NEO_CDP_MAX_REPLY_BYTES exceeds the hard ceiling; clamping"
                );
                limits.max_reply_message_bytes = MAX_REPLY_MESSAGE_BYTES;
            } else {
                limits.max_reply_message_bytes = reply;
            }
        }
        if let Some(value) = env_usize("NEO_CDP_BROADCAST_CAPACITY") {
            limits.broadcast_capacity = value;
        }
        if let Some(value) = env_usize("NEO_CDP_BROADCAST_BYTES") {
            limits.broadcast_bytes = value;
        }
        if let Some(value) = env_usize("NEO_CDP_BROADCAST_EVENT_BYTES") {
            limits.max_broadcast_event_bytes = value;
        }
        if let Some(value) = env_usize("NEO_CDP_TARGETED_QUEUE_EVENTS") {
            limits.targeted_queue_events = value;
        }
        if let Some(value) = env_usize("NEO_CDP_TARGETED_QUEUE_BYTES") {
            limits.targeted_queue_bytes = value;
        }
        if let Some(value) = env_usize("NEO_CDP_TARGETED_TOTAL_BYTES") {
            limits.targeted_total_bytes = value;
        }
        if let Some(value) = env_usize("NEO_CDP_MAX_PENDING") {
            limits.max_pending = value;
        }
        if let Some(value) = std::env::var("NEO_CDP_TARGETED_BOUNDED").ok() {
            limits.targeted_bounded = !matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "0" | "off" | "false" | "no"
            );
        }
        limits
    }

    /// The WebSocket library's frame/message ceiling. It is the largest cap any message could
    /// need, so tungstenite rejects an oversized frame from its header before allocating it.
    /// `None` only when replies are explicitly unlimited (legacy escape hatch).
    #[must_use]
    pub fn websocket_message_limit(&self) -> Option<usize> {
        if self.max_reply_message_bytes == 0 {
            return None;
        }
        Some(
            self.max_reply_message_bytes
                .max(self.max_control_frame_bytes),
        )
    }

    /// Whether the broadcast ring retains events at all.
    #[must_use]
    pub fn broadcast_capacity(&self) -> usize {
        self.broadcast_capacity.max(1)
    }
}

fn env_usize(name: &str) -> Option<usize> {
    let raw = std::env::var(name).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.parse::<usize>() {
        Ok(value) => Some(value),
        Err(_) => {
            warn!(
                variable = name,
                value = trimmed,
                "ignoring invalid CDP limit"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CdpLimits, MAX_REPLY_MESSAGE_BYTES};

    #[test]
    fn default_limits_are_bounded_and_allow_large_replies() {
        let limits = CdpLimits::default();
        assert_eq!(limits.max_control_frame_bytes, 16 * 1024 * 1024);
        assert_eq!(limits.max_reply_message_bytes, 64 * 1024 * 1024);
        assert_eq!(limits.websocket_message_limit(), Some(64 * 1024 * 1024));
        assert!(limits.broadcast_bytes >= limits.max_broadcast_event_bytes);
        assert_eq!(limits.max_pending, 1024);
        assert!(limits.targeted_bounded);
    }

    #[test]
    fn legacy_unlimited_disables_the_websocket_ceiling() {
        let limits = CdpLimits {
            max_control_frame_bytes: 0,
            max_reply_message_bytes: 0,
            ..CdpLimits::default()
        };
        assert_eq!(limits.websocket_message_limit(), None);
    }

    #[test]
    fn reply_ceiling_is_named_and_never_below_the_control_cap() {
        let limits = CdpLimits {
            max_control_frame_bytes: 100,
            max_reply_message_bytes: 20,
            ..CdpLimits::default()
        };
        assert_eq!(limits.websocket_message_limit(), Some(100));
        assert!(MAX_REPLY_MESSAGE_BYTES >= CdpLimits::default().max_reply_message_bytes);
    }
}
