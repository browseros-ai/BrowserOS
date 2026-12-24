//! Decide which activations need proof and compare records independently of
//! the model. Neither agreement with the goal nor a changed page proves a write.
use crate::{
    drive::{ControlFacts, Driver, Journey, Move},
    gate::Handback,
    pursue::Status,
    view::PageView,
    vocabulary::{How, names_something_expensive},
};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Expect {
    pub at: String,
    pub text: Vec<String>,
}

/// Caller intent, independent of what the model decides.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proof {
    pub identified_by: Vec<String>,
    pub expect: Option<Expect>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Activation {
    pub role: String,
    pub name: String,
    pub form: Option<String>,
    #[serde(default)]
    pub submission: Option<String>,
    pub enter: bool,
}

/// Everything needed to check for a late result after a crash.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenWrite {
    pub proof: Proof,
    pub baseline: Vec<String>,
    pub control: Activation,
}

/// A server must durably reserve the origin before dispatch and release only a
/// write it knows was not sent. Tests and browser-free experiments without a
/// server can run with a volatile journal.
pub trait Journal {
    fn begin(&self, write: &OpenWrite) -> impl Future<Output = Result<(), Handback>>;
    fn not_sent(&self) -> impl Future<Output = Result<(), Handback>>;
}

impl Journal for () {
    async fn begin(&self, _: &OpenWrite) -> Result<(), Handback> {
        Ok(())
    }

    async fn not_sent(&self) -> Result<(), Handback> {
        Ok(())
    }
}

fn compact(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn web(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
}

impl Proof {
    /// Resolve relative addresses once, before the first decision. Later
    /// navigation cannot move the destination of the evidence read.
    pub fn resolve(&mut self, page: &str) -> Result<(), &'static str> {
        if self.identified_by.iter().any(|v| v.trim().is_empty()) {
            return Err("identifiedBy must name each item");
        }
        let Some(expect) = &mut self.expect else {
            return Ok(());
        };
        if expect.text.is_empty() || expect.text.iter().any(|v| v.trim().is_empty()) {
            return Err("expect.text must name the record");
        }
        let invalid = "expect.at must be an HTTP(S) address on this page's origin";
        let page = Url::parse(page).map_err(|_| invalid)?;
        let at = page.join(&expect.at).map_err(|_| invalid)?;
        if expect.at.trim().is_empty() || !web(&page) || !web(&at) || at.origin() != page.origin() {
            return Err(invalid);
        }
        expect.at = at.into();
        Ok(())
    }

    async fn matches(&self, driver: &impl Driver) -> Result<Vec<String>, String> {
        let Some(expect) = &self.expect else {
            return Ok(vec![]);
        };
        let terms: Vec<_> = expect.text.iter().map(|s| compact(s)).collect();
        Ok(driver
            .lines_at(&expect.at)
            .await?
            .into_iter()
            .filter(|line| {
                let line = compact(line);
                terms.iter().all(|term| line.contains(term))
            })
            .collect())
    }
    pub async fn fresh(
        &self,
        driver: &impl Driver,
        baseline: &[String],
    ) -> Result<Option<String>, String> {
        Ok(self
            .matches(driver)
            .await?
            .into_iter()
            .find(|line| !baseline.contains(&compact(line))))
    }
}

fn field(role: &str) -> bool {
    matches!(role, "textbox" | "searchbox" | "combobox" | "spinbutton")
}
fn read_only(facts: &ControlFacts, enter: bool, how: How) -> bool {
    if names_something_expensive(&facts.name) {
        return false;
    }
    let activates = matches!(how, How::Click | How::Press | How::Submit);
    if let Some(form) = &facts.form {
        let get = form.method.eq_ignore_ascii_case("get");
        if activates && (form.is_submit || (enter && field(&facts.role))) {
            return get
                && !form
                    .submit_name
                    .as_deref()
                    .is_some_and(names_something_expensive);
        }
        if get
            && (matches!(facts.role.as_str(), "checkbox" | "radio" | "option")
                || (how == How::Select
                    && matches!(facts.role.as_str(), "combobox" | "listbox" | "select")))
        {
            return true;
        }
    }
    if enter && field(&facts.role) {
        return false;
    }
    facts.summary
        || (facts.expanded.is_some()
            && facts
                .form
                .as_ref()
                .is_none_or(|form| form.method.eq_ignore_ascii_case("get")))
        || facts.role == "tab"
        || (facts.role == "link"
            && facts
                .href
                .as_ref()
                .is_some_and(|url| Url::parse(url).is_ok_and(|url| web(&url))))
}

