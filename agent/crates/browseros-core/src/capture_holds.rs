//! Automatic pictures of native fills must follow the document across runs and
//! across the host and SDK's independent CDP sessions. Only the native TabId
//! identifies the same tab on both connections.

use crate::{BrowserSession, CoreError, PageId, TabId, snapshot::DocumentId};
use browseros_cdp::CdpError;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::{Mutex, OwnedMutexGuard};

const FILE: &str = "native-capture-holds.json";
const LOCK_FILE: &str = "native-capture-holds.lock";
const MAX_PROTECTED_DOCUMENTS_PER_TAB: usize = 16;
type Documents = HashMap<TabId, ProtectedDocuments>;

#[derive(Clone, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct ProtectedDocuments {
    #[serde(default)]
    documents: HashSet<DocumentId>,
    #[serde(default)]
    whole_tab: bool,
}

// Older files stored a single loader per tab, then an array of loaders.
// Preserve both on upgrade so a restored document stays protected.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum StoredDocuments {
    One(DocumentId),
    Many(HashSet<DocumentId>),
    Current(ProtectedDocuments),
}

impl StoredDocuments {
    fn into_protection(self) -> ProtectedDocuments {
        match self {
            Self::One(document) => ProtectedDocuments {
                documents: HashSet::from([document]),
                whole_tab: false,
            },
            Self::Many(documents) => ProtectedDocuments {
                documents,
                whole_tab: false,
            },
            Self::Current(documents) => documents,
        }
    }
}

#[derive(Default)]
enum Storage {
    // Standalone cameras without native writes need no disk state.
    #[default]
    Memory,
    Directory(PathBuf),
    Unavailable,
}

/// Shared by the cockpit preview and embedded replay camera. A native
/// operation installs the hold at dispatch, even if its reply never arrives.
#[derive(Default)]
pub struct CaptureHolds {
    storage: Storage,
    held: Arc<Mutex<Documents>>,
    // One process owns native writes for the directory. Other processes remain
    // read-only cameras and may acquire the lock later when the owner exits.
    authority: Arc<Mutex<Option<File>>>,
    // Updated under the map lock, read without waiting for disk by a camera
    // that already has its pixels.
    generation: AtomicU64,
}

/// Check again after taking the picture. A fill can start and its document
/// can even be replaced while a camera is waiting for pixels.
pub struct CapturePermit<'a> {
    holds: &'a CaptureHolds,
    generation: u64,
    tab: TabId,
    document: Option<DocumentId>,
}

impl CapturePermit<'_> {
    #[must_use]
    pub async fn valid(&self, browser: &BrowserSession, page: PageId) -> bool {
        if self.holds.generation.load(Ordering::SeqCst) != self.generation {
            return false;
        }
        let current = match &self.document {
            Some(_) => browser.main_document_id(page).await.ok().flatten(),
            None => None,
        };
        // Read the file after the document check. A different process may have
        // installed a hold while this camera was taking pixels.
        let Some(documents) = self.holds.read_documents().await else {
            return false;
        };
        permit_document_still_valid(
            &documents,
            self.tab,
            self.document.as_deref(),
            current.as_deref(),
        ) && self.holds.generation.load(Ordering::SeqCst) == self.generation
    }
}

pub(crate) fn valid_document(id: &str) -> bool {
    id.split_once(':')
        .is_some_and(|(frame, loader)| !frame.is_empty() && !loader.is_empty())
}

fn protects(held: &Documents, tab: TabId, document: &str) -> bool {
    held.get(&tab)
        .is_some_and(|documents| documents.whole_tab || documents.documents.contains(document))
}

fn add_document(held: &mut Documents, tab: TabId, document: DocumentId) {
    let protected = held.entry(tab).or_default();
    if protected.whole_tab || protected.documents.contains(&document) {
        return;
    }
    if protected.documents.len() >= MAX_PROTECTED_DOCUMENTS_PER_TAB {
        // Evicting any loader could expose it after back/forward restoration.
        // Bound the history by withholding the whole tab until it closes.
        protected.documents.clear();
        protected.whole_tab = true;
    } else {
        protected.documents.insert(document);
    }
}

