//! Native password and payment actions share the catalog's typed parser and
//! fixed diagnostics. Only the SDK supplies the Page and the authority to send.

use super::super::HostGates;
use crate::{
    AppState,
    services::neo::methods::{Gate, Method},
};
use browseros_core::TabId;
use browseros_mcp::tools::{credentials, payment_cards};
use neo_server::hosted::{HostError, HostOperation};
use serde_json::{Value, json};

pub(super) async fn invoke(
    state: &AppState,
    method: &Method,
    action: &str,
    mut input: Value,
    tabs: &[TabId],
    operation: HostOperation<'_>,
) -> Result<Value, HostError> {
    let Some(gate @ Gate::Native(feature)) = method.gate else {
        return Err(HostError::unavailable("Native feature unavailable.".into()));
    };
    if !HostGates::read(state).enabled(gate) || !operation.view().supports(feature) {
        return Err(HostError::unavailable(format!(
            "{} is unavailable in this browser. Use a browser with native support for {}.",
            method.name, feature
        )));
    }
    let args = input
        .as_object_mut()
        .ok_or_else(|| HostError::invalid("Expected an options object.".into()))?;
    // Never accept a page id or action smuggled through JSON serialization.
    if args.contains_key("page") || args.contains_key("action") {
        return Err(HostError::invalid(
            "Pass only the method's options and a Playwright Page.".into(),
        ));
    }
    args.insert("action".into(), json!(action));
    let reservation = operation.reserve(&[])?;
    if let Some(page) = reservation.owned_page()? {
        args.insert("page".into(), json!(page));
    }
    let protect = if method.writes {
        tabs.first()
            .map(|&tab| (state.visuals.native_holds.as_ref(), tab))
    } else {
        None
    };
    let mut refusal = None;
    let mut authorize = || {
        // Core calls this after profile, page and native document checks,
        // immediately before the transport. Preserve the SDK's typed refusal.
        refusal = reservation
            .owned_page()
            .and_then(|_| reservation.mark_sent())
            .err();
        refusal.is_none()
    };
    let mut browser = reservation
        .view()
        .guarded_native_actions(protect, &mut authorize);
    let result = match method.tool {
        "credentials" => credentials::execute(input, &mut browser).await,
        "payment_cards" => payment_cards::execute(input, &mut browser).await,
        _ => return Err("Unknown native action.".into()),
    };
    if let Some(error) = refusal {
        return Err(error);
    }
    let result = result.map_err(|error| {
        let message = match error {
            browseros_mcp::framework::ToolError::InvalidArguments(issues) => {
                issues.into_iter().next().map(|issue| issue.message)
            }
            _ => None,
        };
        HostError::invalid(message.unwrap_or_else(|| "Invalid native action arguments.".into()))
    })?;
    let mut data = result.structured_content.ok_or("No native result.")?;
    // Core rejects unknown fields (including passwords, numbers and CVC).
    // A wrongly populated lastFour is still a string in the native schema.
    if method.tool == "payment_cards" && data["status"] != "error" {
        let valid = |card: &Value| {
            card["lastFour"].as_str().is_some_and(|digits| {
                digits.len() == 4 && digits.bytes().all(|b| b.is_ascii_digit())
            })
        };
        let masked = match action {
            "list" => data["cards"]
                .as_array()
                .is_some_and(|cards| cards.iter().all(valid)),
            "add" => valid(&data["card"]),
            "fill" => valid(&data),
            _ => false,
        };
        if !masked {
            return Err(HostError::unavailable(
                "Invalid native card metadata.".into(),
            ));
        }
    }
    // Public Page identity on the Playwright surface is the tab id. The core
    // handle only has meaning within this browser connection.
    if let Some(tab) = tabs.first()
        && data.get("page").is_some()
    {
        data["page"] = json!(tab);
    }
    Ok(data)
}
