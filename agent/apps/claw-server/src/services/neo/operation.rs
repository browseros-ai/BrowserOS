//! Only the tab identities and operation metadata used by claims and cockpit rows.
//! Keep script data, page content and error text out of the host audit log.

use super::methods::{Handler, Method};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Three-way action class recorded in connector audit rows (design section 11).
/// Keeping `unreviewed_read` distinct from `change` guarantees History never claims
/// a change for an unreviewed read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ConnectorAuditClass {
    Read,
    UnreviewedRead,
    Change,
}

/// Strictly allow-listed `resultMeta` projection for connector child rows (design section 11).
///
/// Field names are shared verbatim with `claw-app/lib/connector-sentences.ts`. Never add
/// inputs, provider results, account addresses, keys, or ids here: this JSON is served by
/// `GET /api/v1/sessions/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConnectorAudit {
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connector: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connector_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<ConnectorAuditClass>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub duration_ms: i64,
}

impl ConnectorAudit {
    pub(crate) fn to_json_string(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| {
            json!({
                "method": self.method,
                "status": self.status,
                "durationMs": self.duration_ms,
            })
            .to_string()
        })
    }
}

/// Shared History is broadly readable. Only these fixed labels may cross
/// from an escaping SDK error to the script and its exact failing step.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ScriptFailure {
    InvalidProfile,
    EventTimeout,
}

