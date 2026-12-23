//! Translate core's numbered viewport into a script image and clickable CSS boxes.

use browseros_core::{TabId, screenshot::ScreenshotCaptureOptions};
use neo_server::hosted::{HostError, HostOperation};
use serde_json::{Value, json};

use super::super::browser::answer_error;

pub(super) async fn capture(
    name: &str,
    input: Value,
    tabs: &[TabId],
    operation: HostOperation<'_>,
) -> Result<Value, HostError> {
    // PageField removes the Page from input. Only the SDK's checked handle can
    // select the tab, and only this run's scoped view can resolve its core page.
    let [tab] = tabs else {
        return Err(HostError::invalid(format!("{name} requires one Page")));
    };
    if !input.as_object().is_some_and(serde_json::Map::is_empty) {
        return Err(HostError::invalid(format!(
            "{name} accepts only {{ page }}"
        )));
    }
    let reserved = operation.reserve(&[])?;
    let view = reserved.view();
    let page = view
        .resolve_tab_ids(tabs)
        .await
        .map_err(|error| answer_error(name, error))?
        .remove(tab)
        .ok_or_else(|| HostError::unavailable("The page is no longer available.".into()))?;
    reserved.mark_sent()?;
    let shot = view
        .screenshot(
            page,
            ScreenshotCaptureOptions {
                annotate: Some(true),
                ..Default::default()
            },
        )
        .await
        .map_err(|error| answer_error(name, error))?;
    // On reads mark_sent only rechecks admission. A takeover while queued or
    // capturing must withhold both the pixels and the accessible names.
    reserved.mark_sent()?;
    let labels = shot
        .annotations
        .into_iter()
        .map(|annotation| {
            let rect = annotation.viewport_box;
            json!({
                "n": annotation.number,
                "role": annotation.role,
                "name": annotation.name.unwrap_or_default(),
                "x": rect.x, "y": rect.y, "width": rect.width, "height": rect.height,
            })
        })
        .collect::<Vec<_>>();
    // The SDK revives this brand as bytes in the realm. Returning it uses the
    // same inline/blob presentation as page.screenshot(), including when nested.
    Ok(json!({"image": {"$neo": "bytes", "base64": shot.data}, "labels": labels}))
}
