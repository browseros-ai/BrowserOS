//! Desktop extensions to the SDK registry. Registration is fixed at launch.
//! Discovery and dispatch both read the current gate, including for cached scripts.

pub(crate) const REQUEST_HELP_TOOL_NAME: &str = "request_human_help";
pub(crate) const AWAIT_HELP_TOOL_NAME: &str = "await_human_help";
pub(crate) const PURSUE_TOOL_NAME: &str = "pursue";
pub(crate) const RUN_SKILL_TOOL_NAME: &str = "run_skill";
pub(crate) const SAVE_SKILL_TOOL_NAME: &str = "save_skill";
pub(crate) const MARK_SKILL_RUN_TOOL_NAME: &str = "mark_skill_run";

#[derive(Clone, Copy)]
pub(crate) enum Gate {
    Ultrafast,
    HumanHelp,
    Pursue,
}

#[derive(Clone, Copy)]
pub(crate) enum Handler {
    RunSkill,
    RequestHelp,
    AwaitHelp,
    Pursue,
    SaveSkill,
    MarkSkillRun,
}

pub(crate) struct Method {
    pub name: &'static str,
    pub description: &'static str,
    pub tool: &'static str,
    pub gate: Option<Gate>,
    pub handler: Handler,
    pub writes: bool,
    pub page_field: Option<&'static str>,
}

#[cfg(unix)]
pub(crate) const BEGIN_READ_ONLY: &str = "neo.beginReadOnly";

pub(crate) const METHODS: &[Method] = &[
    Method {
        name: "neo.requestHelp",
        description: "({ page, reason, details?, resumeHint?, kind? }) → { requestId, status }. Ask a person to take over this Page for login, captcha, approval or other help. If waiting, leave the page alone and continue the wait in another run.",
        tool: REQUEST_HELP_TOOL_NAME,
        gate: Some(Gate::HumanHelp),
        handler: Handler::RequestHelp,
        writes: true,
        page_field: Some("page"),
    },
    Method {
        name: "neo.awaitHelp",
        description: "(requestId?) → { requestId, status }. Wait again for this session's request. Resume only on resolved. Stop on cancelled or timed_out.",
        tool: AWAIT_HELP_TOOL_NAME,
        gate: Some(Gate::HumanHelp),
        handler: Handler::AwaitHelp,
        writes: false,
        page_field: None,
    },
    Method {
        name: "neo.pursue",
        description: "({ page, goal, values?, destinations?, maxSteps? }) → { outcome, ... }. Give a whole goal on this Page. Await it before using the page again, then take a fresh snapshot. Verify completed, continue from handed_back or stop on cancelled.",
        tool: PURSUE_TOOL_NAME,
        gate: Some(Gate::Pursue),
        handler: Handler::Pursue,
        writes: true,
        page_field: Some("page"),
    },
    Method {
        name: "neo.saveSkill",
        description: "({ name, description, steps?, learnedNotes?, site? }) → string. Save or update a repeatable task. Use lowercase letters, digits and hyphens in the name. List the calls you used in steps. Both steps and learnedNotes are arrays of strings.",
        tool: SAVE_SKILL_TOOL_NAME,
        gate: None,
        handler: Handler::SaveSkill,
        writes: true,
        page_field: None,
    },
    Method {
        name: "neo.runSkill",
        description: "({ name, inputs? }) → { status, ... }. Run a verified Ultrafast flow. Report output on done. On needs_agent continue from the hand-back without repeating committed writes. On refused follow next. For needs_consent ask the user first. To create a flow, follow the save brief and save again with { name, flow, inputs, output, effects, examples }.",
        tool: RUN_SKILL_TOOL_NAME,
        gate: Some(Gate::Ultrafast),
        handler: Handler::RunSkill,
        writes: true,
        page_field: None,
    },
    Method {
        name: "neo.markSkillRun",
        description: "({ name }) → string. Record this session as a run of a saved skill. Return the reply to see whether to save the skill again.",
        tool: MARK_SKILL_RUN_TOOL_NAME,
        gate: None,
        handler: Handler::MarkSkillRun,
        writes: true,
        page_field: None,
    },
];

pub(crate) fn by_name(name: &str) -> Option<&'static Method> {
    METHODS.iter().find(|method| method.name == name)
}
