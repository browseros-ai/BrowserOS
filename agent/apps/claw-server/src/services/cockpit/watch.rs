//! Watch keeps the claim and native incarnation from the live snapshot together.
//! Only an opaque discriminator travels to the cockpit. It does not grant ownership.
use crate::{db::entities::session_tabs, services::sessions::TargetBindings};
use browseros_core::{
    BrowserContextId, BrowserProfileId, BrowserProfileInfo, DEFAULT_PROFILE_DIRECTORY,
    TargetBinding, TargetId, TargetSource, WindowId, WindowSelection, pages::PageInfo,
    profiles::unbound_profile,
};
use sha2::{Digest, Sha256};

/// The live list can describe an observed tab without granting a jump to it.
pub(crate) struct WatchAccess<'a> {
    pub bindings: &'a TargetBindings,
    pub sdk: bool,
    pub profile_choice: bool,
}

impl WatchAccess<'_> {
    pub(crate) fn is_implicit(
        &self,
        profiles: &[BrowserProfileInfo],
        profile: &BrowserProfileInfo,
    ) -> bool {
        unbound_profile(profiles, !self.profile_choice).is_some_and(|selected| {
            selected.loaded
                && selected.browser_profile_id == profile.browser_profile_id
                && selected.browser_context_id == profile.browser_context_id
                && selected.directory == profile.directory
        })
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct WatchTarget {
    claim: i64,
    tab: i64,
    target: TargetId,
    pub profile: BrowserProfileId,
    pub context: BrowserContextId,
    pub window: WindowId,
    pub epoch: u64,
}

impl WatchTarget {
    pub(crate) fn claimed(row: &session_tabs::Model, page: &PageInfo, epoch: u64) -> Option<Self> {
        if row.tab_id != page.tab_id.0
            || row.opened_target_id.as_deref()? != page.target_id.as_str()
            || page.target_id.as_str().is_empty()
        {
            return None;
        }
        let target = Self {
            claim: row.id,
            tab: row.tab_id,
            target: page.target_id.clone(),
            profile: page.browser_profile_id.clone()?,
            context: page.live_browser_context_id.clone()?,
            window: page.window_id?,
            epoch,
        };
        (target.tab > 0
            && target.window.0 > 0
            && !target.profile.as_str().is_empty()
            && !target.context.as_str().is_empty())
        .then_some(target)
    }

    pub(crate) fn saved_profile<'a>(
        &self,
        profiles: &'a [BrowserProfileInfo],
    ) -> Option<&'a BrowserProfileInfo> {
        let mut matches = profiles.iter().filter(|p| {
            p.browser_profile_id == self.profile
                || p.browser_context_id.as_ref() == Some(&self.context)
        });
        let profile = matches.next()?;
        (matches.next().is_none()
            && profile.loaded
            && !profile.directory.is_empty()
            && profile.browser_profile_id == self.profile
            && profile.browser_context_id.as_ref() == Some(&self.context))
        .then_some(profile)
    }

    // Only an unbound task can use core's implicit account. An SDK claim
    // outside it needs profile choice even when it has no saved selection.
    pub(crate) fn source(
        &self,
        access: &WatchAccess<'_>,
        binding: Option<&TargetBinding>,
        profiles: &[BrowserProfileInfo],
        profile: &BrowserProfileInfo,
    ) -> Option<TargetSource> {
        if let Some(binding) = binding {
            let intent = &binding.intent;
            return ((access.profile_choice || profile.directory == DEFAULT_PROFILE_DIRECTORY)
                && intent.browser_profile_id == self.profile
                && intent.directory == profile.directory
                && !matches!(intent.window, Some(WindowSelection::Pinned { window_id }) if window_id != self.window))
                .then_some(TargetSource::Explicit);
        }
        if access.is_implicit(profiles, profile) {
            return Some(TargetSource::Default);
        }
        (access.sdk && access.profile_choice).then_some(TargetSource::Explicit)
    }

    pub(crate) fn token(&self, session: &str, revision: u64, directory: &str) -> Option<String> {
        // Restarting the sidecar invalidates old snapshots even if native handles repeat.
        static INSTANCE: std::sync::LazyLock<ulid::Ulid> =
            std::sync::LazyLock::new(ulid::Ulid::new);
        let bytes = serde_json::to_vec(&(session, revision, directory, self)).ok()?;
        let digest = Sha256::new()
            .chain_update(INSTANCE.to_bytes())
            .chain_update(bytes)
            .finalize();
        Some(format!("{digest:x}"))
    }
}
