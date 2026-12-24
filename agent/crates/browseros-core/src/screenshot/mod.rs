#[cfg(test)]
mod annotation_tests;
mod background;
mod visibility;
use visibility::Layer;

use crate::target::page_access::PageAccess;
use crate::{
    CoreError, FrameId, PageJs, ProtocolSession, observer::Observer, overlay, snapshot::RefEntry,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex as StdMutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::time::timeout;

const SCREENSHOT_CAPTURE_DEADLINE: Duration = Duration::from_millis(1_200);
const SCREENCAST_FRAME_DEADLINE: Duration = Duration::from_secs(2);

const OVERLAY_ATTR: &str = "data-browseros-screenshot-annotation";
const OVERLAY_SCRIPT: &str = include_str!("../assets/screenshot-overlay.js");
/// A temporary default-background override, scoped to the shared capture lock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScreenshotBackground {
    /// Leave the browser's current default background in place.
    #[default]
    Default,
    /// Clear the default background only while this capture owns the queue.
    Transparent,
}

static OVERLAY_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenshotFormat {
    Png,
    Jpeg,
    Webp,
}

impl ScreenshotFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Webp => "webp",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

#[derive(Debug, Clone, Default)]
pub struct ScreenshotCaptureOptions {
    pub format: Option<ScreenshotFormat>,
    pub quality: Option<i64>,
    pub full_page: Option<bool>,
    pub annotate: Option<bool>,
    pub clip: Option<Viewport>,
}

impl ScreenshotCaptureOptions {
    /// The cockpit stores a JPEG of the visible viewport for each pictured step.
    #[must_use]
    pub fn replay() -> Self {
        Self {
            format: Some(ScreenshotFormat::Jpeg),
            quality: Some(50),
            full_page: Some(false),
            annotate: Some(false),
            clip: None,
        }
    }
}

/// Boxes are in the image's own pixels, so they line up with what the caller sees: CSS
/// boxes times the clip scale and the device pixel ratio. Viewport boxes are
/// viewport-relative; full-page boxes add the sampled scroll offsets when that best-effort
/// read succeeds.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenshotAnnotationBox {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScreenshotAnnotation {
    pub ref_id: String,
    pub number: i64,
    pub role: String,
    pub name: Option<String>,
    /// Visible box in viewport CSS pixels, before image scaling or document offsets.
    pub viewport_box: Rect,
    pub box_: ScreenshotAnnotationBox,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScreenshotCaptureResult {
    pub data: String,
    pub mime_type: String,
    pub annotations: Vec<ScreenshotAnnotation>,
}

#[derive(Debug, Clone)]
struct RawAnnotation {
    ref_id: String,
    number: i64,
    role: String,
    name: Option<String>,
    rect: Rect,
}

