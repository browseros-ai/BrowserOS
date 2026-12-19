//! Launch-gated request/reply CDP for browser features Playwright does not expose.
//! Calls still pass through the dispatcher for policy, cancellation, delivery and tracing.

use browseros_cdp::CdpError;
use browseros_cdp::browser::GetTabInfoResult;
use browseros_core::{CoreError, TabId};
use neo_trace::Effect;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::dispatch::{
    self, ErrorCode, LeafError, Listing, Method, MethodSpec, OpCtx, OperationError, PageScript,
    PageTarget, RegistryBuilder, RegistryError, TEXT_CHARS,
};

const LISTED: &str = "neo.cdp(method, params?, { page }?) -> CDP result. Request/reply only, \
    no events; some commands are refused. Use for browser features Playwright lacks, such as \
    Browser.getTabGroups. Bypasses Neo's page model; prefer page and locators when available.";

/// These commands would close Neo's browser, interfere with target bookkeeping, or tunnel
/// commands around this request/reply boundary.
const REFUSED: &[&str] = &[
    "Browser.close",
    "Browser.crash",
    "Browser.crashGpuProcess",
    "Page.crash",
    "Browser.setDownloadBehavior",
    "Page.setDownloadBehavior",
    "Target.setAutoAttach",
    "Target.attachToTarget",
    "Target.detachFromTarget",
    "Target.setDiscoverTargets",
    "Target.exposeDevToolsProtocol",
    "Target.autoAttachRelated",
    "Target.attachToBrowserTarget",
    "Target.sendMessageToTarget",
];

/// Registers even when disabled, so a cached caller learns that its host must enable it.
pub(crate) fn neo_cdp(builder: &mut RegistryBuilder, enabled: bool) -> Result<(), RegistryError> {
    if enabled {
        builder.define(NeoCdp::<true>)
    } else {
        builder.define(NeoCdp::<false>)
    }
}

/// The registry freezes this permission at startup. A disabled or refused call declares no
/// target, because resolving the script's lazy default page could otherwise open a tab.
struct NeoCdp<const ENABLED: bool>;

/// The raw request, decoded once before policy checks or browser work.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CdpInput {
    method: String,
    #[serde(default)]
    params: Map<String, Value>,
    #[serde(default)]
    page: Option<PageTarget>,
}

impl<const ENABLED: bool> Method for NeoCdp<ENABLED> {
    type Input = CdpInput;
    // The runtime revives SDK handles in operation results. A JSON string keeps arbitrary
    // CDP data, including objects with a `$neo` key, out of that handle codec.
    type Output = String;

    fn spec(&self) -> MethodSpec {
        MethodSpec {
            listing: if ENABLED {
                Listing::Own(LISTED)
            } else {
                Listing::Hidden
            },
            // Any raw reply may contain page data, even though every command counts as a
            // write. Recheck read permission before releasing its value or browser error.
            page_script: PageScript::MainWorld,
            // The method name is supplied by the script, so every call may write.
            ..MethodSpec::new("neo.cdp", Effect::Write)
        }
    }

    fn target(input: &CdpInput) -> Option<&PageTarget> {
        if ENABLED && !REFUSED.contains(&input.method.as_str()) {
            input.page.as_ref()
        } else {
            None
        }
    }

    async fn call(&self, op: &OpCtx<Self>, input: CdpInput) -> Result<String, LeafError> {
        if !ENABLED {
            return Err(LeafError::definite(OperationError::host(
                ErrorCode::CDP_UNAVAILABLE,
                "neo.cdp is off; the host must set flags.script_cdp to true in its launch file",
            )));
        }
        if REFUSED.contains(&input.method.as_str()) {
            return Err(LeafError::definite(OperationError::script(
                ErrorCode::UNSUPPORTED,
                format_args!(
                    "neo.cdp refuses {} because it would close Neo's browser or interfere with its target bookkeeping",
                    input.method
                ),
            )));
        }

        let view = op.run().view();
        let mut params = Value::Object(input.params);
        // Core repeats this immutable capability gate inside `cdp`. Check it here first so
        // a local deployment refusal is `not_sent`, rather than an ambiguous sent write.
        view.native()
            .check_raw(&input.method, &params)
            .map_err(|error| {
                LeafError::definite(OperationError::host(ErrorCode::UNSUPPORTED, error))
            })?;
        let session = if input.page.is_some() {
            Some(op.race(view.page_session(op.core_page()?.clone())).await?)
        } else {
            None
        };
        protect_neo_tab(op, &input.method, &params).await?;
        view.native()
            .apply_agent_popup_policy(&input.method, &mut params);
        // Session lookup and the reserved-tab check can wait. Recheck at the send boundary.
        op.recheck()?;
        op.mark_sent();
        let result = op
            .race_answer(view.cdp(
                &input.method,
                params,
                session.as_ref().map(|session| &session.session_id),
            ))
            .await?
            .map_err(answer_error)?;
        Ok(result.to_string())
    }
}

