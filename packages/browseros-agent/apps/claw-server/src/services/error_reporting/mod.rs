//! Decides whether a server-side error leaves the machine, and in what form.
//!
//! Gates run cheapest and most privacy-protective first, so a report that will not be sent costs
//! nothing to refuse and no payload is built for it. Run failures stay the primary case; general
//! errors (for example a database skew found at startup) report through the same gates and the same
//! daily budget, built with the same allowlist-by-construction discipline.

use crate::{
    analytics::{error_allowlist::classify, script_fingerprint::fingerprint},
    db::run_error_budget::{BudgetDecision, DAILY_RUN_ERROR_CAP, RunErrorBudgetRepository},
};
use std::{
    borrow::Cow,
    io::Write,
    sync::{Arc, Mutex},
};

mod startup;
pub use startup::StartupReporter;

/// Share of `run` failures kept for Sentry. Nearly all of them are the agent's own script throwing,
/// so a small sample still shows every recurring class without spending the shared quota. Startup
/// failures, general errors and panics are never sampled.
pub const RUN_FAILURE_SAMPLE_RATE: f64 = 0.01;

/// Keeps a report when a uniform draw in `[0, 1)` falls under `rate`.
fn sampled_in(rate: f64, draw: f64) -> bool {
    draw < rate
}

pub(crate) const BUILD_SENTRY_DSN: Option<&str> = option_env!("CLAW_SENTRY_DSN");

/// Resolves the DSN from the environment, then the build-time value, treating blank as unset. A
/// developer build has neither unless one is supplied deliberately.
#[must_use]
pub(crate) fn resolve_dsn() -> Option<String> {
    std::env::var("CLAW_SENTRY_DSN")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| BUILD_SENTRY_DSN.map(str::to_string))
        .filter(|value| !value.trim().is_empty())
}

/// Which deployment this is, so dev, alpha, and production noise separate in Sentry.
fn sentry_environment() -> &'static str {
    if cfg!(debug_assertions) {
        "development"
    } else {
        "production"
    }
}

/// Builds a hardened Sentry client, or `None` when the DSN is absent or invalid. One place sets the
/// options so the run-failure sink and the startup reporter stay identically locked down, and both
/// carry `release` and `environment` for version attribution and regression tracking.
#[must_use]
pub(crate) fn build_sentry_client(dsn: &str) -> Option<sentry::Client> {
    let options = sentry::ClientOptions {
        dsn: dsn.parse().ok(),
        // `Client::from_config` installs no transport of its own. That default comes
        // from `sentry::init` / `apply_defaults`, which are bypassed here on purpose:
        // they also read ambient env (`SENTRY_DSN`, proxies, `SSL_VERIFY`) and attach
        // integrations. Without this factory the client holds a valid DSN, reports
        // itself disabled, and no event ever leaves the process.
        transport: Some(Arc::new(sentry::transports::DefaultTransportFactory)),
        release: Some(Cow::Borrowed(crate::VERSION)),
        environment: Some(Cow::Borrowed(sentry_environment())),
        // Never let Sentry infer anything about the machine or the user.
        send_default_pii: false,
        attach_stacktrace: false,
        max_breadcrumbs: 0,
        ..Default::default()
    };
    let client = sentry::Client::from_config(options);
    client.is_enabled().then_some(client)
}

/// Everything we are willing to say about one failed run.
///
/// Constructed only from a fingerprint and an allowlisted error class, so there is no
/// field here that can hold user text even if something upstream changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFailureEvent {
    /// The script with every literal removed.
    pub script_fingerprint: String,
    /// A low-cardinality label, for example `timeout` or `engine:ReferenceError:fetch`.
    pub error_label: String,
    /// Coarse timing. A bucket rather than a duration, because a precise duration is a
    /// weak machine fingerprint and the classes separate perfectly well without it.
    pub duration_bucket: &'static str,
    /// The anonymous per-install UUID, the same one PostHog already uses.
    pub install_id: String,
}

/// Timing carries real diagnostic signal, so keep it, but only as a bucket.
#[must_use]
pub fn duration_bucket(duration_ms: i64) -> &'static str {
    match duration_ms {
        i64::MIN..=50 => "instant",
        51..=2_000 => "short",
        2_001..=28_999 => "medium",
        _ => "at_cap",
    }
}