fn decode(bytes: &[u8]) -> Option<Documents> {
    serde_json::from_slice::<HashMap<TabId, StoredDocuments>>(bytes)
        .ok()
        .map(|held| {
            held.into_iter()
                .map(|(tab, documents)| (tab, documents.into_protection()))
                .collect::<Documents>()
        })
        .filter(|held| {
            held.values().all(|entry| {
                entry.whole_tab
                    || (!entry.documents.is_empty()
                        && entry.documents.iter().all(|id| valid_document(id)))
            })
        })
}

fn prune_closed_tabs(held: &Documents, open_tabs: &HashSet<TabId>) -> Documents {
    held.iter()
        .filter(|(tab, _)| open_tabs.contains(tab))
        .map(|(tab, documents)| (*tab, documents.clone()))
        .collect()
}

fn permit_document_still_valid(
    held: &Documents,
    tab: TabId,
    document_at_permit: Option<&str>,
    document_after_pixels: Option<&str>,
) -> bool {
    match document_at_permit {
        // No hold was present before capture. Any hold that appeared before the
        // post-capture read is enough to discard these pixels without probing.
        None => !held.contains_key(&tab),
        Some(document) => document_after_pixels == Some(document) && !protects(held, tab, document),
    }
}

fn acquire_authority(directory: &Path) -> io::Result<File> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(LOCK_FILE))?;
    file.try_lock().map_err(|_| io::ErrorKind::WouldBlock)?;
    Ok(file)
}

async fn read_directory(directory: &Path) -> Option<Documents> {
    match tokio::fs::read(directory.join(FILE)).await {
        Ok(bytes) => decode(&bytes),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Some(Documents::new()),
        Err(_) => None,
    }
}

impl CaptureHolds {
    /// Restore before either camera starts. An unreadable record cannot
    /// safely be overwritten or treated as an empty set of holds. A caller
    /// without the OS lock can still read holds for its camera, but its native
    /// writes fail closed.
    pub async fn open(directory: &Path) -> Self {
        let authority = acquire_authority(directory).ok();
        let Some(held) = read_directory(directory).await else {
            tracing::error!(
                "Cannot restore native capture holds, withholding pictures and native writes"
            );
            return Self {
                storage: Storage::Unavailable,
                ..Self::default()
            };
        };
        Self {
            storage: Storage::Directory(directory.to_owned()),
            held: Arc::new(Mutex::new(held)),
            authority: Arc::new(Mutex::new(authority)),
            ..Self::default()
        }
    }

    /// Publish only tab and frame/loader ids. The blocking task owns the
    /// lock through rename so cancellation cannot leave an older write
    /// racing a newer hold. A failed write leaves the old state intact.
    async fn commit(
        &self,
        authority: OwnedMutexGuard<Option<File>>,
        mut held: OwnedMutexGuard<Documents>,
        next: Documents,
    ) -> io::Result<()> {
        match &self.storage {
            Storage::Unavailable => Err(io::ErrorKind::InvalidData.into()),
            Storage::Memory => {
                *held = next;
                Ok(())
            }
            Storage::Directory(directory) => {
                let directory = directory.clone();
                tokio::task::spawn_blocking(move || {
                    // A cancelled caller must not release the OS lock or let
                    // another hold read stale disk state before this rename.
                    let _authority = authority;
                    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
                    serde_json::to_writer(&mut file, &next)?;
                    file.as_file().sync_all()?;
                    file.persist(directory.join(FILE))?;
                    *held = next;
                    Ok(())
                })
                .await
                .map_err(io::Error::other)?
            }
        }
    }