/// SDK metadata shared by replay ownership claims and redacted cockpit child rows.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunOperation {
    /// SDK identities preserve operation ancestry when the host flattens its audit rows.
    pub id: String,
    #[serde(skip)]
    pub(crate) host_meta: Option<String>,
    // Host collection enriches host_meta independently after the trace is read.
    #[serde(skip)]
    pub(crate) script_failure: Option<ScriptFailure>,
    #[serde(skip)]
    pub(crate) page_tokens: Option<usize>,
    pub parent_id: Option<String>,
    pub name: OperationName,
    pub tab_id: Option<i64>,
    page: Option<OperationPage>,
    pub started_at: i64,
    pub duration_ms: Option<i64>,
    pub outcome: Option<OperationOutcome>,
    effect: OperationEffect,
    delivery: Option<OperationDelivery>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OperationPage {
    tab_id: Option<i64>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum OperationEffect {
    Read,
    Write,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum OperationDelivery {
    Done,
    Unknown,
    #[serde(other)]
    Other,
}

impl RunOperation {
    /// Use the same read vocabulary for measuring a flow and projecting its audit rows.
    pub(crate) fn is_page_read(method: &str) -> bool {
        let name = serde::de::value::StrDeserializer::<serde::de::value::Error>::new(method);
        matches!(OperationName::deserialize(name), Ok(OperationName::Read))
    }

    /// A dropped callback has no result. Default to cancelled until it returns.
    pub(crate) fn host(id: String, method: &Method, tab: Option<browseros_core::TabId>) -> Self {
        Self {
            id,
            name: OperationName::host(method),
            host_meta: None,
            script_failure: None,
            page_tokens: None,
            tab_id: tab.map(|tab| tab.0),
            parent_id: None,
            page: None,
            started_at: crate::clock::now_epoch_ms(),
            duration_ms: None,
            outcome: Some(OperationOutcome::Cancelled),
            effect: OperationEffect::Other,
            delivery: None,
        }
    }

    pub(crate) fn finish_host(&mut self, result: Option<&serde_json::Value>) {
        self.duration_ms = Some(crate::clock::now_epoch_ms().saturating_sub(self.started_at));
        self.outcome = Some(if result.is_some() {
            OperationOutcome::Ok
        } else {
            OperationOutcome::Error
        });
        self.host_meta = Some(match &self.name {
            OperationName::Host {
                browser_method: Some(name),
                ..
            } => json!({
                "isError": result.is_none(), "cancelled": false, "browserMethod": name,
            })
            .to_string(),
            // Connector calls must never fall through to `audit_log::result_meta`, which
            // copies up to 16 top-level keys of any reply into the CORS-* sessions row.
            OperationName::Host {
                connector_method: Some(method),
                ..
            } => {
                let duration_ms = self.duration_ms.unwrap_or(0).max(0);
                let status = if result.is_some() { "done" } else { "failed" };
                ConnectorAudit {
                    method: method.clone(),
                    connector: None,
                    connector_name: None,
                    action: None,
                    action_title: None,
                    label: None,
                    class: None,
                    status: status.to_owned(),
                    reason: None,
                    duration_ms,
                }
                .to_json_string()
            }
            _ => crate::db::audit_log::result_meta(
                result.is_none(),
                false,
                result.unwrap_or(&serde_json::Value::Null),
                1,
            ),
        });
    }

    /// Records a connector child row using exclusively the allow-listed design section 11 fields.
    pub(crate) fn finish_connector(&mut self, mut audit: ConnectorAudit, is_ok: bool) {
        let elapsed = crate::clock::now_epoch_ms()
            .saturating_sub(self.started_at)
            .max(0);
        self.duration_ms = Some(elapsed);
        self.outcome = Some(if is_ok {
            OperationOutcome::Ok
        } else {
            OperationOutcome::Error
        });
        audit.duration_ms = elapsed;
        self.host_meta = Some(audit.to_json_string());
    }

    /// A field's protection and its runtime value are never part of this
    /// projection. Only admit known navigation, pointer actions and SDK reads.
    pub(crate) fn permits_journal(&self) -> bool {
        use OperationName as Op;
        match self.name {
            Op::Navigate
            | Op::NewPage
            | Op::Back
            | Op::Forward
            | Op::Reload
            | Op::Click
            | Op::Hover
            | Op::Close => true,
            Op::Read | Op::Screenshot | Op::Other => matches!(self.effect, OperationEffect::Read),
            _ => false,
        }
    }

    /// An opener has no input tab. Its successful result page is creation proof.
    /// Other operations can report an existing page and must not backdate ownership.
    #[must_use]
    pub fn opened_tab(&self) -> Option<i64> {
        if matches!(self.name, OperationName::NewPage)
            && matches!(self.outcome, Some(OperationOutcome::Ok))
        {
            self.page.as_ref()?.tab_id
        } else {
            None
        }
    }

    #[must_use]
    pub fn page_url(&self) -> Option<&str> {
        self.page.as_ref()?.url.as_deref()
    }

    #[must_use]
    pub fn page_title(&self) -> Option<&str> {
        self.page.as_ref()?.title.as_deref()
    }

    pub(super) fn from_trace(
        row: neo_trace::OperationRow,
        page_state: Option<&neo_trace::PageState>,
        escaping: Option<&super::outcome::EscapingError<'_>>,
    ) -> Self {
        use neo_trace::{Delivery, Effect, Outcome};
        let started_at = row.started_at.millis();
        // Keep `tab_id` sourced strictly from `row.page.tab_id` so `opened_tab()` is never
        // fabricated from sidecar `page_state`.
        let page_tab_id = row.page.tab_id.map(|tab| tab.0);
        let page_url = page_state.and_then(|state| state.url.clone());
        let page_title = page_state.and_then(|state| state.title.clone());
        let page = (page_tab_id.is_some() || page_url.is_some() || page_title.is_some()).then_some(
            OperationPage {
                tab_id: page_tab_id,
                url: page_url,
                title: page_title,
            },
        );
        let id = row.id.to_string();
        // Classify before unknown operations collapse to sdk.operation. The
        // exact id includes the run, so a caught error cannot explain another
        // throw, even if both errors have the same code.
        let script_failure = escaping.and_then(|escaped| {
            let error = row.error.as_ref()?;
            if escaped.operation_id != id
                || escaped.code != error.code
                || !matches!(row.outcome, Some(Outcome::Error))
            {
                return None;
            }
            match (row.name.as_str(), error.code.as_str()) {
                ("neo.selectProfile", "invalid_input") => Some(ScriptFailure::InvalidProfile),
                ("events.wait", "wait_timeout") => Some(ScriptFailure::EventTimeout),
                _ => None,
            }
        });
        Self {
            id,
            script_failure,
            parent_id: row.parent.map(|id| id.to_string()),
            host_meta: None,
            page_tokens: None,
            name: match super::methods::by_name(&row.name) {
                Some(method) => OperationName::host(method),
                None => OperationName::deserialize(serde_json::Value::String(row.name))
                    .unwrap_or(OperationName::Other),
            },
            tab_id: row.tab.map(|tab| tab.0),
            page,
            started_at,
            duration_ms: row
                .ended_at
                .map(|end| end.millis().saturating_sub(started_at)),
            outcome: row.outcome.map(|outcome| match outcome {
                Outcome::Ok => OperationOutcome::Ok,
                Outcome::Error => OperationOutcome::Error,
                Outcome::Cancelled => OperationOutcome::Cancelled,
            }),
            effect: match row.effect {
                Effect::Write => OperationEffect::Write,
                Effect::Read => OperationEffect::Read,
            },
            delivery: row.delivery.map(|delivery| match delivery {
                Delivery::Done => OperationDelivery::Done,
                Delivery::Unknown => OperationDelivery::Unknown,
                Delivery::NotSent => OperationDelivery::Other,
            }),
        }
    }

    /// A write sent without confirmation still needs the advisory label.
    /// Reads, unsent attempts and incomplete records cannot establish a write.
    #[must_use]
    pub fn is_sent_write(&self) -> bool {
        matches!(self.effect, OperationEffect::Write)
            && matches!(
                self.delivery,
                Some(OperationDelivery::Done | OperationDelivery::Unknown)
            )
    }
}

/// Translate SDK calls into the existing cockpit vocabulary. Unknown method
/// names can be supplied by scripts to a failed dispatch, so never persist them.
#[derive(Deserialize)]
pub enum OperationName {
    #[serde(skip)]
    Host {
        tool: String,
        browser_method: Option<String>,
        connector_method: Option<String>,
    },
    #[serde(rename = "page.goto", alias = "frame.goto")]
    Navigate,
    #[serde(rename = "context.newPage", alias = "task.newPage")]
    NewPage,
    #[serde(rename = "page.goBack")]
    Back,
    #[serde(rename = "page.goForward")]
    Forward,
    #[serde(rename = "page.reload")]
    Reload,
    #[serde(
        rename = "locator.click",
        alias = "locator.dblclick",
        alias = "page.mouse.click"
    )]
    Click,
    #[serde(rename = "mouse.click")]
    MouseClick,
    #[serde(rename = "mouse.wheel", alias = "locator.scrollIntoViewIfNeeded")]
    Scroll,
    #[serde(rename = "locator.dragTo")]
    Drag,
    #[serde(rename = "locator.check")]
    Check,
    #[serde(rename = "locator.uncheck")]
    Uncheck,
    #[serde(rename = "dialog.accept")]
    DialogAccept,
    #[serde(rename = "dialog.dismiss")]
    DialogDismiss,
    #[serde(rename = "locator.setInputFiles")]
    Upload,
    #[serde(rename = "page.pdf")]
    Pdf,
    #[serde(rename = "download.saveAs")]
    Download,
    #[serde(rename = "neo.solveCaptcha")]
    Captcha,
    #[serde(
        rename = "locator.fill",
        alias = "locator.type",
        alias = "locator.pressSequentially",
        alias = "keyboard.type",
        alias = "keyboard.insertText",
        alias = "page.keyboard.type",
        alias = "page.keyboard.insertText"
    )]
    Fill,
    #[serde(
        rename = "locator.press",
        alias = "page.keyboard.press",
        alias = "keyboard.press"
    )]
    Press,
    #[serde(rename = "locator.hover", alias = "locator.focus")]
    Hover,
    #[serde(rename = "locator.selectOption")]
    Select,
    #[serde(
        rename = "page.title",
        alias = "page.content",
        alias = "page.snapshot",
        alias = "page.ariaSnapshot",
        alias = "page.ariaSnapshotJSON",
        alias = "locator.ariaSnapshot",
        alias = "locator.ariaSnapshotJSON",
        alias = "locator.allInnerTexts",
        alias = "locator.allTextContents",
        alias = "locator.getAttribute",
        alias = "locator.innerHTML",
        alias = "locator.inputValue",
        alias = "locator.isVisible",
        alias = "locator.isHidden",
        alias = "locator.isChecked",
        alias = "locator.isEditable",
        alias = "locator.isEnabled",
        alias = "locator.isDisabled",
        alias = "locator.innerText",
        alias = "locator.textContent",
        alias = "locator.count",
        alias = "page.evaluate",
        alias = "locator.evaluate"
    )]
    Read,
    #[serde(
        rename = "page.screenshot",
        alias = "locator.screenshot",
        alias = "page.saveScreenshot"
    )]
    Screenshot,
    #[serde(rename = "page.close")]
    Close,
    #[serde(other)]
    Other,
}

