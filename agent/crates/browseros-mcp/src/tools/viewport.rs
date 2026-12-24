//! Argument validation and reporting for the script bridge's page.setViewport.
use crate::framework::{ArgIssue, ToolError, ToolExecResult, parse_args};
use browseros_core::{
    PageId,
    viewport::{Size, ViewportMode, ViewportReport, ViewportRequest},
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Mobile,
    Desktop,
    Default,
}

impl From<Mode> for ViewportMode {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Mobile => Self::Mobile,
            Mode::Desktop => Self::Desktop,
            Mode::Default => Self::Default,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SetViewportArgs {
    page: u32,
    mode: Mode,
    /// Mobile preview zoom in percent, 25-400. Defaults to 100 on every call; desktop and
    /// default take none.
    zoom: Option<f64>,
    /// Device viewport width in CSS px, 100-4096, with height. Mobile and desktop only;
    /// defaults to 400 for mobile and 1920 for desktop on every call.
    width: Option<i64>,
    /// Device viewport height in CSS px, 100-4096, with width. Defaults to 906 for mobile and
    /// 1080 for desktop on every call.
    height: Option<i64>,
}

fn parse(raw: Value) -> ToolExecResult<(PageId, ViewportRequest)> {
    let args: SetViewportArgs = parse_args(raw)?;
    let issue = |path: &str| {
        let path = path.to_string();
        move |message| ToolError::InvalidArguments(vec![ArgIssue { path, message }])
    };
    let request = ViewportRequest::new(args.mode.into(), args.zoom).map_err(issue("zoom"))?;
    let request = match (args.width, args.height) {
        (Some(width), Some(height)) => request
            .with_size(Size { width, height })
            .map_err(issue("width"))?,
        (None, None) => request,
        (Some(_), None) => return Err(issue("height")("give height with width".to_string())),
        (None, Some(_)) => return Err(issue("width")("give width with height".to_string())),
    };
    Ok((PageId(args.page), request))
}

/// The run SDK's `page.setViewport(opts)`: the same arguments with the page from the handle.
pub(crate) fn parse_for_script(raw: Value) -> Result<(PageId, ViewportRequest), String> {
    parse(raw).map_err(|err| match err {
        ToolError::InvalidArguments(issues) => format!(
            "setViewport: {}",
            issues
                .iter()
                .map(|issue| format!("{}: {}", issue.path, issue.message))
                .collect::<Vec<_>>()
                .join("; ")
        ),
        other => format!("setViewport: {other}"),
    })
}

pub(crate) fn report_json(report: &ViewportReport) -> Value {
    serde_json::to_value(report).unwrap_or(Value::Null)
}
