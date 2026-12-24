//! The per-call write barrier. Reconcile the previous run before looking at
//! task handoff state. Checking a late record never consumes another decision.
use super::{ToolResult, Value, already_handed_back, json};
use crate::db::pursue_writes::{Reservation, Store};
use browseros_core::{BrowserView, DEFAULT_PROFILE_DIRECTORY, PageId, pages::PageInfo};
use browseros_decide::{
    drive::Driver,
    proof::{Expect, Proof},
    pursue::{Oracle, Outcome, advance_verified},
    run::Run,
    writer::Writer,
};
use std::{sync::Arc, time::Duration};
use url::Url;

pub(super) struct Options {
    proof: Proof,
    after_check: bool,
}

fn strings(value: &Value) -> Result<Vec<String>, &'static str> {
    let invalid = "expected a nonempty string or a nonempty list of nonempty strings";
    let values = value
        .as_array()
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
    if values.is_empty() {
        return Err(invalid);
    }
    values
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .ok_or(invalid)
        })
        .collect()
}

pub(super) fn parse(args: &Value) -> Result<Options, &'static str> {
    let identified_by = args
        .get("identifiedBy")
        .map(strings)
        .transpose()?
        .unwrap_or_default();
    let expect = match args.get("expect") {
        None => None,
        Some(value) => {
            let invalid = "expect needs exactly at and text";
            let fields = value
                .as_object()
                .filter(|obj| obj.len() == 2)
                .ok_or(invalid)?;
            let at = fields
                .get("at")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|at| !at.is_empty())
                .ok_or(invalid)?;
            Some(Expect {
                at: at.into(),
                text: strings(fields.get("text").ok_or(invalid)?)?,
            })
        }
    };
    let after_check = match args.get("afterCheck") {
        None => false,
        Some(value) => value.as_bool().ok_or("afterCheck must be a boolean")?,
    };
    Ok(Options {
        proof: Proof {
            identified_by,
            expect,
        },
        after_check,
    })
}

/// Profile handles and contexts can change after a browser restart. Use the
/// captured profile directory, then a page's profile, then the legacy default.
pub(crate) async fn profile_directory(
    view: &BrowserView,
    page: Option<&PageInfo>,
) -> Option<String> {
    match view.scope().ok()? {
        Some(scope) => Some(scope.profile.directory.clone()),
        None => match page.and_then(|info| info.browser_profile_id.as_ref()) {
            Some(id) => view
                .list_profiles()
                .await
                .ok()?
                .into_iter()
                .find(|profile| &profile.browser_profile_id == id)
                .map(|profile| profile.directory),
            None => Some(DEFAULT_PROFILE_DIRECTORY.into()),
        },
    }
}

pub(super) async fn site(view: &BrowserView, page: PageId) -> Option<(String, String)> {
    let info = view.page(page).await.ok()?;
    let profile = profile_directory(view, Some(&info)).await?;
    Some((profile, info.url))
}

pub(super) struct Call<'a> {
    pub store: &'a Arc<Store>,
    pub page: i64,
    pub profile: String,
    pub url: String,
    pub used: bool,
    pub options: Options,
    pub budget: Duration,
}

impl Call<'_> {
    pub async fn run(
        mut self,
        driver: &impl Driver,
        oracle: &impl Oracle,
        writer: Option<&impl Writer>,
        run: Run,
    ) -> Result<Outcome, ToolResult> {
        if let Err(why) = self.options.proof.resolve(&self.url) {
            return Err(ToolResult::error(why));
        }
        let origin = Url::parse(&self.url)
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_default();
        let reservation = self.store.site(self.profile.clone(), origin);
        if self.options.proof.expect.is_some()
            && !self.options.proof.identified_by.is_empty()
            && !reservation.claim()
        {
            return Err(self.unresolved());
        }
        self.reconcile(&reservation, driver).await?;
        if self.used {
            return Err(already_handed_back(self.page));
        }
        let outcome = advance_verified(
            oracle,
            driver,
            writer,
            run,
            self.options.proof,
            self.budget,
            &reservation,
        )
        .await;
        // A failed cleanup leaves the row fail-closed. The next call will
        // recover from the same evidence, even if this reply was lost.
        if outcome.confirmed_by.is_some() && reservation.confirmed().await.is_err() {
            tracing::warn!("could not clear confirmed Pursue write");
        }
        Ok(outcome)
    }

    async fn reconcile(
        &self,
        reservation: &Reservation,
        driver: &impl Driver,
    ) -> Result<(), ToolResult> {
        let Some((id, mut previous)) = reservation
            .previous()
            .await
            .map_err(|_| self.unresolved())?
        else {
            return Ok(());
        };
        if !reservation.claim() {
            return Err(self.unresolved());
        }
        previous
            .proof
            .resolve(&self.url)
            .map_err(|_| self.unresolved())?;
        let line = tokio::time::timeout(
            self.budget,
            previous.proof.fresh(driver, &previous.baseline),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| self.unresolved())?;
        if driver.stopped() || (line.is_none() && !self.options.after_check) {
            return Err(self.unresolved());
        }
        if !reservation.clear(&id).await.unwrap_or(false) {
            return Err(self.unresolved());
        }
        if previous.proof == self.options.proof
            && let Some(line) = line
        {
            let said = "The earlier write is already present. No action was sent.";
            return Err(ToolResult::text(
                said,
                Some(json!({
                    "page":self.page,"url":self.url,"outcome":"completed","status":"already_present",
                    "said":said,"confirmed":true,"confirmedBy":line,"actions":0,"decisions":0,
                    "story":[],"remaining":null,"jevTokens":0,"writerCalls":0
                })),
            ));
        }
        Ok(())
    }

    fn unresolved(&self) -> ToolResult {
        let said =
            "An earlier write may still land. Check the result yourself before trying again.";
        ToolResult::text(
            said,
            Some(json!({
                "page":self.page,"url":self.url,"outcome":"handed_back","status":"write_unresolved",
                "said":said,"confirmed":false,"actions":0,"decisions":0,"continueWith":"run",
                "story":[],"remaining":null,"jevTokens":0,"writerCalls":0
            })),
        )
    }
}

#[cfg(test)]
mod tests;
