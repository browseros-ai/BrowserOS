//! Persists browser selection for a logical task independently of transport lifetimes.
//! Successor handles alias one canonical record, so an old handle observes later rebinds.
//! Only intent and correlation are stored here; native profiles, views and ownership stay elsewhere.

use crate::{
    error::{AppError, AppResult},
    ids::SessionId,
    storage::JsonStore,
};
use browseros_core::target::{TargetBinding, TargetIntent};
use browseros_mcp::TargetStore;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::Mutex;

const FILE: &str = "target-bindings.json";

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Records {
    tasks: BTreeMap<SessionId, Record>,
    aliases: BTreeMap<SessionId, SessionId>,
    /// A group is an existing task-correlation handle on legacy transports.
    groups: BTreeMap<String, SessionId>,
    /// Reserved before a session is published, including tasks that never select a target.
    /// Keep these separate from `tasks`: a reservation must not establish target intent or
    /// prevent a legacy reconnect from adopting its existing tab group's task.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    reserved_handles: BTreeSet<SessionId>,
    /// The server boot that last wrote this file. Set in memory on load and persisted
    /// with this boot's first mutation, so a later boot can tell "this page predates
    /// my restart" from "this page was closed in my boot".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    boot: Option<BootRecord>,
    /// Last-known pages per tab group (page/tab/target ids, url, title), refreshed on
    /// create/navigate and reconciled against the live browser when a reconnecting
    /// client reattaches by groupId. This is what lets a session survive a server
    /// restart instead of orphaning its pages with a bare "Unknown page".
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    group_pages: BTreeMap<String, Vec<GroupPage>>,
}

/// One server process's identity, stamped into the bindings file on load.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BootRecord {
    boot_id: String,
    started_at_ms: i64,
}

/// One page as last seen in a tab group. `boot_id` is the boot that last recorded or
/// reconciled it live; a page whose boot differs from the current boot predates this
/// server process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupPage {
    pub page_id: u32,
    pub tab_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default = "default_true")]
    pub live: bool,
    pub boot_id: String,
    pub updated_at_ms: i64,
}

fn default_true() -> bool {
    true
}

/// A page observation handed to the persistence layer by an effect.
#[derive(Clone, Debug)]
pub(crate) struct GroupPageInput {
    pub page_id: u32,
    pub tab_id: i64,
    pub target_id: Option<String>,
    pub url: String,
    pub title: String,
}

impl GroupPageInput {
    fn to_group_page(&self, boot_id: &str, updated_at_ms: i64) -> GroupPage {
        GroupPage {
            page_id: self.page_id,
            tab_id: self.tab_id,
            target_id: self.target_id.clone(),
            url: self.url.clone(),
            title: self.title.clone(),
            live: true,
            boot_id: boot_id.to_string(),
            updated_at_ms,
        }
    }
}

/// How a reconcile matched persisted pages against the live browser.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReconcileReport {
    /// Matched by target id, page id or tab id.
    pub matched: usize,
    /// Matched by (group, url) after the browser restarted and ids changed.
    pub remapped: usize,
    /// Persisted but no longer live; kept (live=false) so errors can name the last url.
    pub stale: usize,
    /// Live in the group but never persisted; adopted (self-heal).
    pub discovered: usize,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    current_session: SessionId,
    binding: Option<TargetBinding>,
    revision: u64,
    stopped: bool,
    updated_at_ms: i64,
}

impl Record {
    fn new(session: &SessionId) -> Self {
        Self {
            current_session: session.clone(),
            binding: None,
            revision: 0,
            stopped: false,
            updated_at_ms: crate::clock::now_epoch_ms(),
        }
    }

    fn require_live(&self) -> AppResult<()> {
        if self.stopped {
            return Err(AppError::Internal(
                "BrowserOS neo session was stopped and will not resume".into(),
            ));
        }
        Ok(())
    }

    fn next_revision(&self) -> AppResult<u64> {
        self.revision.checked_add(1).ok_or_else(|| {
            AppError::Internal("target_reselect_required: target revision exhausted".into())
        })
    }
}

impl Records {
    fn canonical<'a>(&'a self, session: &'a SessionId) -> &'a SessionId {
        self.aliases.get(session).unwrap_or(session)
    }

    fn record(&self, session: &SessionId) -> Option<&Record> {
        self.tasks.get(self.canonical(session))
    }

    fn ensure_record(&mut self, session: &SessionId) -> &mut Record {
        let canonical = self.canonical(session).clone();
        self.aliases
            .entry(session.clone())
            .or_insert(canonical.clone());
        self.tasks
            .entry(canonical)
            .or_insert_with(|| Record::new(session))
    }
}

/// Atomic host adapter for saved task intent and canonical successor correlation.
/// Records are deliberately small and retained indefinitely: age must never turn a
/// previously targeted or stopped handle into an unknown task that has lost its saved
/// selection (falling back to the default profile) or its stop.
pub struct TargetBindings {
    records: Mutex<Records>,
    store: JsonStore,
    /// This process's boot identity (see [`BootRecord`]).
    boot_id: String,
    started_at_ms: i64,
    /// The boot named in the file at load, when it was a different boot than this one.
    previous_boot_id: Option<String>,
}

