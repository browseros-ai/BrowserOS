//! Selection policy for Playwright input and capture. Only a dedicated display may
//! follow an operation. A desktop user can switch tabs at any point, so saving and
//! restoring selection would both flicker and overwrite a newer choice.

use std::sync::Arc;

#[cfg(feature = "hosted-run")]
use browseros_core::BrowserView;
use browseros_core::TabId;
use neo_takeover::{Forward, Front};
use neo_trace::TaskId;
#[cfg(feature = "hosted-run")]
use serde_json::{Value, json};
use tokio::sync::SetOnce;
use tracing::debug;

/// Chosen at startup independently of whether this process serves a host API.
/// In particular, the desktop embedder has no host API and shares the user's screen.
#[derive(Default)]
pub(crate) enum AgentFront {
    #[default]
    Desktop,
    /// Wait for the host API to arm its screen and viewer rules before moving anything.
    Hosted(SetOnce<Front>),
    /// The Node harness owns its private browser and has no viewer service.
    #[cfg(feature = "hosted-run")]
    Isolated,
}

impl AgentFront {
    pub(crate) fn arm(&self, front: Front) {
        if let Self::Hosted(slot) = self {
            let _ = slot.set(front);
        }
    }

    /// A hosted display can draw a background tab slowly on Linux. Bringing it
    /// forward is best effort and must respect the owner's takeover and views.
    pub(crate) async fn bring_forward(
        self: Arc<Self>,
        #[cfg(feature = "hosted-run")] view: BrowserView,
        tab: TabId,
        task: Option<TaskId>,
    ) {
        let outcome = match self.as_ref() {
            Self::Desktop => return,
            Self::Hosted(slot) => {
                let Some(front) = slot.get() else { return };
                front
                    .bring_forward(tab, task)
                    .await
                    .map(|forward| describe(&forward))
                    .map_err(|error| error.to_string())
            }
            #[cfg(feature = "hosted-run")]
            Self::Isolated => activate(&view, tab).await,
        };
        match outcome {
            Ok(what) => debug!(tab = tab.0, what, "agent tab forward"),
            Err(error) => debug!(tab = tab.0, error, "agent tab not brought forward"),
        }
    }
}

#[cfg(feature = "hosted-run")]
async fn activate(view: &BrowserView, tab: TabId) -> Result<&'static str, String> {
    let info = view
        .cdp("Browser.getTabInfo", json!({ "tabId": tab.0 }), None)
        .await
        .map_err(|error| error.to_string())?;
    let active = info
        .get("tab")
        .and_then(|tab| tab.get("isActive"))
        .and_then(Value::as_bool);
    if active == Some(true) {
        return Ok("already in front");
    }
    view.cdp("Browser.activateTab", json!({ "tabId": tab.0 }), None)
        .await
        .map_err(|error| error.to_string())?;
    Ok("brought")
}

fn describe(forward: &Forward) -> &'static str {
    match forward {
        Forward::AlreadyInFront => "already in front",
        Forward::Brought => "brought",
        Forward::OwnerHasScreen(_) => "stays behind: the owner holds the screen",
        Forward::ViewerElsewhere => "stays behind: a viewer watches another tab",
    }
}
