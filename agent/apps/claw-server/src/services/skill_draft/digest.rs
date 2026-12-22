//! Builds the redacted digest of one finished task that the decisions worker turns into a skill
//! draft. It reads only what the task history already holds (the agent's summary, the tools it
//! called, the pages it was on, what neo did) and never page text, snapshots or screenshots. Every
//! string goes through [`super::redact`], and the whole digest stays under the worker's size cap.

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

use serde::Serialize;
use serde_json::Value;

use super::redact::{
    MAX_PAGE_TITLE_CHARS, bare_host, cut, host_and_path, sanitize_path_segments,
    sanitize_search_term, sanitize_title, scrub_text, search_term,
};
use crate::db::{
    audit_log::{
        DispatchPageFact, SDK_RUN_ID_KEY, TaskDetail, TaskStatus, TaskSummary, ToolDispatchRow,
    },
    pursue_runs::{PursueOutcome, PursueStepKind, pursue_run},
};

/// The worker refuses bodies over 32 KiB; staying well under leaves room for its own framing.
const MAX_DIGEST_BYTES: usize = 24 * 1024;
const MAX_STEPS: usize = 40;
const MAX_STEP_CHARS: usize = 200;
const MAX_PAGES: usize = 20;
const MAX_FIELDS: usize = 12;
const MAX_NEO_STEPS: usize = 20;
const MAX_GOAL_CHARS: usize = 300;
const MAX_TITLE_CHARS: usize = MAX_PAGE_TITLE_CHARS;
const MAX_PAGE_LABEL: usize = 60;

