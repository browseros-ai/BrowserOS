//! Jev decision helpers (`neo.jevFind`, `neo.jevFindAll`, `neo.jevCheck`, `neo.choose`, `neo.stop`)
//! served through the one dispatcher over the `neo-jev` crate.
//!
//! Each helper takes snapshot text captured by the prelude's `page.ariaSnapshot(..)` and delegates
//! scoring and gating to the process's shared `neo_jev::Jev` client. Hidden legacy aliases
//! (`neo.find`, `neo.findAll`, `neo.check`) share the same handlers and stay [`Listing::Hidden`]
//! so existing callers keep working without appearing in listings. When Jev is disabled
//! (`NEO_JEV_ENABLED != "1"` or no usable `NEO_JEV_KEY_FILE`), every helper is registered as
//! [`Listing::Hidden`] and any call fails `host / jev_unavailable` without making HTTP requests.

use std::future::{self, Future};
use std::sync::Arc;

use neo_jev::{
    CheckVerdict, ChooseVerdict, Cost, EarlierPick, FindAllVerdict, FindOpts, FindVerdict, Jev,
    JevFault, Obstacle, PageText,
};
use neo_trace::Effect;
use serde::Deserialize;
use serde_json::Value;

use crate::dispatch::{
    ErrorCode, LeafError, Listing, Method, MethodSpec, OpCtx, OperationError, PageTarget,
    RegistryBuilder, RegistryError,
};

/// Maximum number of options `neo.choose` accepts (Jev's Choice limit).
const MAX_CHOOSE_OPTIONS: usize = 255;

/// Why calls fail when Jev is disabled. Names only the env variables, never a path or key.
const NO_JEV: &str = "Jev helpers are off: set NEO_JEV_ENABLED=1 and a readable NEO_JEV_KEY_FILE";

const LISTED_FIND: &str = "neo.jevFind(page, ask, { role?, timeout? = 5000, optional? }) → Locator: \
    finds the one element `ask` describes on `page` (or a popup opened from it in this run) and \
    returns a Locator on that tab; stops when unsure (`not_found`, `ambiguous`, or already picked \
    for another ask; `optional: true` gives `null`).";

const LISTED_FIND_ALL: &str = "neo.jevFindAll(page, ask, { role? }) → Locator[]: returns every \
    matching element in page order; stops when unsure of one (`unsure`).";

const LISTED_CHECK: &str = "neo.jevCheck(page, claim, { timeout? = 0 }) → boolean: checks whether \
    `claim` holds on `page`; with `timeout`, looks again until true; stops when unsure at the \
    last look (`unsure`).";

const LISTED_CHOOSE: &str = "neo.choose(page, question, options) → string: picks one of `options` \
    (as given) that answers `question` for `page`; stops when unsure which leads (`unsure`).";

const LISTED_STOP: &str = "neo.stop(page, why): stops the script synchronously (no `await`) with \
    the normal `{ stopped }` hand-back carrying reason, tab, viable refs, next step and recent \
    log.";

/// Registers the Jev helpers and hidden legacy aliases: the five canonical helpers are listed when
/// `jev` is `Some` and hidden when `None`, while legacy aliases stay [`Listing::Hidden`] so
/// disabled startups advertise no Jev helpers and refuse calls with `host / jev_unavailable`.
pub(crate) fn jev_helpers(
    builder: &mut RegistryBuilder,
    jev: Option<&Arc<Jev>>,
) -> Result<(), RegistryError> {
    let listing = |line| {
        if jev.is_some() {
            Listing::Own(line)
        } else {
            Listing::Hidden
        }
    };
    for (name, listing) in [
        ("neo.jevFind", listing(LISTED_FIND)),
        ("neo.find", Listing::Hidden),
    ] {
        builder.define(NeoFind {
            name,
            listing,
            jev: jev.map(Arc::clone),
        })?;
    }
    for (name, listing) in [
        ("neo.jevFindAll", listing(LISTED_FIND_ALL)),
        ("neo.findAll", Listing::Hidden),
    ] {
        builder.define(NeoFindAll {
            name,
            listing,
            jev: jev.map(Arc::clone),
        })?;
    }
    for (name, listing) in [
        ("neo.jevCheck", listing(LISTED_CHECK)),
        ("neo.check", Listing::Hidden),
    ] {
        builder.define(NeoCheck {
            name,
            listing,
            jev: jev.map(Arc::clone),
        })?;
    }
    builder.define(NeoChoose {
        jev: jev.map(Arc::clone),
    })?;
    builder.define(NeoStop {
        enabled: jev.is_some(),
    })
}