fn repeat() -> Status {
    Status::NeedsInput(
        Handback::UnconfirmedWrite,
        "the earlier write is unconfirmed. Check its result before trying again".into(),
    )
}

/// The baseline is refreshed at first reservation and then stays fixed once a
/// proof act may have been delivered. A different activation may still be
/// needed to reach the same goal, so remember each possible delivery.
pub(crate) struct Guard {
    proof: Proof,
    baseline: Vec<String>,
    sent: Vec<Activation>,
    pub budget: Duration,
}

/// Carry the exact observation that admitted the move through focus, even
/// for a GET that could become a POST before the key is sent.
#[derive(Default)]
pub(crate) struct Checked {
    pub facts: Option<ControlFacts>,
    pub activation: Option<Activation>,
}

impl Guard {
    pub async fn start(
        mut proof: Proof,
        page: &str,
        driver: &impl Driver,
        budget: Duration,
    ) -> Result<Self, Status> {
        proof
            .resolve(page)
            .map_err(|why| Status::NeedsInput(Handback::ProofUnavailable, why.into()))?;
        let baseline = proof
            .matches(driver)
            .await
            .map_err(|_| {
                Status::NeedsInput(
                    Handback::ProofUnavailable,
                    "could not read the requested record page".into(),
                )
            })?
            .iter()
            .map(|s| compact(s))
            .collect();
        Ok(Self {
            proof,
            baseline,
            sent: vec![],
            budget,
        })
    }

    pub fn expects(&self) -> bool {
        self.proof.expect.is_some()
    }

    pub fn may_have_delivered(&self) -> bool {
        !self.sent.is_empty()
    }

    pub async fn check(
        &self,
        driver: &impl Driver,
        view: &PageView,
        next: &Move,
    ) -> Result<Checked, Status> {
        if matches!(next, Move::Travel(Journey::Again)) && !self.sent.is_empty() {
            return Err(repeat());
        }
        let Move::Act(decision) = next else {
            return Ok(Checked::default());
        };
        let Some(how) = decision.how else {
            return Ok(Checked::default());
        };
        if matches!(how, How::Scroll | How::Fill | How::Hover) {
            return Ok(Checked::default());
        }
        let enter = decision.key.as_deref() == Some("Enter");
        let reference = decision.target.as_deref().unwrap_or_default();
        let facts = driver.describe(reference, enter).await;
        let c = view.control(reference);
        let name = c.map_or(reference, |c| c.name.as_str());
        let name = if name.is_empty() {
            decision.key.as_deref().unwrap_or("unnamed control")
        } else {
            name
        };
        if facts.as_ref().is_some_and(|f| read_only(f, enter, how))
            && !names_something_expensive(name)
        {
            return Ok(Checked {
                facts,
                activation: None,
            });
        }
        let Some(expect) = self
            .proof
            .expect
            .as_ref()
            .filter(|_| !self.proof.identified_by.is_empty())
        else {
            return Err(Status::NeedsInput(
                Handback::ProofRequired,
                format!("pressing {name:?} needs identifiedBy and expect"),
            ));
        };
        let unverified = |why: String| Status::NeedsInput(Handback::TargetUnverified, why);
        let Some(facts) = facts else {
            return Err(unverified(format!("could not describe {name:?}")));
        };
        let activation = Activation {
            role: facts.role.clone(),
            name: facts.name.clone(),
            form: facts
                .form
                .as_ref()
                .filter(|f| f.is_submit || enter)
                .map(|f| f.id.clone()),
            submission: facts
                .form
                .as_ref()
                .filter(|f| f.is_submit || enter)
                .and_then(|form| {
                    let page = Url::parse(&facts.url).ok()?;
                    Some(format!(
                        "{}{}|{}|{}|{}",
                        page.origin().ascii_serialization(),
                        page.path(),
                        form.id,
                        form.action,
                        form.method.to_ascii_lowercase(),
                    ))
                }),
            enter,
        };
        if self.sent.iter().any(|prev| {
            (prev.role == activation.role && compact(&prev.name) == compact(&activation.name))
                || (prev.submission.is_some() && prev.submission == activation.submission)
        }) {
            return Err(repeat());
        }
        let same_origin = |url: &str| {
            Url::parse(url).is_ok_and(|url| {
                web(&url) && Url::parse(&expect.at).is_ok_and(|at| at.origin() == url.origin())
            })
        };
        if !same_origin(&view.url) || !same_origin(&facts.url) {
            return Err(unverified(
                "the control is outside the evidence origin".into(),
            ));
        }
        let Some(item) = facts
            .item
            .as_ref()
            .filter(|i| !i.text.trim().is_empty() && compact(&i.text) != compact(&activation.name))
        else {
            return Err(unverified(format!(
                "could not read a containing item for {name:?}"
            )));
        };
        let text = compact(&item.text);
        let ids = &self.proof.identified_by;
        for id in ids {
            if !text.contains(&compact(id)) {
                return Err(unverified(format!(
                    "the item containing {name:?} is missing {id:?}"
                )));
            }
        }
        // A control inside the item could have supplied even one term.
        // Outside the row, only a second complete match is ambiguous.
        let competes = |candidate: &crate::drive::IdentityCandidate, outside_row: bool| {
            if candidate.role != activation.role {
                return false;
            }
            let other = compact(&candidate.text);
            let matches = |id: &String| other.contains(&compact(id));
            if outside_row {
                ids.iter().all(matches)
            } else {
                ids.iter().any(matches)
            }
        };
        if item.candidates.iter().any(|c| competes(c, false))
            || facts.peer_rows.iter().any(|c| competes(c, true))
        {
            return Err(unverified(
                "another control of the same role makes identifiedBy ambiguous".into(),
            ));
        }
        let named = |line: &String| {
            let line = compact(line);
            ids.iter().any(|id| line.contains(&compact(id)))
        };
        for list in &item.lists {
            if list.iter().any(named)
                && let Some(extra) = list.iter().find(|line| !named(line))
            {
                return Err(unverified(format!(
                    "the list also includes an unnamed item {extra:?}"
                )));
            }
        }
        Ok(Checked {
            facts: Some(facts),
            activation: Some(activation),
        })
    }

