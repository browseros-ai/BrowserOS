//! A shared page reservation for operations that drive a tab outside the dispatcher.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use browseros_core::TabId;
use neo_trace::{Effect, OperationId};

use crate::dispatch::{ErrorCode, Listing, OperationError, Policy, PolicyCheck};

/// A solve tolerates reads while it drives a tab. A host write has exclusive control.
/// Both reserve before sending anything, so competing operations fail as unsent.
#[derive(Default)]
pub(crate) struct PageClaims {
    /// Keyed by tab, like every rule's input (`PolicyCheck::tab`).
    held: Mutex<HashMap<TabId, Holder>>,
}

#[derive(Clone, Copy)]
struct Holder {
    operation: OperationId,
    /// Absent for a CAPTCHA solve.
    host_method: Option<&'static str>,
}

/// One operation's hold on its tabs. Dropping it releases them, also when the op is cut short by
/// the run's stop or its task is aborted, because the op's future owns it.
#[must_use]
pub(crate) struct PageClaim {
    claims: Arc<PageClaims>,
    tabs: Vec<TabId>,
    holder: OperationId,
}

impl PageClaims {
    /// Claims `tab` for the solve `holder`, or names the op that already holds it.
    pub(crate) fn try_claim(
        self: &Arc<Self>,
        tab: TabId,
        holder: OperationId,
    ) -> Result<PageClaim, OperationError> {
        self.reserve(&[tab], holder, None)
    }

    #[cfg(feature = "hosted-run")]
    pub(crate) fn claim_host(
        self: &Arc<Self>,
        tabs: &[TabId],
        holder: OperationId,
        method: &'static str,
    ) -> Result<PageClaim, OperationError> {
        self.reserve(tabs, holder, Some(method))
    }