/// Whether the daily budget had room for this one.
///
/// Sinks see suppressed events too. Sentry drops them, keeping the quota honest; the dev
/// log records them, because "nothing since ten this morning" is otherwise indistinguishable
/// from "nothing since the bug was fixed".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Sent,
    SuppressedByBudget,
}

/// Everything we are willing to say about one general server-side error.
///
/// Like `RunFailureEvent`, constructed only from caller-fixed, low-cardinality fields, so there is
/// no field here that can hold user text. Callers pass fixed labels and already-safe context (for
/// example migration names), never a raw error message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneralErrorEvent {
    /// Coarse source, for example `startup` or `db`.
    pub kind: &'static str,
    /// A fixed, low-cardinality label, for example `database_ahead`. Never a raw message.
    pub label: String,
    /// Optional structural context already stripped of user data, for example migration names.
    pub detail: Option<String>,
    /// The anonymous per-install UUID, the same one PostHog already uses.
    pub install_id: String,
}

/// Builds the hand-made Sentry event for a general error, grouped by `kind:label` so one cause
/// reads as one issue. Nothing is derived from ambient state; only the fields above are attached.
pub(crate) fn build_general_event(event: &GeneralErrorEvent) -> sentry::protocol::Event<'static> {
    let mut sentry_event = sentry::protocol::Event::new();
    sentry_event.level = sentry::Level::Error;
    sentry_event.logger = Some(event.kind.to_string());
    sentry_event.message = Some(format!("{}: {}", event.kind, event.label));
    sentry_event.fingerprint =
        Cow::Owned(vec![Cow::Owned(format!("{}:{}", event.kind, event.label))]);
    sentry_event
        .tags
        .insert("kind".to_string(), event.kind.to_string());
    sentry_event
        .tags
        .insert("label".to_string(), event.label.clone());
    sentry_event.user = Some(sentry::User {
        id: Some(event.install_id.clone()),
        ..Default::default()
    });
    if let Some(detail) = &event.detail {
        sentry_event
            .extra
            .insert("detail".to_string(), detail.clone().into());
    }
    sentry_event
}

/// Where a built event goes. A trait so the decision logic can be tested without a
/// network, and so tests can assert on exactly what would have left the machine.
pub trait ErrorSink: Send + Sync {
    fn send(&self, event: RunFailureEvent, delivery: Delivery);
    fn send_error(&self, event: GeneralErrorEvent, delivery: Delivery);
}

/// Forwards to Sentry as a hand-built event.
///
/// Nothing is derived from ambient state: no request, no user, no breadcrumbs. Only the
/// fields above are attached.
pub struct SentrySink {
    client: Arc<sentry::Client>,
}

impl SentrySink {
    /// Returns `None` when the DSN does not parse, so a malformed one downgrades to the
    /// local log rather than to a client that silently drops everything.
    #[must_use]
    pub fn new(dsn: &str) -> Option<Self> {
        build_sentry_client(dsn).map(|client| Self {
            client: Arc::new(client),
        })
    }
}

impl ErrorSink for SentrySink {
    fn send(&self, event: RunFailureEvent, delivery: Delivery) {
        if delivery == Delivery::SuppressedByBudget {
            return;
        }
        let mut sentry_event = sentry::protocol::Event::new();
        sentry_event.level = sentry::Level::Error;
        sentry_event.logger = Some("run_failure".to_string());
        // Group by cause rather than by script, so one bug reads as one issue.
        sentry_event.message = Some(format!("run failed: {}", event.error_label));
        sentry_event.fingerprint = std::borrow::Cow::Owned(vec![std::borrow::Cow::Owned(format!(
            "run:{}:{}",
            event.error_label, event.duration_bucket
        ))]);
        sentry_event
            .tags
            .insert("error_label".to_string(), event.error_label);
        sentry_event.tags.insert(
            "duration_bucket".to_string(),
            event.duration_bucket.to_string(),
        );
        sentry_event.user = Some(sentry::User {
            id: Some(event.install_id),
            ..Default::default()
        });
        sentry_event.extra.insert(
            "script_fingerprint".to_string(),
            event.script_fingerprint.into(),
        );
        self.client.capture_event(sentry_event, None);
    }