    pub(crate) async fn hold(&self, tab: TabId, document: DocumentId) -> io::Result<()> {
        let mut authority = self.authority.clone().lock_owned().await;
        let persisted = match &self.storage {
            Storage::Directory(directory) => {
                if authority.is_none() {
                    *authority = Some(acquire_authority(directory)?);
                }
                read_directory(directory)
                    .await
                    .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?
            }
            Storage::Memory => self.held.lock().await.clone(),
            Storage::Unavailable => return Err(io::ErrorKind::InvalidData.into()),
        };
        let mut held = self.held.clone().lock_owned().await;
        *held = persisted;
        self.generation.fetch_add(1, Ordering::SeqCst);
        let mut next = held.clone();
        add_document(&mut next, tab, document);
        self.commit(authority, held, next).await
    }

    async fn read_documents(&self) -> Option<Documents> {
        match &self.storage {
            Storage::Memory => Some(self.held.lock().await.clone()),
            Storage::Directory(directory) => read_directory(directory).await,
            Storage::Unavailable => None,
        }
    }

    async fn prune_closed(
        &self,
        browser: &BrowserSession,
        documents: &Documents,
        open_tabs: &HashSet<TabId>,
    ) {
        if documents.keys().all(|tab| open_tabs.contains(tab)) {
            return;
        }
        // Even a well-formed inventory can omit a live tab. Confirm every
        // omission independently before changing either camera's disk state.
        for tab in documents.keys().filter(|tab| !open_tabs.contains(tab)) {
            let result = browser
                .cdp("Browser.getTabInfo", serde_json::json!({"tabId":tab}), None)
                .await;
            if !matches!(result, Err(CoreError::Cdp(CdpError::Protocol { message, .. }))
                if message == "No tab with given id")
            {
                return;
            }
        }
        let authority = self.authority.clone().lock_owned().await;
        if authority.is_none() {
            return;
        }
        let held = self.held.clone().lock_owned().await;
        if *held == *documents {
            let next = prune_closed_tabs(documents, open_tabs);
            let _ = self.commit(authority, held, next).await;
        }
    }

    /// No document probe for ordinary captures. Only positive evidence of
    /// another main-frame loader releases a hold. An overlapping new hold
    /// invalidates the probe, even if the original document has changed.
    pub async fn permit(
        &self,
        browser: &BrowserSession,
        tab: TabId,
        page: PageId,
    ) -> Option<CapturePermit<'_>> {
        let documents = self.read_documents().await?;
        if documents.is_empty() {
            return Some(CapturePermit {
                holds: self,
                generation: self.generation.load(Ordering::SeqCst),
                tab,
                document: None,
            });
        }
        // The page catalog filters extension and developer URLs. A tab
        // visiting one of those can still navigate back to a held document.
        // Include hidden windows too. A listing missing even the camera's
        // own tab cannot be used for capture or cleanup.
        let listing = browser
            .cdp(
                "Browser.getTabs",
                serde_json::json!({"includeHidden": true}),
                None,
            )
            .await
            .ok()?;
        let open_tabs: HashSet<TabId> = listing
            .get("tabs")?
            .as_array()?
            .iter()
            .map(|tab| serde_json::from_value(tab.get("tabId")?.clone()).ok())
            .collect::<Option<_>>()?;
        if !open_tabs.contains(&tab) {
            return None;
        }
        self.prune_closed(browser, &documents, &open_tabs).await;
        if !documents.contains_key(&tab) {
            return Some(CapturePermit {
                holds: self,
                generation: self.generation.load(Ordering::SeqCst),
                tab,
                document: None,
            });
        }
        let generation = self.generation.load(Ordering::SeqCst);
        let current = browser
            .main_document_id(page)
            .await
            .ok()?
            .filter(|id| valid_document(id))?;
        if self.generation.load(Ordering::SeqCst) != generation
            || protects(&documents, tab, &current)
        {
            return None;
        }
        Some(CapturePermit {
            holds: self,
            generation,
            tab,
            document: Some(current),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BrowserSessionHooks,
        testing::{TestConnection, cdp_error},
    };
    use serde_json::json;

    #[tokio::test]
    async fn invalid_record_withholds_capture_and_cannot_be_overwritten() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(FILE);
        let browser = BrowserSession::new(TestConnection::new([]), BrowserSessionHooks::default());
        for damaged in [
            "{",
            r#"{"1":"frame:"}"#,
            r#"{"1":{}}"#,
            r#"{"1":[]}"#,
            r#"{"1":{"missing":"loader"}}"#,
        ] {
            tokio::fs::write(&path, damaged).await?;
            let holds = CaptureHolds::open(dir.path()).await;
            assert!(holds.permit(&browser, TabId(2), PageId(7)).await.is_none());
            assert!(holds.hold(TabId(2), "frame:loader".into()).await.is_err());
            assert_eq!(tokio::fs::read_to_string(&path).await?, damaged);
        }
        Ok(())
    }