/// The body of `POST /v1/skills/draft`, in the worker's own field names.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftRequest {
    /// One per draft attempt, reused on a retry so the worker counts it once.
    pub request_id: String,
    pub goal: String,
    pub outcome: &'static str,
    pub site: String,
    pub agent: &'static str,
    pub steps: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub neo: Option<NeoPart>,
    pub pages: Vec<Page>,
    pub fields: Vec<Field>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NeoPart {
    pub goal: String,
    pub handed_back: bool,
    pub done_steps: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Page {
    pub host: String,
    pub path: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Field {
    pub label: String,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

impl DraftRequest {
    /// Every host the digest names: the drafted skill may only point at these.
    #[must_use]
    pub fn hosts(&self) -> Vec<String> {
        let mut hosts = vec![self.site.clone()];
        for page in &self.pages {
            if !hosts.contains(&page.host) {
                hosts.push(page.host.clone());
            }
        }
        hosts
    }
}

/// Whether a task ended in a way a skill can be drafted from: finished, or stopped before any
/// call failed. A failed task, or one stopped after errors, would teach the skill its mistakes.
#[must_use]
pub fn ended_cleanly(summary: &TaskSummary) -> bool {
    match summary.status {
        TaskStatus::Done => true,
        TaskStatus::Cancelled => summary.error_count == 0,
        TaskStatus::Live | TaskStatus::Failed => false,
    }
}

/// The digest for a finished task, or `None` when it never reached a web page the worker would
/// accept as the skill's site or cannot be cut to fit the worker's size cap. `request_id` is left
/// empty for the caller to fill.
#[must_use]
pub fn build(task: &TaskDetail) -> Option<DraftRequest> {
    build_with_page_facts(task, &HashMap::new())
}

/// The digest for a finished task enriched with private per-dispatch pre-scrubbed page facts.
/// `request_id` is left empty for the caller to fill.
#[must_use]
pub fn build_with_page_facts(
    task: &TaskDetail,
    page_facts: &HashMap<i64, DispatchPageFact>,
) -> Option<DraftRequest> {
    let summary = &task.summary;
    // Pages and searches also come from calls a script made, so a task done through scripts
    // still shows where it went; only their URLs and titles are read, never the script or input.
    let every_row: Vec<&ToolDispatchRow> = task.dispatches.iter().collect();
    let site = summary
        .site
        .as_deref()
        .and_then(|site| bare_host(site.split('/').next().unwrap_or(site)))
        .or_else(|| {
            every_row
                .iter()
                .filter(|row| !is_ignored(row))
                .find_map(|row| row_host_and_path(row, page_facts))
                .map(|(host, _)| host)
        })?;
    let goal_source = summary
        .task_summary
        .as_deref()
        .filter(|text| !text.trim().is_empty())
        .unwrap_or(&summary.title);
    let mut goal = scrub_text(goal_source, MAX_GOAL_CHARS);
    if goal.is_empty() {
        goal = format!("Browse {site}");
    }
    let mut request = DraftRequest {
        request_id: String::new(),
        goal,
        outcome: "done",
        agent: agent_kind(&summary.slug),
        steps: steps(&task.dispatches, page_facts),
        neo: neo_part(&task.dispatches),
        pages: pages(&every_row, page_facts),
        fields: fields(&every_row, page_facts),
        site,
    };
    fit(&mut request).then_some(request)
}

/// The agent family the worker knows, from the connected agent's id.
fn agent_kind(slug: &str) -> &'static str {
    let slug = slug.to_ascii_lowercase();
    if slug.starts_with("claude-code") {
        "claude-code"
    } else if slug.starts_with("claude") {
        "claude"
    } else if slug.starts_with("codex") {
        "codex"
    } else if slug.starts_with("cursor") {
        "cursor"
    } else {
        "other"
    }
}

/// Calls that only set up or check the agent's own state, never a step a person would take.
/// Keep `"sdk.operation"` out of this list so `waitForURL` / `waitForLoadState` still feed
/// `pages()` and `fields()` while emitting no step sentence of their own.
const BEHIND_THE_SCENES: &[&str] = &[
    "browser_profiles",
    "browser_target",
    "name_session",
    "wait",
    "screenshot",
    "helpers",
    "helpers.save",
    "helpers.list",
    "helpers.read",
    "pages.list",
    "pages.getInfo",
    "pages.close",
    "observe.resolveRef",
    "cdp",
    "cdpJsonForPage",
    "mark_skill_run",
    "save_skill",
    "run_skill",
    "report_task",
    "ask_human",
    "request_human_help",
    "await_human_help",
];

fn is_sdk_run_parent(row: &ToolDispatchRow) -> bool {
    row.tool_name == "run"
        && row.parent_dispatch_id.is_none()
        && row
            .result_meta
            .as_deref()
            .and_then(|json| serde_json::from_str::<Value>(json).ok())
            .is_some_and(|meta| {
                meta.as_object()
                    .is_some_and(|obj| obj.contains_key(SDK_RUN_ID_KEY))
            })
}

fn step_text(row: &ToolDispatchRow, page_facts: &HashMap<i64, DispatchPageFact>) -> Option<String> {
    let text = sentence(row, page_facts)?;
    let scrubbed = scrub_text(&text, MAX_STEP_CHARS);
    (!scrubbed.is_empty()).then_some(scrubbed)
}

/// What happened, one plain past-tense sentence per call, in chronological order.
/// Expands children only for Playwright SDK `run` parents and suppresses such a parent only when
/// at least one of its children produces a sentence; legacy non-SDK `run` and host-only / 0-child
/// SDK `run` rows keep their parent sentence.
fn steps(
    dispatches: &[ToolDispatchRow],
    page_facts: &HashMap<i64, DispatchPageFact>,
) -> Vec<String> {
    let sdk_parents: HashSet<&str> = dispatches
        .iter()
        .filter(|row| is_sdk_run_parent(row))
        .filter_map(|row| row.dispatch_id.as_deref())
        .collect();
    let expanded_sdk_parents: HashSet<&str> = dispatches
        .iter()
        .filter_map(|row| {
            let parent = row.parent_dispatch_id.as_deref()?;
            (sdk_parents.contains(parent) && step_text(row, page_facts).is_some()).then_some(parent)
        })
        .collect();

    let mut out: Vec<String> = Vec::new();
    for row in dispatches {
        let include = match row.parent_dispatch_id.as_deref() {
            None => !row
                .dispatch_id
                .as_deref()
                .is_some_and(|id| expanded_sdk_parents.contains(id)),
            Some(parent) => sdk_parents.contains(parent),
        };
        if !include {
            continue;
        }
        let Some(sentence) = step_text(row, page_facts) else {
            continue;
        };
        if out.last() == Some(&sentence) {
            continue;
        }
        out.push(sentence);
    }
    trim_middle(&mut out, MAX_STEPS);
    out
}

fn sentence(row: &ToolDispatchRow, page_facts: &HashMap<i64, DispatchPageFact>) -> Option<String> {
    if is_ignored(row) {
        return None;
    }
    let tool = row.tool_name.as_str();
    let args = args(row);
    let text = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    let label = page_label(row, page_facts);
    let page = label.as_deref().unwrap_or("the page");
    Some(match tool {
        "navigate" | "nav.goto" => format!("Opened {page}"),
        "pages.newPage" => format!("Opened {}", label.as_deref()?),
        "nav.back" => format!("Went back to {page}"),
        "nav.forward" => format!("Went forward to {page}"),
        "nav.reload" => format!("Reloaded {page}"),
        "tabs" | "windows" | "tab_groups" => match text("action").unwrap_or("list") {
            "new" | "open" | "create" => format!("Opened {page}"),
            _ => return None,
        },
        "act" => match text("kind").unwrap_or("click") {
            "type" | "type_at" | "fill" => format!("Typed into {page}"),
            "press" => format!("Pressed a key on {page}"),
            "scroll" => format!("Scrolled {page}"),
            "select" => format!("Picked an option on {page}"),
            "check" => format!("Ticked a box on {page}"),
            "uncheck" => format!("Unticked a box on {page}"),
            "hover" | "hover_at" | "focus" => format!("Moved to an item on {page}"),
            _ => format!("Clicked on {page}"),
        },
        "input.click" => format!("Clicked on {page}"),
        "input.fill" | "input.type" | "input.insertText" => format!("Typed into {page}"),
        "input.press" => format!("Pressed a key on {page}"),
        "input.hover" => format!("Moved to an item on {page}"),
        "input.check" => format!("Ticked a box on {page}"),
        "input.uncheck" => format!("Unticked a box on {page}"),
        "input.drag" => format!("Dragged an item on {page}"),
        "input.selectOption" => format!("Picked an option on {page}"),
        "input.scroll" => format!("Scrolled {page}"),
        "dialog.accept" => format!("Accepted a pop-up on {page}"),
        "dialog.dismiss" => format!("Closed a pop-up on {page}"),
        "solve_captcha" => format!("Checked for a CAPTCHA on {page}"),
        "snapshot" | "read" | "grep" | "diff" | "observe.snapshot" | "observe.diff" | "pdf" => {
            format!("Read {page}")
        }
        "pursue" => match text("goal") {
            Some(goal) => format!("neo took over the clicking: \"{goal}\""),
            None => "neo took over the clicking".to_string(),
        },
        "run" | "evaluate" => format!("Ran a script on {page}"),
        "download" => format!("Downloaded a file from {page}"),
        "upload" => format!("Attached a file on {page}"),
        _ => return None,
    })
}

fn page_label(
    row: &ToolDispatchRow,
    page_facts: &HashMap<i64, DispatchPageFact>,
) -> Option<String> {
    row_title(row, page_facts, MAX_PAGE_LABEL)
        .or_else(|| row_host_and_path(row, page_facts).map(|(host, _)| host))
}

fn row_host_and_path(
    row: &ToolDispatchRow,
    page_facts: &HashMap<i64, DispatchPageFact>,
) -> Option<(String, String)> {
    row.url.as_deref().and_then(host_and_path).or_else(|| {
        let fact = page_facts.get(&row.id)?;
        let host = bare_host(&fact.host)?;
        let path = sanitize_path_segments(
            fact.path
                .split('/')
                .filter(|segment| !segment.is_empty())
                .map(Cow::Borrowed),
        );
        Some((host, path))
    })
}

fn row_title(
    row: &ToolDispatchRow,
    page_facts: &HashMap<i64, DispatchPageFact>,
    max: usize,
) -> Option<String> {
    row.title
        .as_deref()
        .and_then(|raw| sanitize_title(raw, max))
        .or_else(|| {
            page_facts
                .get(&row.id)?
                .title
                .as_deref()
                .and_then(|raw| sanitize_title(raw, max))
        })
}

fn row_search_term(
    row: &ToolDispatchRow,
    page_facts: &HashMap<i64, DispatchPageFact>,
) -> Option<String> {
    row.url.as_deref().and_then(search_term).or_else(|| {
        page_facts
            .get(&row.id)?
            .search_term
            .as_deref()
            .and_then(sanitize_search_term)
    })
}

/// What neo did when it took over: its goal, whether it handed the page back, and its steps
/// (only the option it chose or the site it opened, never text it typed).
fn neo_part(dispatches: &[ToolDispatchRow]) -> Option<NeoPart> {
    let run = pursue_run(dispatches)?;
    let goal = dispatches
        .iter()
        .rev()
        .filter(|row| row.tool_name == "pursue")
        .find_map(|row| {
            args(row)
                .get("goal")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .map(|goal| scrub_text(&goal, MAX_GOAL_CHARS))
        .unwrap_or_default();
    let mut done_steps: Vec<String> = run
        .steps
        .iter()
        .map(|step| {
            let shown = matches!(step.kind, PursueStepKind::Select | PursueStepKind::Open)
                .then_some(step.text.as_deref())
                .flatten()
                .map(|text| scrub_text(text, 80))
                .filter(|text| !text.is_empty());
            let verb = match step.kind {
                PursueStepKind::Click => "Clicked",
                PursueStepKind::Type => "Typed",
                PursueStepKind::Press => "Pressed a key",
                PursueStepKind::Check => "Ticked a box",
                PursueStepKind::Uncheck => "Unticked a box",
                PursueStepKind::Select => "Picked",
                PursueStepKind::Scroll => "Scrolled",
                PursueStepKind::Drag => "Dragged",
                PursueStepKind::Dialog => "Answered a pop-up",
                PursueStepKind::Open => "Opened",
                PursueStepKind::Back => "Went back",
                PursueStepKind::Reload => "Reloaded",
            };
            match shown {
                Some(text) => cut(&format!("{verb} {text}"), MAX_STEP_CHARS),
                None => verb.to_string(),
            }
        })
        .collect();
    trim_middle(&mut done_steps, MAX_NEO_STEPS);
    Some(NeoPart {
        goal,
        handed_back: run.outcome == PursueOutcome::HandedBack,
        done_steps,
    })
}

/// The distinct pages the task was on, in order, as host plus a cleaned path.
fn pages(rows: &[&ToolDispatchRow], page_facts: &HashMap<i64, DispatchPageFact>) -> Vec<Page> {
    let mut out: Vec<Page> = Vec::new();
    for row in rows {
        if is_ignored(row) {
            continue;
        }
        let Some((host, path)) = row_host_and_path(row, page_facts) else {
            continue;
        };
        let title = row_title(row, page_facts, MAX_TITLE_CHARS).unwrap_or_default();
        if let Some(existing) = out
            .iter_mut()
            .find(|page| page.host == host && page.path == path)
        {
            if existing.title.is_empty() && !title.is_empty() {
                existing.title = title;
            }
            continue;
        }
        if out.len() == MAX_PAGES {
            continue;
        }
        out.push(Page { host, path, title });
    }
    out
}

/// The searches the task ran, read from the search terms sites put in their own URLs.
fn fields(rows: &[&ToolDispatchRow], page_facts: &HashMap<i64, DispatchPageFact>) -> Vec<Field> {
    let mut out: Vec<Field> = Vec::new();
    for row in rows {
        if is_ignored(row) {
            continue;
        }
        let Some(term) = row_search_term(row, page_facts) else {
            continue;
        };
        if out
            .iter()
            .any(|field| field.value.as_deref() == Some(term.as_str()))
        {
            continue;
        }
        out.push(Field {
            label: "Search".to_string(),
            kind: "search",
            value: Some(term),
        });
        if out.len() == MAX_FIELDS {
            break;
        }
    }
    out
}

/// Cuts the digest until it fits, in order of what the draft can best do without: steps from the
/// middle (keeping how the task began and ended), then neo's steps, then later pages, then later
/// searches. False when even the smallest digest is over the cap.
fn fit(request: &mut DraftRequest) -> bool {
    let size =
        |request: &DraftRequest| serde_json::to_vec(request).map_or(usize::MAX, |body| body.len());
    while size(request) > MAX_DIGEST_BYTES {
        if request.steps.len() > 2 {
            let middle = request.steps.len() / 2;
            request.steps.remove(middle);
        } else if let Some(neo) = request
            .neo
            .as_mut()
            .filter(|neo| !neo.done_steps.is_empty())
        {
            let middle = neo.done_steps.len() / 2;
            neo.done_steps.remove(middle);
        } else if request.pages.len() > 1 {
            request.pages.pop();
        } else if !request.fields.is_empty() {
            request.fields.pop();
        } else {
            return false;
        }
    }
    true
}

fn trim_middle(items: &mut Vec<String>, max: usize) {
    while items.len() > max {
        let middle = items.len() / 2;
        items.remove(middle);
    }
}

fn args(row: &ToolDispatchRow) -> serde_json::Map<String, Value> {
    row.args_json
        .as_deref()
        .and_then(|json| serde_json::from_str::<Value>(json).ok())
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default()
}

fn is_ignored(row: &ToolDispatchRow) -> bool {
    BEHIND_THE_SCENES.contains(&row.tool_name.as_str()) || failed(row)
}

fn failed(row: &ToolDispatchRow) -> bool {
    row.result_meta
        .as_deref()
        .and_then(|json| serde_json::from_str::<Value>(json).ok())
        .is_some_and(|meta| {
            meta.get("isError").and_then(Value::as_bool) == Some(true)
                || meta.get("cancelled").and_then(Value::as_bool) == Some(true)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        id: i64,
        tool: &str,
        url: &str,
        title: &str,
        args: serde_json::Value,
    ) -> ToolDispatchRow {
        ToolDispatchRow {
            id,
            created_at: 1_000 + id,
            agent_id: "agent".into(),
            slug: "claude-code".into(),
            agent_label: "Claude Code".into(),
            session_id: "sess".into(),
            tool_name: tool.into(),
            page_id: None,
            tab_id: None,
            target_id: None,
            url: Some(url.into()),
            title: Some(title.into()),
            args_json: Some(args.to_string()),
            result_meta: None,
            duration_ms: Some(10),
            tool_input_token_estimate: 0,
            tool_output_token_estimate: 0,
            token_estimator_version: 1,
            dispatch_id: None,
            parent_dispatch_id: None,
            has_screenshot: false,
        }
    }

    fn task(dispatches: Vec<ToolDispatchRow>) -> TaskDetail {
        TaskDetail {
            summary: TaskSummary {
                session_id: "sess".into(),
                agent_id: "agent".into(),
                slug: "claude-code".into(),
                agent_label: "Claude Code".into(),
                title: "Browsed www.flipkart.com".into(),
                site: Some("www.flipkart.com".into()),
                started_at: 1_000,
                ended_at: Some(2_000),
                duration_ms: 1_000,
                dispatch_count: dispatches.len() as i64,
                tool_sequence: vec![],
                status: TaskStatus::Done,
                error_count: 0,
                last_screenshot_dispatch_id: None,
                cursor_id: 1,
                has_screenshots: false,
                tool_input_token_estimate: 0,
                tool_output_token_estimate: 0,
                tokens_measured: false,
                task_summary: Some(
                    "Found phones under 30000 for jane.doe@example.com, call 9876543210".into(),
                ),
            },
            dispatches,
            screenshot_dispatch_ids: vec![],
            start_event: None,
            end_event: None,
        }
    }

    #[test]
    fn a_host_only_sdk_task_can_become_a_skill() -> anyhow::Result<()> {
        let mut run = row(1, "run", "", "", serde_json::json!({"code": "[redacted]"}));
        run.url = None;
        run.title = None;
        let mut detail = task(vec![run]);
        detail.summary.site = Some("shop.example.com".into());
        let draft = build(&detail).ok_or_else(|| anyhow::anyhow!("SDK skill digest missing"))?;
        assert_eq!(draft.site, "shop.example.com");
        assert!(draft.pages.is_empty());
        assert_eq!(draft.hosts(), ["shop.example.com"]);
        Ok(())
    }

    #[test]
    fn a_task_stopped_without_errors_can_become_a_skill() {
        let mut summary = task(vec![]).summary;
        assert!(ended_cleanly(&summary));
        summary.status = TaskStatus::Cancelled;
        assert!(ended_cleanly(&summary));
        summary.error_count = 1;
        assert!(!ended_cleanly(&summary));
        summary.error_count = 0;
        for status in [TaskStatus::Failed, TaskStatus::Live] {
            summary.status = status;
            assert!(!ended_cleanly(&summary));
        }
    }

    #[test]
    fn the_digest_keeps_the_task_and_drops_personal_values() -> anyhow::Result<()> {
        let detail = task(vec![
            row(
                1,
                "browser_target",
                "https://www.flipkart.com/",
                "Flipkart",
                serde_json::json!({}),
            ),
            row(
                2,
                "navigate",
                "https://www.flipkart.com/search?q=phones&otracker=abc123def456ghi789jkl",
                "Mobiles | Order 4111 1111 1111 1111",
                serde_json::json!({ "url": "https://www.flipkart.com/search?q=phones" }),
            ),
            row(
                3,
                "act",
                "https://www.flipkart.com/account/login?email=jane%40example.com",
                "Sign in",
                serde_json::json!({ "kind": "fill", "text": "hunter2" }),
            ),
            row(
                4,
                "act",
                "https://www.flipkart.com/apple-iphone/p/itm1234567",
                "iPhone",
                serde_json::json!({ "kind": "click" }),
            ),
        ]);
        let digest = build(&detail).ok_or_else(|| anyhow::anyhow!("no digest"))?;
        let body = serde_json::to_string(&digest)?;

        assert_eq!(digest.site, "flipkart.com");
        assert_eq!(digest.agent, "claude-code");
        assert!(digest.goal.starts_with("Found phones under 30000"));
        for leaked in [
            "jane",
            "example.com",
            "9876543210",
            "4111",
            "hunter2",
            "otracker",
            "itm1234567",
        ] {
            assert!(!body.contains(leaked), "{leaked} leaked: {body}");
        }
        assert_eq!(
            digest.steps,
            vec![
                "Opened Mobiles | Order [removed]",
                "Typed into Sign in",
                "Clicked on iPhone",
            ]
        );
        let paths: Vec<&str> = digest.pages.iter().map(|page| page.path.as_str()).collect();
        assert_eq!(
            paths,
            vec!["/search", "/account/login", "/apple-iphone/p/{id}"]
        );
        assert_eq!(digest.fields.len(), 1);
        assert_eq!(digest.fields[0].value.as_deref(), Some("phones"));
        assert_eq!(digest.hosts(), vec!["flipkart.com".to_string()]);
        assert!(digest.neo.is_none());
        Ok(())
    }

    #[test]
    fn a_task_that_never_reached_a_site_has_no_digest() {
        let mut detail = task(vec![]);
        detail.summary.site = None;
        assert!(build(&detail).is_none());
    }

    #[test]
    fn a_long_task_is_cut_from_the_middle() -> anyhow::Result<()> {
        let rows = (0..200)
            .map(|index| {
                row(
                    index,
                    "navigate",
                    &format!("https://www.flipkart.com/page{}", index % 2),
                    &format!("Page {index} {}", "x".repeat(50)),
                    serde_json::json!({}),
                )
            })
            .collect();
        let digest = build(&task(rows)).ok_or_else(|| anyhow::anyhow!("no digest"))?;
        assert_eq!(digest.steps.len(), MAX_STEPS);
        assert!(digest.steps[0].starts_with("Opened Page 0"));
        assert!(digest.steps[MAX_STEPS - 1].starts_with("Opened Page 199"));
        assert!(serde_json::to_vec(&digest)?.len() <= MAX_DIGEST_BYTES);
        Ok(())
    }

    #[test]
    fn long_non_english_pages_and_searches_still_fit() -> anyhow::Result<()> {
        let title = "स्मार्टफोन ".repeat(40);
        let rows = (0..60)
            .map(|index| {
                row(
                    index,
                    "navigate",
                    &format!(
                        "https://www.flipkart.com/{}{index}/x?q={}{index}",
                        "श्रेणी".repeat(10),
                        "फ़ोन".repeat(50)
                    ),
                    &title,
                    serde_json::json!({}),
                )
            })
            .collect();
        let digest = build(&task(rows)).ok_or_else(|| anyhow::anyhow!("no digest"))?;
        assert!(serde_json::to_vec(&digest)?.len() <= MAX_DIGEST_BYTES);
        assert!(!digest.pages.is_empty());
        assert_eq!(digest.site, "flipkart.com");
        Ok(())
    }

    #[test]
    fn pages_and_searches_inside_a_script_are_kept_without_its_source() -> anyhow::Result<()> {
        let mut script = row(
            1,
            "run",
            "https://www.flipkart.com/",
            "Flipkart",
            serde_json::json!({ "code": "await page.fill('#q', 'hunter2')" }),
        );
        script.dispatch_id = Some("script-1".into());
        let mut inner = row(
            2,
            "nav.goto",
            "https://www.flipkart.com/search?q=phones+under+30000",
            "Mobiles",
            serde_json::json!({ "text": "hunter2" }),
        );
        inner.parent_dispatch_id = Some("script-1".into());
        let digest =
            build(&task(vec![script, inner])).ok_or_else(|| anyhow::anyhow!("no digest"))?;
        assert!(
            digest.pages.iter().any(|page| page.path == "/search"),
            "{digest:?}"
        );
        assert_eq!(
            digest
                .fields
                .first()
                .and_then(|field| field.value.as_deref()),
            Some("phones under 30000")
        );
        assert_eq!(digest.steps, vec!["Ran a script on Flipkart".to_string()]);
        assert!(!serde_json::to_string(&digest)?.contains("hunter2"));
        Ok(())
    }

    fn sdk_parent(
        id: i64,
        created_at: i64,
        dispatch_id: &str,
        is_error: bool,
        cancelled: bool,
    ) -> ToolDispatchRow {
        let mut r = row(
            id,
            "run",
            "",
            "",
            serde_json::json!({ "code": "[redacted]" }),
        );
        r.created_at = created_at;
        r.url = None;
        r.title = None;
        r.dispatch_id = Some(dispatch_id.into());
        r.result_meta = Some(
            serde_json::json!({
                "isError": is_error,
                "cancelled": cancelled,
                (SDK_RUN_ID_KEY): format!("sdk-{dispatch_id}"),
                "contentSummary": "1 block(s)",
            })
            .to_string(),
        );
        r
    }

    fn sdk_child(
        id: i64,
        created_at: i64,
        parent_dispatch_id: &str,
        tool: &str,
        is_error: bool,
        cancelled: bool,
    ) -> ToolDispatchRow {
        let mut r = row(id, tool, "", "", serde_json::json!(["[redacted]"]));
        r.created_at = created_at;
        r.url = None;
        r.title = None;
        r.dispatch_id = Some(format!("child-{id}"));
        r.parent_dispatch_id = Some(parent_dispatch_id.into());
        r.result_meta = Some(
            serde_json::json!({
                "isError": is_error,
                "cancelled": cancelled,
                "siteHost": "127.0.0.1",
            })
            .to_string(),
        );
        r
    }

    fn page_fact(
        host: &str,
        path: &str,
        title: Option<&str>,
        search_term: Option<&str>,
    ) -> DispatchPageFact {
        DispatchPageFact {
            host: host.into(),
            path: path.into(),
            title: title.map(str::to_string),
            search_term: search_term.map(str::to_string),
        }
    }

    #[test]
    fn playwright_catalog_task_expands_sdk_children_with_page_facts() -> anyhow::Result<()> {
        let dispatches = vec![
            sdk_parent(1, 1_000, "run-1", false, false),
            sdk_child(2, 1_050, "run-1", "pages.newPage", false, false),
            sdk_child(3, 1_100, "run-1", "nav.goto", false, false),
            sdk_child(4, 1_200, "run-1", "input.fill", false, false),
            sdk_child(5, 1_300, "run-1", "input.press", false, false),
            // waitForURL arrives as `sdk.operation` with empty title and search term.
            sdk_child(6, 1_350, "run-1", "sdk.operation", false, false),
            sdk_child(7, 1_400, "run-1", "input.click", false, true),
            sdk_parent(8, 2_000, "run-2", false, false),
            sdk_child(9, 2_100, "run-2", "read", false, false),
            sdk_child(10, 2_200, "run-2", "input.click", false, false),
            sdk_child(11, 2_300, "run-2", "read", false, false),
            sdk_child(12, 2_400, "run-2", "pages.close", false, false),
        ];

        // Deliberately include raw personal data in one stored fact to verify defensive
        // re-scrubbing in `digest.rs`.
        let facts = HashMap::from([
            (
                3,
                page_fact(
                    "127.0.0.1",
                    "/catalog",
                    Some("Books Catalog | Order 4111 1111 1111 1111"),
                    None,
                ),
            ),
            (
                4,
                page_fact("127.0.0.1", "/catalog", Some("Books Catalog"), None),
            ),
            (
                5,
                page_fact("127.0.0.1", "/catalog", Some("Books Catalog"), None),
            ),
            (
                6,
                page_fact("127.0.0.1", "/catalog/search", None, Some("Navigation")),
            ),
            (
                7,
                page_fact(
                    "127.0.0.1",
                    "/catalog/cancelled-only",
                    Some("Cancelled Page"),
                    Some("cancelled-query"),
                ),
            ),
            (
                9,
                page_fact(
                    "127.0.0.1",
                    "/catalog/search",
                    Some("Search Results"),
                    Some("jane@example.com"),
                ),
            ),
            (
                10,
                page_fact(
                    "127.0.0.1",
                    "/catalog/books/987654",
                    Some("jane.doe@example.com"),
                    None,
                ),
            ),
            (
                11,
                page_fact(
                    "127.0.0.1",
                    "/catalog/books/{id}",
                    Some("Book Detail"),
                    None,
                ),
            ),
            (
                12,
                page_fact("127.0.0.1", "/catalog/closed-only", Some("Closed"), None),
            ),
        ]);

        let mut detail = task(dispatches);
        detail.summary.site = None;
        detail.summary.task_summary = Some("Search catalog for Navigation books".into());

        let draft = build_with_page_facts(&detail, &facts)
            .ok_or_else(|| anyhow::anyhow!("missing Playwright digest"))?;
        let body = serde_json::to_string(&draft)?;

        assert_eq!(draft.site, "127.0.0.1");
        assert_eq!(
            draft.steps,
            vec![
                "Opened Books Catalog | Order [removed]",
                "Typed into Books Catalog",
                "Pressed a key on Books Catalog",
                "Read Search Results",
                "Clicked on 127.0.0.1",
                "Read Book Detail",
            ]
        );
        assert_eq!(
            draft.pages,
            vec![
                Page {
                    host: "127.0.0.1".into(),
                    path: "/catalog".into(),
                    title: "Books Catalog | Order [removed]".into(),
                },
                Page {
                    host: "127.0.0.1".into(),
                    path: "/catalog/search".into(),
                    title: "Search Results".into(),
                },
                Page {
                    host: "127.0.0.1".into(),
                    path: "/catalog/books/{id}".into(),
                    title: "Book Detail".into(),
                },
            ]
        );
        assert_eq!(
            draft.fields,
            vec![Field {
                label: "Search".into(),
                kind: "search",
                value: Some("Navigation".into()),
            }]
        );
        for leaked in [
            "4111",
            "jane",
            "example.com",
            "987654",
            "cancelled-only",
            "cancelled-query",
            "closed-only",
        ] {
            assert!(!body.contains(leaked), "{leaked} leaked: {body}");
        }
        Ok(())
    }

    #[test]
    fn all_added_sdk_verbs_and_help_tools_are_handled() -> anyhow::Result<()> {
        let mut dispatches = vec![sdk_parent(1, 1_000, "run-1", false, false)];
        let verbs = [
            ("nav.back", "Went back to Catalog"),
            ("nav.forward", "Went forward to Catalog"),
            ("nav.reload", "Reloaded Catalog"),
            ("input.press", "Pressed a key on Catalog"),
            ("input.hover", "Moved to an item on Catalog"),
            ("input.check", "Ticked a box on Catalog"),
            ("input.uncheck", "Unticked a box on Catalog"),
            ("input.drag", "Dragged an item on Catalog"),
            ("dialog.accept", "Accepted a pop-up on Catalog"),
            ("dialog.dismiss", "Closed a pop-up on Catalog"),
            ("solve_captcha", "Checked for a CAPTCHA on Catalog"),
        ];
        let mut facts = HashMap::new();
        for (idx, (tool, _)) in verbs.iter().enumerate() {
            let id = i64::try_from(idx + 2)?;
            dispatches.push(sdk_child(id, 1_000 + id * 10, "run-1", tool, false, false));
            facts.insert(
                id,
                page_fact("shop.example.com", "/catalog", Some("Catalog"), None),
            );
        }
        for (offset, tool) in ["request_human_help", "await_human_help"]
            .iter()
            .enumerate()
        {
            let id = i64::try_from(verbs.len() + 2 + offset)?;
            dispatches.push(sdk_child(id, 2_000 + id * 10, "run-1", tool, false, false));
            facts.insert(
                id,
                page_fact(
                    "shop.example.com",
                    "/help-only",
                    Some("Help"),
                    Some("ignored-help-search"),
                ),
            );
        }

        let mut detail = task(dispatches);
        detail.summary.site = Some("shop.example.com".into());
        let draft = build_with_page_facts(&detail, &facts)
            .ok_or_else(|| anyhow::anyhow!("missing digest"))?;
        let expected_steps: Vec<String> = verbs
            .iter()
            .map(|(_, expected)| (*expected).to_string())
            .collect();
        assert_eq!(draft.steps, expected_steps);
        assert_eq!(draft.pages.len(), 1);
        assert_eq!(draft.pages[0].path, "/catalog");
        assert!(draft.fields.is_empty());
        Ok(())
    }

    #[test]
    fn host_only_and_failed_or_zero_child_sdk_runs_keep_fallback_behavior() -> anyhow::Result<()> {
        let ok_zero_child = sdk_parent(1, 1_000, "run-empty", false, false);
        let ok_behind_scenes_only = sdk_parent(2, 2_000, "run-bts", false, false);
        let bts_child = sdk_child(3, 2_100, "run-bts", "screenshot", false, false);
        let failed_zero_child = sdk_parent(4, 3_000, "run-failed", true, false);
        let cancelled_zero_child = sdk_parent(5, 4_000, "run-cancelled", false, true);

        let mut detail = task(vec![
            ok_zero_child,
            ok_behind_scenes_only,
            bts_child,
            failed_zero_child,
            cancelled_zero_child,
        ]);
        detail.summary.site = Some("shop.example.com".into());

        let draft = build(&detail).ok_or_else(|| anyhow::anyhow!("missing fallback digest"))?;
        assert_eq!(draft.steps, vec!["Ran a script on the page".to_string()]);
        assert!(draft.pages.is_empty());

        let mut only_failed = task(vec![sdk_parent(10, 1_000, "run-fail", true, false)]);
        only_failed.summary.site = Some("shop.example.com".into());
        let failed_draft =
            build(&only_failed).ok_or_else(|| anyhow::anyhow!("missing host-only digest"))?;
        assert!(failed_draft.steps.is_empty());
        Ok(())
    }

    #[test]
    fn neo_pursue_inside_sdk_run_interleaves_chronologically_and_keeps_neo_part()
    -> anyhow::Result<()> {
        let mut pursue_child = sdk_child(3, 1_200, "run-1", "pursue", false, false);
        pursue_child.duration_ms = Some(3_000);
        pursue_child.result_meta = Some(
            serde_json::json!({
                "isError": false,
                "cancelled": false,
                "outcome": "completed",
            })
            .to_string(),
        );

        let mut pursue_click = row(
            4,
            "act",
            "http://127.0.0.1:4173/catalog",
            "Books Catalog",
            serde_json::json!({ "kind": "click" }),
        );
        pursue_click.created_at = 1_500;

        let mut pursue_select = row(
            5,
            "act",
            "http://127.0.0.1:4173/catalog/search?q=Navigation",
            "Search Results",
            serde_json::json!({ "kind": "select", "value": "Navigation" }),
        );
        pursue_select.created_at = 2_000;

        let dispatches = vec![
            sdk_parent(1, 1_000, "run-1", false, false),
            sdk_child(2, 1_100, "run-1", "nav.goto", false, false),
            pursue_child,
            pursue_click,
            pursue_select,
            sdk_child(6, 4_500, "run-1", "read", false, false),
        ];
        let facts = HashMap::from([
            (
                2,
                page_fact("127.0.0.1", "/catalog", Some("Books Catalog"), None),
            ),
            (
                6,
                page_fact(
                    "127.0.0.1",
                    "/catalog/books/{id}",
                    Some("Book Detail"),
                    None,
                ),
            ),
        ]);

        let mut detail = task(dispatches);
        detail.summary.site = Some("127.0.0.1".into());
        let draft = build_with_page_facts(&detail, &facts)
            .ok_or_else(|| anyhow::anyhow!("missing pursue-in-sdk digest"))?;

        assert_eq!(
            draft.steps,
            vec![
                "Opened Books Catalog",
                "neo took over the clicking",
                "Clicked on Books Catalog",
                "Picked an option on Search Results",
                "Read Book Detail",
            ]
        );
        assert_eq!(
            draft.neo,
            Some(NeoPart {
                goal: String::new(),
                handed_back: false,
                done_steps: vec!["Clicked".into(), "Picked Navigation".into()],
            })
        );
        let paths: Vec<&str> = draft.pages.iter().map(|page| page.path.as_str()).collect();
        assert_eq!(
            paths,
            vec!["/catalog", "/catalog/search", "/catalog/books/{id}"]
        );
        assert_eq!(
            draft
                .fields
                .first()
                .and_then(|field| field.value.as_deref()),
            Some("Navigation")
        );
        Ok(())
    }

    #[test]
    fn catalog_pursue_digest_behavior_is_preserved() -> anyhow::Result<()> {
        let mut open = row(
            1,
            "navigate",
            "https://www.flipkart.com/",
            "Flipkart",
            serde_json::json!({ "url": "https://www.flipkart.com/" }),
        );
        open.created_at = 1_000;

        let mut pursue = row(
            2,
            "pursue",
            "https://www.flipkart.com/",
            "Flipkart",
            serde_json::json!({ "goal": "Find phones under 30000" }),
        );
        pursue.created_at = 1_100;
        pursue.duration_ms = Some(5_000);
        pursue.result_meta = Some(
            serde_json::json!({
                "isError": false,
                "cancelled": false,
                "outcome": "handed_back",
            })
            .to_string(),
        );

        let mut click = row(
            3,
            "act",
            "https://www.flipkart.com/",
            "Flipkart",
            serde_json::json!({ "kind": "click" }),
        );
        click.created_at = 1_500;

        let mut select = row(
            4,
            "act",
            "https://www.flipkart.com/search?q=phones",
            "Mobiles",
            serde_json::json!({ "kind": "select", "value": "Popular" }),
        );
        select.created_at = 2_500;

        let mut read = row(
            5,
            "read",
            "https://www.flipkart.com/search?q=phones",
            "Mobiles",
            serde_json::json!({}),
        );
        read.created_at = 7_000;

        let draft = build(&task(vec![open, pursue, click, select, read]))
            .ok_or_else(|| anyhow::anyhow!("missing catalog pursue digest"))?;
        assert_eq!(
            draft.steps,
            vec![
                "Opened Flipkart",
                "neo took over the clicking: \"Find phones under 30000\"",
                "Clicked on Flipkart",
                "Picked an option on Mobiles",
                "Read Mobiles",
            ]
        );
        assert_eq!(
            draft.neo,
            Some(NeoPart {
                goal: "Find phones under 30000".into(),
                handed_back: true,
                done_steps: vec!["Clicked".into(), "Picked Popular".into()],
            })
        );
        assert_eq!(
            draft
                .fields
                .first()
                .and_then(|field| field.value.as_deref()),
            Some("phones")
        );
        Ok(())
    }

    #[test]
    fn digest_rescrubs_grouped_ibans_and_address_titles_on_read_while_keeping_public_controls()
    -> anyhow::Result<()> {
        let iban = "MT84 MALT 0110 0001 2345 MTLC AST0 01S";
        let mixed_case_iban = "MT84 MALT 0110 0001 2345 mtlc ast0 01s";
        let alpha_iban = "LU46 001A BCDE FGHI JKLM";
        let echoed_url = "https://catalog.test/search?q=Navigation&session=rosebud#private";
        let dispatches = vec![
            sdk_parent(1, 1_000, "run-1", false, false),
            sdk_child(2, 1_100, "run-1", "nav.goto", false, false),
            sdk_child(3, 1_200, "run-1", "read", false, false),
            sdk_child(4, 1_300, "run-1", "input.click", false, false),
            sdk_child(5, 1_400, "run-1", "read", false, false),
            sdk_child(7, 1_450, "run-1", "nav.goto", false, false),
            sdk_child(8, 1_480, "run-1", "read", false, false),
            // Legacy non-SDK row with echoed URL title and grouped IBAN query.
            row(
                6,
                "navigate",
                &format!("https://catalog.test/legacy?q={alpha_iban}"),
                "catalog.test/legacy?q=Navigation&session=rosebud#private",
                serde_json::json!({}),
            ),
        ];
        // Intentionally inject unredacted facts to test defense-in-depth on draft read.
        let facts = HashMap::from([
            (
                2,
                page_fact("catalog.test", "/account", Some(iban), Some(iban)),
            ),
            (
                3,
                page_fact(
                    "catalog.test",
                    "/search",
                    Some(echoed_url),
                    Some("Navigation"),
                ),
            ),
            (
                4,
                page_fact(
                    "catalog.test",
                    "/courses",
                    Some("CS10 Fall 2024"),
                    Some("CS10 Fall 2024"),
                ),
            ),
            (
                5,
                page_fact(
                    "catalog.test",
                    "/viewer",
                    Some(
                        "Viewing https://catalog.test/search?q=Navigation&session=rosebud#private",
                    ),
                    None,
                ),
            ),
            (
                7,
                page_fact(
                    "catalog.test",
                    "/lu-account",
                    Some(alpha_iban),
                    Some(alpha_iban),
                ),
            ),
            (
                8,
                page_fact(
                    "catalog.test",
                    "/mixed-account",
                    Some(mixed_case_iban),
                    Some(mixed_case_iban),
                ),
            ),
        ]);

        let mut detail = task(dispatches);
        detail.summary.site = None;
        detail.summary.task_summary = Some("Check catalog courses and search".into());

        let draft = build_with_page_facts(&detail, &facts)
            .ok_or_else(|| anyhow::anyhow!("missing draft"))?;
        let body = serde_json::to_string(&draft)?;

        assert_eq!(draft.site, "catalog.test");
        assert_eq!(
            draft.steps,
            vec![
                "Opened catalog.test",
                "Read catalog.test",
                "Clicked on CS10 Fall 2024",
                "Read Viewing [removed]",
                "Opened catalog.test",
                "Read catalog.test",
                "Opened catalog.test",
            ]
        );
        assert_eq!(
            draft.pages,
            vec![
                Page {
                    host: "catalog.test".into(),
                    path: "/account".into(),
                    title: String::new(),
                },
                Page {
                    host: "catalog.test".into(),
                    path: "/search".into(),
                    title: String::new(),
                },
                Page {
                    host: "catalog.test".into(),
                    path: "/courses".into(),
                    title: "CS10 Fall 2024".into(),
                },
                Page {
                    host: "catalog.test".into(),
                    path: "/viewer".into(),
                    title: "Viewing [removed]".into(),
                },
                Page {
                    host: "catalog.test".into(),
                    path: "/lu-account".into(),
                    title: String::new(),
                },
                Page {
                    host: "catalog.test".into(),
                    path: "/mixed-account".into(),
                    title: String::new(),
                },
                Page {
                    host: "catalog.test".into(),
                    path: "/legacy".into(),
                    title: String::new(),
                },
            ]
        );
        assert_eq!(
            draft.fields,
            vec![
                Field {
                    label: "Search".into(),
                    kind: "search",
                    value: Some("Navigation".into()),
                },
                Field {
                    label: "Search".into(),
                    kind: "search",
                    value: Some("CS10 Fall 2024".into()),
                },
            ]
        );
        for leaked in [
            "LU46", "001A", "BCDE", "FGHI", "JKLM", "MT84", "MALT", "MTLC", "mtlc", "AST0", "ast0",
            "01S", "01s", "rosebud", "private", "session=",
        ] {
            assert!(!body.contains(leaked), "{leaked} leaked into draft: {body}");
        }
        Ok(())
    }

    #[test]
    fn digest_masks_every_single_removed_separator_and_malformed_account_at_write_and_readback()
    -> anyhow::Result<()> {
        use super::super::redact::sanitize_page;

        let mut cases: Vec<String> = vec![
            "DE89 3704 0044 0532 013X 00".to_string(),
            "LU46001ABCDEFGHI JKLM".to_string(),
        ];
        for fixture in [
            "LU46 001A BCDE FGHI JKLM",
            "GB82 WEST 1234 5698 7654 32",
            "MT84 MALT 0110 0001 2345 MTLC AST0 01S",
            "MT84 MALT 0110 0001 2345 mtlc ast0 01s",
            "DE89 3704 0044 0532 0130 00",
            "DE89 3704 0044 0532 013X 00",
        ] {
            for (pos, ch) in fixture.char_indices() {
                if ch == ' ' {
                    let mut variant = String::with_capacity(fixture.len() - 1);
                    variant.push_str(&fixture[..pos]);
                    variant.push_str(&fixture[pos + 1..]);
                    cases.push(variant);
                }
            }
        }

        let mut detail = task(vec![
            sdk_parent(1, 1_000, "run-sep", false, false),
            sdk_child(2, 1_100, "run-sep", "nav.goto", false, false),
            sdk_child(3, 1_200, "run-sep", "input.click", false, false),
            sdk_child(4, 1_300, "run-sep", "read", false, false),
        ]);
        detail.summary.site = Some("catalog.test".into());
        detail.summary.task_summary = Some("Catalog search".into());

        for raw in cases {
            let sanitized =
                sanitize_page(&format!("https://catalog.test/search?q={raw}"), Some(&raw))
                    .ok_or_else(|| anyhow::anyhow!("rejected url for {raw}"))?;
            let sanitized_fact = page_fact(
                "catalog.test",
                "/search",
                sanitized.title.as_deref(),
                sanitized.search_term.as_deref(),
            );
            let raw_fact = page_fact("catalog.test", "/search", Some(&raw), Some(&raw));
            for (mode, fact) in [("write", sanitized_fact), ("readback", raw_fact)] {
                let facts = HashMap::from([
                    (2, fact),
                    (
                        3,
                        page_fact(
                            "catalog.test",
                            "/courses",
                            Some("CS10 Fall 2024"),
                            Some("CS10 Fall 2024"),
                        ),
                    ),
                    (
                        4,
                        page_fact("catalog.test", "/books", Some("Books"), Some("Navigation")),
                    ),
                ]);
                let draft = build_with_page_facts(&detail, &facts)
                    .ok_or_else(|| anyhow::anyhow!("missing draft for {raw} ({mode})"))?;
                let body = serde_json::to_string(&draft)?;
                for leaked in [
                    "013X", "DE89", "3704", "LU46", "001A", "JKLM", "GB82", "WEST", "MT84", "MALT",
                    "MTLC", "mtlc", "01S", "01s",
                ] {
                    assert!(
                        !body.contains(leaked),
                        "{leaked} leaked for {raw} ({mode}): {body}"
                    );
                }
                assert!(body.contains("CS10 Fall 2024"), "{raw} ({mode}): {body}");
                assert!(body.contains("Navigation"), "{raw} ({mode}): {body}");
            }
        }
        Ok(())
    }

    #[test]
    fn digest_drops_and_strips_embedded_url_search_terms_at_write_and_readback()
    -> anyhow::Result<()> {
        use super::super::redact::sanitize_page;

        let standalone_url = "http://127.0.0.1:4173/catalog/search?q=https%3A%2F%2F127.0.0.1%3A4173%2Freset%3Ftoken%3Drosebud%23private";
        let embedded_url = "http://127.0.0.1:4173/catalog/search?q=check+https%3A%2F%2F127.0.0.1%3A4173%2Freset%3Ftoken%3Drosebud%23private";
        let schemeless_url = "http://127.0.0.1:4173/catalog/search?q=127.0.0.1%3A4173%2Freset%3Ftoken%3Drosebud%23private";
        let double_encoded_url = "http://127.0.0.1:4173/catalog/search?q=https%253A%252F%252F127.0.0.1%253A4173%252Freset%253Ftoken%253Drosebud%2523private";

        let mut detail = task(vec![
            sdk_parent(1, 1_000, "run-url-q", false, false),
            sdk_child(2, 1_100, "run-url-q", "nav.goto", false, false),
            sdk_child(3, 1_200, "run-url-q", "read", false, false),
            sdk_child(4, 1_300, "run-url-q", "read", false, false),
            sdk_child(5, 1_400, "run-url-q", "read", false, false),
            sdk_child(6, 1_500, "run-url-q", "read", false, false),
            sdk_child(7, 1_600, "run-url-q", "read", false, false),
            row(
                8,
                "navigate",
                standalone_url,
                "Search Results",
                serde_json::json!({}),
            ),
        ]);
        detail.summary.site = Some("127.0.0.1".into());
        detail.summary.task_summary = Some("Search local catalog".into());

        let sanitized_standalone = sanitize_page(standalone_url, Some("Search"))
            .ok_or_else(|| anyhow::anyhow!("rejected standalone url"))?;
        let sanitized_embedded = sanitize_page(embedded_url, Some("Search"))
            .ok_or_else(|| anyhow::anyhow!("rejected embedded url"))?;
        let sanitized_schemeless = sanitize_page(schemeless_url, Some("Search"))
            .ok_or_else(|| anyhow::anyhow!("rejected schemeless url"))?;
        let sanitized_double = sanitize_page(double_encoded_url, Some("Search"))
            .ok_or_else(|| anyhow::anyhow!("rejected double encoded url"))?;

        let write_facts = HashMap::from([
            (
                2,
                page_fact(
                    "127.0.0.1",
                    "/catalog/search",
                    sanitized_standalone.title.as_deref(),
                    sanitized_standalone.search_term.as_deref(),
                ),
            ),
            (
                3,
                page_fact(
                    "127.0.0.1",
                    "/catalog/search",
                    sanitized_embedded.title.as_deref(),
                    sanitized_embedded.search_term.as_deref(),
                ),
            ),
            (
                4,
                page_fact(
                    "127.0.0.1",
                    "/catalog/search",
                    sanitized_schemeless.title.as_deref(),
                    sanitized_schemeless.search_term.as_deref(),
                ),
            ),
            (
                5,
                page_fact(
                    "127.0.0.1",
                    "/catalog/search",
                    sanitized_double.title.as_deref(),
                    sanitized_double.search_term.as_deref(),
                ),
            ),
            (
                6,
                page_fact(
                    "127.0.0.1",
                    "/catalog/books",
                    Some("Books"),
                    Some("Navigation"),
                ),
            ),
            (
                7,
                page_fact(
                    "127.0.0.1",
                    "/catalog/books",
                    Some("Books"),
                    Some("phones under 30000"),
                ),
            ),
        ]);
        let raw_readback_facts = HashMap::from([
            (
                2,
                page_fact(
                    "127.0.0.1",
                    "/catalog/search",
                    Some("Search"),
                    Some("https://127.0.0.1:4173/reset?token=rosebud#private"),
                ),
            ),
            (
                3,
                page_fact(
                    "127.0.0.1",
                    "/catalog/search",
                    Some("Search"),
                    Some("check https://127.0.0.1:4173/reset?token=rosebud#private"),
                ),
            ),
            (
                4,
                page_fact(
                    "127.0.0.1",
                    "/catalog/search",
                    Some("Search"),
                    Some("127.0.0.1:4173/reset?token=rosebud#private"),
                ),
            ),
            (
                5,
                page_fact(
                    "127.0.0.1",
                    "/catalog/search",
                    Some("Search"),
                    Some("https%3A%2F%2F127.0.0.1%3A4173%2Freset%3Ftoken%3Drosebud%23private"),
                ),
            ),
            (
                6,
                page_fact(
                    "127.0.0.1",
                    "/catalog/books",
                    Some("Books"),
                    Some("Navigation"),
                ),
            ),
            (
                7,
                page_fact(
                    "127.0.0.1",
                    "/catalog/books",
                    Some("Books"),
                    Some("phones under 30000"),
                ),
            ),
        ]);

        for (mode, facts) in [("write", write_facts), ("readback", raw_readback_facts)] {
            let draft = build_with_page_facts(&detail, &facts)
                .ok_or_else(|| anyhow::anyhow!("missing draft ({mode})"))?;
            let body = serde_json::to_string(&draft)?;
            assert_eq!(
                draft.fields,
                vec![
                    Field {
                        label: "Search".into(),
                        kind: "search",
                        value: Some("check [removed]".into()),
                    },
                    Field {
                        label: "Search".into(),
                        kind: "search",
                        value: Some("Navigation".into()),
                    },
                    Field {
                        label: "Search".into(),
                        kind: "search",
                        value: Some("phones under 30000".into()),
                    },
                ],
                "mode={mode}"
            );
            for leaked in ["rosebud", "private", "token=", "/reset"] {
                assert!(!body.contains(leaked), "{leaked} leaked ({mode}): {body}");
            }
        }
        Ok(())
    }

    #[test]
    fn digest_scrubs_detached_assignments_and_split_tails_in_search_pages_and_steps()
    -> anyhow::Result<()> {
        use super::super::redact::sanitize_page;

        let leaked_inputs = [
            ("check &token=rosebud", Some("check [removed]")),
            ("check &filters[name]=rosebud", Some("check [removed]")),
            (
                "lookup &filters[first name]=rosebud",
                Some("lookup [removed]"),
            ),
            ("check &key!=rosebud", Some("check [removed]")),
            ("check #user[first name]=rosebud", Some("check [removed]")),
            (
                "check &filters[user][email]=rosebud",
                Some("check [removed]"),
            ),
            ("check &token[]=rosebud", Some("check [removed]")),
            ("check &-=rosebud", Some("check [removed]")),
            ("check #.=rosebud", Some("check [removed]")),
            ("check &..-=rosebud", Some("check [removed]")),
            (
                "check %26filters%5Bname%5D%3Drosebud",
                Some("check [removed]"),
            ),
            ("check #access_token=rosebud", Some("check [removed]")),
            ("check #user[name]=rosebud", Some("check [removed]")),
            ("reset#access_token=rosebud", None),
            (
                "check https://127.0.0.1/my report#access_token=rosebud",
                Some("check [removed]"),
            ),
            (
                "check https://127.0.0.1/my report#rosebud",
                Some("check [removed]"),
            ),
            (
                "check https://127.0.0.1/my report?rosebud",
                Some("check [removed]"),
            ),
            (
                "https%253A%252F%252F127.0.0.1%252Freset%253Ftoken%253Drosebud",
                None,
            ),
        ];
        let mut detail = task(vec![
            sdk_parent(1, 1_000, "run-r7", false, false),
            sdk_child(2, 1_100, "run-r7", "nav.goto", false, false),
            sdk_child(3, 1_200, "run-r7", "input.click", false, false),
            sdk_child(4, 1_300, "run-r7", "read", false, false),
        ]);
        detail.summary.site = Some("127.0.0.1".into());
        detail.summary.task_summary = Some("Search catalog".into());

        for (raw, expected) in leaked_inputs {
            let mut url = url::Url::parse("http://127.0.0.1:4173/catalog/search")?;
            url.query_pairs_mut().append_pair("q", raw);
            let sanitized = sanitize_page(url.as_str(), Some(raw))
                .ok_or_else(|| anyhow::anyhow!("rejected url for {raw}"))?;
            assert_eq!(sanitized.title.as_deref(), expected, "title={raw}");
            assert_eq!(
                sanitized.search_term.as_deref(),
                expected,
                "search_term={raw}"
            );

            let write_fact = page_fact(
                "127.0.0.1",
                "/catalog/search",
                sanitized.title.as_deref(),
                sanitized.search_term.as_deref(),
            );
            let raw_fact = page_fact("127.0.0.1", "/catalog/search", Some(raw), Some(raw));
            for (mode, fact) in [("write", write_fact), ("readback", raw_fact)] {
                let facts = HashMap::from([
                    (2, fact),
                    (
                        3,
                        page_fact(
                            "127.0.0.1",
                            "/catalog/code",
                            Some("C# async #1 guide"),
                            Some("C# async #1 guide"),
                        ),
                    ),
                    (
                        4,
                        page_fact(
                            "127.0.0.1",
                            "/catalog/books",
                            Some("R&D &str x&=1"),
                            Some("Navigation"),
                        ),
                    ),
                ]);
                let draft = build_with_page_facts(&detail, &facts)
                    .ok_or_else(|| anyhow::anyhow!("missing draft for {raw} ({mode})"))?;
                let body = serde_json::to_string(&draft)?;
                for leaked in ["rosebud", "access_token", "token="] {
                    assert!(
                        !body.contains(leaked),
                        "{leaked} leaked for {raw} ({mode}): {body}"
                    );
                }
                assert!(
                    draft
                        .pages
                        .iter()
                        .any(|page| page.title == "C# async #1 guide"),
                    "pages ({mode}): {:?}",
                    draft.pages
                );
                assert!(
                    draft
                        .steps
                        .iter()
                        .any(|step| step.contains("C# async #1 guide")
                            || step.contains("R&D &str x&=1")),
                    "steps ({mode}): {:?}",
                    draft.steps
                );
                assert!(
                    draft
                        .fields
                        .iter()
                        .any(|field| field.value.as_deref() == Some("Navigation")),
                    "fields ({mode}): {:?}",
                    draft.fields
                );
            }
        }
        Ok(())
    }
}