/// A bounding box relative to the top-level viewport in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Deserialize)]
struct CaptureScreenshotResult {
    data: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrameOwnerResult {
    backend_node_id: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrameTreeResult {
    frame_tree: FrameTreeNode,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrameTreeNode {
    frame: Frame,
    child_frames: Option<Vec<FrameTreeNode>>,
}

#[derive(Debug, Deserialize)]
struct Frame {
    id: String,
}

/// A caller-normalized CDP screenshot, serialized with all other captures on this session.
/// The SDK owns image geometry; core owns the capture queue and agent pointer lifecycle.
#[cfg(test)]
pub(crate) async fn capture_cdp(
    session: &ProtocolSession,
    params: Value,
    background: ScreenshotBackground,
) -> Result<String, CoreError> {
    let capture = ScreenshotCapture::acquire(session.clone(), None, background).await?;
    let data = capture.capture(params).await;
    capture.finish().await;
    data
}

/// An admitted, exclusive screenshot sequence. A tiled image retains this lease across all
/// protocol captures, so audit images cannot interleave with its temporary rendering state.
/// Dropping it retains the queue through any asynchronous background restoration.
#[must_use = "finish the capture sequence after restoring caller-owned rendering state"]
pub struct ScreenshotCapture {
    session: ProtocolSession,
    access: Option<Arc<PageAccess>>,
    state: background::CaptureState,
}

impl ScreenshotCapture {
    pub(crate) async fn acquire(
        session: ProtocolSession,
        access: Option<Arc<PageAccess>>,
        background: ScreenshotBackground,
    ) -> Result<Self, CoreError> {
        let state = background::CaptureState::acquire(
            &session,
            screenshot_mutex(&session),
            background == ScreenshotBackground::Transparent,
        )
        .await?;
        Ok(Self {
            session,
            access,
            state,
        })
    }

    /// Capture normalized CDP parameters, rechecking the admitted target for every tile.
    pub async fn capture(&self, params: Value) -> Result<String, CoreError> {
        if let Some(access) = &self.access {
            access.fresh().await?;
        }
        let data = capture_without_pointer(&self.session, params).await?;
        if let Some(access) = &self.access {
            access.fresh().await?;
        }
        Ok(data)
    }

    /// Restore core-owned rendering state before releasing the shared capture queue.
    pub async fn finish(self) {
        self.state.restore().await;
    }
}

/// Serializes overlays and pointer hiding with every other capture on this session, so a
/// concurrent screenshot cannot observe another capture's temporary rendering state.
pub async fn capture_screenshot_with_annotations(
    page_session: ProtocolSession,
    observer: Arc<Observer>,
    options: ScreenshotCaptureOptions,
) -> Result<ScreenshotCaptureResult, CoreError> {
    let queue = acquire_screenshot_lock(&page_session).await;
    if options.annotate.unwrap_or(false) {
        capture_annotated_screenshot(page_session, observer, options, queue).await
    } else {
        capture_plain_screenshot(&page_session, &options, queue).await
    }
}

async fn capture_plain_screenshot(
    page_session: &ProtocolSession,
    options: &ScreenshotCaptureOptions,
    queue: OwnedMutexGuard<()>,
) -> Result<ScreenshotCaptureResult, CoreError> {
    let format = options.format.unwrap_or(ScreenshotFormat::Png);
    let mut guard = AnnotationGuard::new(page_session, queue);
    guard.hide(overlay::enabled()).await;
    let captured = capture_image(page_session, options).await;
    guard.finish().await;
    let captured = captured?;
    Ok(ScreenshotCaptureResult {
        data: captured.data,
        mime_type: format!("image/{}", format.as_str()),
        annotations: Vec::new(),
    })
}

/// A single CDP capture with the agent layers hidden. Used for direct
/// browser screenshots and the tool response's post-action image.
pub async fn capture_without_overlays(
    session: &ProtocolSession,
    params: Value,
) -> Result<String, CoreError> {
    let queue = acquire_screenshot_lock(session).await;
    let mut guard = AnnotationGuard::new(session, queue);
    guard.hide(overlay::enabled()).await;
    capture_with_guard(session, params, guard).await
}

/// The SDK already owns the queue and manages its own overlay. Use the
/// same tokenized cleanup for the pointer on each tile.
async fn capture_without_pointer(
    session: &ProtocolSession,
    params: Value,
) -> Result<String, CoreError> {
    let mut guard = AnnotationGuard {
        session: session.clone(),
        queue: None,
        changes: AnnotationChanges::default(),
    };
    guard.hide(false).await;
    capture_with_guard(session, params, guard).await
}

async fn capture_with_guard(
    session: &ProtocolSession,
    params: Value,
    guard: AnnotationGuard,
) -> Result<String, CoreError> {
    let result = session
        .send::<_, CaptureScreenshotResult>("Page.captureScreenshot", params)
        .await;
    guard.finish().await;
    result.map(|shot| shot.data)
}

/// Cancellation drops the capture future, including any in-progress cleanup. Keep the
/// queue until the labels are removed so a waiting replay cannot photograph them.
struct AnnotationGuard {
    session: ProtocolSession,
    queue: Option<OwnedMutexGuard<()>>,
    changes: AnnotationChanges,
}

#[derive(Default)]
struct AnnotationChanges {
    token: Option<String>,
    hidden: Vec<Layer>,
}

impl AnnotationChanges {
    async fn restore(self, session: &ProtocolSession) {
        if let Some(token) = self.token {
            let _ = remove_annotation_overlay(session, &token).await;
        }
        for layer in self.hidden.into_iter().rev() {
            layer.restore(session).await;
        }
    }
}

impl AnnotationGuard {
    fn new(session: &ProtocolSession, queue: OwnedMutexGuard<()>) -> Self {
        Self {
            session: session.clone(),
            queue: Some(queue),
            changes: AnnotationChanges::default(),
        }
    }

    async fn hide(&mut self, overlay_enabled: bool) {
        if overlay_enabled {
            self.hide_layer(Layer::Overlay(create_overlay_token()))
                .await;
        }
        self.hide_layer(Layer::Pointer(create_overlay_token()))
            .await;
    }

    async fn hide_layer(&mut self, layer: Layer) {
        // Arm before dispatch. A lost acknowledgement can still mean the
        // renderer hid the layer. Only a definitive refusal disarms it.
        self.changes.hidden.push(layer);
        if let Some(layer) = self.changes.hidden.last()
            && layer.hide(&self.session).await == Some(false)
        {
            self.changes.hidden.pop();
        }
    }

    fn cleanup(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        let changes = std::mem::take(&mut self.changes);
        if changes.token.is_none() && changes.hidden.is_empty() {
            return None;
        }
        let queue = self.queue.take();
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        let session = self.session.clone();
        Some(runtime.spawn(async move {
            let _queue = queue;
            let _ = timeout(Duration::from_secs(5), changes.restore(&session)).await;
        }))
    }

    async fn finish(mut self) {
        // If cancelled during restoration, the original task still owns
        // the queue and cleanup. Drop cannot start a second restoration.
        if let Some(cleanup) = self.cleanup() {
            let _ = cleanup.await;
        }
    }
}

impl Drop for AnnotationGuard {
    fn drop(&mut self) {
        drop(self.cleanup());
    }
}

async fn capture_annotated_screenshot(
    page_session: ProtocolSession,
    observer: Arc<Observer>,
    options: ScreenshotCaptureOptions,
    queue: OwnedMutexGuard<()>,
) -> Result<ScreenshotCaptureResult, CoreError> {
    let format = options.format.unwrap_or(ScreenshotFormat::Png);
    let full_page = options.full_page.unwrap_or(false);
    let mut guard = AnnotationGuard::new(&page_session, queue);

    let result = async {
        let capture_area = if full_page {
            None
        } else if let Some(clip) = options.clip {
            Some(Rect {
                x: 0.0,
                y: 0.0,
                width: clip.width,
                height: clip.height,
            })
        } else {
            read_viewport_rect(&page_session).await.ok()
        };
        let annotations = clip_annotations(
            collect_annotations(&page_session, &observer).await?,
            capture_area,
        );
        let scroll = if full_page {
            read_scroll_offsets(&page_session).await.ok()
        } else {
            None
        };
        // Boxes are measured in CSS pixels; the image has clip.scale times the device pixel
        // ratio of them per CSS pixel (a full-page capture has no clip and keeps device pixels).
        let image_scale = if annotations.is_empty() {
            1.0
        } else {
            read_device_pixel_ratio(&page_session).await
                * if full_page {
                    1.0
                } else {
                    options.clip.map_or(1.0, |clip| clip.scale)
                }
        };
        if !annotations.is_empty() {
            // The renderer can apply the injection even if we never receive its reply.
            let token = guard.changes.token.insert(create_overlay_token());
            inject_annotation_overlay(&page_session, token, full_page, &annotations, scroll)
                .await?;
        }
        guard.hide(overlay::enabled()).await;
        let captured = capture_image(&page_session, &options).await?;
        Ok(ScreenshotCaptureResult {
            data: captured.data,
            mime_type: format!("image/{}", format.as_str()),
            annotations: project_annotations(&annotations, scroll, Some(image_scale)),
        })
    }
    .await;

    guard.finish().await;
    result
}

async fn capture_image(
    page_session: &ProtocolSession,
    options: &ScreenshotCaptureOptions,
) -> Result<CaptureScreenshotResult, CoreError> {
    let format = options.format.unwrap_or(ScreenshotFormat::Png);
    let full_page = options.full_page.unwrap_or(false);
    let params = screenshot_params(format, options.quality, full_page, options.clip);

    // Some minimized Windows cloud desktops never return from Chromium's surface capture.
    // Only JPEG viewport captures get the short wait and the fallback; every other format
    // keeps the original format, clip, and CDP behavior.
    if format != ScreenshotFormat::Jpeg || full_page {
        return page_session.send("Page.captureScreenshot", params).await;
    }
    // Bound the native capture, then fall back to the screencast. The two are not raced:
    // the fallback owns a Page.startScreencast/stopScreencast pair, and dropping it
    // mid-flight to take a late native result would leave the screencast running on the page.
    match timeout(
        SCREENSHOT_CAPTURE_DEADLINE,
        page_session.send("Page.captureScreenshot", params),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => capture_screencast_frame(page_session, options).await,
    }
}

async fn capture_screencast_frame(
    page_session: &ProtocolSession,
    options: &ScreenshotCaptureOptions,
) -> Result<CaptureScreenshotResult, CoreError> {
    let mut params = json!({
        "format": "jpeg",
        "quality": options.quality.unwrap_or(80),
        "maxFramesInFlight": 1
    });
    if let Some(clip) = options.clip {
        // A screencast returns the current viewport and cannot honor an arbitrary sub-rect
        // clip, so reject a clip whose origin or size no longer matches the viewport (an
        // offset clip, or a scroll during the native wait) rather than silently returning
        // the wrong region.
        let metrics: Value = page_session
            .send("Page.getLayoutMetrics", json!({}))
            .await?;
        let css = metrics.get("cssLayoutViewport");
        let device = metrics.get("layoutViewport");
        let viewport = css.or(device);
        let field = |source: Option<&Value>, key: &str| {
            source
                .and_then(|value| value.get(key))
                .and_then(Value::as_f64)
        };
        let width = field(viewport, "clientWidth");
        let height = field(viewport, "clientHeight");
        let page_x = field(viewport, "pageX");
        let page_y = field(viewport, "pageY");
        if width.is_none_or(|width| (width - clip.width).abs() > 1.0)
            || height.is_none_or(|height| (height - clip.height).abs() > 1.0)
            || page_x.is_none_or(|x| (x - clip.x).abs() > 1.0)
            || page_y.is_none_or(|y| (y - clip.y).abs() > 1.0)
        {
            return Err(CoreError::Message(
                "CDP screenshot timed out; screencast cannot preserve a partial clip".into(),
            ));
        }
        // captureScreenshot preserves device pixel density (clip scale 1 is 2x on Retina),
        // so fold the device ratio into the caps or the fallback returns a lower-resolution
        // image than the native path for the same request.
        let dpr = match (field(device, "clientWidth"), field(css, "clientWidth")) {
            (Some(device_width), Some(css_width)) if css_width > 0.0 => device_width / css_width,
            _ => 1.0,
        };
        params["maxWidth"] = json!((clip.width * clip.scale * dpr).round().max(1.0) as u32);
        params["maxHeight"] = json!((clip.height * clip.scale * dpr).round().max(1.0) as u32);
    }

    // Subscribe before sending the start command so Chromium's first frame is not lost.
    let mut events = page_session.subscribe_events();
    let started = timeout(
        SCREENCAST_FRAME_DEADLINE,
        page_session.send::<_, Value>("Page.startScreencast", params),
    )
    .await;

    // Once the start has been attempted, always stop before returning: a start whose reply
    // timed out may still have begun the screencast on the page.
    let frame = match started {
        Err(_) => Err(CoreError::Message(
            "timed out starting screenshot screencast".into(),
        )),
        Ok(Err(error)) => Err(error),
        Ok(Ok(_)) => timeout(SCREENCAST_FRAME_DEADLINE, async {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(error) => {
                        return Err(CoreError::Message(format!(
                            "screencast event stream: {error}"
                        )));
                    }
                };
                if event.method != "Page.screencastFrame"
                    || event.session_id.as_ref() != page_session.session_id()
                {
                    continue;
                }
                if let Some(data) = event.params.get("data").and_then(Value::as_str)
                    && !data.is_empty()
                {
                    return Ok(CaptureScreenshotResult {
                        data: data.to_string(),
                    });
                }
            }
        })
        .await
        .map_err(|_| CoreError::Message("timed out waiting for screenshot screencast frame".into()))
        .and_then(|frame| frame),
    };

    // Always stop the screencast, best effort, and never let it hang on the 60s CDP default.
    // A slow or failing stop must not discard a frame we already captured.
    let _ = timeout(
        Duration::from_millis(500),
        page_session.send::<_, Value>("Page.stopScreencast", json!({})),
    )
    .await;
    frame
}

fn screenshot_params(
    format: ScreenshotFormat,
    quality: Option<i64>,
    full_page: bool,
    clip: Option<Viewport>,
) -> Value {
    let mut params = serde_json::Map::new();
    params.insert(
        "format".to_string(),
        Value::String(format.as_str().to_string()),
    );
    params.insert("fromSurface".to_string(), Value::Bool(true));
    params.insert("captureBeyondViewport".to_string(), Value::Bool(full_page));
    if format != ScreenshotFormat::Png
        && let Some(quality) = quality
    {
        params.insert("quality".to_string(), Value::from(quality));
    }
    if !full_page && let Some(clip) = clip {
        params.insert(
            "clip".to_string(),
            json!({
                "x": clip.x,
                "y": clip.y,
                "width": clip.width,
                "height": clip.height,
                "scale": clip.scale
            }),
        );
    }
    Value::Object(params)
}

async fn collect_annotations(
    page_session: &ProtocolSession,
    observer: &Observer,
) -> Result<Vec<RawAnnotation>, CoreError> {
    let snapshot = observer.snapshot().await?;
    let mut entries = snapshot
        .refs
        .entries_in_order()
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    entries.sort_by_key(|entry| annotation_number(entry.ref_id.as_str()));

    let mut out = Vec::new();
    for entry in entries {
        if let Some(annotation) = collect_annotation(page_session, observer, &entry).await {
            out.push(annotation);
        }
    }
    Ok(out)
}

async fn collect_annotation(
    page_session: &ProtocolSession,
    observer: &Observer,
    entry: &RefEntry,
) -> Option<RawAnnotation> {
    let resolved = observer.resolve_ref(&entry.ref_id).await.ok()?;
    let local_rect = read_element_rect(&resolved.session, resolved.backend_node_id).await?;
    let rect = if let Some(frame_id) = &entry.frame_id {
        project_frame_rect(page_session, frame_id, local_rect).await?
    } else {
        local_rect
    };
    Some(RawAnnotation {
        ref_id: entry.ref_id.as_str().to_string(),
        number: annotation_number(entry.ref_id.as_str()),
        role: entry.role.clone(),
        name: (!entry.name.is_empty()).then(|| entry.name.clone()),
        rect,
    })
}

async fn project_frame_rect(
    page_session: &ProtocolSession,
    frame_id: &FrameId,
    rect: Rect,
) -> Option<Rect> {
    if frame_depth(page_session, frame_id).await.ok().flatten()? != 1 {
        return None;
    }
    let owner = page_session
        .send::<_, FrameOwnerResult>("DOM.getFrameOwner", json!({ "frameId": frame_id.as_str() }))
        .await
        .ok()?;
    let offset = read_frame_content_offset(page_session, owner.backend_node_id).await?;
    Some(Rect {
        x: offset.x + rect.x,
        y: offset.y + rect.y,
        width: rect.width,
        height: rect.height,
    })
}

async fn read_element_rect(session: &ProtocolSession, backend_node_id: i64) -> Option<Rect> {
    let value: Value = PageJs::isolated(session)
        .call(
            backend_node_id,
            "function(){var r=this.getBoundingClientRect();return{x:r.x,y:r.y,width:r.width,height:r.height}}",
            &[],
        )
        .await
        .ok()?;
    let rect = parse_rect(value)?;
    (rect.width > 0.0 && rect.height > 0.0).then_some(rect)
}

async fn read_frame_content_offset(
    session: &ProtocolSession,
    backend_node_id: i64,
) -> Option<PointOffset> {
    let value: Value = PageJs::isolated(session)
        .call(
            backend_node_id,
            "function(){var r=this.getBoundingClientRect();return{x:r.x+(this.clientLeft||0),y:r.y+(this.clientTop||0)}}",
            &[],
        )
        .await
        .ok()?;
    Some(PointOffset {
        x: value.get("x")?.as_f64()?,
        y: value.get("y")?.as_f64()?,
    })
}

#[derive(Debug, Clone, Copy)]
struct PointOffset {
    x: f64,
    y: f64,
}

async fn frame_depth(
    page_session: &ProtocolSession,
    frame_id: &FrameId,
) -> Result<Option<usize>, CoreError> {
    let tree: FrameTreeResult = page_session.send("Page.getFrameTree", json!({})).await?;
    Ok(find_frame_depth(&tree.frame_tree, frame_id, 0))
}

fn find_frame_depth(node: &FrameTreeNode, frame_id: &FrameId, depth: usize) -> Option<usize> {
    if node.frame.id == frame_id.as_str() {
        return Some(depth);
    }
    for child in node.child_frames.as_deref().unwrap_or(&[]) {
        if let Some(found) = find_frame_depth(child, frame_id, depth + 1) {
            return Some(found);
        }
    }
    None
}

async fn read_viewport_rect(session: &ProtocolSession) -> Result<Rect, CoreError> {
    let value: Value = PageJs::isolated(session)
        .eval("({x:0,y:0,width:window.innerWidth||0,height:window.innerHeight||0})")
        .await?;
    Ok(parse_rect(value).unwrap_or(Rect {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    }))
}

async fn read_device_pixel_ratio(session: &ProtocolSession) -> f64 {
    PageJs::isolated(session)
        .eval::<Option<f64>>("window.devicePixelRatio")
        .await
        .ok()
        .flatten()
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
        .unwrap_or(1.0)
}

async fn read_scroll_offsets(session: &ProtocolSession) -> Result<PointOffset, CoreError> {
    let value: Value = PageJs::isolated(session)
        .eval("({x: window.scrollX || 0, y: window.scrollY || 0})")
        .await?;
    Ok(PointOffset {
        x: value.get("x").and_then(Value::as_f64).unwrap_or(0.0),
        y: value.get("y").and_then(Value::as_f64).unwrap_or(0.0),
    })
}

fn project_annotations(
    annotations: &[RawAnnotation],
    scroll: Option<PointOffset>,
    scale: Option<f64>,
) -> Vec<ScreenshotAnnotation> {
    let scale = scale.unwrap_or(1.0);
    annotations
        .iter()
        .map(|annotation| ScreenshotAnnotation {
            ref_id: annotation.ref_id.clone(),
            number: annotation.number,
            role: annotation.role.clone(),
            name: annotation.name.clone(),
            viewport_box: annotation.rect,
            box_: ScreenshotAnnotationBox {
                x: ((annotation.rect.x + scroll.map(|scroll| scroll.x).unwrap_or(0.0)) * scale)
                    .round() as i64,
                y: ((annotation.rect.y + scroll.map(|scroll| scroll.y).unwrap_or(0.0)) * scale)
                    .round() as i64,
                width: (annotation.rect.width * scale).round() as i64,
                height: (annotation.rect.height * scale).round() as i64,
            },
        })
        .collect()
}

fn clip_annotations(
    annotations: Vec<RawAnnotation>,
    capture_area: Option<Rect>,
) -> Vec<RawAnnotation> {
    let Some(capture_area) = capture_area else {
        return annotations;
    };
    if capture_area.width <= 0.0 || capture_area.height <= 0.0 {
        return annotations;
    }
    annotations
        .into_iter()
        .filter_map(|annotation| {
            intersect_rects(annotation.rect, capture_area)
                .map(|rect| RawAnnotation { rect, ..annotation })
        })
        .collect()
}

fn parse_rect(value: Value) -> Option<Rect> {
    let rect: Rect = serde_json::from_value(value).ok()?;
    rect.x.is_finite().then_some(())?;
    rect.y.is_finite().then_some(())?;
    rect.width.is_finite().then_some(())?;
    rect.height.is_finite().then_some(())?;
    Some(rect)
}

fn intersect_rects(left: Rect, right: Rect) -> Option<Rect> {
    let x1 = left.x.max(right.x);
    let y1 = left.y.max(right.y);
    let x2 = (left.x + left.width).min(right.x + right.width);
    let y2 = (left.y + left.height).min(right.y + right.height);
    (x2 > x1 && y2 > y1).then_some(Rect {
        x: x1,
        y: y1,
        width: x2 - x1,
        height: y2 - y1,
    })
}

async fn inject_annotation_overlay(
    session: &ProtocolSession,
    token: &str,
    full_page: bool,
    annotations: &[RawAnnotation],
    scroll: Option<PointOffset>,
) -> Result<(), CoreError> {
    let items = annotations
        .iter()
        .map(|annotation| {
            json!({
                "number": annotation.number,
                "x": annotation.rect.x.round(),
                "y": annotation.rect.y.round(),
                "width": annotation.rect.width.round(),
                "height": annotation.rect.height.round()
            })
        })
        .collect::<Vec<_>>();
    let scroll_json = scroll
        .map(|scroll| json!({ "x": scroll.x, "y": scroll.y }))
        .unwrap_or(Value::Null);
    let expression = OVERLAY_SCRIPT
        .replace(
            "__BROWSEROS_ITEMS__",
            &serde_json::to_string(&items).map_err(|err| CoreError::Message(err.to_string()))?,
        )
        .replace(
            "__BROWSEROS_ATTR__",
            &serde_json::to_string(OVERLAY_ATTR)
                .map_err(|err| CoreError::Message(err.to_string()))?,
        )
        .replace(
            "__BROWSEROS_TOKEN__",
            &serde_json::to_string(token).map_err(|err| CoreError::Message(err.to_string()))?,
        )
        .replace(
            "__BROWSEROS_FULL_PAGE__",
            if full_page { "true" } else { "false" },
        )
        .replace("__BROWSEROS_SCROLL__", &scroll_json.to_string());
    let _: Value = PageJs::isolated(session).eval(&expression).await?;
    Ok(())
}

async fn remove_annotation_overlay(
    session: &ProtocolSession,
    token: &str,
) -> Result<(), CoreError> {
    let attr =
        serde_json::to_string(OVERLAY_ATTR).map_err(|err| CoreError::Message(err.to_string()))?;
    let token = serde_json::to_string(token).map_err(|err| CoreError::Message(err.to_string()))?;
    let expression = format!(
        "(() => {{ var attr = {attr}; var token = {token}; var existing = document.querySelectorAll('[' + attr + ']'); for (var i = 0; i < existing.length; i++) {{ if (existing[i].getAttribute(attr) === token) existing[i].remove(); }} return true; }})()"
    );
    let _: Value = PageJs::isolated(session).eval(&expression).await?;
    Ok(())
}

/// Serialize a page visual change with captures on this session. A cursor can create its
/// canvas only outside the interval between hiding the old canvas and reading pixels.
/// Input may already be locked by the caller. Work under this lock must never acquire it.
pub async fn with_screenshot_lock<F: Future>(
    page_session: &ProtocolSession,
    task: impl FnOnce() -> F,
) -> F::Output {
    let _guard = acquire_screenshot_lock(page_session).await;
    task().await
}

/// Acquire the session's capture queue so callers can bound the wait independently of the
/// work under the lock. As with [`with_screenshot_lock`], do not acquire input while held.
pub async fn acquire_screenshot_lock(page_session: &ProtocolSession) -> OwnedMutexGuard<()> {
    screenshot_mutex(page_session).lock_owned().await
}

fn screenshot_mutex(page_session: &ProtocolSession) -> Arc<Mutex<()>> {
    static QUEUES: OnceLock<StdMutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let key = page_session
        .session_id()
        .map(ToString::to_string)
        .unwrap_or_else(|| "root".to_string());
    let queues = QUEUES.get_or_init(|| StdMutex::new(HashMap::new()));
    match queues.lock() {
        Ok(mut queues) => queues
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone(),
        Err(_poisoned) => Arc::new(Mutex::new(())),
    }
}

fn create_overlay_token() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let count = OVERLAY_COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("browseros-{millis}-{count}")
}

