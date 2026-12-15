//! The `run` tool's definition, and a run's reply as MCP carries it.

use rmcp::model::{CallToolResult, ContentBlock, MetaObject, Tool};
use serde_json::{Map, Value, json};

use super::RunArgs;
use super::run_description::run_description;
use crate::config::Defaults;
use crate::dispatch::Registry;
use crate::run::{OpNote, RUN_META_KEY, ReplyError, ReplyStatus, RunReply};
use crate::runtime::{LogLevel, LogLine};

/// The one tool, built once at startup (the registry is frozen). Protocol translation only:
/// every field of a result was decided by the run service, so a replayed reply renders exactly
/// as the first one did.
#[derive(Debug)]
pub(crate) struct RunTool {
    tool: Tool,
}

impl RunTool {
    /// The one tool's name.
    pub(crate) const NAME: &'static str = "run";

    /// `run { code, timeout? }`, its schema from [`RunArgs`] and its description from the
    /// registry's listed methods.
    #[must_use]
    pub(crate) fn new(registry: &Registry) -> Self {
        Self {
            tool: Tool::new(
                Self::NAME,
                run_description(registry),
                RunArgs::input_schema(),
            ),
        }
    }

    /// The definition, for `tools/list` and for rmcp's per-tool header checks.
    #[must_use]
    pub(crate) fn tool(&self) -> Tool {
        self.tool.clone()
    }

    /// A run's reply as an MCP result:
    /// - text: the value as JSON, or the error line; then the console lines, one line per
    ///   write that was never confirmed or op the script left running, then the reply's tips;
    /// - `structuredContent`: `{ "value": … }`, or `{ "error": … }`;
    /// - `_meta["com.browseros.neo/run"]`: `{ id, status, effects, error?, unknown, tasks }`, the
    ///   committed host API contract's names (`neo-sdk-api/openapi.yaml`: the run id is `.id`);
    /// - `isError` unless the status is `ok`. A failed run is a tool result, never a JSON-RPC
    ///   error, so the model reads why.
    #[must_use]
    pub(crate) fn result(reply: &RunReply) -> CallToolResult {
        let mut result = match &reply.error {
            None => CallToolResult::structured(json!({ "value": reply.value })),
            Some(error) => CallToolResult::structured_error(json!({ "error": error })),
        };
        result.content = vec![ContentBlock::text(text(reply))];
        let mut meta = MetaObject::new();
        meta.insert(RUN_META_KEY.to_owned(), run_meta(reply));
        result.with_meta(Some(meta))
    }
}

/// `_meta["com.browseros.neo/run"]` of a result.
fn run_meta(reply: &RunReply) -> Value {
    let mut meta = Map::new();
    meta.insert("id".to_owned(), json!(reply.id));
    meta.insert("status".to_owned(), json!(reply.status));
    meta.insert("effects".to_owned(), json!(reply.effects));
    if let Some(error) = &reply.error {
        meta.insert("error".to_owned(), json!(error));
    }
    let unknown: Vec<Value> = reply
        .unknown
        .iter()
        .map(|note| json!({ "operationId": note.operation_id, "name": note.name }))
        .collect();
    meta.insert("unknown".to_owned(), Value::Array(unknown));
    meta.insert("tasks".to_owned(), json!(reply.tasks));
    meta.insert("tabsScope".to_owned(), json!(reply.tabs_scope));
    if let Some(access) = reply.access {
        meta.insert("access".to_owned(), json!(access));
    }
    Value::Object(meta)
}

/// What the model reads.
fn text(reply: &RunReply) -> String {
    let mut lines = vec![match &reply.error {
        None => reply.value.to_string(),
        Some(error) => error_line(error),
    }];
    if reply.status == ReplyStatus::Timeout {
        lines.extend(timeout_lines(reply));
    }
    if !reply.logs.is_empty() || reply.logs_dropped > 0 {
        lines.push("console:".to_owned());
        lines.extend(reply.logs.iter().map(log_line));
        if reply.logs_dropped > 0 {
            lines.push(format!(
                "[{} more console lines were dropped: a run keeps {} lines and {} KiB]",
                reply.logs_dropped,
                Defaults::MAX_LOG_LINES,
                Defaults::MAX_LOG_BYTES / 1024
            ));
        }
    }
    for note in &reply.unknown {
        lines.push(format!(
            "[unknown outcome] {} was sent but not confirmed. Take a snapshot before repeating it.",
            op_label(note)
        ));
    }
    for note in &reply.not_awaited {
        lines.push(format!(
            "[not awaited] {} was still running when the script returned; it was cancelled.",
            op_label(note)
        ));
    }
    // Last, each on its own line: the value above is JSON text, so page content cannot print a
    // line that reads as one.
    lines.extend(reply.tips.iter().map(|tip| tip.line().to_owned()));
    lines.join("\n")
}