    fn send_error(&self, event: GeneralErrorEvent, delivery: Delivery) {
        if delivery == Delivery::SuppressedByBudget {
            return;
        }
        self.client.capture_event(build_general_event(&event), None);
    }
}

/// Writes what Sentry would have received to a rolling daily file.
///
/// Used only when no DSN is configured, so a developer can see the exact redacted payload
/// without wiring a project up. It writes the same event the network sink would, built by
/// the same path: if a secret could reach this file, it could reach Sentry.
pub struct FileSink {
    appender: Mutex<tracing_appender::rolling::RollingFileAppender>,
}

impl FileSink {
    pub const FILENAME_PREFIX: &'static str = "run-failures.log";

    /// Returns `None` when the log directory cannot be created, which downgrades to
    /// reporting nothing rather than failing a dispatch.
    #[must_use]
    pub fn new(log_dir: &std::path::Path) -> Option<Self> {
        std::fs::create_dir_all(log_dir).ok()?;
        Some(Self {
            appender: Mutex::new(tracing_appender::rolling::daily(
                log_dir,
                Self::FILENAME_PREFIX,
            )),
        })
    }
}

impl ErrorSink for FileSink {
    fn send(&self, event: RunFailureEvent, delivery: Delivery) {
        let status = match delivery {
            Delivery::Sent => "would-send",
            Delivery::SuppressedByBudget => "over-daily-cap",
        };
        // One record per failure, blank-line separated. The fingerprint is multi-line, so
        // a single line per entry would be unreadable exactly where reading matters.
        let record = format!(
            "---- {status} ----\nerror_label: {}\nduration_bucket: {}\ninstall_id: {}\nscript_fingerprint:\n{}\n\n",
            event.error_label, event.duration_bucket, event.install_id, event.script_fingerprint,
        );
        let Ok(mut appender) = self.appender.lock() else {
            return;
        };
        let _ = appender.write_all(record.as_bytes());
        let _ = appender.flush();
    }

    fn send_error(&self, event: GeneralErrorEvent, delivery: Delivery) {
        let status = match delivery {
            Delivery::Sent => "would-send",
            Delivery::SuppressedByBudget => "over-daily-cap",
        };
        let record = format!(
            "---- {status} ----\nkind: {}\nlabel: {}\ninstall_id: {}\ndetail: {}\n\n",
            event.kind,
            event.label,
            event.install_id,
            event.detail.as_deref().unwrap_or(""),
        );
        let Ok(mut appender) = self.appender.lock() else {
            return;
        };
        let _ = appender.write_all(record.as_bytes());
        let _ = appender.flush();
    }
}

/// Owns the decision about whether a server-side error is reported.
pub struct ErrorReporter {
    sink: Option<Box<dyn ErrorSink>>,
    budget: RunErrorBudgetRepository,
    install_id: String,
    cap: i64,
    run_failure_sample_rate: f64,
    draw: fn() -> f64,
}

impl ErrorReporter {
    /// Builds a reporter from the ambient configuration. With no DSN this is a reporter
    /// that refuses everything, which is the correct default for a developer build.
    /// With a DSN, reports go to Sentry. Without one, they go to a rolling file under
    /// `log_dir` instead, so the redacted payload is inspectable in development without
    /// a project to send it to.
    #[must_use]
    pub fn from_env(
        budget: RunErrorBudgetRepository,
        install_id: String,
        log_dir: &std::path::Path,
    ) -> Self {
        let sentry = resolve_dsn().as_deref().and_then(|dsn| {
            let sink = SentrySink::new(dsn);
            if sink.is_none() {
                // A DSN that yields no client is a misbuilt release, not a developer
                // build, and must not read as the routine "no DSN" case below.
                tracing::warn!("Sentry DSN is configured but unusable; run failures stay local");
            }
            sink
        });
        // Only Sentry is sampled; the local file keeps every failure for the developer reading it.
        let run_failure_sample_rate = if sentry.is_some() {
            RUN_FAILURE_SAMPLE_RATE
        } else {
            1.0
        };
        let sink = match sentry {
            Some(sentry) => Some(Box::new(sentry) as Box<dyn ErrorSink>),
            None => {
                tracing::info!(
                    directory = %log_dir.display(),
                    "run failures are not sent to Sentry; writing them to {}",
                    FileSink::FILENAME_PREFIX
                );
                FileSink::new(log_dir).map(|sink| Box::new(sink) as Box<dyn ErrorSink>)
            }
        };
        Self {
            sink,
            budget,
            install_id,
            cap: DAILY_RUN_ERROR_CAP,
            run_failure_sample_rate,
            draw: rand::random::<f64>,
        }
    }