/// Distinguishes boots that start within the same millisecond in one process (tests
/// load twice to simulate a restart).
static BOOT_COUNTER: AtomicU64 = AtomicU64::new(0);

impl TargetBindings {
    pub async fn load(store: JsonStore) -> AppResult<Arc<Self>> {
        let mut records = match store.read_json(FILE).await {
            Ok(records) => records,
            Err(AppError::StorageNotFound(_)) => Records::default(),
            Err(error) => return Err(error),
        };
        let started_at_ms = crate::clock::now_epoch_ms();
        let boot_id = format!(
            "{started_at_ms}-{}-{}",
            std::process::id(),
            BOOT_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let previous_boot_id = records
            .boot
            .as_ref()
            .map(|boot| boot.boot_id.clone())
            .filter(|previous| previous != &boot_id);
        records.boot = Some(BootRecord {
            boot_id: boot_id.clone(),
            started_at_ms,
        });
        // The boot record rides along in memory from here: the first persisted
        // mutation of this boot writes it with the rest of the records. Deliberately
        // no write at load — loading must stay read-only for a store whose file is, say,
        // a directory left for a person to look at (see the failed-reservation test).
        Ok(Arc::new(Self {
            records: Mutex::new(records),
            store,
            boot_id,
            started_at_ms,
            previous_boot_id,
        }))
    }

    /// This server process's boot identity.
    #[must_use]
    pub fn boot_id(&self) -> &str {
        &self.boot_id
    }

    /// When this server process booted, epoch milliseconds.
    #[must_use]
    pub fn started_at_ms(&self) -> i64 {
        self.started_at_ms
    }

    /// The boot that wrote the bindings file before this one, when the file survived
    /// a restart into this boot.
    #[must_use]
    pub fn previous_boot_id(&self) -> Option<&str> {
        self.previous_boot_id.as_deref()
    }

    /// Claims a new handle durably before its live session or audit row is published.
    /// The check and reservation share the persistence lock, so concurrent mints cannot
    /// take the same short id and a restart cannot recycle an old task's handle.
    pub(crate) async fn reserve_handle(&self, handle: &SessionId) -> AppResult<bool> {
        let mut records = self.records.lock().await;
        if records.reserved_handles.contains(handle)
            || records.tasks.contains_key(handle)
            || records.aliases.contains_key(handle)
            || records
                .tasks
                .values()
                .any(|record| &record.current_session == handle)
        {
            return Ok(false);
        }
        let mut next = records.clone();
        next.reserved_handles.insert(handle.clone());
        self.store.write_json(FILE, &next).await?;
        *records = next;
        Ok(true)
    }

    pub async fn get(&self, session: &SessionId) -> Option<TargetBinding> {
        self.records
            .lock()
            .await
            .record(session)
            .and_then(|record| record.binding.clone())
    }

    pub(crate) async fn binding_for_execution(
        &self,
        session: &SessionId,
    ) -> AppResult<Option<TargetBinding>> {
        let records = self.records.lock().await;
        let Some(record) = records.record(session) else {
            return Ok(None);
        };
        record.require_live()?;
        Ok(record.binding.clone())
    }

    pub(crate) async fn is_stopped(&self, session: &SessionId) -> bool {
        self.records
            .lock()
            .await
            .record(session)
            .is_some_and(|record| record.stopped)
    }

    /// The latest successor is a live-map lookup hint, never authority to forget intent.
    pub(crate) async fn current_session(&self, session: &SessionId) -> Option<SessionId> {
        self.records
            .lock()
            .await
            .record(session)
            .map(|record| record.current_session.clone())
    }

    /// Durable logical-task identity shared by all successor handles. Outputs use this
    /// key so idle expiry/restart can replace a live session without changing ownership.
    pub(crate) async fn canonical_task(&self, session: &SessionId) -> SessionId {
        self.records.lock().await.canonical(session).clone()
    }

    pub async fn set(&self, session: &SessionId, intent: TargetIntent) -> AppResult<TargetBinding> {
        let mut records = self.records.lock().await;
        let mut next = records.clone();
        let record = next.ensure_record(session);
        record.require_live()?;
        let binding = TargetBinding {
            intent,
            revision: record.next_revision()?,
        };
        record.revision = binding.revision;
        record.binding = Some(binding.clone());
        record.updated_at_ms = crate::clock::now_epoch_ms();
        // Serialize writers through rename and publish memory only after persistence.
        // A failed write must not acknowledge a selection or invalidate the last good one.
        self.store.write_json(FILE, &next).await?;
        *records = next;
        Ok(binding)
    }

    pub async fn clear(&self, session: &SessionId) -> AppResult<()> {
        let mut records = self.records.lock().await;
        let mut next = records.clone();
        let record = next.ensure_record(session);
        record.require_live()?;
        record.revision = record.next_revision()?;
        record.binding = None;
        record.updated_at_ms = crate::clock::now_epoch_ms();
        self.store.write_json(FILE, &next).await?;
        *records = next;
        Ok(())
    }

    /// CAS successor adoption. Aliases point directly at the original task, never at a
    /// copied binding: copying would let an old alias resurrect a superseded selection.
    pub async fn inherit(
        &self,
        from: &SessionId,
        to: &SessionId,
    ) -> AppResult<Option<TargetBinding>> {
        let mut records = self.records.lock().await;
        if let Some(record) = records.record(from) {
            record.require_live()?;
        }
        if let Some(record) = records.record(to) {
            record.require_live()?;
            return Ok(record.binding.clone());
        }
        let mut next = records.clone();
        next.ensure_record(from);
        let canonical = next.canonical(from).clone();
        next.aliases.insert(to.clone(), canonical.clone());
        let record = next
            .tasks
            .get_mut(&canonical)
            .ok_or_else(|| AppError::Internal("target task missing".into()))?;
        record.current_session = to.clone();
        record.updated_at_ms = crate::clock::now_epoch_ms();
        let binding = record.binding.clone();
        self.store.write_json(FILE, &next).await?;
        *records = next;
        Ok(binding)
    }

    /// Stop releases the native selection but keeps a durable marker for every alias.
    /// No profile unloading, window closure or ownership mutation occurs in this module.
    pub async fn forget(&self, session: &SessionId) -> AppResult<()> {
        let mut records = self.records.lock().await;
        let mut next = records.clone();
        let record = next.ensure_record(session);
        record.binding = None;
        record.stopped = true;
        record.updated_at_ms = crate::clock::now_epoch_ms();
        self.store.write_json(FILE, &next).await?;
        *records = next;
        Ok(())
    }

    pub async fn sweep(&self, _now_ms: i64) -> AppResult<usize> {
        // Views are per-call and never retained here. Keeping intent/aliases is what
        // makes a 30-day reconnect fail closed after native restart instead of unbinding.
        Ok(0)
    }

    pub(crate) async fn remember_group(&self, session: &SessionId, group: &str) -> AppResult<()> {
        let mut records = self.records.lock().await;
        let canonical = records.canonical(session).clone();
        if records.groups.get(group) == Some(&canonical) {
            return Ok(());
        }
        let mut next = records.clone();
        // A group already being created may finish during Stop teardown. Keep its
        // correlation pointed at the stopped task so reconnecting cannot revive it.
        next.ensure_record(session);
        next.groups.insert(group.to_string(), canonical);
        self.store.write_json(FILE, &next).await?;
        *records = next;
        Ok(())
    }

    pub(crate) async fn owns_group(&self, session: &SessionId, group: &str) -> bool {
        let records = self.records.lock().await;
        records
            .groups
            .get(group)
            .is_some_and(|owner| owner == records.canonical(session))
    }

    /// Resolve the legacy group correlation before capture or tab creation. A caller
    /// that already chose a different task must explicitly reselect rather than borrow
    /// an old group's targeting as an accidental side effect of browser mutation.
    pub(crate) async fn correlate_group(&self, session: &SessionId, group: &str) -> AppResult<()> {
        let mut records = self.records.lock().await;
        let Some(canonical) = records.groups.get(group).cloned() else {
            return Ok(());
        };
        let source = records.tasks.get(&canonical).ok_or_else(|| {
            AppError::Internal("target_reselect_required: group task identity is missing".into())
        })?;
        if records.record(session).is_some() {
            if records.canonical(session) == &canonical {
                source.require_live()?;
                return Ok(());
            }
            if let Some(current) = records.record(session)
                && current.revision > 0
            {
                // Explicit set/clear selected this task's routing already. It may
                // borrow a group without adopting that group's task or its ownership.
                current.require_live()?;
                return Ok(());
            }
            return Err(AppError::Internal("target_reselect_required: group belongs to another task; select its profile explicitly".into()));
        }
        source.require_live()?;
        let mut next = records.clone();
        next.aliases.insert(session.clone(), canonical.clone());
        if let Some(record) = next.tasks.get_mut(&canonical) {
            record.current_session = session.clone();
            record.updated_at_ms = crate::clock::now_epoch_ms();
        }
        self.store.write_json(FILE, &next).await?;
        *records = next;
        Ok(())
    }

    /// Records (or refreshes) one page of a tab group and persists it now, on this
    /// mutation. Persisting per mutation — not only at shutdown — is what makes the
    /// mapping survive a hard kill (watchdog/systemd SIGKILL after the stop budget):
    /// a failed write keeps the last-good records in memory and in the file, exactly
    /// like [`TargetBindings::set`], and surfaces as an error for the caller to log.
    pub(crate) async fn record_group_page(
        &self,
        group: &str,
        input: GroupPageInput,
    ) -> AppResult<()> {
        let mut records = self.records.lock().await;
        let mut next = records.clone();
        let page = input.to_group_page(&self.boot_id, crate::clock::now_epoch_ms());
        let pages = next.group_pages.entry(group.to_string()).or_default();
        match pages
            .iter_mut()
            .find(|existing| existing.page_id == page.page_id)
        {
            Some(slot) => *slot = page,
            None => pages.push(page),
        }
        pages.sort_by_key(|page| page.page_id);
        self.store.write_json(FILE, &next).await?;
        *records = next;
        Ok(())
    }

    /// Refreshes a page whose group the caller does not know (e.g. a navigation),
    /// in whichever group already holds it. A page no group holds is a no-op: the
    /// group-assigning effects record those.
    pub(crate) async fn record_page_seen(&self, input: GroupPageInput) -> AppResult<()> {
        let mut records = self.records.lock().await;
        let Some(group) = records
            .group_pages
            .iter()
            .find(|(_, pages)| pages.iter().any(|page| page.page_id == input.page_id))
            .map(|(group, _)| group.clone())
        else {
            return Ok(());
        };
        let mut next = records.clone();
        let page = input.to_group_page(&self.boot_id, crate::clock::now_epoch_ms());
        if let Some(slot) = next
            .group_pages
            .get_mut(&group)
            .and_then(|pages| pages.iter_mut().find(|p| p.page_id == page.page_id))
        {
            *slot = page;
        }
        self.store.write_json(FILE, &next).await?;
        *records = next;
        Ok(())
    }

    /// Drops a closed page from its group's persisted pages.
    pub(crate) async fn forget_group_page(&self, page_id: u32) -> AppResult<()> {
        let mut records = self.records.lock().await;
        if !records
            .group_pages
            .values()
            .any(|pages| pages.iter().any(|page| page.page_id == page_id))
        {
            return Ok(());
        }
        let mut next = records.clone();
        next.group_pages.retain(|_, pages| {
            pages.retain(|page| page.page_id != page_id);
            !pages.is_empty()
        });
        self.store.write_json(FILE, &next).await?;
        *records = next;
        Ok(())
    }

    /// Drops a closed group's persisted pages.
    pub(crate) async fn forget_group(&self, group: &str) -> AppResult<()> {
        let mut records = self.records.lock().await;
        if !records.group_pages.contains_key(group) {
            return Ok(());
        }
        let mut next = records.clone();
        next.group_pages.remove(group);
        self.store.write_json(FILE, &next).await?;
        *records = next;
        Ok(())
    }

    /// The persisted pages of a group, in page-id order: what a reconnecting client
    /// reattaches to after passing the group id on `tabs action="new"`. The read API
    /// for the reattach surface (and these tests); recording/reconcile do not need it.
    #[allow(dead_code)]
    pub(crate) async fn group_pages(&self, group: &str) -> Vec<GroupPage> {
        self.records
            .lock()
            .await
            .group_pages
            .get(group)
            .cloned()
            .unwrap_or_default()
    }

    /// Rebuilds one group's persisted pages from the live browser, for a reconnect
    /// that is reattaching by group id. Match order per persisted page: target id,
    /// then page/tab id, then (group, url) — the last remaps ids when the browser
    /// itself restarted but the group and its urls survived. Persisted pages the
    /// browser no longer has stay as `live=false` (so a later error can name their
    /// last url); live pages never persisted are adopted. The reconciled view is
    /// persisted before returning.
    pub(crate) async fn reconcile_group(
        &self,
        group: &str,
        live: &[GroupPageInput],
    ) -> AppResult<ReconcileReport> {
        let mut records = self.records.lock().await;
        let mut next = records.clone();
        let now = crate::clock::now_epoch_ms();
        let mut report = ReconcileReport::default();
        let mut consumed: Vec<usize> = Vec::new();
        let pages = next.group_pages.entry(group.to_string()).or_default();
        for page in pages.iter_mut() {
            let found = live.iter().enumerate().find(|(index, candidate)| {
                !consumed.contains(index)
                    && ((page.target_id.is_some() && candidate.target_id == page.target_id)
                        || candidate.page_id == page.page_id
                        || candidate.tab_id == page.tab_id)
            });
            let (matched_by_url, found) = match found {
                Some((index, candidate)) => (false, Some((index, candidate))),
                None => match live.iter().enumerate().find(|(index, candidate)| {
                    !consumed.contains(index) && candidate.url == page.url && !page.url.is_empty()
                }) {
                    Some((index, candidate)) => (true, Some((index, candidate))),
                    None => (false, None),
                },
            };
            match found {
                Some((index, candidate)) => {
                    consumed.push(index);
                    if matched_by_url {
                        report.remapped += 1;
                    } else {
                        report.matched += 1;
                    }
                    page.page_id = candidate.page_id;
                    page.tab_id = candidate.tab_id;
                    if candidate.target_id.is_some() {
                        page.target_id = candidate.target_id.clone();
                    }
                    page.url = candidate.url.clone();
                    page.title = candidate.title.clone();
                    page.live = true;
                    page.boot_id.clone_from(&self.boot_id);
                    page.updated_at_ms = now;
                }
                None => {
                    page.live = false;
                    report.stale += 1;
                }
            }
        }
        for (index, candidate) in live.iter().enumerate() {
            if !consumed.contains(&index) {
                pages.push(candidate.to_group_page(&self.boot_id, now));
                report.discovered += 1;
            }
        }
        pages.sort_by_key(|page| page.page_id);
        self.store.write_json(FILE, &next).await?;
        *records = next;
        Ok(report)
    }

    /// The typed restart message for a page this boot cannot resolve, or `None` when
    /// the failure is not a restart (the page was recorded in this boot, or this boot
    /// is not a restart over known state) and the plain "Unknown page" is correct.
    /// The message names when the server restarted, the page's group and last url
    /// when known, and the exact reattach call.
    pub(crate) async fn restarted_message(&self, page_id: u32) -> Option<String> {
        let records = self.records.lock().await;
        for (group, pages) in &records.group_pages {
            if let Some(page) = pages.iter().find(|page| page.page_id == page_id) {
                if page.boot_id == self.boot_id {
                    return None;
                }
                return Some(format!(
                    "server_restarted: neo server restarted at {} ms (boot {}); \
                     page {page_id} predates this boot (last url {} in tab group {group}); \
                     reattach with tabs action=\"new\" groupId={group}, then retry. \
                     This is not a closed page.",
                    self.started_at_ms, self.boot_id, page.url,
                ));
            }
        }
        // The page was never recorded here, but this boot restarted over persisted
        // groups: say so, and name the groups to reattach instead of guessing.
        let known: Vec<&String> = records
            .group_pages
            .iter()
            .filter(|(_, pages)| pages.iter().any(|page| page.boot_id != self.boot_id))
            .map(|(group, _)| group)
            .take(5)
            .collect();
        let first = known.first()?;
        Some(format!(
            "server_restarted: neo server restarted at {} ms (boot {}); \
             page {page_id} is not known to this boot (it may predate the restart); \
             reattach with tabs action=\"new\" groupId={first} \
             (persisted groups: {}), then retry. This is not a closed page.",
            self.started_at_ms,
            self.boot_id,
            known
                .iter()
                .map(|group| group.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        ))
    }
}

/// MCP management adapter pinned to the admitted logical task, not its transport.
pub struct ClawTargetStore {
    pub bindings: Arc<TargetBindings>,
    pub session: SessionId,
}

impl TargetStore for ClawTargetStore {
    fn get(&self) -> BoxFuture<'_, Result<Option<TargetBinding>, String>> {
        Box::pin(async move {
            self.bindings
                .binding_for_execution(&self.session)
                .await
                .map_err(|error| error.to_string())
        })
    }
    fn set(&self, intent: TargetIntent) -> BoxFuture<'_, Result<TargetBinding, String>> {
        Box::pin(async move {
            self.bindings
                .set(&self.session, intent)
                .await
                .map_err(|error| error.to_string())
        })
    }
    fn clear(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.bindings
                .clear(&self.session)
                .await
                .map_err(|error| error.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use browseros_core::BrowserProfileId;

    #[tokio::test]
    async fn handle_reservations_are_exclusive_and_survive_restart() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = JsonStore::new(dir.path().to_path_buf());
        let targets = TargetBindings::load(store.clone()).await?;
        let handle = SessionId::new("0123abcd");
        let (first, concurrent) = tokio::join!(
            targets.reserve_handle(&handle),
            targets.reserve_handle(&handle)
        );
        assert_ne!(first?, concurrent?, "only one caller can claim the handle");

        let restarted = TargetBindings::load(store).await?;
        assert!(!restarted.reserve_handle(&handle).await?);
        assert!(
            restarted
                .reserve_handle(&SessionId::new("00000001"))
                .await?
        );
        Ok(())
    }

    #[tokio::test]
    async fn handle_reservations_reject_retained_tasks_and_aliases_from_older_storage()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = JsonStore::new(dir.path().to_path_buf());
        let targets = TargetBindings::load(store.clone()).await?;
        let original = SessionId::new("00000001");
        let successor = SessionId::new("00000002");
        targets.set(&original, intent("eng")).await?;
        targets.inherit(&original, &successor).await?;
        targets.forget(&successor).await?;

        // With no reservations yet, this file has the pre-reservation storage shape.
        let restarted = TargetBindings::load(store).await?;
        assert!(!restarted.reserve_handle(&original).await?);
        assert!(!restarted.reserve_handle(&successor).await?);
        assert!(restarted.is_stopped(&original).await);
        Ok(())
    }

