//! Balance each capture's own hide, even across cancellation and navigation.
//! The renderer owns the hide depth. A token on the same API instance ensures
//! a late or duplicate restore never consumes a different capture's hide.
use crate::{PageJs, ProtocolSession, timeouts};
use tokio::time::timeout;

pub(super) enum Layer {
    Overlay(String),
    Pointer(String),
}

impl Layer {
    async fn evaluate(&self, session: &ProtocolSession, hide: bool) -> Option<bool> {
        let (js, deadline, name, token, restore) = match self {
            Self::Overlay(token) => (
                PageJs::isolated_only(session),
                timeouts::OVERLAY_EFFECT_DEADLINE,
                "browseros.agentOverlay",
                token,
                "reveal",
            ),
            Self::Pointer(token) => (
                PageJs::isolated(session),
                timeouts::POINTER_EFFECT_DEADLINE,
                "browseros.agentPointer",
                token,
                "show",
            ),
        };
        // Tokens consist only of a fixed prefix, numbers and hyphens.
        let action = if hide {
            "if (!p.hide()) return false; p[key] = true;".to_owned()
        } else {
            format!("if (!p[key]) return false; delete p[key]; p.{restore}();")
        };
        let expression = format!(
            "(()=>{{ const p=window[Symbol.for('{name}')]; if (!p) return false; const key='{token}'; {action} return true; }})()"
        );
        timeout(deadline, js.eval::<Option<bool>>(&expression))
            .await
            .ok()?
            .ok()?
    }

    pub(super) async fn hide(&self, session: &ProtocolSession) -> Option<bool> {
        self.evaluate(session, true).await
    }

    pub(super) async fn restore(&self, session: &ProtocolSession) {
        let _ = self.evaluate(session, false).await;
    }
}