/// `script / script_error: TypeError: x is not a function (run:2:5)`, plus the op and its
/// delivery for an op's error that escaped the script.
fn error_line(error: &ReplyError) -> String {
    let line = format!(
        "{} / {}: {}",
        error.owner.as_str(),
        error.code,
        error.message
    );
    match (error.operation_id, error.delivery) {
        (Some(operation), Some(delivery)) => format!(
            "{line} (op {}, delivery {})",
            operation.seq,
            delivery.as_str()
        ),
        _ => line,
    }
}

/// Where a timed-out run's budget went, and what to do next: the ops still running at the
/// limit (none means the script's own code or its timers used it), then the run id and whether
/// repeating the run is safe. A reply stored before the limit's ops were recorded says nothing
/// about where the budget went.
fn timeout_lines(reply: &RunReply) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    match &reply.at_deadline {
        Some(slow_ops) if slow_ops.is_empty() => lines.push(
            "[at the time limit] no browser operation was running: the script's own code or its \
             timers used the budget."
                .to_owned(),
        ),
        Some(slow_ops) => lines.extend(slow_ops.iter().map(|slow| {
            format!(
                "[at the time limit] {} had run {} ms.",
                op_label(&slow.op),
                slow.ran_ms
            )
        })),
        None => {}
    }
    let safe = match &reply.error {
        Some(error) if error.retryable => "It changed nothing, so running it again is safe.",
        Some(_) | None => {
            "It may have changed the page, so take a snapshot before running it again."
        }
    };
    lines.push(format!(
        "[retry] Run {} used its whole time budget. {safe} Give slow pages a run of their own, or \
         open fewer pages per call.",
        reply.id
    ));
    lines
}

fn log_line(line: &LogLine) -> String {
    match line.level {
        LogLevel::Log => line.text.clone(),
        LogLevel::Info => format!("[info] {}", line.text),
        LogLevel::Warn => format!("[warn] {}", line.text),
        LogLevel::Error => format!("[error] {}", line.text),
        LogLevel::Debug => format!("[debug] {}", line.text),
    }
}