    #[must_use]
    pub fn with_sink(
        sink: Box<dyn ErrorSink>,
        budget: RunErrorBudgetRepository,
        install_id: String,
        cap: i64,
    ) -> Self {
        Self {
            sink: Some(sink),
            budget,
            install_id,
            cap,
            run_failure_sample_rate: 1.0,
            draw: rand::random::<f64>,
        }
    }

    /// Samples run failures at `rate`, drawing from `draw`. Injected so tests choose the outcome.
    #[must_use]
    pub fn with_run_failure_sampling(mut self, rate: f64, draw: fn() -> f64) -> Self {
        self.run_failure_sample_rate = rate;
        self.draw = draw;
        self
    }

    /// True when a report could be sent at all. Checked before any payload is built.
    #[must_use]
    pub fn is_configured(&self) -> bool {
        self.sink.is_some()
    }

    /// Considers one failed run.
    ///
    /// `consent` is passed in rather than read here so this stays a pure decision that a
    /// test can drive, and so the caller cannot forget that consent is part of it: the
    /// signature will not let it.
    ///
    /// Returns whether an event was sent, for the caller's own metrics.
    pub async fn report_run_failure(
        &self,
        consent: bool,
        script: &str,
        error_message: &str,
        duration_ms: i64,
        now_ms: i64,
    ) -> bool {
        if !consent {
            return false;
        }
        let Some(sink) = self.sink.as_ref() else {
            return false;
        };
        // Sample before claiming, so a dropped failure never spends the daily budget that the
        // general errors on this machine share.
        if !sampled_in(self.run_failure_sample_rate, (self.draw)()) {
            return false;
        }
        let delivery = match self.budget.claim(now_ms, self.cap).await {
            Ok(BudgetDecision::Allowed { .. }) => Delivery::Sent,
            Ok(BudgetDecision::Suppressed { .. }) => Delivery::SuppressedByBudget,
            Err(error) => {
                // A budget we cannot read is a budget we must assume is spent.
                tracing::debug!(%error, "run failure budget unavailable; not reporting");
                return false;
            }
        };
        sink.send(
            RunFailureEvent {
                script_fingerprint: fingerprint(script),
                error_label: classify(error_message).label(),
                duration_bucket: duration_bucket(duration_ms),
                install_id: self.install_id.clone(),
            },
            delivery,
        );
        delivery == Delivery::Sent
    }