impl OperationName {
    fn host(method: &Method) -> Self {
        Self::Host {
            tool: method.tool.to_owned(),
            browser_method: matches!(method.handler, Handler::Browser(_) | Handler::Saved(_))
                .then(|| method.name.to_owned()),
            connector_method: matches!(method.handler, Handler::Connector(_))
                .then(|| method.name.to_owned()),
        }
    }

    #[must_use]
    pub fn audit_name(&self) -> &str {
        match self {
            Self::Host { tool, .. } => tool,
            Self::Navigate => "nav.goto",
            Self::NewPage => "pages.newPage",
            Self::Back => "nav.back",
            Self::Forward => "nav.forward",
            Self::Reload => "nav.reload",
            Self::Click | Self::MouseClick => "input.click",
            Self::Scroll => "input.scroll",
            Self::Drag => "input.drag",
            Self::Check => "input.check",
            Self::Uncheck => "input.uncheck",
            Self::DialogAccept => "dialog.accept",
            Self::DialogDismiss => "dialog.dismiss",
            Self::Upload => "upload",
            Self::Pdf => "pdf",
            Self::Download => "download",
            Self::Captcha => "solve_captcha",
            Self::Fill => "input.fill",
            Self::Press => "input.press",
            Self::Hover => "input.hover",
            Self::Select => "input.selectOption",
            Self::Read => "read",
            Self::Screenshot => "screenshot",
            Self::Close => "pages.close",
            Self::Other => "sdk.operation",
        }
    }
}