    fn reserve(
        self: &Arc<Self>,
        tabs: &[TabId],
        holder: OperationId,
        host_method: Option<&'static str>,
    ) -> Result<PageClaim, OperationError> {
        // If any tab is busy, leave every reservation unchanged.
        let mut held = self.lock();
        if let Some(existing) = tabs.iter().find_map(|tab| held.get(tab)) {
            return Err(busy(*existing));
        }
        for &tab in tabs {
            held.insert(
                tab,
                Holder {
                    operation: holder,
                    host_method,
                },
            );
        }
        Ok(PageClaim {
            claims: Arc::clone(self),
            tabs: tabs.to_vec(),
            holder,
        })
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<TabId, Holder>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Policy for PageClaims {
    /// Refuses competing operations, including raw CDP writes across tabs.
    fn check(&self, check: &PolicyCheck<'_>) -> Result<(), OperationError> {
        // Browser and Target commands can reach every tab even on another page's session.
        // Hidden CDP is disabled and must reach its own cdp_unavailable refusal.
        // Already-sent replies are rechecked as reads and must still be released.
        if check.method.name == "neo.cdp"
            && check.method.listing != Listing::Hidden
            && check.method.effect == Effect::Write
        {
            return self
                .lock()
                .values()
                .find(|holder| holder.operation != check.operation)
                .map_or(Ok(()), |holder| Err(busy(*holder)));
        }
        let Some(tab) = check.tab else { return Ok(()) };
        match self.lock().get(&tab) {
            Some(holder)
                if holder.operation != check.operation
                    && (holder.host_method.is_some() || check.method.effect == Effect::Write) =>
            {
                Err(busy(*holder))
            }
            Some(_) | None => Ok(()),
        }
    }
}

impl Drop for PageClaim {
    fn drop(&mut self) {
        let mut held = self.claims.lock();
        // Only its own hold: the entry is replaced by nothing else while it lives, but a claim
        // never removes a hold it does not own.
        for tab in &self.tabs {
            if held
                .get(tab)
                .is_some_and(|entry| entry.operation == self.holder)
            {
                held.remove(tab);
            }
        }
    }
}

fn busy(holder: Holder) -> OperationError {
    let method = holder.host_method.unwrap_or("neo.solveCaptcha");
    let holder = holder.operation;
    OperationError::script(
        ErrorCode::PAGE_BUSY,
        format_args!(
            "{method} (operation {holder}) is working on this page; await it, then look at the page again"
        ),
    )
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::sync::Arc;

    use browseros_core::TabId;
    use neo_trace::{Effect, OperationId, RunId};

    use super::PageClaims;
    use crate::dispatch::{Caller, ErrorCode, Listing, MethodSpec, Policy, PolicyCheck};

    fn check(
        claims: &PageClaims,
        effect: Effect,
        tab: Option<TabId>,
        operation: OperationId,
    ) -> Result<(), ErrorCode> {
        let method = MethodSpec::new("test.op", effect);
        claims
            .check(&PolicyCheck {
                method: &method,
                caller: Caller::Script,
                tab,
                operation,
                lock_pass: None,
            })
            .map_err(|error| error.code())
    }

    #[test]
    fn a_claimed_tab_refuses_other_writes_until_the_claim_drops() {
        let claims = Arc::new(PageClaims::default());
        let run = RunId::new();
        let (solve, click) = (OperationId::new(run, 1), OperationId::new(run, 2));
        let tab = TabId(7);
        let claim = claims.try_claim(tab, solve);
        assert!(claim.is_ok(), "a free tab is claimed");
        assert_eq!(
            claims.try_claim(tab, click).err().map(|e| e.code()),
            Some(ErrorCode::PAGE_BUSY),
            "a second solve learns which op holds the tab"
        );
        assert_eq!(
            check(&claims, Effect::Write, Some(tab), click),
            Err(ErrorCode::PAGE_BUSY)
        );
        assert_eq!(
            check(&claims, Effect::Write, Some(tab), solve),
            Ok(()),
            "the solve's own recheck passes"
        );
        assert_eq!(
            check(&claims, Effect::Read, Some(tab), click),
            Ok(()),
            "reads pass"
        );
        assert_eq!(
            check(&claims, Effect::Write, Some(TabId(8)), click),
            Ok(()),
            "other tabs are free"
        );
        drop(claim);
        assert_eq!(
            check(&claims, Effect::Write, Some(tab), click),
            Ok(()),
            "the claim ends with the solve's op"
        );
    }

    #[test]
    fn enabled_cdp_respects_every_other_claim_and_their_release() -> Result<(), Box<dyn Error>> {
        let claims = Arc::new(PageClaims::default());
        let run = RunId::new();
        let (solve, other) = (OperationId::new(run, 1), OperationId::new(run, 2));
        let own = claims
            .try_claim(TabId(7), solve)
            .map_err(|holder| format!("tab 7 already claimed by {holder}"))?;
        let foreign = claims
            .try_claim(TabId(8), other)
            .map_err(|holder| format!("tab 8 already claimed by {holder}"))?;
        let method = MethodSpec {
            listing: Listing::Own("neo.cdp"),
            ..MethodSpec::new("neo.cdp", Effect::Write)
        };
        let check = |tab, operation| {
            claims
                .check(&PolicyCheck {
                    method: &method,
                    caller: Caller::Script,
                    tab,
                    operation,
                    lock_pass: None,
                })
                .map_err(|error| error.code())
        };
        for tab in [None, Some(TabId(7)), Some(TabId(8)), Some(TabId(9))] {
            assert_eq!(
                check(tab, solve),
                Err(ErrorCode::PAGE_BUSY),
                "raw CDP reaches another solve's tab even through its holder's own page"
            );
        }
        drop(foreign);
        for tab in [None, Some(TabId(7)), Some(TabId(9))] {
            assert_eq!(check(tab, solve), Ok(()), "an op may pass its own claim");
            assert_eq!(check(tab, other), Err(ErrorCode::PAGE_BUSY));
        }
        drop(own);
        for tab in [None, Some(TabId(7)), Some(TabId(9))] {
            assert_eq!(check(tab, other), Ok(()), "release restores raw CDP");
        }
        Ok(())
    }
}
