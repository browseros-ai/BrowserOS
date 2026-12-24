//! One-way transition from preparation to a strictly read-only part of an embedded run.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use neo_trace::Effect;

use super::{ErrorCode, MethodSpec, OperationError};

/// Per-run permission shared with the embedder. A closed barrier cannot be reopened.
#[derive(Debug, Default)]
pub struct WriteBarrier {
    closed: AtomicBool,
    refused: OnceLock<&'static str>,
}

impl WriteBarrier {
    /// Refuse further writes, including navigation and opening tabs.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    /// The first write actually refused by the dispatcher, independent of script errors.
    #[must_use]
    pub fn refused(&self) -> Option<&'static str> {
        self.refused.get().copied()
    }

    pub(super) fn record_refusal(&self, spec: &MethodSpec) {
        let _ = self.refused.set(spec.name);
    }

    pub(super) fn check(&self, spec: &MethodSpec) -> Result<(), OperationError> {
        // Intercepting the file chooser is labeled a read, but leases the native
        // picker and prevents the owner from using it (as in read_only_admission).
        if self.closed.load(Ordering::Acquire)
            && (spec.effect == Effect::Write || spec.name == "events.interceptFileChooser")
        {
            self.record_refusal(spec);
            return Err(OperationError::script(
                ErrorCode::READ_ONLY_RUN,
                format_args!("this run is now read-only; `{}` was not sent", spec.name),
            ));
        }
        Ok(())
    }
}