/// Snapshot text sent from the prelude, decoded with `deny_unknown_fields` (STYLE.md P9).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PageInput {
    url: String,
    title: String,
    snapshot: String,
}

impl From<PageInput> for PageText {
    fn from(input: PageInput) -> Self {
        Self {
            url: input.url,
            title: input.title,
            snapshot: input.snapshot,
        }
    }
}

/// An earlier `neo.jevFind` pick on the same tab in this run, used to flag unintended reuse.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PickedInput {
    r#ref: String,
    ask: String,
}

impl From<PickedInput> for EarlierPick {
    fn from(input: PickedInput) -> Self {
        Self {
            r#ref: input.r#ref,
            ask: input.ask,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FindInput {
    page: PageInput,
    ask: String,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    picked: Vec<PickedInput>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FindAllInput {
    page: PageInput,
    ask: String,
    #[serde(default)]
    role: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckInput {
    page: PageInput,
    claim: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChooseInput {
    page: PageInput,
    question: String,
    options: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StopInput {}

struct NeoFind {
    name: &'static str,
    listing: Listing,
    jev: Option<Arc<Jev>>,
}

struct NeoFindAll {
    name: &'static str,
    listing: Listing,
    jev: Option<Arc<Jev>>,
}

struct NeoCheck {
    name: &'static str,
    listing: Listing,
    jev: Option<Arc<Jev>>,
}

struct NeoChoose {
    jev: Option<Arc<Jev>>,
}

struct NeoStop {
    enabled: bool,
}

impl Method for NeoFind {
    type Input = FindInput;
    type Output = FindVerdict;

    fn spec(&self) -> MethodSpec {
        spec(self.name, self.listing)
    }

    fn target(_input: &FindInput) -> Option<&PageTarget> {
        None
    }

    async fn call(&self, op: &OpCtx<Self>, input: FindInput) -> Result<FindVerdict, LeafError> {
        let jev = require_jev(self.jev.as_ref())?;
        require_non_empty(self.name, "ask", &input.ask)?;
        let page = PageText::from(input.page);
        let opts = FindOpts {
            role: input.role,
            picked: input.picked.into_iter().map(EarlierPick::from).collect(),
        };
        let verdict = jev
            .find(&page, &input.ask, &opts)
            .await
            .map_err(fault_error)?;
        note_cost(op, verdict.cost, verdict.obstacle);
        Ok(verdict)
    }
}

impl Method for NeoFindAll {
    type Input = FindAllInput;
    type Output = FindAllVerdict;

    fn spec(&self) -> MethodSpec {
        spec(self.name, self.listing)
    }

    fn target(_input: &FindAllInput) -> Option<&PageTarget> {
        None
    }

    async fn call(
        &self,
        op: &OpCtx<Self>,
        input: FindAllInput,
    ) -> Result<FindAllVerdict, LeafError> {
        let jev = require_jev(self.jev.as_ref())?;
        require_non_empty(self.name, "ask", &input.ask)?;
        let page = PageText::from(input.page);
        let opts = FindOpts {
            role: input.role,
            picked: Vec::new(),
        };
        let verdict = jev
            .find_all(&page, &input.ask, &opts)
            .await
            .map_err(fault_error)?;
        note_cost(op, verdict.cost, verdict.obstacle);
        Ok(verdict)
    }
}

impl Method for NeoCheck {
    type Input = CheckInput;
    type Output = CheckVerdict;

    fn spec(&self) -> MethodSpec {
        spec(self.name, self.listing)
    }

    fn target(_input: &CheckInput) -> Option<&PageTarget> {
        None
    }

    async fn call(&self, op: &OpCtx<Self>, input: CheckInput) -> Result<CheckVerdict, LeafError> {
        let jev = require_jev(self.jev.as_ref())?;
        require_non_empty(self.name, "claim", &input.claim)?;
        let page = PageText::from(input.page);
        let verdict = jev.check(&page, &input.claim).await.map_err(fault_error)?;
        note_cost(op, verdict.cost, verdict.obstacle);
        Ok(verdict)
    }
}

impl Method for NeoChoose {
    type Input = ChooseInput;
    type Output = ChooseVerdict;

    fn spec(&self) -> MethodSpec {
        spec(
            "neo.choose",
            if self.jev.is_some() {
                Listing::Own(LISTED_CHOOSE)
            } else {
                Listing::Hidden
            },
        )
    }

    fn target(_input: &ChooseInput) -> Option<&PageTarget> {
        None
    }

    async fn call(&self, op: &OpCtx<Self>, input: ChooseInput) -> Result<ChooseVerdict, LeafError> {
        let jev = require_jev(self.jev.as_ref())?;
        require_non_empty("neo.choose", "question", &input.question)?;
        if input.options.is_empty() || input.options.len() > MAX_CHOOSE_OPTIONS {
            return Err(LeafError::definite(OperationError::script(
                ErrorCode::INVALID_INPUT,
                format_args!(
                    "neo.choose: options must contain between 1 and {MAX_CHOOSE_OPTIONS} strings"
                ),
            )));
        }
        let page = PageText::from(input.page);
        let verdict = jev
            .choose(&page, &input.question, &input.options)
            .await
            .map_err(fault_error)?;
        note_cost(op, verdict.cost, verdict.obstacle);
        Ok(verdict)
    }
}

impl Method for NeoStop {
    type Input = StopInput;
    type Output = Value;

    fn spec(&self) -> MethodSpec {
        spec(
            "neo.stop",
            if self.enabled {
                Listing::Own(LISTED_STOP)
            } else {
                Listing::Hidden
            },
        )
    }

    fn target(_input: &StopInput) -> Option<&PageTarget> {
        None
    }

    fn call(
        &self,
        _op: &OpCtx<Self>,
        _input: StopInput,
    ) -> impl Future<Output = Result<Value, LeafError>> + Send {
        let error = if self.enabled {
            OperationError::script(
                ErrorCode::INVALID_INPUT,
                "neo.stop is synchronous; call neo.stop(page, why) directly without invoking it over the bridge",
            )
        } else {
            OperationError::host(ErrorCode::JEV_UNAVAILABLE, NO_JEV)
        };
        future::ready(Err(LeafError::definite(error)))
    }
}

fn spec(name: &'static str, listing: Listing) -> MethodSpec {
    MethodSpec {
        listing,
        ..MethodSpec::new(name, Effect::Read)
    }
}

fn require_jev(jev: Option<&Arc<Jev>>) -> Result<&Arc<Jev>, LeafError> {
    jev.ok_or_else(|| LeafError::definite(OperationError::host(ErrorCode::JEV_UNAVAILABLE, NO_JEV)))
}

fn require_non_empty(method: &str, field: &str, value: &str) -> Result<(), LeafError> {
    if value.trim().is_empty() {
        return Err(LeafError::definite(OperationError::script(
            ErrorCode::INVALID_INPUT,
            format_args!("{method}: `{field}` must be a non-empty string"),
        )));
    }
    Ok(())
}

fn fault_error(fault: JevFault) -> LeafError {
    let error = match fault {
        JevFault::TooBig { tokens } => OperationError::website(
            ErrorCode::TOO_BIG,
            format_args!("the page is too big for Jev ({tokens} tokens); do this step by hand"),
        ),
        JevFault::Down(detail) => {
            OperationError::host(ErrorCode::JEV_DOWN, format_args!("Jev is down: {detail}"))
        }
        JevFault::Refused { status } => OperationError::host(
            ErrorCode::JEV_DOWN,
            format_args!("Jev refused the request (HTTP {status})"),
        ),
    };
    LeafError::definite(error)
}

fn note_cost<M>(op: &OpCtx<M>, cost: Cost, obstacle: Obstacle) {
    op.note(format!(
        "jev calls={} tokens={} ms={} obstacle={obstacle:?}",
        cost.calls, cost.input_tokens, cost.ms
    ));
}
