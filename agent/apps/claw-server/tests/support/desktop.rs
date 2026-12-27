//! Run scripts through a real desktop MCP listener and the embedded SDK. Both
//! CDP clients see the same in-memory profiles, windows, tabs and native calls.

use axum::{
    Json, Router,
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::IntoResponse,
    routing::get,
};
use browseros_core::NativeCapabilities;
use claw_server::{
    AppState, build_router,
    config::{Behavior, Config, NativeIdentity},
    services::{
        decisions::Decisions,
        neo::{EngineLaunch, EngineState},
    },
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{net::TcpListener, sync::broadcast, task::JoinHandle};

#[derive(Clone)]
pub(super) struct SyntheticProfile {
    id: String,
    name: String,
    directory: String,
    loaded: bool,
    context_id: Option<String>,
}

#[derive(Clone)]
pub(super) struct SyntheticWindow {
    pub(super) id: i64,
    pub(super) window_type: String,
    pub(super) is_active: bool,
    pub(super) is_visible: bool,
    pub(super) legacy_directory: Option<String>,
    pub(super) profile_id: Option<String>,
    pub(super) live_context_id: Option<String>,
}

#[derive(Clone)]
pub(super) struct SyntheticTab {
    pub(super) tab_id: i64,
    target_id: String,
    pub(super) window_id: i64,
    pub(super) group_id: Option<String>,
    pub(super) url: String,
    title: String,
    is_active: bool,
    pub(super) is_hidden: bool,
    legacy_directory: Option<String>,
    pub(super) profile_id: Option<String>,
    live_context_id: Option<String>,
}

#[derive(Clone)]
pub(super) struct SyntheticGroup {
    pub(super) group_id: String,
    pub(super) window_id: i64,
    pub(super) title: String,
}

#[derive(Clone, Debug)]
pub(super) struct RecordedCall {
    pub(super) method: String,
    pub(super) params: Value,
}

struct MethodHold {
    method: String,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

pub(super) const SCREENSHOT_OVERLAY: &str = "data-browseros-screenshot-annotation";

pub(super) struct ScreenshotFixture {
    pub(super) picture: Result<String, String>,
    pub(super) scroll_y: f64,
}

impl ScreenshotFixture {
    fn reply(&mut self, method: &str, params: &Value) -> Option<Result<Value, String>> {
        let expression = params["expression"].as_str().unwrap_or_default();
        let value = match method {
            "Accessibility.getFullAXTree" => json!({"nodes": [
                {"nodeId":"root", "role":{"type":"role","value":"RootWebArea"}, "childIds":["button"]},
                {"nodeId":"button", "role":{"type":"role","value":"button"},
                 "name":{"type":"computedString","value":"Apply"}, "backendDOMNodeId":42}
            ]}),
            "DOMSnapshot.captureSnapshot" => {
                json!({"documents":[{"nodes":{"backendNodeId":[1]}}],"strings":[]})
            }
            "DOM.resolveNode" => json!({"object":{"objectId":"button"}}),
            "Input.dispatchMouseEvent" if params["type"] == "mouseWheel" => {
                self.scroll_y += params["deltaY"].as_f64()?;
                json!({})
            }
            "Runtime.callFunctionOn" if params["objectId"] == "button" => json!({
                "result": {"type":"object","value":{"x":23.5,"y":70.0-self.scroll_y,"width":100,"height":28}}
            }),
            "Runtime.evaluate" if expression.contains("window.innerWidth") => json!({
                "result": {"type":"object","value":{"x":0,"y":0,"width":640,"height":480}}
            }),
            "Runtime.evaluate" if expression == "window.devicePixelRatio" => {
                json!({"result":{"type":"number","value":2}})
            }
            "Runtime.evaluate" if expression.contains(SCREENSHOT_OVERLAY) => {
                json!({"result":{"type":"boolean","value":true}})
            }
            "Page.captureScreenshot" if params["format"] == "png" => {
                return Some(self.picture.clone().map(|data| json!({"data":data})));
            }
            _ => return None,
        };
        Some(Ok(value))
    }
}

#[derive(Default)]
pub(super) struct SavedFixture {
    pub(super) loader: Option<&'static str>,
    pub(super) malformed: bool,
}

impl SavedFixture {
    fn reply(&self, method: &str, params: &Value) -> Option<Result<Value, String>> {
        let login = json!({"credentialId":"login-id","username":"example","site":"https://example.test","stores":["profile"]});
        let card = json!({"cardId":"card-id","network":"visa","lastFour":"1111","expiryMonth":12,"expiryYear":2040,"expired":false,"name":"Test","kind":"local","cvcSaved":true});
        let mut result = match method {
            "Page.getFrameTree" => {
                return Some(Ok(json!({"frameTree":{"frame":{
                    "id":"main","loaderId":self.loader,"url":"about:blank","securityOrigin":"://","mimeType":"text/html"
                }}})));
            }
            // Deliberately allow the ordinary typing probe. Native holds must
            // protect even a form the probe does not recognize.
            "Runtime.evaluate"
                if params["expression"]
                    .as_str()
                    .is_some_and(|s| s.contains("canShowDocument")) =>
            {
                return Some(Ok(json!({"result":{"type":"boolean","value":true}})));
            }
            "Page.captureScreenshot" => return Some(Ok(json!({"data":"cGl4ZWxz"}))),
            "Passwords.getContext" | "Payments.getContext" => {
                return Some(Ok(json!({"context":{"documentId":"native-document"}})));
            }
            "Passwords.listCredentials" => json!({"credentials":[login],"total":1}),
            "Payments.listCards" => json!({"cards":[card]}),
            "Passwords.addCredential" => json!({"credential":login,"status":"saved"}),
            "Payments.addCard" => json!({"card":card,"status":"saved"}),
            "Passwords.fillCredential" => {
                json!({"status":"filled","filledFields":["username","password"]})
            }
            "Payments.fillCard" if params["cardId"] == "locked" => {
                return Some(Err("payments:reauth_required".into()));
            }
            "Payments.fillCard" => {
                json!({"status":"filled","network":"visa","lastFour":"1111","source":if params["cardId"].is_string() {"saved"} else {"supplied"},"filledFields":["number","expiry"],"missingFields":["cvc"]})
            }
            "Payments.cancelOperation" | "Passwords.cancelOperation" => return Some(Ok(json!({}))),
            _ => return None,
        };
        if self.malformed {
            match method {
                "Passwords.listCredentials" => {
                    result["credentials"][0]["password"] = json!("synthetic-password-only")
                }
                "Payments.listCards" => result["cards"][0]["lastFour"] = json!("4111111111111111"),
                _ => {}
            }
        }
        result["browserProfileId"] = json!("default");
        if params["documentId"] == "native-document" {
            result["origin"] = json!("https://example.test");
        } else if params["browserContextId"] != "ctx-default" {
            return Some(Err("invalid scope".into()));
        }
        Some(Ok(json!({"result":result})))
    }
}

#[allow(dead_code)]
#[derive(Default)]
pub(super) struct UploadFixture {
    pub(super) expected_selector: Option<String>,
    pub(super) attached: Vec<(String, Vec<u8>)>,
}

impl UploadFixture {
    fn reply(
        &mut self,
        method: &str,
        params: &Value,
        frame_id: &str,
        tab_url: &str,
    ) -> Option<Result<Value, String>> {
        match method {
            "Page.getFrameTree" => Some(Ok(json!({
                "frameTree": {
                    "frame": {
                        "id": frame_id,
                        "loaderId": "loader-1",
                        "url": tab_url,
                        "securityOrigin": "://",
                        "mimeType": "text/html",
                    }
                }
            }))),
            "Runtime.evaluate" if params["expression"] == "globalThis" => Some(Ok(json!({
                "result": {
                    "type": "object",
                    "objectId": "world-global-1",
                }
            }))),
            "Runtime.callFunctionOn" => {
                let first = &params["arguments"][0]["value"];
                if let Some(frame_seq) = first.get("frameSeq").and_then(Value::as_u64) {
                    let reply = json!({
                        "kind": "described",
                        "protocol": 53,
                        "seq": frame_seq,
                        "url": tab_url,
                    });
                    return Some(Ok(json!({
                        "result": { "type": "string", "value": reply.to_string() }
                    })));
                }
                let op = first["request"]["op"].as_str()?;
                match op {
                    "describe" => {
                        let reply = json!({
                            "kind": "described",
                            "protocol": 53,
                            "seq": 0,
                            "url": tab_url,
                        });
                        Some(Ok(json!({
                            "result": { "type": "string", "value": reply.to_string() }
                        })))
                    }
                    "read" if first["request"]["read"]["kind"] == "fileInput" => {
                        if let Some(expected) = &self.expected_selector {
                            let target_str = first["request"]["target"].to_string();
                            if !target_str.contains(expected.as_str()) {
                                return Some(Ok(json!({
                                    "result": {
                                        "type": "string",
                                        "value": json!({ "kind": "none" }).to_string(),
                                    }
                                })));
                            }
                        }
                        let reply = json!({
                            "kind": "read",
                            "value": { "pin": 1, "target": 1, "takesPaths": true },
                        });
                        Some(Ok(json!({
                            "result": { "type": "string", "value": reply.to_string() }
                        })))
                    }
                    "pinned" => Some(Ok(json!({
                        "result": {
                            "type": "object",
                            "subtype": "node",
                            "objectId": "file-input-node-1",
                        }
                    }))),
                    _ => None,
                }
            }
            "DOM.setFileInputFiles" => {
                let files = match params["files"].as_array() {
                    Some(files) => files,
                    None => return Some(Err("missing files array".to_owned())),
                };
                for item in files {
                    let Some(path) = item.as_str() else {
                        return Some(Err("non-string file path".to_owned()));
                    };
                    match std::fs::read(path) {
                        Ok(bytes) => self.attached.push((path.to_owned(), bytes)),
                        Err(err) => return Some(Err(format!("failed to read {path}: {err}"))),
                    }
                }
                Some(Ok(json!({})))
            }
            _ => None,
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug, Default)]
pub(super) struct LoadedBookingDoc {
    pub(super) book_action: Option<String>,
    pub(super) booking_ref: Option<String>,
    pub(super) showtime: Option<String>,
}

/// Parses the local booking/order test HTML served by the axum booking site so
/// Playwright `click`, `innerText`, and `getAttribute` reflect real HTTP responses.
#[allow(dead_code)]
pub(super) fn parse_booking_html(html: &str) -> LoadedBookingDoc {
    let book_action = if html.contains(">Book</button>") {
        extract_attr_after(html, "<form", "action=\"")
    } else {
        None
    };
    let booking_ref = extract_inner_text(html, "data-testid=\"booking-ref\"");
    let showtime = extract_attr_after(html, "data-testid=\"showtime\"", "datetime=\"");
    LoadedBookingDoc {
        book_action,
        booking_ref,
        showtime,
    }
}

fn extract_attr_after(html: &str, marker: &str, attr_prefix: &str) -> Option<String> {
    let start = html.find(marker)?;
    let tail = &html[start..];
    let tag_end = tail.find('>')?;
    let tag = &tail[..tag_end];
    let attr_start = tag.find(attr_prefix)? + attr_prefix.len();
    let rest = &tag[attr_start..];
    let attr_end = rest.find('"')?;
    Some(rest[..attr_end].to_owned())
}

fn extract_inner_text(html: &str, marker: &str) -> Option<String> {
    let start = html.find(marker)?;
    let tail = &html[start..];
    let open_end = tail.find('>')? + 1;
    let content = &tail[open_end..];
    let close = content.find('<')?;
    Some(content[..close].trim().to_owned())
}

/// Synthetic CDP responder wired to a real local HTTP booking & order server:
/// `Page.navigate` fetches the real HTML page, clicking the `Book` button sends a real
/// HTTP POST that increments the server's submit counter and loads the confirmation HTML,
/// and `booking-ref` / `showtime` reads answer strictly from the fetched HTML.
#[allow(dead_code)]
pub(super) struct BookingFixture {
    pub(super) origin: String,
    pub(super) docs: std::collections::HashMap<i64, LoadedBookingDoc>,
    pub(super) armed_book_tabs: std::collections::HashSet<i64>,
    pub(super) moves: u64,
}

#[allow(dead_code)]
impl BookingFixture {
    pub(super) fn new(origin: impl Into<String>) -> Self {
        Self {
            origin: origin.into(),
            docs: std::collections::HashMap::new(),
            armed_book_tabs: std::collections::HashSet::new(),
            moves: 0,
        }
    }

    fn reply(
        &mut self,
        tab_id: Option<i64>,
        method: &str,
        params: &Value,
        frame_id: &str,
        tab_url: &str,
    ) -> Option<Result<Value, String>> {
        // Only answer booking/order pages on the configured local origin (never cockpit tabs).
        if !tab_url.starts_with(self.origin.as_str()) {
            return None;
        }
        match method {
            "Page.getFrameTree" => Some(Ok(json!({
                "frameTree": {
                    "frame": {
                        "id": frame_id,
                        "loaderId": "loader-booking",
                        "url": tab_url,
                        "securityOrigin": self.origin,
                        "mimeType": "text/html",
                    }
                }
            }))),
            "Page.getLayoutMetrics" => Some(Ok(json!({
                "cssLayoutViewport": { "pageX": 0, "pageY": 0, "clientWidth": 1280, "clientHeight": 800 },
                "cssVisualViewport": { "offsetX": 0, "offsetY": 0, "pageX": 0, "pageY": 0, "clientWidth": 1280, "clientHeight": 800, "scale": 1.0, "zoom": 1.0 },
                "cssContentSize": { "x": 0, "y": 0, "width": 1280, "height": 800 },
            }))),
            "DOM.getContentQuads" => Some(Ok(json!({
                "quads": [[10.0, 10.0, 90.0, 10.0, 90.0, 42.0, 10.0, 42.0]],
            }))),
            "Runtime.evaluate" if params["expression"] == "globalThis" => Some(Ok(json!({
                "result": {
                    "type": "object",
                    "objectId": "world-global-booking",
                }
            }))),
            "Input.dispatchMouseEvent" => {
                if params["type"] == "mouseMoved" {
                    self.moves += 1;
                }
                Some(Ok(json!({})))
            }
            "Runtime.callFunctionOn" => {
                let first = &params["arguments"][0]["value"];
                if let Some(frame_seq) = first.get("frameSeq").and_then(Value::as_u64) {
                    let reply = json!({
                        "kind": "described",
                        "protocol": 53,
                        "seq": frame_seq,
                        "url": tab_url,
                    });
                    return Some(Ok(json!({
                        "result": { "type": "string", "value": reply.to_string() }
                    })));
                }
                let op = first["request"]["op"].as_str()?;
                let doc = tab_id.and_then(|id| self.docs.get(&id));
                match op {
                    "describe" => {
                        let reply = json!({
                            "kind": "described",
                            "protocol": 53,
                            "seq": 0,
                            "url": tab_url,
                        });
                        Some(Ok(json!({
                            "result": { "type": "string", "value": reply.to_string() }
                        })))
                    }
                    "moves" => Some(Ok(json!({
                        "result": {
                            "type": "string",
                            "value": json!({ "kind": "moves", "moves": self.moves }).to_string()
                        }
                    }))),
                    "act" => {
                        let target = &first["request"]["target"];
                        let is_pinned = target.get("pin").is_some();
                        let target_str = target.to_string();
                        let has_book = doc.and_then(|d| d.book_action.as_ref()).is_some();
                        if !has_book || (!is_pinned && !target_str.contains("Book")) {
                            return Some(Ok(json!({
                                "result": {
                                    "type": "string",
                                    "value": json!({ "kind": "none" }).to_string()
                                }
                            })));
                        }
                        let rect = json!({ "x": 10.0, "y": 10.0, "width": 80.0, "height": 32.0 });
                        let point = json!({ "x": 50.0, "y": 26.0 });
                        let reply = if first["request"]["arm"].is_object() {
                            if let Some(id) = tab_id {
                                self.armed_book_tabs.insert(id);
                            }
                            json!({
                                "kind": "armed",
                                "rect": rect,
                                "point": point,
                                "token": first["request"]["arm"]["token"],
                            })
                        } else {
                            json!({
                                "kind": "measured",
                                "pin": 1,
                                "rect": rect,
                                "point": point,
                                "inView": true,
                                "transformed": false,
                            })
                        };
                        Some(Ok(json!({
                            "result": { "type": "string", "value": reply.to_string() }
                        })))
                    }
                    "verdict" | "disarm" => Some(Ok(json!({
                        "result": {
                            "type": "string",
                            "value": json!({ "kind": "verdict", "hit": "done" }).to_string()
                        }
                    }))),
                    "pinned" => Some(Ok(json!({
                        "result": {
                            "type": "object",
                            "subtype": "node",
                            "objectId": "book-button-node-1",
                        }
                    }))),
                    "read" => {
                        let target_str = first["request"]["target"].to_string();
                        let read_kind = first["request"]["read"]["kind"].as_str();
                        let value = match read_kind {
                            Some("innerText") if target_str.contains("booking-ref") => {
                                doc.and_then(|d| d.booking_ref.as_deref())
                            }
                            Some("attribute")
                                if first["request"]["read"]["name"] == "datetime"
                                    && target_str.contains("showtime") =>
                            {
                                doc.and_then(|d| d.showtime.as_deref())
                            }
                            _ => None,
                        };
                        let reply = match value {
                            Some(text) => json!({ "kind": "read", "value": text }),
                            None => json!({ "kind": "none" }),
                        };
                        Some(Ok(json!({
                            "result": { "type": "string", "value": reply.to_string() }
                        })))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

pub(super) struct World {
    pub(super) saved: Option<SavedFixture>,
    pub(super) screenshot: Option<ScreenshotFixture>,
    pub(super) upload: Option<UploadFixture>,
    pub(super) booking: Option<BookingFixture>,
    pub(super) evaluation: Option<(String, String)>,
    pub(super) console_history: Vec<Value>,
    profiles: Vec<SyntheticProfile>,
    windows: Vec<SyntheticWindow>,
    pub(super) tabs: Vec<SyntheticTab>,
    pub(super) groups: Vec<SyntheticGroup>,
    pub(super) calls: Vec<RecordedCall>,
    pub(super) omit_legacy_directory_on_create: bool,
    pub(super) extra_history: Vec<Value>,
    pub(super) navigation_history: std::collections::HashMap<i64, (i64, Vec<String>)>,
    session_tabs: std::collections::HashMap<String, i64>,
    delay_next_get_profiles: Option<Duration>,
    delay_next_load_profile: Option<Duration>,
    catalog_reads: usize,
    omit_profile_on_catalog: Option<(usize, String)>,
    fail_next_get_tabs: bool,
    fail_next_update_tab_group: Option<String>,
    hold_next: Option<MethodHold>,
    next_window_id: i64,
    next_tab_id: i64,
    next_session_id: i64,
}

impl World {
    pub(super) fn new(
        profiles: Vec<SyntheticProfile>,
        windows: Vec<SyntheticWindow>,
        tabs: Vec<SyntheticTab>,
    ) -> Self {
        Self {
            saved: None,
            screenshot: None,
            upload: None,
            booking: None,
            evaluation: None,
            console_history: Vec::new(),
            profiles,
            windows,
            tabs,
            groups: Vec::new(),
            calls: Vec::new(),
            omit_legacy_directory_on_create: false,
            extra_history: Vec::new(),
            navigation_history: std::collections::HashMap::new(),
            session_tabs: std::collections::HashMap::new(),
            delay_next_get_profiles: None,
            delay_next_load_profile: None,
            catalog_reads: 0,
            omit_profile_on_catalog: None,
            fail_next_get_tabs: false,
            fail_next_update_tab_group: None,
            hold_next: None,
            next_window_id: 100,
            next_tab_id: 500,
            next_session_id: 1,
        }
    }

    fn focused_window(&self) -> Option<&SyntheticWindow> {
        self.windows
            .iter()
            .find(|window| window.is_active)
            .or_else(|| self.windows.last())
    }

    fn window_json(&self, window: &SyntheticWindow) -> Value {
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .filter(|tab| tab.window_id == window.id)
            .collect();
        let active_tab = tabs
            .iter()
            .find(|tab| tab.is_active)
            .or_else(|| tabs.first());
        let mut out = json!({
            "windowId": window.id,
            "windowType": window.window_type,
            "bounds": {"left": 0, "top": 0, "width": 1280, "height": 800},
            "isActive": window.is_active,
            "isVisible": window.is_visible,
            "tabCount": tabs.len(),
        });
        if let Some(active) = active_tab {
            out["activeTabId"] = json!(active.tab_id);
        }
        if let Some(dir) = &window.legacy_directory {
            out["browserContextId"] = json!(dir);
        }
        if let Some(profile_id) = &window.profile_id {
            out["browserProfileId"] = json!(profile_id);
        }
        if let Some(context_id) = &window.live_context_id {
            out["liveBrowserContextId"] = json!(context_id);
        }
        out
    }

    fn tab_json(&self, tab: &SyntheticTab) -> Value {
        let mut out = json!({
            "tabId": tab.tab_id,
            "targetId": tab.target_id,
            "windowId": tab.window_id,
            "url": tab.url,
            "title": tab.title,
            "isActive": tab.is_active,
            "isLoading": false,
            "loadProgress": 1.0,
            "isPinned": false,
            "isHidden": tab.is_hidden,
            "index": 0,
        });
        if let Some(dir) = &tab.legacy_directory {
            out["browserContextId"] = json!(dir);
        }
        if let Some(group_id) = &tab.group_id {
            out["groupId"] = json!(group_id);
        }
        if let Some(profile_id) = &tab.profile_id {
            out["browserProfileId"] = json!(profile_id);
        }
        if let Some(context_id) = &tab.live_context_id {
            out["liveBrowserContextId"] = json!(context_id);
        }
        out
    }

    fn target_info(&self, tab: &SyntheticTab) -> Value {
        let mut info = json!({
            "targetId": tab.target_id,
            "type": "page",
            "tabId": tab.tab_id,
            "windowId": tab.window_id,
            "title": tab.title,
            "url": tab.url,
            "attached": false,
            "canAccessOpener": false,
        });
        if let Some(context_id) = &tab.live_context_id {
            info["browserContextId"] = json!(context_id);
        }
        info
    }

    fn handle(&mut self, method: &str, params: &Value) -> Result<(Value, Vec<Value>), String> {
        self.handle_on_session(None, method, params)
    }

    fn handle_on_session(
        &mut self,
        session_id: Option<&str>,
        method: &str,
        params: &Value,
    ) -> Result<(Value, Vec<Value>), String> {
        // A native request can carry private form values. Record only its method.
        if let Some(fixture) = &self.saved
            && let Some(reply) = fixture.reply(method, params)
        {
            self.calls.push(RecordedCall {
                method: method.to_owned(),
                params: Value::Null,
            });
            return reply.map(|result| (result, Vec::new()));
        }
        self.calls.push(RecordedCall {
            method: method.to_owned(),
            params: params.clone(),
        });
        if let Some(fixture) = &mut self.screenshot
            && let Some(reply) = fixture.reply(method, params)
        {
            return reply.map(|value| (value, Vec::new()));
        }
        if self.upload.is_some() {
            let (frame_id, tab_url) = session_id
                .and_then(|sid| self.session_tabs.get(sid).copied())
                .and_then(|tab_id| self.tabs.iter().find(|tab| tab.tab_id == tab_id))
                .map(|tab| (tab.target_id.clone(), tab.url.clone()))
                .unwrap_or_else(|| ("frame-main".to_owned(), "about:blank".to_owned()));
            if let Some(fixture) = &mut self.upload
                && let Some(reply) = fixture.reply(method, params, &frame_id, &tab_url)
            {
                return reply.map(|value| (value, Vec::new()));
            }
        }
        if self.booking.is_some() {
            let tab_id = session_id.and_then(|sid| self.session_tabs.get(sid).copied());
            let (frame_id, tab_url) = tab_id
                .and_then(|id| self.tabs.iter().find(|tab| tab.tab_id == id))
                .map(|tab| (tab.target_id.clone(), tab.url.clone()))
                .unwrap_or_else(|| ("frame-main".to_owned(), "about:blank".to_owned()));
            if let Some(fixture) = &mut self.booking
                && let Some(reply) = fixture.reply(tab_id, method, params, &frame_id, &tab_url)
            {
                return reply.map(|value| (value, Vec::new()));
            }
        }
        match method {
            "Browser.getVersion" => Ok((
                json!({
                    "protocolVersion": "1.3",
                    "product": "BrowserOS/0.54.0.2",
                    "userAgent": "BrowserOS/0.54.0.2",
                }),
                Vec::new(),
            )),
            "Browser.getProfiles" => {
                self.catalog_reads += 1;
                let omitted = self
                    .omit_profile_on_catalog
                    .as_ref()
                    .and_then(|(at, id)| (*at == self.catalog_reads).then_some(id.as_str()));
                let profiles: Vec<Value> = self
                    .profiles
                    .iter()
                    .filter(|profile| omitted != Some(profile.id.as_str()))
                    .map(|profile| {
                        let mut row = json!({
                            "browserProfileId": profile.id,
                            "name": profile.name,
                            "directory": profile.directory,
                            "loaded": profile.loaded,
                        });
                        if let Some(context_id) = &profile.context_id {
                            row["browserContextId"] = json!(context_id);
                        }
                        row
                    })
                    .collect();
                Ok((json!({ "profiles": profiles }), Vec::new()))
            }
            "Browser.loadProfile" => {
                let id = params["browserProfileId"]
                    .as_str()
                    .ok_or_else(|| "missing browserProfileId".to_owned())?;
                let profile = self
                    .profiles
                    .iter_mut()
                    .find(|profile| profile.id == id)
                    .ok_or_else(|| format!("profile not found: {id}"))?;
                let initiated = !profile.loaded;
                profile.loaded = true;
                if profile.context_id.is_none() {
                    profile.context_id = Some(format!("ctx-{id}"));
                }
                let reply = json!({
                    "profile": {
                        "browserProfileId": profile.id,
                        "name": profile.name,
                        "directory": profile.directory,
                        "loaded": profile.loaded,
                        "browserContextId": profile.context_id,
                    },
                    "loaded": initiated,
                });
                Ok((reply, Vec::new()))
            }
            "Browser.getWindows" => {
                let windows: Vec<Value> = self
                    .windows
                    .iter()
                    .map(|window| self.window_json(window))
                    .collect();
                Ok((json!({ "windows": windows }), Vec::new()))
            }
            "Browser.createWindow" => {
                let requested_context = params["browserContextId"].as_str();
                let profile = if let Some(context_id) = requested_context {
                    self.profiles
                        .iter()
                        .find(|profile| profile.context_id.as_deref() == Some(context_id))
                        .cloned()
                } else {
                    self.focused_window()
                        .and_then(|window| window.profile_id.as_deref())
                        .and_then(|id| self.profiles.iter().find(|profile| profile.id == id))
                        .cloned()
                        .or_else(|| self.profiles.iter().find(|profile| profile.loaded).cloned())
                };
                let window_id = self.next_window_id;
                self.next_window_id += 1;
                let tab_id = self.next_tab_id;
                self.next_tab_id += 1;
                let target_id = format!("target-{tab_id}");
                let legacy_directory = if self.omit_legacy_directory_on_create {
                    None
                } else {
                    profile
                        .as_ref()
                        .map(|profile| profile.directory.clone())
                        .or_else(|| self.profiles.is_empty().then(|| "Default".to_owned()))
                };
                let profile_id = profile.as_ref().map(|profile| profile.id.clone());
                let live_context_id = profile
                    .as_ref()
                    .and_then(|profile| profile.context_id.clone());
                let window = SyntheticWindow {
                    id: window_id,
                    window_type: params["windowType"].as_str().unwrap_or("normal").to_owned(),
                    is_active: false,
                    is_visible: true,
                    legacy_directory: legacy_directory.clone(),
                    profile_id: profile_id.clone(),
                    live_context_id: live_context_id.clone(),
                };
                let tab = SyntheticTab {
                    tab_id,
                    target_id,
                    window_id,
                    group_id: None,
                    url: params["url"]
                        .as_str()
                        .unwrap_or("chrome://newtab/")
                        .to_owned(),
                    title: "New Tab".to_owned(),
                    is_active: true,
                    is_hidden: false,
                    legacy_directory,
                    profile_id,
                    live_context_id,
                };
                self.windows.push(window.clone());
                self.tabs.push(tab.clone());
                let event = json!({
                    "method": "Target.targetCreated",
                    "params": { "targetInfo": self.target_info(&tab) }
                });
                Ok((json!({ "window": self.window_json(&window) }), vec![event]))
            }
            "Browser.closeWindow" => {
                let window_id = params["windowId"]
                    .as_i64()
                    .ok_or_else(|| "missing windowId".to_owned())?;
                self.windows.retain(|window| window.id != window_id);
                let removed: Vec<_> = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.window_id == window_id)
                    .map(|tab| tab.target_id.clone())
                    .collect();
                self.tabs.retain(|tab| tab.window_id != window_id);
                let events = removed
                    .into_iter()
                    .map(|target_id| {
                        json!({
                            "method": "Target.targetDestroyed",
                            "params": { "targetId": target_id }
                        })
                    })
                    .collect();
                Ok((json!({}), events))
            }
            "Browser.getTabs" => {
                if self.fail_next_get_tabs {
                    return Err("synthetic getTabs inventory failure".to_owned());
                }
                let window_filter = params["windowId"].as_i64();
                let tabs: Vec<Value> = self
                    .tabs
                    .iter()
                    .filter(|tab| match window_filter {
                        Some(id) => tab.window_id == id,
                        None => params["includeHidden"] == true || !tab.is_hidden,
                    })
                    .map(|tab| self.tab_json(tab))
                    .collect();
                Ok((json!({ "tabs": tabs }), Vec::new()))
            }
            "Browser.getTabInfo" => {
                let tab_id = params["tabId"].as_i64();
                let target_id = params["targetId"].as_str();
                let tab = self
                    .tabs
                    .iter()
                    .find(|tab| {
                        tab_id.is_some_and(|id| tab.tab_id == id)
                            || target_id.is_some_and(|id| tab.target_id == id)
                    })
                    .cloned()
                    .ok_or_else(|| "No tab with given id".to_owned())?;
                Ok((json!({ "tab": self.tab_json(&tab) }), Vec::new()))
            }
            "Browser.getActiveTab" => {
                let window = if let Some(window_id) = params["windowId"].as_i64() {
                    self.windows.iter().find(|window| window.id == window_id)
                } else {
                    self.focused_window()
                };
                let tab = window.and_then(|window| {
                    self.tabs
                        .iter()
                        .find(|tab| tab.window_id == window.id && tab.is_active)
                        .or_else(|| self.tabs.iter().find(|tab| tab.window_id == window.id))
                });
                let reply = match tab {
                    Some(tab) => json!({ "tab": self.tab_json(tab) }),
                    None => json!({ "tab": Value::Null }),
                };
                Ok((reply, Vec::new()))
            }
            "Browser.createTab" => {
                let window = if let Some(window_id) = params["windowId"].as_i64() {
                    self.windows
                        .iter()
                        .find(|window| window.id == window_id)
                        .cloned()
                        .ok_or_else(|| format!("window not found: {window_id}"))?
                } else if let Some(context_id) = params["browserContextId"].as_str() {
                    self.windows
                        .iter()
                        .find(|window| {
                            window.window_type == "normal"
                                && window.live_context_id.as_deref() == Some(context_id)
                        })
                        .cloned()
                        .ok_or_else(|| format!("no window for context {context_id}"))?
                } else {
                    self.focused_window()
                        .cloned()
                        .ok_or_else(|| "no window available".to_owned())?
                };
                let tab_id = self.next_tab_id;
                self.next_tab_id += 1;
                let target_id = format!("target-{tab_id}");
                let activate = params["background"] == false;
                if activate {
                    for existing in self
                        .tabs
                        .iter_mut()
                        .filter(|existing| existing.window_id == window.id)
                    {
                        existing.is_active = false;
                    }
                }
                let tab = SyntheticTab {
                    tab_id,
                    target_id,
                    window_id: window.id,
                    group_id: None,
                    url: params["url"].as_str().unwrap_or("about:blank").to_owned(),
                    title: String::new(),
                    is_active: activate,
                    is_hidden: false,
                    legacy_directory: window.legacy_directory.clone(),
                    profile_id: window.profile_id.clone(),
                    live_context_id: window.live_context_id.clone(),
                };
                self.tabs.push(tab.clone());
                let event = json!({
                    "method": "Target.targetCreated",
                    "params": { "targetInfo": self.target_info(&tab) }
                });
                Ok((json!({ "tab": self.tab_json(&tab) }), vec![event]))
            }
            "Browser.closeTab" | "Target.closeTarget" => {
                let tab_id = params["tabId"].as_i64();
                let target_id = params["targetId"].as_str();
                let mut closed = None;
                let mut closed_window = None;
                self.tabs.retain(|tab| {
                    let hit = tab_id.is_some_and(|id| tab.tab_id == id)
                        || target_id.is_some_and(|id| tab.target_id == id);
                    if hit {
                        closed = Some(tab.target_id.clone());
                        closed_window = Some(tab.window_id);
                    }
                    !hit
                });
                if let Some(window_id) = closed_window
                    && !self.tabs.iter().any(|tab| tab.window_id == window_id)
                {
                    self.windows.retain(|window| window.id != window_id);
                }
                let events = closed
                    .into_iter()
                    .map(|target_id| {
                        json!({
                            "method": "Target.targetDestroyed",
                            "params": { "targetId": target_id }
                        })
                    })
                    .collect();
                Ok((json!({}), events))
            }
            "Browser.getTabGroups" => {
                let groups: Vec<Value> = self
                    .groups
                    .iter()
                    .filter_map(|group| {
                        let tab_ids: Vec<i64> = self
                            .tabs
                            .iter()
                            .filter(|tab| tab.group_id.as_deref() == Some(group.group_id.as_str()))
                            .map(|tab| tab.tab_id)
                            .collect();
                        (!tab_ids.is_empty()).then(|| {
                            json!({
                                "groupId": group.group_id,
                                "windowId": group.window_id,
                                "tabIds": tab_ids,
                                "title": group.title,
                                "color": "blue",
                                "collapsed": false,
                            })
                        })
                    })
                    .collect();
                Ok((json!({ "groups": groups }), Vec::new()))
            }
            "Browser.createTabGroup" => {
                let tab_ids: Vec<i64> = params["tabIds"]
                    .as_array()
                    .map(|items| items.iter().filter_map(Value::as_i64).collect())
                    .unwrap_or_default();
                let first_tab = tab_ids
                    .first()
                    .and_then(|id| self.tabs.iter().find(|tab| tab.tab_id == *id))
                    .ok_or_else(|| "no tabs for group".to_owned())?;
                let window_id = first_tab.window_id;
                let group_id = format!("grp-{}", self.next_session_id);
                self.next_session_id += 1;
                let title = params["title"].as_str().unwrap_or("Group").to_owned();
                for tab in &mut self.tabs {
                    if tab_ids.contains(&tab.tab_id) {
                        tab.group_id = Some(group_id.clone());
                    }
                }
                self.groups.push(SyntheticGroup {
                    group_id: group_id.clone(),
                    window_id,
                    title: title.clone(),
                });
                Ok((
                    json!({
                        "group": {
                            "groupId": group_id,
                            "windowId": window_id,
                            "tabIds": tab_ids,
                            "title": title,
                            "color": "blue",
                            "collapsed": false,
                        }
                    }),
                    Vec::new(),
                ))
            }
            "Browser.addTabsToGroup" => {
                let group_id = params["groupId"]
                    .as_str()
                    .ok_or_else(|| "missing groupId".to_owned())?;
                let tab_ids: Vec<i64> = params["tabIds"]
                    .as_array()
                    .map(|items| items.iter().filter_map(Value::as_i64).collect())
                    .unwrap_or_default();
                let group = self
                    .groups
                    .iter()
                    .find(|group| group.group_id == group_id)
                    .cloned()
                    .ok_or_else(|| format!("group not found: {group_id}"))?;
                for tab in &mut self.tabs {
                    if tab_ids.contains(&tab.tab_id) {
                        tab.group_id = Some(group_id.to_owned());
                    }
                }
                let members: Vec<i64> = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.group_id.as_deref() == Some(group_id))
                    .map(|tab| tab.tab_id)
                    .collect();
                Ok((
                    json!({
                        "group": {
                            "groupId": group_id,
                            "windowId": group.window_id,
                            "tabIds": members,
                            "title": group.title,
                            "color": "blue",
                            "collapsed": false,
                        }
                    }),
                    Vec::new(),
                ))
            }
            "Browser.updateTabGroup" => {
                let group_id = params["groupId"]
                    .as_str()
                    .ok_or_else(|| "missing groupId".to_owned())?;
                if params.get("title").is_some()
                    && self.fail_next_update_tab_group.as_deref() == Some(group_id)
                {
                    self.fail_next_update_tab_group = None;
                    return Err("synthetic transient rename failure".to_owned());
                }
                let group = self
                    .groups
                    .iter_mut()
                    .find(|group| group.group_id == group_id)
                    .ok_or_else(|| format!("group not found: {group_id}"))?;
                if let Some(title) = params["title"].as_str() {
                    group.title = title.to_owned();
                }
                let window_id = group.window_id;
                let title = group.title.clone();
                let tab_ids: Vec<i64> = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.group_id.as_deref() == Some(group_id))
                    .map(|tab| tab.tab_id)
                    .collect();
                Ok((
                    json!({
                        "group": {
                            "groupId": group_id,
                            "windowId": window_id,
                            "tabIds": tab_ids,
                            "title": title,
                            "color": "blue",
                            "collapsed": false,
                        }
                    }),
                    Vec::new(),
                ))
            }
            "Browser.closeTabGroup" => {
                let group_id = params["groupId"]
                    .as_str()
                    .ok_or_else(|| "missing groupId".to_owned())?;
                let removed: Vec<(String, i64)> = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.group_id.as_deref() == Some(group_id))
                    .map(|tab| (tab.target_id.clone(), tab.window_id))
                    .collect();
                self.tabs
                    .retain(|tab| tab.group_id.as_deref() != Some(group_id));
                self.groups.retain(|group| group.group_id != group_id);
                let mut touched_windows: Vec<i64> = removed.iter().map(|(_, wid)| *wid).collect();
                touched_windows.sort_unstable();
                touched_windows.dedup();
                for window_id in touched_windows {
                    if !self.tabs.iter().any(|tab| tab.window_id == window_id) {
                        self.windows.retain(|window| window.id != window_id);
                    }
                }
                let events = removed
                    .into_iter()
                    .map(|(target_id, _)| {
                        json!({
                            "method": "Target.targetDestroyed",
                            "params": { "targetId": target_id }
                        })
                    })
                    .collect();
                Ok((json!({}), events))
            }
            "History.getRecent" => {
                let context_id = params["browserContextId"].as_str();
                let profile = if let Some(context_id) = context_id {
                    self.profiles
                        .iter()
                        .find(|profile| profile.context_id.as_deref() == Some(context_id))
                } else {
                    self.focused_window()
                        .and_then(|window| window.profile_id.as_deref())
                        .and_then(|id| self.profiles.iter().find(|profile| profile.id == id))
                };
                let (dir, name) = profile.map_or(("unknown", "unknown"), |profile| {
                    (profile.directory.as_str(), profile.name.as_str())
                });
                let mut entries = vec![json!({
                    "url": format!("https://{}.synthetic.test/history", dir.to_ascii_lowercase().replace(' ', "-")),
                    "title": format!("{name} Synthetic History"),
                    "visitCount": 1,
                    "lastVisitTime": 1_700_000_000_000_i64,
                })];
                entries.extend(self.extra_history.iter().cloned());
                Ok((json!({ "entries": entries }), Vec::new()))
            }
            "Target.getTargets" => {
                let infos: Vec<Value> = self.tabs.iter().map(|tab| self.target_info(tab)).collect();
                Ok((json!({ "targetInfos": infos }), Vec::new()))
            }
            "Target.getTargetInfo" => {
                let target_id = params["targetId"].as_str();
                let info = target_id
                    .and_then(|id| self.tabs.iter().find(|tab| tab.target_id == id))
                    .map(|tab| self.target_info(tab))
                    .unwrap_or_else(|| {
                        json!({
                            "targetId": target_id.unwrap_or_default(),
                            "type": "page",
                            "title": "",
                            "url": "about:blank",
                            "attached": false,
                            "canAccessOpener": false,
                        })
                    });
                Ok((json!({ "targetInfo": info }), Vec::new()))
            }
            "Target.attachToTarget" => {
                let session_id = format!("sess-{}", self.next_session_id);
                self.next_session_id += 1;
                if let Some(target_id) = params["targetId"].as_str()
                    && let Some(tab) = self.tabs.iter().find(|tab| tab.target_id == target_id)
                {
                    self.session_tabs.insert(session_id.clone(), tab.tab_id);
                }
                Ok((json!({ "sessionId": session_id }), Vec::new()))
            }
            "Page.navigate" => {
                let url = params["url"].as_str().unwrap_or("about:blank").to_owned();
                let mut frame_id = "frame-main".to_owned();
                let loader_id = format!("loader-nav-{}", self.next_session_id);
                self.next_session_id += 1;
                let mut emitted = Vec::new();
                if let Some(sid) = session_id
                    && let Some(&tab_id) = self.session_tabs.get(sid)
                    && let Some(tab) = self.tabs.iter_mut().find(|tab| tab.tab_id == tab_id)
                {
                    tab.url.clone_from(&url);
                    frame_id.clone_from(&tab.target_id);
                    let updated = tab.clone();
                    emitted.push(json!({
                        "method": "Target.targetInfoChanged",
                        "params": { "targetInfo": self.target_info(&updated) }
                    }));
                    emitted.push(json!({
                        "sessionId": sid,
                        "method": "Page.frameNavigated",
                        "params": {
                            "frame": {
                                "id": frame_id,
                                "loaderId": loader_id,
                                "url": url,
                                "securityOrigin": "://",
                                "mimeType": "text/html",
                            }
                        }
                    }));
                    emitted.push(json!({
                        "sessionId": sid,
                        "method": "Page.lifecycleEvent",
                        "params": {
                            "frameId": frame_id,
                            "loaderId": loader_id,
                            "name": "DOMContentLoaded",
                            "timestamp": 1.0,
                        }
                    }));
                    emitted.push(json!({
                        "sessionId": sid,
                        "method": "Page.lifecycleEvent",
                        "params": {
                            "frameId": frame_id,
                            "loaderId": loader_id,
                            "name": "load",
                            "timestamp": 2.0,
                        }
                    }));
                    emitted.push(json!({
                        "sessionId": sid,
                        "method": "Page.domContentEventFired",
                        "params": { "timestamp": 1.0 }
                    }));
                    emitted.push(json!({
                        "sessionId": sid,
                        "method": "Page.loadEventFired",
                        "params": { "timestamp": 2.0 }
                    }));
                }
                Ok((
                    json!({ "frameId": frame_id, "loaderId": loader_id }),
                    emitted,
                ))
            }
            "Page.getNavigationHistory" => {
                if let Some(sid) = session_id
                    && let Some(&tab_id) = self.session_tabs.get(sid)
                    && let Some((index, urls)) = self.navigation_history.get(&tab_id)
                {
                    let entries: Vec<Value> = urls
                        .iter()
                        .enumerate()
                        .map(|(idx, url)| {
                            json!({
                                "id": idx + 1,
                                "url": url,
                                "userTypedURL": url,
                                "title": "",
                                "transitionType": "link",
                            })
                        })
                        .collect();
                    return Ok((
                        json!({ "currentIndex": index, "entries": entries }),
                        Vec::new(),
                    ));
                }
                Ok((json!({ "currentIndex": 0, "entries": [] }), Vec::new()))
            }
            "Target.setDiscoverTargets"
            | "Target.setAutoAttach"
            | "Target.detachFromTarget"
            | "Page.enable"
            | "Page.setLifecycleEventsEnabled"
            | "DOM.enable"
            | "Runtime.enable"
            | "Runtime.runIfWaitingForDebugger"
            | "Emulation.setFocusEmulationEnabled" => Ok((json!({}), Vec::new())),
            "Page.getFrameTree" => Ok((
                json!({
                    "frameTree": {
                        "frame": {
                            "id": "frame-main",
                            "loaderId": "loader-1",
                            "url": "about:blank",
                            "securityOrigin": "://",
                            "mimeType": "text/html",
                        }
                    }
                }),
                Vec::new(),
            )),
            "Page.addScriptToEvaluateOnNewDocument" => {
                let id = self.next_session_id;
                self.next_session_id += 1;
                Ok((json!({ "identifier": format!("script-{id}") }), Vec::new()))
            }
            "Page.createIsolatedWorld" => Ok((json!({ "executionContextId": 1 }), Vec::new())),
            "Runtime.evaluate"
                if let Some((expression, value)) = &self.evaluation
                    && params["expression"] == *expression =>
            {
                Ok((
                    json!({ "result": { "type": "string", "value": value } }),
                    Vec::new(),
                ))
            }
            "Runtime.evaluate" | "Runtime.callFunctionOn" => Ok((
                json!({ "result": { "type": "string", "value": "synthetic" } }),
                Vec::new(),
            )),
            _ => Ok((json!({}), Vec::new())),
        }
    }
}

pub(super) struct SyntheticCdp {
    pub(super) world: Arc<Mutex<World>>,
    #[allow(dead_code)]
    events: broadcast::Sender<String>,
    port: u16,
    server: JoinHandle<()>,
}

impl SyntheticCdp {
    async fn start(world: World) -> anyhow::Result<Self> {
        let state = Arc::new(Mutex::new(world));
        let (events, _) = broadcast::channel::<String>(256);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let router = Router::new()
            .route("/json/version", get(version_handler))
            .route("/devtools/browser/synthetic", get(ws_handler))
            .with_state((state.clone(), events.clone(), port));
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(Self {
            world: state,
            events,
            port,
            server,
        })
    }

    pub(super) fn calls(&self, method: &str) -> Vec<RecordedCall> {
        self.world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .calls
            .iter()
            .filter(|call| call.method == method)
            .cloned()
            .collect()
    }

    pub(super) fn clear_calls(&self) {
        self.world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .calls
            .clear();
    }

    pub(super) fn tab(&self, tab_id: i64) -> Option<SyntheticTab> {
        self.world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .tabs
            .iter()
            .find(|tab| tab.tab_id == tab_id)
            .cloned()
    }

    pub(super) fn windows(&self) -> Vec<SyntheticWindow> {
        self.world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .windows
            .clone()
    }

    pub(super) fn close_window(&self, window_id: i64) {
        let mut world = self
            .world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let _ = world.handle("Browser.closeWindow", &json!({ "windowId": window_id }));
    }

    pub(super) fn set_window_visible(&self, window_id: i64, visible: bool) {
        let mut world = self
            .world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(window) = world
            .windows
            .iter_mut()
            .find(|window| window.id == window_id)
        {
            window.is_visible = visible;
        }
        for tab in world
            .tabs
            .iter_mut()
            .filter(|tab| tab.window_id == window_id)
        {
            tab.is_hidden = !visible;
        }
    }

    pub(super) fn set_focus(&self, window_id: i64) {
        let mut world = self
            .world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        for window in &mut world.windows {
            window.is_active = window.id == window_id;
        }
    }

    pub(super) fn set_tab_url(&self, tab_id: i64, url: &str) {
        let mut world = self
            .world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(tab) = world.tabs.iter_mut().find(|tab| tab.tab_id == tab_id) {
            tab.url = url.to_owned();
        }
    }

    #[allow(dead_code)]
    pub(super) fn navigate_tab(&self, tab_id: i64, url: &str) {
        let event = {
            let mut world = self
                .world
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let Some(tab) = world.tabs.iter_mut().find(|tab| tab.tab_id == tab_id) else {
                return;
            };
            tab.url = url.to_owned();
            let updated = tab.clone();
            json!({
                "method": "Target.targetInfoChanged",
                "params": { "targetInfo": world.target_info(&updated) }
            })
        };
        let _ = self.events.send(event.to_string());
    }

    #[allow(dead_code)]
    pub(super) fn emit_popup(
        &self,
        opener_tab_id: i64,
        new_popup_window: bool,
        url: &str,
    ) -> anyhow::Result<SyntheticTab> {
        let (popup, event) = {
            let mut world = self
                .world
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let opener = world
                .tabs
                .iter()
                .find(|tab| tab.tab_id == opener_tab_id)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("opener tab {opener_tab_id} not found"))?;
            let window_id = if new_popup_window {
                let wid = world.next_window_id;
                world.next_window_id += 1;
                world.windows.push(SyntheticWindow {
                    id: wid,
                    window_type: "popup".to_owned(),
                    profile_id: opener.profile_id.clone(),
                    legacy_directory: opener.legacy_directory.clone(),
                    live_context_id: opener.live_context_id.clone(),
                    is_active: false,
                    is_visible: true,
                });
                wid
            } else {
                opener.window_id
            };
            let tab_id = world.next_tab_id;
            world.next_tab_id += 1;
            let popup = SyntheticTab {
                tab_id,
                target_id: format!("target-{tab_id}"),
                window_id,
                group_id: None,
                url: url.to_owned(),
                title: String::new(),
                is_active: false,
                is_hidden: false,
                legacy_directory: opener.legacy_directory.clone(),
                profile_id: opener.profile_id.clone(),
                live_context_id: opener.live_context_id.clone(),
            };
            world.tabs.push(popup.clone());
            let mut info = world.target_info(&popup);
            info["openerId"] = json!(opener.target_id);
            let event = json!({
                "method": "Target.targetCreated",
                "params": { "targetInfo": info }
            });
            (popup, event)
        };
        let _ = self.events.send(event.to_string());
        Ok(popup)
    }

    #[allow(dead_code)]
    pub(super) fn add_history_entry(&self, url: &str, title: &str) {
        let mut world = self
            .world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        world.extra_history.push(json!({
            "url": url,
            "title": title,
            "visitCount": 1,
            "lastVisitTime": 1_700_000_000_123_i64,
        }));
    }

    #[allow(dead_code)]
    pub(super) fn set_navigation_history(&self, tab_id: i64, current_index: i64, urls: Vec<&str>) {
        let mut world = self
            .world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        world.navigation_history.insert(
            tab_id,
            (current_index, urls.into_iter().map(str::to_owned).collect()),
        );
    }

    pub(super) fn set_delay_next_get_profiles(&self, delay: Option<Duration>) {
        self.world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .delay_next_get_profiles = delay;
    }

    pub(super) fn set_delay_next_load_profile(&self, delay: Option<Duration>) {
        self.world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .delay_next_load_profile = delay;
    }

    pub(super) fn set_omit_profile_on_catalog(&self, omit: Option<(usize, &str)>) {
        let mut world = self
            .world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        world.catalog_reads = 0;
        world.omit_profile_on_catalog = omit.map(|(at, id)| (at, id.to_owned()));
    }

    pub(super) fn set_profile_unloaded(&self, profile_id: &str) {
        let mut world = self
            .world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(profile) = world.profiles.iter_mut().find(|p| p.id == profile_id) {
            profile.loaded = false;
            profile.context_id = None;
        }
        world
            .windows
            .retain(|w| w.profile_id.as_deref() != Some(profile_id));
        world
            .tabs
            .retain(|t| t.profile_id.as_deref() != Some(profile_id));
    }

    pub(super) fn profile_loaded(&self, profile_id: &str) -> bool {
        self.world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .profiles
            .iter()
            .find(|p| p.id == profile_id)
            .is_some_and(|p| p.loaded)
    }

    pub(super) fn groups(&self) -> Vec<SyntheticGroup> {
        self.world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .groups
            .clone()
    }

    pub(super) fn set_fail_next_update_tab_group(&self, group_id: Option<&str>) {
        self.world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .fail_next_update_tab_group = group_id.map(str::to_owned);
    }

    pub(super) fn move_group(&self, group_id: &str, dest_window_id: i64) {
        let mut world = self
            .world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(group) = world
            .groups
            .iter_mut()
            .find(|group| group.group_id == group_id)
        {
            group.window_id = dest_window_id;
        }
        for tab in &mut world.tabs {
            if tab.group_id.as_deref() == Some(group_id) {
                tab.window_id = dest_window_id;
            }
        }
    }

    pub(super) async fn wait_for_group_with_tab(&self, tab_id: i64) -> Option<SyntheticGroup> {
        for _ in 0..120 {
            let found = {
                let world = self
                    .world
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                world
                    .tabs
                    .iter()
                    .find(|tab| tab.tab_id == tab_id)
                    .and_then(|tab| tab.group_id.as_deref())
                    .and_then(|group_id| {
                        world
                            .groups
                            .iter()
                            .find(|group| group.group_id == group_id)
                            .cloned()
                    })
            };
            if found.is_some() {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        None
    }

    pub(super) fn remove_tab(&self, tab_id: i64) {
        self.world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .tabs
            .retain(|tab| tab.tab_id != tab_id);
    }

    pub(super) fn set_fail_next_get_tabs(&self, fail: bool) {
        self.world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .fail_next_get_tabs = fail;
    }

    pub(super) fn hold_next(
        &self,
        method: &str,
    ) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        self.world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .hold_next = Some(MethodHold {
            method: method.to_owned(),
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        });
        (entered, release)
    }

    pub(super) fn tabs(&self) -> Vec<SyntheticTab> {
        self.world
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .tabs
            .clone()
    }
}

impl Drop for SyntheticCdp {
    fn drop(&mut self) {
        self.server.abort();
    }
}

type CdpState = (Arc<Mutex<World>>, broadcast::Sender<String>, u16);

async fn version_handler(State((_, _, port)): State<CdpState>) -> Json<Value> {
    Json(json!({
        "Browser": "BrowserOS/0.54.0.2",
        "Protocol-Version": "1.3",
        "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/browser/synthetic"),
    }))
}

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<CdpState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| serve_ws(socket, state.0, state.1))
}

/// Serves one synthetic CDP WebSocket connection.
///
/// Protocol boundary: JSON-RPC replies go only to the requesting socket over its private channel
/// so concurrent CDP connections that reuse numeric request IDs never cross-deliver responses,
/// while CDP target lifecycle events broadcast to every connected socket.
async fn serve_ws(socket: WebSocket, world: Arc<Mutex<World>>, events: broadcast::Sender<String>) {
    let (mut sink, mut stream) = socket.split();
    let (reply_tx, mut reply_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mut event_rx = events.subscribe();
    let forward = tokio::spawn(async move {
        loop {
            let payload = tokio::select! {
                Some(reply) = reply_rx.recv() => reply,
                Ok(event) = event_rx.recv() => event,
                else => break,
            };
            if sink.send(Message::Text(payload.into())).await.is_err() {
                break;
            }
        }
    });
    while let Some(Ok(message)) = stream.next().await {
        let Message::Text(text) = message else {
            continue;
        };
        let Ok(request) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let Some(id) = request.get("id").and_then(Value::as_i64) else {
            continue;
        };
        let method = request["method"].as_str().unwrap_or_default().to_owned();
        let session_id = request["sessionId"].as_str().map(str::to_owned);
        let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
        // When `BookingFixture` is active, resolve real HTTP GET/POST calls against the local
        // booking server outside the mutex lock before answering the CDP message.
        let booking_http_action: Option<(i64, bool, String)> = {
            let mut guard = world.lock().unwrap_or_else(|poison| poison.into_inner());
            let tab_id = session_id
                .as_deref()
                .and_then(|sid| guard.session_tabs.get(sid).copied());
            match (tab_id, guard.booking.as_mut()) {
                (Some(tab_id), Some(booking)) if method == "Page.navigate" => {
                    let url = params["url"].as_str().unwrap_or_default();
                    if url.starts_with(booking.origin.as_str()) {
                        booking.armed_book_tabs.remove(&tab_id);
                        Some((tab_id, false, url.to_owned()))
                    } else {
                        None
                    }
                }
                (Some(tab_id), Some(booking))
                    if method == "Input.dispatchMouseEvent"
                        && params["type"] == "mouseReleased" =>
                {
                    if booking.armed_book_tabs.remove(&tab_id) {
                        booking
                            .docs
                            .get(&tab_id)
                            .and_then(|doc| doc.book_action.as_ref())
                            .map(|action| (tab_id, true, format!("{}{action}", booking.origin)))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        if let Some((tab_id, is_post, url)) = booking_http_action {
            let client = reqwest::Client::new();
            let req = if is_post {
                client.post(&url)
            } else {
                client.get(&url)
            };
            if let Ok(resp) = req.send().await
                && resp.status().is_success()
                && let Ok(html) = resp.text().await
            {
                let doc = parse_booking_html(&html);
                let mut guard = world.lock().unwrap_or_else(|poison| poison.into_inner());
                if let Some(booking) = guard.booking.as_mut() {
                    booking.docs.insert(tab_id, doc);
                }
            }
        }
        let (delay, hold, outcome) = {
            let mut guard = world.lock().unwrap_or_else(|poison| poison.into_inner());
            // Chromium replays stored console events on the requesting session before
            // acknowledging enable. Use the same ordered queue as the reply.
            if method == "Runtime.enable" {
                for mut event in guard.console_history.iter().cloned() {
                    event["sessionId"] = request["sessionId"].clone();
                    let _ = reply_tx.send(event.to_string());
                }
            }
            let delay = if method == "Browser.getProfiles" {
                guard.delay_next_get_profiles.take()
            } else if method == "Browser.loadProfile" {
                guard.delay_next_load_profile.take()
            } else {
                None
            };
            let hold = guard
                .hold_next
                .as_ref()
                .is_some_and(|h| h.method == method)
                .then(|| guard.hold_next.take())
                .flatten();
            let outcome = if hold.is_some() {
                None
            } else {
                Some(guard.handle_on_session(session_id.as_deref(), &method, &params))
            };
            (delay, hold, outcome)
        };
        if let Some(hold) = hold {
            let world = Arc::clone(&world);
            let events = events.clone();
            let reply_tx = reply_tx.clone();
            let session_id = session_id.clone();
            tokio::spawn(async move {
                hold.entered.notify_one();
                hold.release.notified().await;
                let outcome = world
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .handle_on_session(session_id.as_deref(), &method, &params);
                let reply = match outcome {
                    Ok((result, emitted)) => {
                        for event in emitted {
                            let _ = events.send(event.to_string());
                        }
                        json!({ "id": id, "result": result })
                    }
                    Err(message) => {
                        json!({ "id": id, "error": { "code": -32000, "message": message } })
                    }
                };
                let _ = reply_tx.send(reply.to_string());
            });
            continue;
        }
        let outcome = outcome.unwrap_or_else(|| Err("missing synthetic outcome".to_owned()));
        let reply = match outcome {
            Ok((result, emitted)) => {
                for event in emitted {
                    let _ = events.send(event.to_string());
                }
                json!({ "id": id, "result": result })
            }
            Err(message) => json!({ "id": id, "error": { "code": -32000, "message": message } }),
        };
        if let Some(delay) = delay {
            let reply_tx = reply_tx.clone();
            let payload = reply.to_string();
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                let _ = reply_tx.send(payload);
            });
        } else {
            let _ = reply_tx.send(reply.to_string());
        }
    }
    forward.abort();
}

/// Overrides applied before the SDK and HTTP router take their copies of the state.
pub(super) struct DesktopOptions<'a> {
    pub(super) version: &'a str,
    pub(super) session_complete_idle: Duration,
    pub(super) decisions_url: Option<url::Url>,
    pub(super) billing_config: Option<claw_server::services::billing::BillingConfig>,
    pub(super) billing: Option<claw_server::services::billing::Billing>,
    pub(super) connectors: Option<(
        claw_server::services::connectors::HostedProviderFactory,
        claw_server::services::connectors::Waits,
        claw_server::services::connectors::PlanRules,
    )>,
}

impl Default for DesktopOptions<'_> {
    fn default() -> Self {
        Self {
            version: "0.54.0.2",
            session_complete_idle: Duration::from_secs(300),
            decisions_url: None,
            billing_config: None,
            billing: None,
            connectors: None,
        }
    }
}

/// Owns both loopback listeners and the SDK for the lifetime of one test.
pub(super) struct DesktopHarness {
    pub(super) cdp: SyntheticCdp,
    pub(super) state: AppState,
    pub(super) base_url: String,
    pub(super) http: reqwest::Client,
    server: JoinHandle<()>,
    dir: TempDir,
}

impl DesktopHarness {
    pub(super) async fn start(world: World, ultrafast: bool) -> anyhow::Result<Self> {
        Self::start_configured(world, ultrafast, DesktopOptions::default()).await
    }

    pub(super) async fn start_with_version(
        world: World,
        ultrafast: bool,
        version: &str,
    ) -> anyhow::Result<Self> {
        Self::start_configured(
            world,
            ultrafast,
            DesktopOptions {
                version,
                ..Default::default()
            },
        )
        .await
    }

    pub(super) async fn start_configured(
        world: World,
        ultrafast: bool,
        options: DesktopOptions<'_>,
    ) -> anyhow::Result<Self> {
        let cdp = SyntheticCdp::start(world).await?;
        let dir = TempDir::new()?;
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir)?;
        std::fs::write(dir.path().join("claw-config.json"), "{}")?;
        let config = Config {
            server_port: 9200,
            cdp_port: cdp.port,
            proxy_port: None,
            resources_dir: dir.path().join("resources"),
            browserclaw_dir: data_dir,
            session_idle: Duration::from_secs(300),
            session_complete_idle: options.session_complete_idle,
            mcp_transport_idle: Duration::from_secs(300),
            session_retention: Duration::from_secs(7_200),
            session_sweep_interval: Duration::from_secs(60),
            replay_retention_days: 7,
            dev_mode: false,
            native: NativeIdentity {
                capabilities: NativeCapabilities::from_browseros_version(Some(options.version)),
                asserted: false,
            },
            behavior: Behavior::default(),
            behavior_ignored: Vec::new(),
        };
        Self::start_server(
            cdp,
            dir,
            Arc::new(config),
            ultrafast,
            options.decisions_url,
            options.billing_config,
            options.billing,
            options.connectors,
        )
        .await
    }

    /// Recreate both server connections without replacing the browser or its tabs.
    pub(super) async fn restart(self) -> anyhow::Result<Self> {
        self.server.abort();
        self.state.neo.shutdown().await;
        let config = self.state.config.clone();
        let ultrafast = self.state.ultrafast.is_on();
        drop(self.state);
        Self::start_server(
            self.cdp, self.dir, config, ultrafast, None, None, None, None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_server(
        cdp: SyntheticCdp,
        dir: TempDir,
        config: Arc<Config>,
        ultrafast: bool,
        decisions_url: Option<url::Url>,
        billing_config: Option<claw_server::services::billing::BillingConfig>,
        billing: Option<claw_server::services::billing::Billing>,
        connectors: Option<(
            claw_server::services::connectors::HostedProviderFactory,
            claw_server::services::connectors::Waits,
            claw_server::services::connectors::PlanRules,
        )>,
    ) -> anyhow::Result<Self> {
        let config_path = dir.path().join("claw-config.json");
        let mut state = if let Some(billing) = billing {
            let (hosted_factory, waits, rules) = match connectors {
                Some((factory, waits, rules)) => (Some(factory), waits, rules),
                None => (
                    None,
                    claw_server::services::connectors::Waits::default(),
                    claw_server::services::connectors::RULES,
                ),
            };
            AppState::new_with_test_connectors(
                config,
                dir.path().join("home"),
                billing,
                hosted_factory,
                waits,
                rules,
            )
            .await?
        } else if billing_config.is_some() || connectors.is_some() {
            let (hosted_factory, waits, rules) = match connectors {
                Some((factory, waits, rules)) => (Some(factory), waits, rules),
                None => (
                    None,
                    claw_server::services::connectors::Waits::default(),
                    claw_server::services::connectors::RULES,
                ),
            };
            let decisions = Arc::new(Decisions::new(decisions_url.clone()));
            AppState::new_with_test_hosted_connectors(
                config,
                dir.path().join("home"),
                billing_config,
                decisions,
                hosted_factory,
                waits,
                rules,
            )
            .await?
        } else {
            AppState::new_with_home(config, dir.path().join("home")).await?
        };
        if let Some(url) = decisions_url {
            state.decisions = Arc::new(Decisions::new(Some(url)));
        }
        state.ultrafast.set(ultrafast);
        state.browser.connect_once_for_testing().await?;
        let launch = EngineLaunch::from_config(&state.config, &config_path);
        state.start_neo(launch).await;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            if matches!(state.neo.state(), EngineState::Ready)
                && state.browser.session().await.is_some()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        anyhow::ensure!(
            matches!(state.neo.state(), EngineState::Ready),
            "embedded NeoEngine did not reach Ready: {:?}",
            state.neo.state()
        );

        let router = build_router(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base_url = format!("http://{}/mcp", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        let http = reqwest::Client::new();
        Ok(Self {
            cdp,
            state,
            base_url,
            http,
            server,
            dir,
        })
    }

    pub(super) async fn connect(&self, client_name: &str) -> anyhow::Result<String> {
        let response = self
            .http
            .post(&self.base_url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": { "name": client_name, "version": "1.0" }
                }
            }))
            .send()
            .await?;
        let session = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
            .ok_or_else(|| anyhow::anyhow!("missing mcp-session-id header"))?;
        let _ = response.text().await?;
        let _ = self
            .http
            .post(&self.base_url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", &session)
            .json(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .send()
            .await?;
        Ok(session)
    }

    pub(super) async fn run(&self, session: &str, code: &str) -> anyhow::Result<Value> {
        self.run_with_timeout(session, code, 15_000).await
    }

    pub(super) async fn run_with_timeout(
        &self,
        session: &str,
        code: &str,
        timeout_ms: u64,
    ) -> anyhow::Result<Value> {
        let response = self
            .http
            .post(&self.base_url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", session)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "run",
                    "arguments": { "code": code, "timeout": timeout_ms }
                }
            }))
            .send()
            .await?;
        let body = response.text().await?;
        let parsed = parse_mcp_body(&body)?;
        Ok(parsed["result"].clone())
    }

    pub(super) fn run_json(result: &Value) -> Value {
        let raw = result["content"][0]["text"].as_str().unwrap_or_default();
        serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
    }

    #[allow(dead_code)]
    pub(super) fn downloads_dir(&self) -> std::path::PathBuf {
        self.dir.path().join("home").join("Downloads")
    }

    pub(super) async fn shutdown(self) {
        self.server.abort();
        self.state.neo.shutdown().await;
    }
}

pub(super) fn parse_mcp_body(raw: &str) -> anyhow::Result<Value> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        return Ok(serde_json::from_str(trimmed)?);
    }
    for line in trimmed.lines().rev() {
        if let Some(payload) = line.strip_prefix("data:") {
            let payload = payload.trim();
            if payload.starts_with('{') {
                return Ok(serde_json::from_str(payload)?);
            }
        }
    }
    anyhow::bail!("unexpected MCP body: {raw}")
}

