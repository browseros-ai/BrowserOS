//! Desktop extensions to the SDK registry. Registration is fixed at launch.
//! Discovery and dispatch both read the current gate, including for cached scripts.

pub(crate) const REQUEST_HELP_TOOL_NAME: &str = "request_human_help";
pub(crate) const AWAIT_HELP_TOOL_NAME: &str = "await_human_help";
pub(crate) const PURSUE_TOOL_NAME: &str = "pursue";

#[derive(Clone, Copy)]
pub(crate) enum Gate {
    HumanHelp,
    Pursue,
}

#[derive(Clone, Copy)]
pub(crate) enum Handler {
    RequestHelp,
    AwaitHelp,
    Pursue,
}

pub(crate) struct Method {
    pub name: &'static str,
    pub description: &'static str,
    pub tool: &'static str,
    pub gate: Gate,
    pub handler: Handler,
    pub writes: bool,
    pub page_field: Option<&'static str>,
}

pub(crate) const METHODS: &[Method] = &[
    Method {
        name: "neo.requestHelp",
        description: "({ page, reason, details?, resumeHint?, kind? }) → { requestId, status, note?: string }. Ask a person to take over this Page for login, captcha, approval or other help. If waiting, leave the page alone and continue the wait in another run. Only resolved replies can include the person's note.",
        tool: REQUEST_HELP_TOOL_NAME,
        gate: Gate::HumanHelp,
        handler: Handler::RequestHelp,
        writes: true,
        page_field: Some("page"),
    },
    Method {
        name: "neo.awaitHelp",
        description: "(requestId?) → { requestId, status, note?: string }. Wait again for this session's request. Resume only on resolved, which can include the person's note. Stop on cancelled or timed_out.",
        tool: AWAIT_HELP_TOOL_NAME,
        gate: Gate::HumanHelp,
        handler: Handler::AwaitHelp,
        writes: false,
        page_field: None,
    },
    Method {
        name: "neo.pursue",
        description: "({ page, goal, values?, destinations?, maxSteps? }) → { outcome, ... }. Give a whole goal on this Page. Await it before using the page again, then take a fresh snapshot. Verify completed, continue from handed_back or stop on cancelled.",
        tool: PURSUE_TOOL_NAME,
        gate: Gate::Pursue,
        handler: Handler::Pursue,
        writes: true,
        page_field: Some("page"),
    },
];

pub(crate) fn by_name(name: &str) -> Option<&'static Method> {
    METHODS.iter().find(|method| method.name == name)
}
