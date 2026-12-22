//! Restores the desktop window precondition the SDK's unbound page creation needs.
//! Window placement belongs to the host; the SDK discovers the reopened window itself.

use crate::{AppState, services::neo::EngineState};
use browseros_core::{
    BrowserSession, BrowserView, CoreError, NativeFeature, pages::NewPageOptions,
    windows::WindowInfo,
};
use std::sync::Arc;
use tokio::sync::Mutex;

/// Prepare an agent run without replacing the SDK's own unavailable/error reply.
/// The caller keeps this future inside its cancellation boundary, before forwarding.
pub(super) async fn ensure_window(state: &AppState) -> Option<String> {
    if !matches!(state.neo.state(), EngineState::Ready) {
        return None;
    }
    let browser = state.browser.session().await?;
    ensure_browser_window(browser)
        .await
        .unwrap_or_else(|error| {
            Some(format!(
                "Could not prepare a browser window before run: {error}"
            ))
        })
}

async fn ensure_browser_window(browser: Arc<BrowserSession>) -> Result<Option<String>, CoreError> {
    // Natives with ProfileTargeting route Playwright runs through profile-scoped BrowserView
    // captures, which lazily open at most one inactive normal window on first tab creation.
    // Skipping eager recovery avoids opening unwanted Default windows on read-only, non-Default,
    // or modern-metadata runs and avoids emitting spurious notes on Free-plan non-Default setups.
    if browser.native().implements(NativeFeature::ProfileTargeting) {
        return Ok(None);
    }
    if has_window(&browser.windows.list().await?) {
        return Ok(None);
    }

    // Only recovery is serialized. Re-read after acquiring the lock because another
    // agent run may have opened a normal window while this run was waiting for it.
    static OPEN_WINDOW: Mutex<()> = Mutex::const_new(());
    let _opening = OPEN_WINDOW.lock().await;
    if has_window(&browser.windows.list().await?) {
        return Ok(None);
    }
    let view = BrowserView::capture(browser, None, None).await;
    if let Err(error) = view.create_window().await {
        tracing::debug!(%error, "window creation failed; using page creation");
        // Keep the blank tab open for the legacy browser window precondition instead of closing it.
        view.new_page(
            "about:blank",
            NewPageOptions {
                background: Some(true),
                ..Default::default()
            },
        )
        .await?;
    }
    Ok(Some("Opened a browser window before run.".to_string()))
}

fn has_window(windows: &[WindowInfo]) -> bool {
    windows.iter().any(|window| window.window_type == "normal")
}

#[cfg(test)]
mod tests {
    use super::{ensure_browser_window, has_window};
    use browseros_core::{
        BrowserSession, BrowserSessionHooks, NativeCapabilities, testing::TestConnection,
        windows::WindowInfo,
    };
    use serde_json::json;

    #[test]
    fn older_native_only_counts_normal_windows() {
        let window = |kind: &str| WindowInfo {
            window_type: kind.to_string(),
            ..Default::default()
        };
        assert!(!has_window(&[]));
        assert!(!has_window(&[window("popup")]));
        assert!(has_window(&[window("normal")]));
    }

    #[tokio::test]
    async fn profile_targeting_native_skips_eager_before_run_window_checks() -> anyhow::Result<()> {
        let connection = TestConnection::new([("Browser.getWindows", json!({"windows": []}))]);
        let browser = BrowserSession::new_with_native(
            connection.clone(),
            BrowserSessionHooks::default(),
            NativeCapabilities::from_browseros_version(Some("0.51.1.3")),
        );
        assert!(ensure_browser_window(browser).await?.is_none());
        assert!(connection.calls()?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn older_native_existing_window_costs_only_one_inventory_read() -> anyhow::Result<()> {
        let connection = TestConnection::new([(
            "Browser.getWindows",
            json!({"windows": [{
                "windowId": 1, "windowType": "normal", "bounds": {},
                "isActive": false, "isVisible": true, "tabCount": 1
            }]}),
        )]);
        let browser = BrowserSession::new_with_native(
            connection.clone(),
            BrowserSessionHooks::default(),
            NativeCapabilities::from_browseros_version(Some("0.51.1.2")),
        );
        assert!(ensure_browser_window(browser).await?.is_none());
        let calls = connection.calls()?;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].method, "Browser.getWindows");
        Ok(())
    }
}
