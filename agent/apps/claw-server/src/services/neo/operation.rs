//! Only the tab identities and operation metadata used by claims and cockpit rows.
//! Keep script data, page content and error text out of the host audit log.

use serde::Deserialize;

/// SDK metadata shared by replay ownership claims and redacted cockpit child rows.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunOperation {
    /// SDK identities preserve operation ancestry when the host flattens its audit rows.
    pub id: String,
    #[serde(skip)]
    pub(crate) host_meta: Option<String>,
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
    /// A dropped callback has no result. Default to cancelled until it returns.
    #[cfg(unix)]
    pub(crate) fn host(id: String, tool: &'static str, tab: Option<browseros_core::TabId>) -> Self {
        Self {
            id,
            name: OperationName::Host(tool.to_owned()),
            host_meta: None,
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

    #[cfg(unix)]
    pub(crate) fn finish_host(&mut self, result: Option<&serde_json::Value>) {
        self.duration_ms = Some(crate::clock::now_epoch_ms().saturating_sub(self.started_at));
        self.outcome = Some(if result.is_some() {
            OperationOutcome::Ok
        } else {
            OperationOutcome::Error
        });
        self.host_meta = Some(crate::db::audit_log::result_meta(
            result.is_none(),
            false,
            result.unwrap_or(&serde_json::Value::Null),
            1,
        ));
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
            Op::Host(_) | Op::Fill | Op::Press | Op::Select => false,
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
    Host(String),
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
    #[serde(
        rename = "locator.fill",
        alias = "locator.type",
        alias = "locator.pressSequentially",
        alias = "page.keyboard.type",
        alias = "page.keyboard.insertText"
    )]
    Fill,
    #[serde(rename = "locator.press", alias = "page.keyboard.press")]
    Press,
    #[serde(rename = "locator.hover", alias = "locator.focus")]
    Hover,
    #[serde(rename = "locator.selectOption")]
    Select,
    #[serde(
        rename = "page.title",
        alias = "page.content",
        alias = "page.snapshot",
        alias = "locator.innerText",
        alias = "locator.textContent",
        alias = "locator.count",
        alias = "page.evaluate",
        alias = "locator.evaluate"
    )]
    Read,
    #[serde(rename = "page.screenshot", alias = "locator.screenshot")]
    Screenshot,
    #[serde(rename = "page.close")]
    Close,
    #[serde(other)]
    Other,
}

impl OperationName {
    #[must_use]
    pub fn audit_name(&self) -> &str {
        match self {
            Self::Host(tool) => tool,
            Self::Navigate => "nav.goto",
            Self::NewPage => "pages.newPage",
            Self::Back => "nav.back",
            Self::Forward => "nav.forward",
            Self::Reload => "nav.reload",
            Self::Click => "input.click",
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

#[cfg(unix)]
impl From<neo_trace::OperationRow> for RunOperation {
    fn from(row: neo_trace::OperationRow) -> Self {
        use neo_trace::{Delivery, Effect, Outcome};
        let started_at = row.started_at.millis();
        Self {
            id: row.id.to_string(),
            parent_id: row.parent.map(|id| id.to_string()),
            host_meta: None,
            name: match super::methods::by_name(&row.name) {
                Some(method) => OperationName::Host(method.tool.to_owned()),
                None => OperationName::deserialize(serde_json::Value::String(row.name))
                    .unwrap_or(OperationName::Other),
            },
            tab_id: row.tab.map(|tab| tab.0),
            page: row.page.tab_id.map(|tab| OperationPage {
                tab_id: Some(tab.0),
            }),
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
}