    #[test]
    fn a_restored_document_stays_protected_after_another_document_was_seen()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut held = decode(br#"{"2":"main:document-a"}"#).ok_or("legacy hold record")?;

        assert!(protects(&held, TabId(2), "main:document-a"));
        assert!(!protects(&held, TabId(2), "main:document-b"));

        // Visiting B does not erase A. A later back/restore to A is still held.
        add_document(&mut held, TabId(2), "main:document-b".into());
        let held = decode(&serde_json::to_vec(&held)?).ok_or("restore document history")?;
        assert!(protects(&held, TabId(2), "main:document-a"));
        assert!(protects(&held, TabId(2), "main:document-b"));
        Ok(())
    }

    #[tokio::test]
    async fn stdio_first_keeps_http_camera_available_and_sharing_holds()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let first = CaptureHolds::open(dir.path()).await;
        let second = CaptureHolds::open(dir.path()).await;
        let browser = BrowserSession::new(TestConnection::new([]), BrowserSessionHooks::default());

        assert!(first.permit(&browser, TabId(2), PageId(7)).await.is_some());
        let camera_permit = second
            .permit(&browser, TabId(3), PageId(7))
            .await
            .ok_or("unprotected tab remains capturable")?;
        assert!(camera_permit.valid(&browser, PageId(7)).await);
        assert!(
            second
                .hold(TabId(2), "main:document-b".into())
                .await
                .is_err()
        );
        first.hold(TabId(2), "main:document-a".into()).await?;
        let shared = second.read_documents().await.ok_or("read owner's hold")?;
        assert!(protects(&shared, TabId(2), "main:document-a"));

        first.hold(TabId(3), "main:document-c".into()).await?;
        assert!(!camera_permit.valid(&browser, PageId(7)).await);