    /// Considers one general server-side error, drawing from the same daily budget as a run
    /// failure so a single machine still never exceeds the cap across all sources.
    ///
    /// `kind` and `label` must be caller-fixed, low-cardinality values and `detail` must already be
    /// stripped of user data; this method does not classify, because its callers are internal code,
    /// not user input.
    pub async fn report_error(
        &self,
        consent: bool,
        kind: &'static str,
        label: String,
        detail: Option<String>,
        now_ms: i64,
    ) -> bool {
        if !consent {
            return false;
        }
        let Some(sink) = self.sink.as_ref() else {
            return false;
        };
        let delivery = match self.budget.claim(now_ms, self.cap).await {
            Ok(BudgetDecision::Allowed { .. }) => Delivery::Sent,
            Ok(BudgetDecision::Suppressed { .. }) => Delivery::SuppressedByBudget,
            Err(error) => {
                tracing::debug!(%error, "error-report budget unavailable; not reporting");
                return false;
            }
        };
        sink.send_error(
            GeneralErrorEvent {
                kind,
                label,
                detail,
                install_id: self.install_id.clone(),
            },
            delivery,
        );
        delivery == Delivery::Sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use std::sync::Mutex;
    use tempfile::tempdir;

    const NOW: i64 = 1_789_560_000_000; // 2026-09-16T12:00:00Z

    #[derive(Default)]
    struct RecordingSink {
        seen: Mutex<Vec<(RunFailureEvent, Delivery)>>,
        errors: Mutex<Vec<(GeneralErrorEvent, Delivery)>>,
    }

    impl RecordingSink {
        /// Only the ones that would actually have left the machine.
        fn delivered(&self) -> Vec<RunFailureEvent> {
            self.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .filter(|(_, delivery)| *delivery == Delivery::Sent)
                .map(|(event, _)| event.clone())
                .collect()
        }

        fn delivered_errors(&self) -> Vec<GeneralErrorEvent> {
            self.errors
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .filter(|(_, delivery)| *delivery == Delivery::Sent)
                .map(|(event, _)| event.clone())
                .collect()
        }

        fn suppressed(&self) -> usize {
            self.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .filter(|(_, delivery)| *delivery == Delivery::SuppressedByBudget)
                .count()
        }
    }

    impl ErrorSink for Arc<RecordingSink> {
        fn send(&self, event: RunFailureEvent, delivery: Delivery) {
            self.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((event, delivery));
        }

        fn send_error(&self, event: GeneralErrorEvent, delivery: Delivery) {
            self.errors
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((event, delivery));
        }
    }

    async fn reporter(
        dir: &std::path::Path,
        cap: i64,
    ) -> anyhow::Result<(ErrorReporter, Arc<RecordingSink>)> {
        let db = Database::open(dir.join("browserclaw.sqlite")).await?;
        let sink = Arc::new(RecordingSink::default());
        let reporter = ErrorReporter::with_sink(
            Box::new(sink.clone()),
            RunErrorBudgetRepository::new(db),
            "11111111-2222-3333-4444-555555555555".to_string(),
            cap,
        );
        Ok((reporter, sink))
    }

    #[tokio::test]
    async fn consent_off_sends_nothing() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (reporter, sink) = reporter(dir.path(), 10).await?;
        assert!(
            !reporter
                .report_run_failure(false, "const a = 1;", "boom", 10, NOW)
                .await
        );
        assert!(sink.delivered().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn without_a_dsn_the_reporter_refuses_everything() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let db = Database::open(dir.path().join("browserclaw.sqlite")).await?;
        let reporter = ErrorReporter {
            sink: None,
            budget: RunErrorBudgetRepository::new(db),
            install_id: "id".to_string(),
            cap: 10,
            run_failure_sample_rate: 1.0,
            draw: rand::random::<f64>,
        };
        assert!(!reporter.is_configured());
        assert!(
            !reporter
                .report_run_failure(true, "const a = 1;", "boom", 10, NOW)
                .await
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_run_failure_sampled_out_is_dropped_without_spending_the_budget() -> anyhow::Result<()>
    {
        let dir = tempdir()?;
        let (reporter, sink) = reporter(dir.path(), 1).await?;
        let reporter = reporter.with_run_failure_sampling(RUN_FAILURE_SAMPLE_RATE, || 0.5);
        assert!(
            !reporter
                .report_run_failure(true, "const a = 1;", "boom", 10, NOW)
                .await
        );
        assert!(sink.delivered().is_empty());
        assert_eq!(
            sink.suppressed(),
            0,
            "a sampled-out failure never reaches a sink"
        );
        assert!(
            reporter
                .report_error(true, "startup", "database_ahead".to_string(), None, NOW)
                .await,
            "the one-slot budget must still be unspent"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_run_failure_sampled_in_is_delivered() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (reporter, sink) = reporter(dir.path(), 10).await?;
        let reporter = reporter.with_run_failure_sampling(RUN_FAILURE_SAMPLE_RATE, || 0.001);
        assert!(
            reporter
                .report_run_failure(true, "const a = 1;", "boom", 10, NOW)
                .await
        );
        assert_eq!(sink.delivered().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn general_errors_are_never_sampled() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (reporter, sink) = reporter(dir.path(), 10).await?;
        let reporter = reporter.with_run_failure_sampling(0.0, || 0.0);
        assert!(
            reporter
                .report_error(true, "startup", "database_ahead".to_string(), None, NOW)
                .await
        );
        assert_eq!(sink.delivered_errors().len(), 1);
        Ok(())
    }

    #[test]
    fn sampling_keeps_draws_under_the_rate() {
        assert!(sampled_in(0.01, 0.0));
        assert!(sampled_in(0.01, 0.009));
        assert!(!sampled_in(0.01, 0.01));
        assert!(!sampled_in(0.0, 0.0));
        assert!(sampled_in(1.0, 0.999_999));
    }

    #[tokio::test]
    async fn the_daily_cap_stops_the_eleventh_report() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (reporter, sink) = reporter(dir.path(), 10).await?;
        for _ in 0..10 {
            assert!(
                reporter
                    .report_run_failure(true, "const a = 1;", "boom", 10, NOW)
                    .await
            );
        }
        assert!(
            !reporter
                .report_run_failure(true, "const a = 1;", "boom", 10, NOW)
                .await
        );
        assert_eq!(
            sink.delivered().len(),
            10,
            "the cap must bound what is delivered"
        );
        assert_eq!(
            sink.suppressed(),
            1,
            "the sink still sees the refusal, so a dev log can record it"
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_payload_carries_shape_and_class_only() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (reporter, sink) = reporter(dir.path(), 10).await?;
        reporter
            .report_run_failure(
                true,
                "const pid = 20;\nawait browser.nav(pid).goto('https://x.test/?q=secret');",
                "ReferenceError: fetch is not defined",
                12,
                NOW,
            )
            .await;
        let events = sink.delivered();
        let event = events.first().unwrap_or_else(|| panic!("no event sent"));

        assert!(event.script_fingerprint.contains("browser.nav"));
        assert!(event.script_fingerprint.contains("<str>"));
        assert_eq!(event.error_label, "engine:ReferenceError:fetch");
        assert_eq!(event.duration_bucket, "instant");
        assert_eq!(event.install_id, "11111111-2222-3333-4444-555555555555");
        Ok(())
    }

    /// The whole pipeline in one assertion. A script and an error both stuffed with the
    /// kinds of thing a real session produces, and nothing of either may appear in what
    /// leaves the machine.
    #[tokio::test]
    async fn nothing_from_a_hostile_script_or_error_reaches_the_sink() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (reporter, sink) = reporter(dir.path(), 10).await?;

        let script = "\
// booking for Amara Okafor, confirmation AX8812\n\
const email = 'amara.okafor@example.com';\n\
await browser.input(3).fill(userField, email);\n\
await browser.input(3).fill(pwField, 'hunter2-correct-horse');\n\
await browser.nav(3).goto('https://bank.test/transfer?to=4471&amount=48201.55');\n\
await browser.upload(3, { path: '/Users/amara/Desktop/passport.pdf' });";
        let error = "Error: transfer declined for amara.okafor@example.com, balance 48,201.55";

        reporter
            .report_run_failure(true, script, error, 900, NOW)
            .await;
        let events = sink.delivered();
        let event = events.first().unwrap_or_else(|| panic!("no event sent"));
        let payload = format!(
            "{} {} {} {}",
            event.script_fingerprint, event.error_label, event.duration_bucket, event.install_id
        );

        for secret in [
            "Amara",
            "Okafor",
            "AX8812",
            "amara.okafor@example.com",
            "hunter2-correct-horse",
            "bank.test",
            "4471",
            "48201.55",
            "48,201.55",
            "/Users/amara",
            "passport.pdf",
        ] {
            assert!(!payload.contains(secret), "leaked {secret:?} in {payload}");
        }

        // and it is still diagnosable
        assert!(event.script_fingerprint.contains("browser.input"));
        assert!(event.script_fingerprint.contains(".fill"));
        assert!(event.script_fingerprint.contains("browser.upload"));
        Ok(())
    }

    #[tokio::test]
    async fn report_error_delivers_a_general_event_and_respects_consent() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (reporter, sink) = reporter(dir.path(), 10).await?;
        assert!(
            reporter
                .report_error(
                    true,
                    "startup",
                    "database_ahead".to_string(),
                    Some("m0021_add_decision_token_estimates".to_string()),
                    NOW,
                )
                .await
        );
        let events = sink.delivered_errors();
        let event = events
            .first()
            .unwrap_or_else(|| panic!("no error event sent"));
        assert_eq!(event.kind, "startup");
        assert_eq!(event.label, "database_ahead");
        assert_eq!(
            event.detail.as_deref(),
            Some("m0021_add_decision_token_estimates")
        );
        assert_eq!(event.install_id, "11111111-2222-3333-4444-555555555555");

        assert!(
            !reporter
                .report_error(false, "startup", "x".to_string(), None, NOW)
                .await,
            "consent must gate general errors too"
        );
        Ok(())
    }

    /// The daily cap is a single total across every source, not one cap per source.
    #[tokio::test]
    async fn run_failures_and_general_errors_share_one_daily_budget() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (reporter, sink) = reporter(dir.path(), 3).await?;
        assert!(
            reporter
                .report_run_failure(true, "const a = 1;", "boom", 10, NOW)
                .await
        );
        assert!(
            reporter
                .report_error(true, "startup", "database_ahead".to_string(), None, NOW)
                .await
        );
        assert!(
            reporter
                .report_error(true, "db", "open_failed".to_string(), None, NOW)
                .await
        );
        assert!(
            !reporter
                .report_run_failure(true, "const a = 1;", "boom", 10, NOW)
                .await,
            "the fourth report of any kind is over the shared cap"
        );
        assert_eq!(sink.delivered().len() + sink.delivered_errors().len(), 3);
        Ok(())
    }

    #[tokio::test]
    async fn duration_buckets_separate_the_classes_the_audit_found() {
        assert_eq!(duration_bucket(1), "instant");
        assert_eq!(duration_bucket(619), "short");
        assert_eq!(duration_bucket(5_000), "medium");
        assert_eq!(duration_bucket(30_003), "at_cap");
    }
}

#[cfg(test)]
mod sentry_sink_tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::mpsc,
        time::Duration,
    };