/// Raw close commands name their victim in params, outside the page handle the door resolves.
/// Native lookup maps both Chromium page and tab target IDs to the same reserved tab.
async fn protect_neo_tab<const ENABLED: bool>(
    op: &OpCtx<NeoCdp<ENABLED>>,
    method: &str,
    params: &Value,
) -> Result<(), LeafError> {
    let reserved = match method {
        "Target.closeTarget" | "Browser.closeTab" => {
            let tab = if let Some(target) = params.get("targetId").and_then(Value::as_str) {
                let lookup = lookup_answer(
                    op.race_classified(op.run().view().cdp(
                        "Browser.getTabInfo",
                        json!({ "targetId": target }),
                        None,
                    ))
                    .await?,
                )?;
                let resolved: Option<GetTabInfoResult> =
                    lookup.and_then(|value| serde_json::from_value(value).ok());
                resolved.map(|resolved| resolved.tab.tab_id)
            } else {
                params.get("tabId").and_then(Value::as_i64)
            };
            tab.is_some_and(|tab| op.tabs().is_neo(TabId(tab)))
        }
        "Browser.closeWindow" => {
            let listing = lookup_answer(op.race_classified(op.run().view().list_pages()).await?)?;
            listing.is_some_and(|listing| {
                listing.pages.iter().any(|page| {
                    op.tabs().is_neo(page.tab_id)
                        && page.window_id.is_some_and(|window| {
                            params.get("windowId").and_then(Value::as_i64) == Some(window.0)
                        })
                })
            })
        }
        _ => false,
    };
    if reserved {
        return Err(LeafError::definite(OperationError::script(
            ErrorCode::UNSUPPORTED,
            "Neo keeps its own blank tab open so the browser stays available; raw CDP cannot close that tab or its window",
        )));
    }
    Ok(())
}

/// Neo's preflight does not replace the script's command. Failure to identify a reserved
/// tab permits the command, but a broken connection or session cannot safely continue it.
fn lookup_answer<T>(lookup: Result<T, CoreError>) -> Result<Option<T>, LeafError> {
    match lookup {
        Ok(value) => Ok(Some(value)),
        Err(
            error @ CoreError::Cdp(
                CdpError::ConnectionLost
                | CdpError::NotConnected
                | CdpError::ConnectionEpochChanged { .. }
                | CdpError::SessionGone
                | CdpError::Transport(_)
                | CdpError::Discovery(_),
            ),
        ) => Err(answer_error(error)),
        Err(_) => Ok(None),
    }
}

/// Every protocol reply answers the script's raw command. Transport failures keep the door's
/// Neo-owned ambiguous classification; browser text is bounded because it can echo the method.
fn answer_error(error: CoreError) -> LeafError {
    match error {
        CoreError::Cdp(CdpError::Protocol { .. }) => LeafError::definite(OperationError::script(
            ErrorCode::CDP_ERROR,
            dispatch::clip(error.to_string(), TEXT_CHARS),
        )),
        CoreError::UnknownPage(_) | CoreError::UnknownPageShort(_) => {
            LeafError::definite(OperationError::neo(ErrorCode::PAGE_CLOSED, error))
        }
        other => LeafError::from(OperationError::neo(ErrorCode::INTERNAL_ERROR, other)),
    }
}