/// No SDK error message is admitted to the audit projection.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationOutcome {
    Ok,
    Error,
    Cancelled,
    #[serde(other)]
    Unknown,
}

impl From<neo_trace::OperationRow> for RunOperation {
    fn from(row: neo_trace::OperationRow) -> Self {
        Self::from_trace(row, None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::neo::methods;

    #[test]
    fn finish_host_never_copies_connector_reply_keys_into_result_meta() -> anyhow::Result<()> {
        let method = methods::by_name("neo.callConnector")
            .ok_or_else(|| anyhow::anyhow!("missing neo.callConnector"))?;
        let mut op = RunOperation::host("op-1".into(), method, None);
        let mut reply = serde_json::Map::new();
        for i in 1..=16 {
            reply.insert(
                format!("canary_key_{i:02}"),
                json!(format!("secret_{i:02}")),
            );
        }
        op.finish_host(Some(&serde_json::Value::Object(reply)));
        let raw = op
            .host_meta
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("missing host_meta"))?;
        assert!(!raw.contains("canary_key_"), "{raw}");
        assert!(!raw.contains("secret_"), "{raw}");
        assert!(!raw.contains("structuredKeys"), "{raw}");
        let parsed: serde_json::Value = serde_json::from_str(raw)?;
        assert_eq!(parsed["method"], "neo.callConnector");
        assert_eq!(parsed["status"], "done");
        assert!(parsed["durationMs"].is_i64());
        Ok(())
    }
}