        drop(first);
        second.hold(TabId(2), "main:document-b".into()).await?;
        let shared = second.read_documents().await.ok_or("read updated holds")?;
        assert!(protects(&shared, TabId(2), "main:document-a"));
        assert!(protects(&shared, TabId(2), "main:document-b"));
        Ok(())
    }

    #[test]
    fn capture_is_discarded_when_a_protected_document_returns()
    -> Result<(), Box<dyn std::error::Error>> {
        let held = decode(br#"{"2":["main:document-a"]}"#).ok_or("document history")?;
        assert!(!permit_document_still_valid(
            &held,
            TabId(2),
            Some("main:document-b"),
            Some("main:document-a"),
        ));
        assert!(permit_document_still_valid(
            &held,
            TabId(2),
            Some("main:document-b"),
            Some("main:document-b"),
        ));
        Ok(())
    }

    #[test]
    fn exceeding_document_history_cap_withholds_the_whole_tab() {
        let mut held = Documents::new();
        for index in 0..=MAX_PROTECTED_DOCUMENTS_PER_TAB {
            add_document(&mut held, TabId(2), format!("main:document-{index}"));
        }
        assert!(held[&TabId(2)].whole_tab);
        assert!(protects(&held, TabId(2), "main:unknown-document"));
    }

    #[tokio::test]
    async fn incomplete_inventories_never_erase_a_hold() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let holds = CaptureHolds::open(dir.path()).await;
        holds.hold(TabId(2), "main:held".into()).await?;
        let camera = CaptureHolds::open(dir.path()).await;
        for (inventory, lookup) in [
            (cdp_error("listing failed"), None),
            (json!({"tabs":[]}), None),
            (json!({"tabs":[{"tabId":4}]}), None),
            (json!({"tabs":[{"tabId":3},{}]}), None),
            (
                json!({"tabs":[{"tabId":3}]}),
                Some(json!({"tab":{"tabId":2}})),
            ),
            (
                json!({"tabs":[{"tabId":3}]}),
                Some(cdp_error("lookup failed")),
            ),
            (json!({"tabs":[{"tabId":3}]}), Some(json!({}))),
        ] {
            let peer = TestConnection::new([("Browser.getTabs", inventory)]);
            if let Some(reply) = &lookup {
                peer.always("Browser.getTabInfo", reply.clone())?;
            }
            let browser = BrowserSession::new(peer.clone(), BrowserSessionHooks::default());
            let permit = holds.permit(&browser, TabId(3), PageId(7)).await;
            if let Some(permit) = permit {
                assert!(permit.valid(&browser, PageId(7)).await);
            }
            let calls = peer.calls()?;
            assert_eq!(calls[0].params["includeHidden"], true);
            assert_eq!(calls.len(), if lookup.is_some() { 2 } else { 1 });
            if lookup.is_some() {
                assert_eq!(calls[1].params, json!({"tabId":2}));
            }
            let persisted = camera.read_documents().await.ok_or("missing holds")?;
            assert!(protects(&persisted, TabId(2), "main:held"));
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_tab_excluded_from_the_page_catalog_can_still_restore_a_held_document()
    -> Result<(), Box<dyn std::error::Error>> {
        let peer = TestConnection::new([
            (
                "Browser.getTabs",
                json!({"tabs":[
                    {"tabId":2,"url":"chrome-extension://test/page"},
                    {"tabId":3,"url":"https://shop.test/"}
                ]}),
            ),
            ("Browser.getTabInfo", cdp_error("No tab with given id")),
        ]);
        let browser = BrowserSession::new(peer, BrowserSessionHooks::default());
        let dir = tempfile::tempdir()?;
        let holds = CaptureHolds::open(dir.path()).await;
        holds.hold(TabId(2), "main:held".into()).await?;
        holds.hold(TabId(4), "main:closed".into()).await?;
        assert!(holds.permit(&browser, TabId(3), PageId(7)).await.is_some());
        let held = holds.read_documents().await.ok_or("missing holds")?;
        assert!(protects(&held, TabId(2), "main:held"));
        assert!(!held.contains_key(&TabId(4)));
        Ok(())
    }

    #[test]
    fn protected_documents_are_pruned_only_when_the_tab_is_closed() {
        let mut held = Documents::new();
        add_document(&mut held, TabId(2), "main:document-a".into());
        add_document(&mut held, TabId(3), "main:document-b".into());
        let open_tabs = HashSet::from([TabId(3)]);
        let pruned = prune_closed_tabs(&held, &open_tabs);
        assert!(!pruned.contains_key(&TabId(2)));
        assert!(protects(&pruned, TabId(3), "main:document-b"));
    }

    #[test]
    fn post_capture_check_discards_pixels_if_a_hold_arrived_during_capture() {
        let mut held = Documents::new();
        add_document(&mut held, TabId(2), "main:document-a".into());
        assert!(!permit_document_still_valid(&held, TabId(2), None, None));
    }
}
