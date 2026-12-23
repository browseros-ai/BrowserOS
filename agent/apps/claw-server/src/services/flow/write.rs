//! A Playwright write spans independent SDK invocations. Only the server retains
//! the baseline, and only a new record can turn a submitted click into success.

use super::{
    FlowExec,
    compose::Mode,
    outcome::{Committed, Handover, Outcome},
    store::FlowDoc,
};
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

pub async fn live(
    exec: &dyn FlowExec,
    doc: &FlowDoc,
    inputs: &Map<String, Value>,
    budget: Duration,
    interval: Duration,
) -> Outcome {
    if !doc.playwright_write() {
        return exec.exec(doc, inputs, Mode::Live, None).await;
    }
    let start = Instant::now();
    let deadline = start + exec.run_policy().handback_timeout();
    let elapsed = || Some(i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX));
    let stop = |kind: &str, message: &str, committed, done| {
        Outcome::NeedsAgent(Handover {
            kind: kind.into(),
            step: doc.steps.last().map(|step| step.n),
            data: json!({ "message": message }),
            committed,
            done,
            page: Value::Null,
            view: None,
            duration_ms: elapsed(),
        })
    };
    let baseline = match timeout_at(deadline, records(exec, doc, inputs)).await {
        Ok(Ok(list)) if Instant::now() < deadline => list,
        _ => {
            return stop(
                "confirmation_unavailable",
                "Could not read the records before the write.",
                Committed::No,
                json!([]),
            );
        }
    };

    // Once we start this run, losing its reply cannot establish that nothing happened.
    let unconfirmed = |done| {
        stop(
            "unconfirmed",
            "No new record could be confirmed.",
            Committed::Unknown,
            done,
        )
    };
    let (output, done) = match timeout_at(deadline, exec.exec(doc, inputs, Mode::Live, None)).await
    {
        Ok(Outcome::Submitted { output, done }) => (output, done),
        Ok(Outcome::NeedsAgent(handover))
            if handover.committed == Committed::Unknown && handover.kind != "owner_has_control" =>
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
                        duration_ms: elapsed(),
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

#[cfg(test)]
mod tests;