    #[tokio::test]
    async fn reserving_a_handle_does_not_block_legacy_group_recovery() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let targets = TargetBindings::load(JsonStore::new(dir.path().to_path_buf())).await?;
        let original = SessionId::new("old-transport");
        let selected = targets.set(&original, intent("eng")).await?;
        targets.remember_group(&original, "G1").await?;
        let reconnect = SessionId::new("00000001");
        assert!(targets.reserve_handle(&reconnect).await?);
        assert!(targets.current_session(&reconnect).await.is_none());

        targets.correlate_group(&reconnect, "G1").await?;
        assert_eq!(targets.get(&reconnect).await, Some(selected));
        assert_eq!(targets.canonical_task(&reconnect).await, original);
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_reservation_is_not_acknowledged_or_kept_in_memory() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = JsonStore::new(dir.path().to_path_buf());
        let targets = TargetBindings::load(store.clone()).await?;
        let handle = SessionId::new("00000001");
        tokio::fs::create_dir(store.resolve(FILE)?).await?;
        assert!(targets.reserve_handle(&handle).await.is_err());

        tokio::fs::remove_dir(store.resolve(FILE)?).await?;
        assert!(targets.reserve_handle(&handle).await?);
        Ok(())
    }

    fn intent(id: &str) -> TargetIntent {
        TargetIntent {
            browser_profile_id: BrowserProfileId::from(id.to_string()),
            directory: format!("Synthetic-{id}"),
            name: id.into(),
            window: None,
        }
    }

    #[tokio::test]
    async fn retained_group_correlation_recovers_intent_before_mutation_or_requires_selection()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = JsonStore::new(dir.path().to_path_buf());
        let bindings = TargetBindings::load(store.clone()).await?;
        let old = SessionId::new("old");
        let first = bindings.set(&old, intent("eng")).await?;
        bindings.remember_group(&old, "G1").await?;
        bindings.sweep(i64::MAX).await?;
        drop(bindings);
        let restarted = TargetBindings::load(store).await?;
        let reconnect = SessionId::new("reconnect");
        restarted.correlate_group(&reconnect, "G1").await?;
        assert_eq!(restarted.get(&reconnect).await, Some(first));
        let unrelated = SessionId::new("unrelated");
        assert_eq!(restarted.binding_for_execution(&unrelated).await?, None);
        // A previously adopted different unbound task is ambiguous, not a licence
        // to silently lose the targeted group's intent. Explicit selection recovers.
        let ambiguous = SessionId::new("ambiguous");
        restarted.inherit(&unrelated, &ambiguous).await?;
        let error = restarted
            .correlate_group(&ambiguous, "G1")
            .await
            .err()
            .ok_or_else(|| anyhow::anyhow!("ambiguous task adopted a group"))?;
        assert!(error.to_string().contains("target_reselect_required"));
        restarted.set(&ambiguous, intent("eng")).await?;
        restarted.correlate_group(&ambiguous, "G1").await?;
        assert!(
            !restarted.owns_group(&ambiguous, "G1").await,
            "explicit selection permits borrowing without ownership transfer"
        );
        Ok(())
    }

    #[tokio::test]
    async fn aliases_observe_rebind_clear_and_restart() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = JsonStore::new(dir.path().to_path_buf());
        let bindings = TargetBindings::load(store.clone()).await?;
        let old = SessionId::new("old");
        let successor = SessionId::new("successor");
        let first = bindings.set(&old, intent("eng")).await?;
        assert_eq!(bindings.inherit(&old, &successor).await?, Some(first));
        let next = bindings.set(&successor, intent("ops")).await?;
        assert_eq!(next.revision, 2);
        assert_eq!(bindings.get(&old).await, Some(next.clone()));
        bindings.clear(&old).await?;
        assert_eq!(bindings.get(&successor).await, None);
        let fourth = bindings.set(&successor, intent("eng")).await?;
        assert_eq!(fourth.revision, 4);
        drop(bindings);
        let restarted = TargetBindings::load(store).await?;
        assert_eq!(restarted.get(&old).await, Some(fourth));
        assert_eq!(
            restarted.current_session(&old).await,
            Some(successor.clone())
        );
        assert_eq!(restarted.canonical_task(&successor).await, old);
        Ok(())
    }

    #[tokio::test]
    async fn concurrent_successors_share_intent_and_do_not_overwrite_existing_tasks()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let bindings = TargetBindings::load(JsonStore::new(dir.path().to_path_buf())).await?;
        let from = SessionId::new("from");
        let a = SessionId::new("a");
        let b = SessionId::new("b");
        bindings.set(&from, intent("eng")).await?;
        let (left, right) = tokio::join!(bindings.inherit(&from, &a), bindings.inherit(&from, &b));
        assert_eq!(left?, right?);
        let changed = bindings.set(&b, intent("ops")).await?;
        assert_eq!(bindings.get(&a).await, Some(changed.clone()));
        let other = SessionId::new("other");
        let other_binding = bindings.set(&other, intent("other")).await?;
        assert_eq!(bindings.inherit(&from, &other).await?, Some(other_binding));
        assert_eq!(bindings.get(&from).await, Some(changed));
        Ok(())
    }

    #[tokio::test]
    async fn old_target_and_stopped_aliases_survive_retention_and_restart() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = JsonStore::new(dir.path().to_path_buf());
        let bindings = TargetBindings::load(store.clone()).await?;
        let old = SessionId::new("old");
        let new = SessionId::new("new");
        let selected = bindings
            .set(&old, intent("process-lifetime-handle"))
            .await?;
        assert_eq!(bindings.inherit(&old, &new).await?, Some(selected));
        let latest = bindings.set(&new, intent("ops")).await?;
        bindings.remember_group(&old, "G1").await?;
        // Advance the retention clock beyond any 30-day horizon, first while the
        // task is bound and again after Stop. Neither state may become unknown.
        assert_eq!(bindings.sweep(i64::MAX).await?, 0);
        drop(bindings);
        let retained = TargetBindings::load(store.clone()).await?;
        assert_eq!(retained.get(&old).await, Some(latest.clone()));
        assert_eq!(retained.get(&new).await, Some(latest.clone()));
        assert_eq!(retained.current_session(&old).await, Some(new.clone()));
        let reconnect = SessionId::new("reconnect");
        retained.correlate_group(&reconnect, "G1").await?;
        assert_eq!(retained.get(&reconnect).await, Some(latest));
        retained.forget(&new).await?;
        assert_eq!(retained.sweep(i64::MAX).await?, 0);
        drop(retained);
        let restarted = TargetBindings::load(store).await?;
        assert!(restarted.is_stopped(&old).await);
        assert!(restarted.is_stopped(&new).await);
        assert!(restarted.is_stopped(&reconnect).await);
        assert!(
            restarted
                .inherit(&old, &SessionId::new("third"))
                .await
                .is_err()
        );
        assert!(
            restarted
                .correlate_group(&SessionId::new("fourth"), "G1")
                .await
                .is_err()
        );
        assert!(restarted.set(&new, intent("eng")).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn failed_persistence_leaves_last_good_binding_and_revision() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = JsonStore::new(dir.path().to_path_buf());
        let bindings = TargetBindings::load(store.clone()).await?;
        let session = SessionId::new("s1");
        let first = bindings.set(&session, intent("eng")).await?;
        tokio::fs::remove_file(store.resolve(FILE)?).await?;
        tokio::fs::create_dir(store.resolve(FILE)?).await?;
        assert!(bindings.set(&session, intent("ops")).await.is_err());
        assert!(bindings.clear(&session).await.is_err());
        assert!(bindings.forget(&session).await.is_err());
        assert!(!bindings.is_stopped(&session).await);
        let successor = SessionId::new("successor");
        assert!(bindings.inherit(&session, &successor).await.is_err());
        assert_eq!(
            bindings.current_session(&session).await,
            Some(session.clone())
        );
        assert_eq!(bindings.get(&session).await, Some(first));
        tokio::fs::remove_dir(store.resolve(FILE)?).await?;
        assert_eq!(bindings.set(&session, intent("eng")).await?.revision, 2);
        Ok(())
    }

    fn page_input(page_id: u32, tab_id: i64, target: &str, url: &str) -> GroupPageInput {
        GroupPageInput {
            page_id,
            tab_id,
            target_id: Some(target.to_string()),
            url: url.to_string(),
            title: format!("title-{page_id}"),
        }
    }

    #[tokio::test]
    async fn group_pages_survive_restart_and_reattach_by_group() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = JsonStore::new(dir.path().to_path_buf());
        let first = TargetBindings::load(store.clone()).await?;
        first
            .record_group_page(
                "G1",
                page_input(1375, 11, "target-1", "https://example.com/a"),
            )
            .await?;
        first
            .record_group_page(
                "G1",
                page_input(1376, 12, "target-2", "https://example.com/b"),
            )
            .await?;
        // No restart yet: a page recorded in this boot never reads as predating it.
        assert!(first.restarted_message(1375).await.is_none());
        let boot1 = first.boot_id().to_string();
        drop(first);

        // Server restart: a fresh instance over the same state file. The browser
        // kept its tabs; only the server (and its in-memory page map) is gone.
        let restarted = TargetBindings::load(store.clone()).await?;
        assert_eq!(restarted.previous_boot_id(), Some(boot1.as_str()));
        assert_ne!(restarted.boot_id(), boot1);
        // Before reattach, the typed error names the restart, the group and the url.
        let message = restarted
            .restarted_message(1375)
            .await
            .expect("typed restart error");
        assert!(message.starts_with("server_restarted:"), "{message}");
        assert!(
            message.contains(&restarted.started_at_ms().to_string()),
            "{message}"
        );
        assert!(message.contains("groupId=G1"), "{message}");
        assert!(message.contains("https://example.com/a"), "{message}");
        // An unrecorded page from before the restart gets the generic form, naming
        // the persisted groups to reattach by.
        let generic = restarted
            .restarted_message(9999)
            .await
            .expect("generic restart error");
        assert!(generic.starts_with("server_restarted:"), "{generic}");
        assert!(generic.contains("G1"), "{generic}");

        // The reconnecting client passes its groupId (tabs action="new"): reconcile
        // the persisted pages against the live browser, then they are the client's
        // again under their page ids, so a snapshot by page id works as before.
        let live = vec![
            page_input(1375, 11, "target-1", "https://example.com/a"),
            page_input(1376, 12, "target-2", "https://example.com/b"),
        ];
        let report = restarted.reconcile_group("G1", &live).await?;
        assert_eq!(report.matched, 2);
        assert_eq!(report.stale, 0);
        let pages = restarted.group_pages("G1").await;
        assert_eq!(
            pages.iter().map(|page| page.page_id).collect::<Vec<_>>(),
            vec![1375, 1376]
        );
        assert!(pages.iter().all(|page| page.live));
        assert!(restarted.restarted_message(1375).await.is_none());

        // The reconciled view itself survives another restart.
        drop(restarted);
        let again = TargetBindings::load(store).await?;
        let pages = again.group_pages("G1").await;
        assert_eq!(pages.len(), 2);
        assert!(pages.iter().all(|page| page.live), "persisted: {pages:?}");
        Ok(())
    }

    #[tokio::test]
    async fn browser_restart_remaps_page_ids_by_group_and_url() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = JsonStore::new(dir.path().to_path_buf());
        let first = TargetBindings::load(store.clone()).await?;
        first
            .record_group_page(
                "G1",
                page_input(1375, 11, "target-1", "https://example.com/a"),
            )
            .await?;
        drop(first);

        let restarted = TargetBindings::load(store).await?;
        // The browser restarted too: same group and url, new page/tab/target ids.
        let live = vec![page_input(9000, 42, "target-new", "https://example.com/a")];
        let report = restarted.reconcile_group("G1", &live).await?;
        assert_eq!(report.remapped, 1);
        assert_eq!(report.matched, 0);
        let pages = restarted.group_pages("G1").await;
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].page_id, 9000);
        assert_eq!(pages[0].tab_id, 42);
        assert_eq!(pages[0].target_id.as_deref(), Some("target-new"));
        Ok(())
    }

    #[tokio::test]
    async fn a_tab_closed_during_downtime_is_stale_and_named_in_the_restart_error()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = JsonStore::new(dir.path().to_path_buf());
        let first = TargetBindings::load(store.clone()).await?;
        first
            .record_group_page(
                "G1",
                page_input(1375, 11, "target-1", "https://example.com/a"),
            )
            .await?;
        first
            .record_group_page(
                "G1",
                page_input(1376, 12, "target-2", "https://example.com/b"),
            )
            .await?;
        drop(first);

        let restarted = TargetBindings::load(store).await?;
        let live = vec![page_input(1375, 11, "target-1", "https://example.com/a")];
        let report = restarted.reconcile_group("G1", &live).await?;
        assert_eq!(report.matched, 1);
        assert_eq!(report.stale, 1);
        let pages = restarted.group_pages("G1").await;
        let closed = pages
            .iter()
            .find(|page| page.page_id == 1376)
            .expect("closed page kept as stale");
        assert!(!closed.live);
        let message = restarted
            .restarted_message(1376)
            .await
            .expect("typed restart error for the stale page");
        assert!(message.contains("https://example.com/b"), "{message}");
        Ok(())
    }

    #[tokio::test]
    async fn no_restarted_message_without_a_restart_or_for_this_boots_pages() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let store = JsonStore::new(dir.path().to_path_buf());
        let bindings = TargetBindings::load(store).await?;
        bindings
            .record_group_page(
                "G1",
                page_input(1375, 11, "target-1", "https://example.com/a"),
            )
            .await?;
        assert!(bindings.restarted_message(1375).await.is_none());
        assert!(
            bindings.restarted_message(9999).await.is_none(),
            "unknown in the same boot keeps the plain Unknown page error"
        );
        bindings.forget_group_page(1375).await?;
        assert!(bindings.group_pages("G1").await.is_empty());
        assert!(bindings.restarted_message(1375).await.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn navigation_updates_the_persisted_page_and_forget_group_drops_it() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let store = JsonStore::new(dir.path().to_path_buf());
        let first = TargetBindings::load(store.clone()).await?;
        first
            .record_group_page(
                "G1",
                page_input(1375, 11, "target-1", "https://example.com/a"),
            )
            .await?;
        first
            .record_page_seen(page_input(1375, 11, "target-1", "https://example.com/a2"))
            .await?;
        drop(first);

        let restarted = TargetBindings::load(store.clone()).await?;
        let pages = restarted.group_pages("G1").await;
        assert_eq!(pages[0].url, "https://example.com/a2");
        restarted.forget_group("G1").await?;
        assert!(restarted.group_pages("G1").await.is_empty());
        drop(restarted);
        let again = TargetBindings::load(store).await?;
        assert!(again.group_pages("G1").await.is_empty());
        Ok(())
    }
}
