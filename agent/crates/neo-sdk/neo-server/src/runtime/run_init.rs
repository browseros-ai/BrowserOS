//! What a run's realm starts with, before the agent's first statement.

use serde::Serialize;
use serde_json::Value;
use ts_rs::TS;

use crate::browser::PageRef;
#[cfg(feature = "hosted-run")]
use crate::dispatch::RunCtx;
use crate::dispatch::{FrameVersion, Observation, PageFact};
#[cfg(feature = "hosted-run")]
use crate::hosted::HostBinding;

/// How an embedded script passes JSON and genuine Playwright Pages to a host callback.
#[derive(Clone, Copy, Debug, Serialize, TS)]
#[serde(tag = "kind", content = "field", rename_all = "camelCase")]
#[cfg_attr(
    not(feature = "hosted-run"),
    expect(
        dead_code,
        unreachable_pub,
        reason = "the shared run envelope carries host signatures only when embedded"
    )
)]
pub enum HostArgs {
    /// A hidden member that refuses cached calls without receiving their arguments.
    Unavailable,
    /// One JSON value, or null if omitted.
    Value,
    /// Two positional JSON values, delivered as a two-element array.
    Pair,
    /// One Page in this options property. Remaining properties form the JSON input.
    PageField(&'static str),
    /// As `PageField`, but an omitted property selects the run's profile.
    OptionalPageField(&'static str),
    /// One positional Page, with null JSON input.
    Page,
    /// A nonempty Page list in this options property. Remaining properties form the JSON input.
    PagesField(&'static str),
    /// One positional nonempty Page list, with null JSON input.
    Pages,
    /// One JSON value followed by a nonempty Page list.
    ValuePages,
}

/// The run's init: the bootstrap's `__neo.run` hands it to each parameter's build
/// (`__neo.provide`), which the prelude's bridge.ts `provide` reads. `run_script` and the hosted
/// run send the same text.
#[derive(Debug, Serialize, TS)]
pub(crate) struct RunInit<'a> {
    /// The task's tab when the run service knows one; null opens one on the first op that
    /// names the page.
    page: Option<&'a PageRef>,
    /// Every tab open when the run started, as reply facts describe them, in
    /// `context.pages()`'s order; empty when the run service could not list them.
    pages: &'a [PageFact],
    /// The host observation that read `pages`, which later replies' observations follow.
    observed: Option<&'a Observation>,
    /// Every tab's frame-tree version when the run started, as every reply carries them
    /// (`Envelope::Ok` `frames`): the trees the prelude reads at the start are read at these, so
    /// the run's first reply does not take them for changes. Absent before any change.
    #[serde(skip_serializing_if = "<[FrameVersion]>::is_empty")]
    #[ts(optional = nullable)]
    frames: &'a [FrameVersion],
    /// Whether this server has Jev helpers enabled (`NEO_JEV_ENABLED=1` and a usable key file).
    /// Absent when disabled so ordinary run init bytes stay identical.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    jev: Option<bool>,
    #[serde(rename = "hostMethods", skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    host_methods: Option<Vec<(&'static str, HostArgs)>>,
}

impl<'a> RunInit<'a> {
    /// The init of a run on `page` with these facts.
    #[must_use]
    pub(crate) fn new(
        page: Option<&'a PageRef>,
        pages: &'a [PageFact],
        observed: Option<&'a Observation>,
        frames: &'a [FrameVersion],
    ) -> Self {
        Self {
            page,
            pages,
            observed,
            frames,
            jev: None,
            host_methods: None,
        }
    }

    /// Advertises Jev availability to `neo_prelude.js` so disabled calls fail fast without
    /// opening a lazy tab or taking a snapshot.
    #[must_use]
    pub(crate) fn with_jev(mut self, enabled: bool) -> Self {
        self.jev = enabled.then_some(true);
        self
    }

    #[cfg(feature = "hosted-run")]
    pub(crate) fn with_host(mut self, run: &RunCtx) -> Self {
        self.host_methods = HostBinding::methods(run);
        self
    }

    /// The init as JSON text. It goes through a `Value`, whose maps order every object's keys,
    /// nested facts included: the text the realm reads does not follow field declaration order,
    /// and `tests/envelope_generated.rs` pins it.
    #[must_use]
    pub(crate) fn to_json(&self) -> String {
        // The common run with no page and no facts has exactly these bytes; skip building the
        // `Value` tree and its sorted maps on that hot path. Other runs keep the pinned path.
        if self.page.is_none()
            && self.pages.is_empty()
            && self.observed.is_none()
            && self.frames.is_empty()
            && self.jev.is_none()
            && self.host_methods.is_none()
        {
            return r#"{"observed":null,"page":null,"pages":[]}"#.to_owned();
        }
        // Unreachable: these types serialize without fallible map keys. A realm given `null`
        // starts as one with no tab and no facts.
        serde_json::to_value(self)
            .unwrap_or(Value::Null)
            .to_string()
    }
}