    pub async fn reserve(
        &mut self,
        journal: &impl Journal,
        driver: &impl Driver,
        control: Activation,
    ) -> Result<(Option<String>, bool), Status> {
        let mut created = false;
        if self.sent.is_empty() {
            let records = self.proof.matches(driver).await.map_err(|_| {
                Status::NeedsInput(
                    Handback::ProofUnavailable,
                    "could not read the requested record page before the write".into(),
                )
            })?;
            if let Some(line) = records
                .iter()
                .find(|line| !self.baseline.contains(&compact(line)))
            {
                return Ok((Some(line.clone()), false));
            }
            self.baseline = records.iter().map(|line| compact(line)).collect();
            let write = OpenWrite {
                proof: self.proof.clone(),
                baseline: self.baseline.clone(),
                control: control.clone(),
            };
            journal.begin(&write).await.map_err(|why| {
                Status::NeedsInput(
                    why,
                    "could not reserve this write. Check for an earlier result".into(),
                )
            })?;
            created = true;
        }
        Ok((None, created))
    }

    pub async fn not_sent(&self, journal: &impl Journal, created: bool) -> Result<(), Status> {
        if created && self.sent.is_empty() {
            journal.not_sent().await.map_err(|why| {
                Status::NeedsInput(
                    why,
                    "the browser refused the write, but its reservation could not be cleared"
                        .into(),
                )
            })?;
        }
        Ok(())
    }

    pub fn dispatched(&mut self, control: Activation) {
        self.sent.push(control);
    }

    pub async fn observed(&self, driver: &impl Driver) -> Option<String> {
        self.proof
            .fresh(driver, &self.baseline)
            .await
            .ok()
            .flatten()
    }

    pub async fn poll(&self, driver: &impl Driver, until: Instant) -> Option<String> {
        while !driver.stopped() && Instant::now() < until {
            if let Ok(Ok(Some(line))) =
                timeout_at(until, self.proof.fresh(driver, &self.baseline)).await
            {
                return Some(line);
            }
            let interval = (self.budget / 10).min(Duration::from_millis(500));
            tokio::time::sleep_until(until.min(Instant::now() + interval)).await;
        }
        None
    }
}

#[cfg(test)]
mod tests;
