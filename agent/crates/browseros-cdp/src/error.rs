#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum CdpError {
    #[error("CDP error: {message}")]
    Protocol { code: i64, message: String },
    #[error("CDP request timed out: {method}")]
    Timeout { method: String },
    /// The socket went down while the request waited for its reply. The cause is recorded
    /// before this error is delivered: [`crate::CdpClient::last_connection_loss`].
    #[error("CDP connection lost")]
    ConnectionLost,
    /// Bound dispatch was rejected before writing to a different socket incarnation.
    #[error("CDP connection epoch changed: expected {expected}, actual {actual}")]
    ConnectionEpochChanged { expected: u64, actual: u64 },
    #[error("CDP not connected")]
    NotConnected,
    /// A frame/message exceeded the configured limit. `method` is the command or event method
    /// when known; empty when the transport rejected the frame before routing it.
    #[error("CDP message too large for {method}: {bytes} bytes exceeds the {limit} byte limit")]
    TooLarge {
        method: String,
        bytes: usize,
        limit: usize,
    },
    /// The pending reply map is at its configured cap and this request was refused before
    /// taking a slot, so no reply slot or oneshot leaked.
    #[error("too many pending CDP requests")]
    TooManyPending,
    #[error("no session with given id")]
    SessionGone,
    #[error("CDP discovery failed: {0}")]
    Discovery(String),
    #[error("CDP transport error: {0}")]
    Transport(String),
    #[error("CDP JSON error: {0}")]
    Json(String),
}

impl CdpError {
    #[must_use]
    pub fn from_protocol(code: i64, message: String) -> Self {
        if message.contains("No session with given id")
            || message.contains("Session with given id not found")
        {
            Self::SessionGone
        } else {
            Self::Protocol { code, message }
        }
    }
}

impl From<serde_json::Error> for CdpError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value.to_string())
    }
}