fn annotation_number(ref_id: &str) -> i64 {
    ref_id
        .strip_prefix('e')
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{
        ScreenshotCaptureOptions, ScreenshotCaptureResult, ScreenshotFormat, Viewport,
        capture_image, capture_plain_screenshot, capture_screencast_frame,
    };
    use crate::{
        CoreError, ProtocolSession, SessionId,
        testing::{TestCall, TestConnection},
    };
    use serde_json::json;

    async fn capture(session: &ProtocolSession) -> Result<ScreenshotCaptureResult, CoreError> {
        capture_plain_screenshot(
            session,
            &ScreenshotCaptureOptions::default(),
            super::acquire_screenshot_lock(session).await,
        )
        .await
    }

    fn is_pointer_call(call: &TestCall, js: &str) -> bool {
        call.method == "Runtime.evaluate"
            && call.params["expression"]
                .as_str()
                .is_some_and(|expression| expression.contains(js))
    }

    #[tokio::test]
    async fn tests_that_plain_capture_restores_the_pointer_after_success_and_error()
    -> Result<(), Box<dyn std::error::Error>> {
        for succeeds in [true, false] {
            let mut replies = vec![
                ("Runtime.evaluate", json!({ "result": { "value": true } })),
                ("Runtime.evaluate", json!({ "result": { "value": true } })),
            ];
            if succeeds {
                replies.push(("Page.captureScreenshot", json!({ "data": "cG5n" })));
            }
            let connection = TestConnection::new(replies);
            let session = ProtocolSession::root(connection.clone());
            let result = capture(&session).await;
            assert_eq!(result.is_ok(), succeeds);
            if let Ok(capture) = result {
                assert_eq!(capture.data, "cG5n");
            }
            let calls = connection.calls()?;
            assert_eq!(calls.len(), 3);
            assert!(is_pointer_call(&calls[0], "p.hide()"));
            assert_eq!(calls[1].method, "Page.captureScreenshot");
            assert!(is_pointer_call(&calls[2], "p.show()"));
        }
        Ok(())
    }

    #[tokio::test]
    async fn tests_that_plain_capture_survives_a_failed_pointer_hide()
    -> Result<(), Box<dyn std::error::Error>> {
        let connection = TestConnection::new([
            ("Runtime.evaluate", json!({"result":{"value":false}})),
            ("Page.captureScreenshot", json!({ "data": "cG5n" })),
        ]);
        let session = ProtocolSession::root(connection.clone());
        let capture = capture(&session).await?;
        assert_eq!(capture.data, "cG5n");
        let calls = connection.calls()?;
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].method, "Runtime.evaluate");
        assert_eq!(calls[1].method, "Page.captureScreenshot");
        Ok(())
    }

    #[tokio::test]
    async fn stalled_jpeg_can_use_a_session_scoped_screencast_frame()
    -> Result<(), Box<dyn std::error::Error>> {
        let connection = TestConnection::new([
            ("Page.startScreencast", json!({})),
            ("Page.stopScreencast", json!({})),
        ]);
        let session = ProtocolSession::root(connection.clone());
        let options = ScreenshotCaptureOptions {
            format: Some(ScreenshotFormat::Jpeg),
            quality: Some(45),
            ..Default::default()
        };
        let worker =
            tokio::spawn(async move { capture_screencast_frame(&session, &options).await });

        while !connection
            .calls()?
            .iter()
            .any(|call| call.method == "Page.startScreencast")
        {
            tokio::task::yield_now().await;
        }
        // A frame from another CDP session must not count as this tab's screenshot.
        connection.emit(
            "Page.screencastFrame",
            json!({ "data": "wrong-tab" }),
            Some(SessionId::from("other-tab")),
        );
        connection.emit(
            "Page.screencastFrame",
            json!({ "data": "jpeg-frame" }),
            None,
        );
        let screenshot = worker.await??;
        assert_eq!(screenshot.data, "jpeg-frame");
        let calls = connection.calls()?;
        assert_eq!(calls[0].params["quality"], 45);
        assert_eq!(calls[0].params["maxFramesInFlight"], 1);
        assert_eq!(calls[1].method, "Page.stopScreencast");
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn missing_screencast_frame_still_stops_capture() -> Result<(), Box<dyn std::error::Error>>
    {
        let connection = TestConnection::new([
            ("Page.startScreencast", json!({})),
            ("Page.stopScreencast", json!({})),
        ]);
        let session = ProtocolSession::root(connection.clone());
        let worker = tokio::spawn(async move {
            capture_screencast_frame(&session, &ScreenshotCaptureOptions::default()).await
        });
        while !connection
            .calls()?
            .iter()
            .any(|call| call.method == "Page.startScreencast")
        {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(super::SCREENCAST_FRAME_DEADLINE).await;
        assert!(worker.await?.is_err());
        let calls = connection.calls()?;
        assert_eq!(
            calls.last().map(|call| call.method.as_str()),
            Some("Page.stopScreencast")
        );
        Ok(())
    }

    #[tokio::test]
    async fn non_jpeg_capture_skips_the_screencast_fallback()
    -> Result<(), Box<dyn std::error::Error>> {
        let connection =
            TestConnection::new([("Page.captureScreenshot", json!({ "data": "png-bytes" }))]);
        let session = ProtocolSession::root(connection.clone());
        let options = ScreenshotCaptureOptions {
            format: Some(ScreenshotFormat::Png),
            ..Default::default()
        };
        let result = capture_image(&session, &options).await?;
        assert_eq!(result.data, "png-bytes");
        let calls = connection.calls()?;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].method, "Page.captureScreenshot");
        Ok(())
    }

    #[tokio::test]
    async fn partial_clip_rejects_the_screencast_fallback() -> Result<(), Box<dyn std::error::Error>>
    {
        let connection = TestConnection::new([(
            "Page.getLayoutMetrics",
            json!({ "cssLayoutViewport": { "pageX": 0, "pageY": 0, "clientWidth": 800, "clientHeight": 600 } }),
        )]);
        let session = ProtocolSession::root(connection.clone());
        let options = ScreenshotCaptureOptions {
            format: Some(ScreenshotFormat::Jpeg),
            clip: Some(Viewport {
                x: 0.0,
                y: 0.0,
                width: 400.0,
                height: 300.0,
                scale: 1.0,
            }),
            ..Default::default()
        };
        let result = capture_screencast_frame(&session, &options).await;
        assert!(result.is_err(), "a partial clip must be rejected");
        let message = result
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert!(message.contains("partial clip"));
        // Rejected before any screencast command is sent.
        let calls = connection.calls()?;
        assert!(
            calls
                .iter()
                .all(|call| call.method == "Page.getLayoutMetrics")
        );
        Ok(())
    }

    #[tokio::test]
    async fn offset_clip_rejects_the_screencast_fallback() -> Result<(), Box<dyn std::error::Error>>
    {
        let connection = TestConnection::new([(
            "Page.getLayoutMetrics",
            json!({ "cssLayoutViewport": { "pageX": 0, "pageY": 0, "clientWidth": 800, "clientHeight": 600 } }),
        )]);
        let session = ProtocolSession::root(connection.clone());
        // Same size as the viewport but a different origin (a scroll during the native wait).
        let options = ScreenshotCaptureOptions {
            format: Some(ScreenshotFormat::Jpeg),
            clip: Some(Viewport {
                x: 0.0,
                y: 200.0,
                width: 800.0,
                height: 600.0,
                scale: 1.0,
            }),
            ..Default::default()
        };
        let result = capture_screencast_frame(&session, &options).await;
        assert!(result.is_err(), "an offset clip must be rejected");
        let message = result
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert!(message.contains("partial clip"));
        let calls = connection.calls()?;
        assert!(
            calls
                .iter()
                .all(|call| call.method == "Page.getLayoutMetrics")
        );
        Ok(())
    }

    #[tokio::test]
    async fn matching_clip_scales_screencast_by_device_ratio()
    -> Result<(), Box<dyn std::error::Error>> {
        let connection = TestConnection::new([
            (
                "Page.getLayoutMetrics",
                json!({
                    "cssLayoutViewport": { "pageX": 0, "pageY": 0, "clientWidth": 800, "clientHeight": 600 },
                    "layoutViewport": { "pageX": 0, "pageY": 0, "clientWidth": 1600, "clientHeight": 1200 }
                }),
            ),
            ("Page.startScreencast", json!({})),
            ("Page.stopScreencast", json!({})),
        ]);
        let session = ProtocolSession::root(connection.clone());
        let options = ScreenshotCaptureOptions {
            format: Some(ScreenshotFormat::Jpeg),
            clip: Some(Viewport {
                x: 0.0,
                y: 0.0,
                width: 800.0,
                height: 600.0,
                scale: 1.0,
            }),
            ..Default::default()
        };
        let worker =
            tokio::spawn(async move { capture_screencast_frame(&session, &options).await });
        while !connection
            .calls()?
            .iter()
            .any(|call| call.method == "Page.startScreencast")
        {
            tokio::task::yield_now().await;
        }
        connection.emit(
            "Page.screencastFrame",
            json!({ "data": "device-frame" }),
            None,
        );
        let screenshot = worker.await??;
        assert_eq!(screenshot.data, "device-frame");
        let calls = connection.calls()?;
        let start = calls
            .iter()
            .find(|call| call.method == "Page.startScreencast")
            .ok_or("no Page.startScreencast call")?;
        // Device ratio 1600/800 = 2 is folded into the caps so the fallback matches native.
        assert_eq!(start.params["maxWidth"], 1600);
        assert_eq!(start.params["maxHeight"], 1200);
        Ok(())
    }
}
