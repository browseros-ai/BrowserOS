//! A Playwright write spans independent SDK invocations. Only the server retains
//! the baseline, and only a new record can turn a submitted click into success.

use super::{
    FlowExec,
    compose::Mode,
    outcome::{Committed, Handover, Outcome},
    store::FlowDoc,
};
use crate::{db::open_writes::OpenWrites, error::AppResult};
use serde_json::{Map, Value, json};
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout_at};

pub const CONFIRM_BUDGET: Duration = Duration::from_secs(10);
pub const INTERVAL: Duration = Duration::from_secs(1);

/// Used both when verifying examples and when comparing a live write with its baseline.
pub async fn records(
    exec: &dyn FlowExec,
    doc: &FlowDoc,
    inputs: &Map<String, Value>,
) -> Result<Vec<String>, String> {
    const RULE: &str = "confirm must return a list of short, non-empty record strings or []";
    let output = match exec.exec(doc, inputs, Mode::Confirm, None).await {
        Outcome::Done { output, .. } => output,
        Outcome::NeedsAgent(why) => {
            return Err(format!("read-only confirm failed: {}", why.message()));
        }
        Outcome::RunFailed(reason) => return Err(format!("read-only confirm failed: {reason}")),
        _ => return Err(RULE.into()),
    };
    output
        .as_array()
        .ok_or(RULE)?
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::trim)
                .filter(|text| !text.is_empty() && text.len() <= 512)
                .map(str::to_owned)
                .ok_or_else(|| RULE.into())
        })
        .collect()
}

/// The caller's normalized skill name is authoritative even after a flow repair.
pub(crate) struct Guard<'a> {
    pub store: &'a OpenWrites,
    pub name: &'a str,
    pub profile: &'a str,
    pub after_check: bool,
}

#[derive(Debug)]
pub(crate) enum Live {
    Refused,
    AlreadyDone(Vec<String>),
    Ran(Outcome),
}

fn before_commit(doc: &FlowDoc, handover: &Handover) -> bool {
    handover.committed == Committed::No
        && (matches!(
            handover.kind.as_str(),
            "target_mismatch" | "target_ambiguous"
        ) || matches!((handover.step, doc.commit_step()), (Some(step), Some(commit)) if step < commit))
}

pub(crate) async fn live(
    exec: &dyn FlowExec,
    doc: &FlowDoc,
    inputs: &Map<String, Value>,
    guard: Guard<'_>,
    budget: Duration,
    interval: Duration,
) -> AppResult<Live> {
    if !doc.playwright_write() {
        return Ok(Live::Ran(exec.exec(doc, inputs, Mode::Live, None).await));
    }
    let Some(attempt) = guard
        .store
        .try_begin_with_window(
            guard.name,
            guard.profile,
            inputs,
            guard.after_check,
            exec.run_policy().handback_timeout(),
        )
        .await?
    else {
        return Ok(Live::Refused);
    };
    let run = WriteRun::new(exec, doc, inputs);
    let Some(baseline) = run.baseline().await else {
        return Ok(Live::Ran(run.unavailable(attempt.is_recheck())));
    };
    // The same read settles a late result or becomes the retry's fresh baseline.
    let previous = attempt.new_records(&baseline);
    if !previous.is_empty() {
        attempt.resolve().await?;
        return Ok(Live::AlreadyDone(previous));
    }
    attempt.open(&baseline).await?;
    let outcome = run.submit(&baseline, budget, interval).await;
    if matches!(&outcome, Outcome::Done { .. })
        || (!attempt.is_recheck()
            && matches!(&outcome, Outcome::NeedsAgent(why) if before_commit(doc, why)))
    {
        attempt.resolve().await?;
    }
    Ok(Live::Ran(outcome))
}

/// The baseline, durable reservation, submission and polling share one deadline.
struct WriteRun<'a> {
    exec: &'a dyn FlowExec,
    doc: &'a FlowDoc,
    inputs: &'a Map<String, Value>,
    start: Instant,
    deadline: Instant,
}

impl<'a> WriteRun<'a> {
    fn new(exec: &'a dyn FlowExec, doc: &'a FlowDoc, inputs: &'a Map<String, Value>) -> Self {
        let start = Instant::now();
        Self {
            exec,
            doc,
            inputs,
            start,
            deadline: start + exec.run_policy().handback_timeout(),
        }
    }

    fn elapsed(&self) -> Option<i64> {
        Some(i64::try_from(self.start.elapsed().as_millis()).unwrap_or(i64::MAX))
    }

    fn stop(&self, kind: &str, message: &str, committed: Committed, done: Value) -> Outcome {
        Outcome::NeedsAgent(Handover {
            kind: kind.into(),
            step: self.doc.steps.last().map(|step| step.n),
            data: json!({ "message": message }),
            committed,
            done,
            page: Value::Null,
            view: None,
            duration_ms: self.elapsed(),
        })
    }

    async fn baseline(&self) -> Option<Vec<String>> {
        match timeout_at(self.deadline, records(self.exec, self.doc, self.inputs)).await {
            Ok(Ok(list)) if Instant::now() < self.deadline => Some(list),
            _ => None,
        }
    }

    fn unavailable(&self, recheck: bool) -> Outcome {
        if recheck {
            self.stop(
                "unconfirmed",
                "Could not check the earlier write. No retry was sent.",
                Committed::Unknown,
                json!([]),
            )
        } else {
            self.stop(
                "confirmation_unavailable",
                "Could not read the records before the write.",
                Committed::No,
                json!([]),
            )
        }
    }

    async fn submit(&self, baseline: &[String], budget: Duration, interval: Duration) -> Outcome {
        let Self {
            exec,
            doc,
            inputs,
            deadline,
            ..
        } = *self;
        // Once we start this run, losing its reply cannot establish that nothing happened.
        let unconfirmed = |done| {
            self.stop(
                "unconfirmed",
                "No new record could be confirmed.",
                Committed::Unknown,
                done,
            )
        };
        if exec.is_cancelled() || Instant::now() >= deadline {
            return unconfirmed(json!([]));
        }
        let (output, done) =
            match timeout_at(deadline, exec.exec(doc, inputs, Mode::Live, None)).await {
                Ok(Outcome::Submitted { output, done }) => (output, done),
                Ok(Outcome::NeedsAgent(handover))
                    if handover.committed == Committed::Unknown
                        && handover.kind != "owner_has_control" =>
                {
                    (Value::Null, handover.done)
                }
                Ok(Outcome::Done { .. }) | Err(_) => return unconfirmed(json!([])),
                Ok(other) => return other,
            };

        let until = deadline.min(Instant::now() + budget);
        while Instant::now() < until && !exec.is_cancelled() {
            match timeout_at(until, records(exec, doc, inputs)).await {
                Ok(Ok(now)) if Instant::now() < until => {
                    let confirmed_by: Vec<_> = now
                        .into_iter()
                        .filter(|line| !baseline.contains(line))
                        .collect();
                    if !confirmed_by.is_empty() {
                        return Outcome::Done {
                            output,
                            done,
                            duration_ms: self.elapsed(),
                            confirmed_by,
                        };
                    }
                }
                // A temporary failure to load the list proves nothing. Retry only the read.
                Ok(Err(_)) if !exec.is_cancelled() => {}
                _ => break,
            }
            if timeout_at(until, sleep(interval)).await.is_err() {
                break;
            }
        }
        unconfirmed(done)
    }
}

#[cfg(test)]
mod tests;