    /// Stands in for the Sentry ingest endpoint: accepts one connection, answers 200, and
    /// hands back the request line it saw. Returns a DSN that points at it.
    fn fake_ingest() -> anyhow::Result<(String, mpsc::Receiver<String>)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let dsn = format!("http://public@{}/1", listener.local_addr()?);
        let (seen, requests) = mpsc::channel();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            // One `read` may return only part of the request line, so read through the
            // first newline. The timeout keeps a stalled client from parking this thread.
            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
            let mut request_line = String::new();
            let _ = BufReader::new(&stream).read_line(&mut request_line);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}");
            let _ = seen.send(request_line.trim_end().to_string());
        });
        Ok((dsn, requests))
    }

    /// Asserts on bytes that reached the wire rather than on the client's own view of
    /// itself. A client can hold a perfectly valid DSN and still drop every event, which
    /// is invisible from inside the process: the only symptom is an empty Sentry project.
    #[test]
    fn a_configured_dsn_puts_an_envelope_on_the_wire() -> anyhow::Result<()> {
        let (dsn, requests) = fake_ingest()?;
        let sink = SentrySink::new(&dsn)
            .ok_or_else(|| anyhow::anyhow!("a valid DSN must yield a client that can send"))?;

        sink.send(
            RunFailureEvent {
                script_fingerprint: "await browser.nav(<num>).goto(<str>);".to_string(),
                error_label: "timeout".to_string(),
                duration_bucket: "at_cap",
                install_id: "11111111-2222-3333-4444-555555555555".to_string(),
            },
            Delivery::Sent,
        );

        let request_line = requests.recv_timeout(Duration::from_secs(10))?;
        assert_eq!(request_line, "POST /api/1/envelope/ HTTP/1.1");
        Ok(())
    }

    #[test]
    fn an_unparseable_dsn_yields_no_sink() {
        assert!(SentrySink::new("not a dsn").is_none());
    }
}

