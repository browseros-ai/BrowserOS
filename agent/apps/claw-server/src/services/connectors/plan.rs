//! Plan gating rules for connectors, kept strictly separate from per-account access.
//!
//! This is the single place plans and connectors meet (design 7.7). Nothing is gated in v1
//! (`RULES` sets every tier to `Tier::Free`); gating any capability later is a one-word
//! edit to [`RULES`]. Plan checks always run before touching any account row, and listing
//! accounts, reconnecting, and disconnecting are never plan-gated.

/// Plan tier required for a connector capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Free,
    Ultrafast,
}

/// Declarative plan requirements passed into `Connectors::new`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanRules {
    pub use_connectors: Tier,
    pub extra_accounts: Tier,
    pub changes: Tier,
}

/// Default v1 plan rules: every capability is available on Free.
pub const RULES: PlanRules = PlanRules {
    use_connectors: Tier::Free,
    extra_accounts: Tier::Free,
    changes: Tier::Free,
};

/// Capability being checked against [`PlanRules`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanAsk {
    /// Searching actions or running any connector call.
    UseConnectors,
    /// Adding more than one account to a connector.
    ExtraAccount,
    /// Running an action whose effect is `change` (unreviewed read or change).
    Change,
}

/// Returned when a capability requires a plan tier the computer does not currently have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanRefusal {
    pub ask: PlanAsk,
    pub required: Tier,
}

impl PlanRefusal {
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self.ask {
            PlanAsk::UseConnectors => "Using connectors requires the Ultrafast plan.",
            PlanAsk::ExtraAccount => {
                "Connecting more than one account per app requires the Ultrafast plan."
            }
            PlanAsk::Change => "Running connector changes requires the Ultrafast plan.",
        }
    }
}

/// Evaluates whether `ask` is permitted under `rules` given whether this computer currently
/// holds the Ultrafast feature (`billing::ULTRAFAST_FEATURE`).
pub(crate) const fn allows(
    rules: &PlanRules,
    has_ultrafast: bool,
    ask: PlanAsk,
) -> Result<(), PlanRefusal> {
    let required = match ask {
        PlanAsk::UseConnectors => rules.use_connectors,
        PlanAsk::ExtraAccount => rules.extra_accounts,
        PlanAsk::Change => rules.changes,
    };
    match required {
        Tier::Free => Ok(()),
        Tier::Ultrafast if has_ultrafast => Ok(()),
        Tier::Ultrafast => Err(PlanRefusal { ask, required }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rules_allow_everything_without_ultrafast() {
        assert_eq!(allows(&RULES, false, PlanAsk::UseConnectors), Ok(()));
        assert_eq!(allows(&RULES, false, PlanAsk::ExtraAccount), Ok(()));
        assert_eq!(allows(&RULES, false, PlanAsk::Change), Ok(()));
    }

    #[test]
    fn ultrafast_rules_refuse_without_feature_and_allow_with_it() {
        let gated = PlanRules {
            use_connectors: Tier::Ultrafast,
            extra_accounts: Tier::Ultrafast,
            changes: Tier::Ultrafast,
        };
        for ask in [
            PlanAsk::UseConnectors,
            PlanAsk::ExtraAccount,
            PlanAsk::Change,
        ] {
            assert_eq!(
                allows(&gated, false, ask),
                Err(PlanRefusal {
                    ask,
                    required: Tier::Ultrafast,
                })
            );
            assert_eq!(allows(&gated, true, ask), Ok(()));
        }
    }
}
