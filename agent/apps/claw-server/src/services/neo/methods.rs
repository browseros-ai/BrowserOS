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
pub(crate) enum BrowserAction {
    ListTabGroups,
    CreateTabGroup,
    UpdateTabGroup,
    AddToTabGroup,
    RemoveFromTabGroup,
    CloseTabGroup,
    ListWindows,
    OpenWindow,
    CloseWindow,
    OpenTabInWindow,
    ListProfiles,
    LoadProfile,
    RecentHistory,
    FocusTab,
    ActiveTab,
}

#[derive(Clone, Copy)]
pub(crate) enum Handler {
    Browser(BrowserAction),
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
}

pub(crate) const BEGIN_READ_ONLY: &str = "neo.beginReadOnly";

pub(crate) const METHODS: &[Method] = &[
    Method {
        name: "neo.requestHelp",
        description: "({ page, reason, details?, resumeHint?, kind? }) → { requestId, status, note?: string }. Ask a person to take over this Page for login, captcha, approval or other help. If waiting, leave the page alone and continue the wait in another run. Only resolved replies can include the person's note.",
        tool: REQUEST_HELP_TOOL_NAME,
        gate: Some(Gate::HumanHelp),
        handler: Handler::RequestHelp,
        writes: true,
    },
    Method {
        name: "neo.awaitHelp",
        description: "(requestId?) → { requestId, status, note?: string }. Wait again for this session's request. Resume only on resolved, which can include the person's note. Stop on cancelled or timed_out.",
        tool: AWAIT_HELP_TOOL_NAME,
        gate: Some(Gate::HumanHelp),
        handler: Handler::AwaitHelp,
        writes: false,
    },
    Method {
        name: "neo.pursue",
        description: "({ page, goal, values?, destinations?, maxSteps? }) → { outcome, ... }. Give a whole goal on this Page. Await it before using the page again, then take a fresh snapshot. Verify completed, continue from handed_back or stop on cancelled. The story distinguishes done, not done and unconfirmed actions. Skip only done steps. Read the page before retrying an unconfirmed action.",
        tool: PURSUE_TOOL_NAME,
        gate: Some(Gate::Pursue),
        handler: Handler::Pursue,
        writes: true,
    },
    Method {
        name: "neo.listTabGroups",
        description: "() → { groups }. Each group has groupId, windowId and tabIds. Match tab ids to page.tabId.",
        tool: "tab_groups",
        gate: None,
        handler: Handler::Browser(BrowserAction::ListTabGroups),
        writes: false,
    },
    Method {
        name: "neo.createTabGroup",
        description: "({ pages, title }) → { group }. Pass an array of your Pages. Keep group.groupId for later changes.",
        tool: "tab_groups",
        gate: None,
        handler: Handler::Browser(BrowserAction::CreateTabGroup),
        writes: true,
    },
    Method {
        name: "neo.updateTabGroup",
        description: "(groupId, { title?, color?, collapsed? }) updates only the supplied fields.",
        tool: "tab_groups",
        gate: None,
        handler: Handler::Browser(BrowserAction::UpdateTabGroup),
        writes: true,
    },
    Method {
        name: "neo.addToTabGroup",
        description: "(groupId, pages) adds an array of your Pages to a group.",
        tool: "tab_groups",
        gate: None,
        handler: Handler::Browser(BrowserAction::AddToTabGroup),
        writes: true,
    },
    Method {
        name: "neo.removeFromTabGroup",
        description: "(pages) ungroups your Pages and leaves them open.",
        tool: "tab_groups",
        gate: None,
        handler: Handler::Browser(BrowserAction::RemoveFromTabGroup),
        writes: true,
    },
    Method {
        name: "neo.closeTabGroup",
        description: "(groupId) closes every tab in the group. Inspect its tabIds first.",
        tool: "tab_groups",
        gate: None,
        handler: Handler::Browser(BrowserAction::CloseTabGroup),
        writes: true,
    },
    Method {
        name: "neo.listWindows",
        description: "() → { windows }. Use windowId to choose a window.",
        tool: "windows",
        gate: None,
        handler: Handler::Browser(BrowserAction::ListWindows),
        writes: false,
    },
    Method {
        name: "neo.openWindow",
        description: "() → { window }. Keep window.windowId.",
        tool: "windows",
        gate: None,
        handler: Handler::Browser(BrowserAction::OpenWindow),
        writes: true,
    },
    Method {
        name: "neo.closeWindow",
        description: "(windowId) closes the window and all its tabs. Leave Neo's reserved blank tab and window open.",
        tool: "windows",
        gate: None,
        handler: Handler::Browser(BrowserAction::CloseWindow),
        writes: true,
    },
    Method {
        name: "neo.openTabInWindow",
        description: "(windowId, url) → { tabId }. Find the new background tab by page.tabId in context.pages() on the next run.",
        tool: "windows",
        gate: None,
        handler: Handler::Browser(BrowserAction::OpenTabInWindow),
        writes: true,
    },
    Method {
        name: "neo.listProfiles",
        description: "() → { profiles }. Use browserProfileId for a saved profile and browserContextId for a loaded profile.",
        tool: "browser_profiles",
        gate: None,
        handler: Handler::Browser(BrowserAction::ListProfiles),
        writes: false,
    },
    Method {
        name: "neo.loadProfile",
        description: "(browserProfileId) → { profile }. The loaded profile.browserContextId expires on restart.",
        tool: "browser_profiles",
        gate: None,
        handler: Handler::Browser(BrowserAction::LoadProfile),
        writes: true,
    },
    Method {
        name: "neo.recentHistory",
        description: "({ maxResults? }) → { entries }. Read recent browsing history.",
        tool: "history",
        gate: None,
        handler: Handler::Browser(BrowserAction::RecentHistory),
        writes: false,
    },
    Method {
        name: "neo.focusTab",
        description: "(page) selects your Page in its window.",
        tool: "tabs",
        gate: None,
        handler: Handler::Browser(BrowserAction::FocusTab),
        writes: true,
    },
    Method {
        name: "neo.activeTab",
        description: "() → { tab }. Match tab.tabId to page.tabId.",
        tool: "tabs",
        gate: None,
        handler: Handler::Browser(BrowserAction::ActiveTab),
        writes: false,
    },
    Method {
        name: "neo.saveSkill",
        description: "({ name, description, steps?, learnedNotes?, site? }) → string. Save or update a repeatable task. Use lowercase letters, digits and hyphens in the name. List the calls you used in steps. Both steps and learnedNotes are arrays of strings.",
        tool: SAVE_SKILL_TOOL_NAME,
        gate: None,
        handler: Handler::SaveSkill,
        writes: true,
    },
    Method {
        name: "neo.runSkill",
        description: "({ name, inputs? }) → { status, ... }. Run a verified Ultrafast flow. Report output on done. On needs_agent continue from the hand-back without repeating committed writes. On refused follow next. For needs_consent ask the user first. To create a flow, follow the save brief and save again with { name, flow, inputs, output, effects, examples }.",
        tool: RUN_SKILL_TOOL_NAME,
        gate: Some(Gate::Ultrafast),
        handler: Handler::RunSkill,
        writes: true,
    },
    Method {
        name: "neo.markSkillRun",
        description: "({ name }) → string. Record this session as a run of a saved skill. Return the reply to see whether to save the skill again.",
        tool: MARK_SKILL_RUN_TOOL_NAME,
        gate: None,
        handler: Handler::MarkSkillRun,
        writes: true,
    },
];

pub(crate) fn by_name(name: &str) -> Option<&'static Method> {
    METHODS.iter().find(|method| method.name == name)
}

impl Handler {
    pub(super) fn args(self) -> neo_server::hosted::HostArgs {
        use BrowserAction::*;
        use neo_server::hosted::HostArgs;
        match self {
            Self::RequestHelp | Self::Pursue => HostArgs::PageField("page"),
            Self::AwaitHelp | Self::SaveSkill | Self::MarkSkillRun | Self::RunSkill => {
                HostArgs::Value
            }
            Self::Browser(action) => match action {
                FocusTab => HostArgs::Page,
                CreateTabGroup => HostArgs::PagesField("pages"),
                RemoveFromTabGroup => HostArgs::Pages,
                AddToTabGroup => HostArgs::ValuePages,
                UpdateTabGroup | OpenTabInWindow => HostArgs::Pair,
                ListTabGroups | CloseTabGroup | ListWindows | OpenWindow | CloseWindow
                | ListProfiles | LoadProfile | RecentHistory | ActiveTab => HostArgs::Value,
            },
        }
    }
}