#[cfg(test)]
mod file_sink_tests {
    use super::*;
    use crate::db::Database;
    use tempfile::tempdir;

    const NOW: i64 = 1_789_560_000_000;

    fn log_contents(dir: &std::path::Path) -> String {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return String::new();
        };
        entries
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(FileSink::FILENAME_PREFIX)
            })
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .collect()
    }

    async fn reporter_writing_to(dir: &std::path::Path, cap: i64) -> anyhow::Result<ErrorReporter> {
        let db = Database::open(dir.join("browserclaw.sqlite")).await?;
        let logs = dir.join("logs");
        let sink = FileSink::new(&logs).unwrap_or_else(|| panic!("could not open the log"));
        Ok(ErrorReporter::with_sink(
            Box::new(sink),
            RunErrorBudgetRepository::new(db),
            "11111111-2222-3333-4444-555555555555".to_string(),
            cap,
        ))
    }

    /// Whichever sink `from_env` picks, it must pick one. The earlier behaviour, where a
    /// missing DSN meant reporting nothing at all, is what this replaces.
    #[tokio::test]
    async fn from_env_always_resolves_to_some_sink() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let db = Database::open(dir.path().join("browserclaw.sqlite")).await?;
        let reporter = ErrorReporter::from_env(
            RunErrorBudgetRepository::new(db),
            "install".to_string(),
            &dir.path().join("logs"),
        );
        assert!(
            reporter.is_configured(),
            "a missing DSN should downgrade to the log, not to silence"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_failure_is_written_in_a_readable_form() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let reporter = reporter_writing_to(dir.path(), 10).await?;
        reporter
            .report_run_failure(
                true,
                "const pid = 20;\nawait browser.nav(pid).goto('https://x.test/?q=secret');",
                "ReferenceError: fetch is not defined",
                12,
                NOW,
            )
            .await;

        let log = log_contents(&dir.path().join("logs"));
        assert!(log.contains("would-send"), "{log}");
        assert!(
            log.contains("error_label: engine:ReferenceError:fetch"),
            "{log}"
        );
        assert!(log.contains("duration_bucket: instant"), "{log}");
        assert!(
            log.contains("browser.nav"),
            "the fingerprint is missing:\n{log}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn entries_over_the_cap_are_written_and_marked() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let reporter = reporter_writing_to(dir.path(), 2).await?;
        for _ in 0..4 {
            reporter
                .report_run_failure(
                    true,
                    "const a = 1;",
                    "TypeError: read is not a function",
                    5,
                    NOW,
                )
                .await;
        }
        let log = log_contents(&dir.path().join("logs"));
        assert_eq!(log.matches("would-send").count(), 2, "{log}");
        assert_eq!(log.matches("over-daily-cap").count(), 2, "{log}");
        Ok(())
    }

    /// The dev log is the same payload by the same path, so it is also the place a leak
    /// would show up first. Assert on the bytes actually on disk.
    #[tokio::test]
    async fn the_log_on_disk_holds_no_user_content() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let reporter = reporter_writing_to(dir.path(), 10).await?;
        let script = "\
// booking for Amara Okafor, confirmation AX8812\n\
await browser.input(3).fill(f, 'amara.okafor@example.com');\n\
await browser.input(3).fill(p, 'hunter2-correct-horse');\n\
await browser.nav(3).goto('https://bank.test/transfer?to=4471&amount=48201.55');";
        let error = "Error: declined for amara.okafor@example.com, balance 48,201.55";

        reporter
            .report_run_failure(true, script, error, 900, NOW)
            .await;

        let log = log_contents(&dir.path().join("logs"));
        assert!(!log.is_empty(), "nothing was written");
        for secret in [
            "Amara",
            "Okafor",
            "AX8812",
            "amara.okafor@example.com",
            "hunter2-correct-horse",
            "bank.test",
            "4471",
            "48201.55",
            "48,201.55",
        ] {
            assert!(
                !log.contains(secret),
                "leaked {secret:?} into the log:\n{log}"
            );
        }
        assert!(log.contains("browser.input"), "not diagnosable:\n{log}");
        Ok(())
    }

    #[tokio::test]
    async fn consent_off_writes_nothing_at_all() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let reporter = reporter_writing_to(dir.path(), 10).await?;
        reporter
            .report_run_failure(false, "const a = 1;", "boom", 5, NOW)
            .await;
        assert!(log_contents(&dir.path().join("logs")).is_empty());
        Ok(())
    }
}