pub(super) fn profile(id: &str, name: &str, directory: &str, loaded: bool) -> SyntheticProfile {
    SyntheticProfile {
        id: id.to_owned(),
        name: name.to_owned(),
        directory: directory.to_owned(),
        loaded,
        context_id: loaded.then(|| format!("ctx-{id}")),
    }
}

pub(super) fn normal_window(
    id: i64,
    profile_id: &str,
    directory: Option<&str>,
    is_active: bool,
) -> SyntheticWindow {
    SyntheticWindow {
        id,
        window_type: "normal".to_owned(),
        is_active,
        is_visible: true,
        legacy_directory: directory.map(str::to_owned),
        profile_id: Some(profile_id.to_owned()),
        live_context_id: Some(format!("ctx-{profile_id}")),
    }
}

pub(super) fn otr_window(
    id: i64,
    legacy_directory: Option<&str>,
    is_active: bool,
) -> SyntheticWindow {
    SyntheticWindow {
        id,
        window_type: "normal".to_owned(),
        is_active,
        is_visible: true,
        legacy_directory: legacy_directory.map(str::to_owned),
        profile_id: None,
        live_context_id: None,
    }
}

pub(super) fn popup_window(
    id: i64,
    profile_id: &str,
    directory: Option<&str>,
    is_active: bool,
) -> SyntheticWindow {
    SyntheticWindow {
        id,
        window_type: "popup".to_owned(),
        is_active,
        is_visible: true,
        legacy_directory: directory.map(str::to_owned),
        profile_id: Some(profile_id.to_owned()),
        live_context_id: Some(format!("ctx-{profile_id}")),
    }
}

pub(super) fn tab(
    tab_id: i64,
    window_id: i64,
    profile_id: Option<&str>,
    directory: Option<&str>,
    url: &str,
) -> SyntheticTab {
    SyntheticTab {
        tab_id,
        target_id: format!("target-{tab_id}"),
        window_id,
        group_id: None,
        url: url.to_owned(),
        title: format!("Tab {tab_id}"),
        is_active: true,
        is_hidden: false,
        legacy_directory: directory.map(str::to_owned),
        profile_id: profile_id.map(str::to_owned),
        live_context_id: profile_id.map(|id| format!("ctx-{id}")),
    }
}