/// `page.goto at run:3:7 (op 9)`.
fn op_label(note: &OpNote) -> String {
    match &note.site {
        Some(site) => format!("{} at {site} (op {})", note.name, note.operation_id.seq),
        None => format!("{} (op {})", note.name, note.operation_id.seq),
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use neo_trace::{OperationId, RunAccess, RunId};
    use serde_json::json;

    use super::text;
    use crate::run::{RUN_META_KEY, RunReply};
    use crate::test_rig::{self, TestError, TestRig};

    #[test]
    fn a_write_never_confirmed_tells_the_model_to_look_before_repeating_it()
    -> Result<(), Box<dyn Error>> {
        let id = RunId::new();
        let reply: RunReply = serde_json::from_value(json!({
            "id": id,
            "status": "ok",
            "effects": "unknown",
            "value": null,
            "unknown": [{
                "operationId": OperationId::new(id, 7),
                "name": "locator.click",
                "site": "run:3:7",
            }],
        }))?;
        assert_eq!(
            text(&reply).lines().last(),
            Some(
                "[unknown outcome] locator.click at run:3:7 (op 7) was sent but not confirmed. \
                 Take a snapshot before repeating it."
            ),
            "the warning describes where values remain visible"
        );
        Ok(())
    }
    #[test]
    fn a_timeout_says_what_was_still_running_and_whether_repeating_is_safe()
    -> Result<(), Box<dyn Error>> {
        let id = RunId::new();
        let reply: RunReply = serde_json::from_value(json!({
            "id": id,
            "status": "timeout",
            "effects": "none",
            "value": null,
            "error": {
                "owner": "neo",
                "code": "run_timeout",
                "message": "the run reached its time limit",
                "retryable": true,
            },
            "atDeadline": [{
                "operationId": OperationId::new(id, 4),
                "name": "page.goto",
                "site": "run:3:7",
                "ranMs": 58210,
            }],
        }))?;
        let rendered = text(&reply);
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(
            lines[0],
            "neo / run_timeout: the run reached its time limit"
        );
        assert_eq!(
            lines[1],
            "[at the time limit] page.goto at run:3:7 (op 4) had run 58210 ms."
        );
        assert_eq!(
            lines[2],
            format!(
                "[retry] Run {id} used its whole time budget. It changed nothing, so running it \
                 again is safe. Give slow pages a run of their own, or open fewer pages per call."
            )
        );

        let reply: RunReply = serde_json::from_value(json!({
            "id": id,
            "status": "timeout",
            "effects": "unknown",
            "value": null,
            "error": {
                "owner": "neo",
                "code": "run_timeout",
                "message": "the run reached its time limit",
                "retryable": false,
            },
            "atDeadline": [],
        }))?;
        let rendered = text(&reply);
        assert!(
            rendered.contains("no browser operation was running"),
            "a script that spent the budget on its own code: {rendered}"
        );
        assert!(
            rendered.contains("take a snapshot before running it again"),
            "a run that may have changed the page: {rendered}"
        );

        // A reply stored before the limit's ops were recorded makes no claim about them.
        let reply: RunReply = serde_json::from_value(json!({
            "id": id,
            "status": "timeout",
            "effects": "none",
            "value": null,
            "error": {
                "owner": "neo",
                "code": "run_timeout",
                "message": "the run reached its time limit",
                "retryable": true,
            },
        }))?;
        let rendered = text(&reply);
        assert!(
            !rendered.contains("[at the time limit]"),
            "no recorded ops, no claim: {rendered}"
        );
        assert!(
            rendered.contains("[retry]"),
            "the retry hint still applies: {rendered}"
        );
        Ok(())
    }

    #[test]
    fn only_a_timeout_gets_the_time_limit_lines() -> Result<(), Box<dyn Error>> {
        let id = RunId::new();
        let reply: RunReply = serde_json::from_value(json!({
            "id": id,
            "status": "error",
            "effects": "none",
            "value": null,
            "error": {
                "owner": "script",
                "code": "script_error",
                "message": "TypeError: x is not a function",
                "retryable": true,
            },
        }))?;
        assert_eq!(
            text(&reply),
            "script / script_error: TypeError: x is not a function"
        );
        Ok(())
    }

    #[test]
    fn the_delta_tip_is_the_last_line_after_the_console_and_the_notes() -> Result<(), Box<dyn Error>>
    {
        let id = RunId::new();
        let reply: RunReply = serde_json::from_value(json!({
            "id": id,
            "status": "ok",
            "effects": "unknown",
            "value": "- button \"Go\" [ref=e2]\nTip: not a line of its own",
            "logs": [{ "level": "log", "text": "hello" }],
            "unknown": [{ "operationId": OperationId::new(id, 3), "name": "locator.click" }],
            "tips": ["snapshotDelta"],
        }))?;
        let text = text(&reply);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines.first(),
            Some(&"\"- button \\\"Go\\\" [ref=e2]\\nTip: not a line of its own\""),
            "the value is JSON text, so page content cannot print a line of its own"
        );
        assert_eq!(lines[1..3], ["console:", "hello"]);
        assert!(lines[3].starts_with("[unknown outcome] locator.click"));
        assert_eq!(
            lines.get(4..),
            Some(
                &[
                    "Tip: page.ariaSnapshot({ delta: true }) returns only what changed since \
                     your last snapshot."
                ][..]
            )
        );
        // The tip is stored with the reply, so a replay renders it again.
        let replayed: RunReply = serde_json::from_value(serde_json::to_value(&reply)?)?;
        assert_eq!(super::text(&replayed), text);
        Ok(())
    }

    #[test]
    fn task_metadata_never_changes_text_or_structured_content() -> Result<(), Box<dyn Error>> {
        let tabs: Vec<_> = (1..=12)
            .map(|tab| json!({ "tabId": tab, "url": "é".repeat(121) }))
            .collect();
        let mut reply: RunReply = serde_json::from_value(json!({
            "id": RunId::new(), "status": "ok", "effects": "none", "value": "one",
            "tasks": [
                { "id": "one", "name": null, "kind": "fetched", "tabs": tabs },
                { "id": "two", "name": null, "kind": "closed", "tabs": [] }
            ]
        }))?;
        let wire = serde_json::to_value(super::RunTool::result(&reply))?;
        assert_eq!(wire["content"][0]["text"], reply.value.to_string());
        assert_eq!(
            wire["_meta"][RUN_META_KEY]["tasks"],
            serde_json::to_value(&reply.tasks)?
        );
        reply.tasks.clear();
        let plain = serde_json::to_value(super::RunTool::result(&reply))?;
        assert_eq!(wire["content"], plain["content"]);
        assert_eq!(wire["structuredContent"], plain["structuredContent"]);
        Ok(())
    }

    #[test]
    fn ordinary_metadata_bytes_stay_identical_and_access_comes_only_from_the_reply()
    -> Result<(), Box<dyn Error>> {
        let mut reply: RunReply = serde_json::from_value(json!({
            "id": "019a82c0-7b20-7000-8000-000000000001", "status": "ok",
            "effects": "none", "value": 42,
        }))?;
        assert_eq!(
            serde_json::to_string(&super::run_meta(&reply))?,
            r#"{"effects":"none","id":"019a82c0-7b20-7000-8000-000000000001","status":"ok","tabsScope":"browser","tasks":[],"unknown":[]}"#,
            "ordinary host metadata must be byte-identical"
        );
        let ordinary = super::RunTool::result(&reply);
        reply.access = Some(RunAccess::Read);
        let read = super::RunTool::result(&reply);
        assert_eq!(ordinary.content, read.content);
        assert_eq!(ordinary.structured_content, read.structured_content);
        assert_eq!(super::run_meta(&reply)["access"], "read");
        Ok(())
    }

    #[test]
    fn task_create_fetch_close_failure_and_replay_only_report_tasks_in_metadata()
    -> Result<(), TestError> {
        use crate::run::{RunMeta, RunRequest, RunTimeout};
        use neo_trace::RequestId;
        use std::time::Duration;

        test_rig::on_neo_runtime(async {
            let rig = TestRig::new().await?;
            let service = rig.run_service(Duration::from_secs(30));
            let request = |code: String, id: &str| -> Result<RunRequest, TestError> {
                Ok(RunRequest {
                    code,
                    timeout: RunTimeout::from_millis(None)?,
                    meta: RunMeta {
                        request_id: Some(RequestId::parse(id)?),
                        ..RunMeta::default()
                    },
                })
            };
            let code = "const task = await neo.createTask('reply'); return task.id;";
            let created = service.run(request(code.to_owned(), "created")?).await;
            assert!(created.error.is_none(), "{created:?}");
            let id = created.value.to_string();
            let fetched = service
                .run(request(
                    format!("const task = await neo.task({id}); return task.id;"),
                    "fetched",
                )?)
                .await;
            let failed = service
                .run(request(
                    format!("await neo.task({id}); throw new Error('after fetching');"),
                    "failed",
                )?)
                .await;
            let closed = service
                .run(request(
                    format!(
                        "const task = await neo.task({id}); await task.close(); return task.id;"
                    ),
                    "closed",
                )?)
                .await;
            for (reply, kind) in [
                (&created, "created"),
                (&fetched, "fetched"),
                (&failed, "fetched"),
                (&closed, "closed"),
            ] {
                let mcp = serde_json::to_value(super::RunTool::result(reply))?;
                let text = mcp["content"][0]["text"].as_str().ok_or("MCP text")?;
                assert!(
                    !text.contains("[task"),
                    "task recovery belongs only in host metadata"
                );
                assert_eq!(reply.tasks.len(), 1);
                assert_eq!(
                    mcp["_meta"][RUN_META_KEY]["tasks"],
                    serde_json::to_value(&reply.tasks)?
                );
                assert_eq!(mcp["_meta"][RUN_META_KEY]["tasks"][0]["kind"], kind);
                if reply.error.is_none() {
                    assert_eq!(
                        text,
                        reply.value.to_string(),
                        "successful text is exactly the JSON value"
                    );
                    assert_eq!(mcp["structuredContent"], json!({ "value": reply.value }));
                } else {
                    assert_eq!(
                        text,
                        super::error_line(reply.error.as_ref().ok_or("error")?)
                    );
                    assert_eq!(mcp["structuredContent"], json!({ "error": reply.error }));
                }
            }
            assert!(fetched.error.is_none(), "{fetched:?}");
            assert!(closed.error.is_none(), "{closed:?}");
            assert_eq!(
                failed.error.as_ref().ok_or("script error")?.code,
                "script_error"
            );
            rig.sink.flush().await?;
            let replay = rig
                .restarted_service(Duration::from_secs(30))
                .await?
                .run(request(code.to_owned(), "created")?)
                .await;
            assert_eq!(
                serde_json::to_value(super::RunTool::result(&replay))?,
                serde_json::to_value(super::RunTool::result(&created))?
            );
            Ok(())
        })
    }
}
