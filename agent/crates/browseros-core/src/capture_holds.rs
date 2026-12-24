//! Automatic pictures of native fills must follow the document across runs and
//! across the host and SDK's independent CDP sessions. Only the native TabId
//! identifies the same tab on both connections.

use crate::{BrowserSession, PageId, TabId, snapshot::DocumentId};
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
struct ProtectedDocuments {
    #[serde(default)]
    documents: HashSet<DocumentId>,
    #[serde(default)]
    whole_tab: bool,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum StoredDocuments {
    One(DocumentId),
    Many(HashSet<DocumentId>),
    Current(ProtectedDocuments),
}

impl StoredDocuments {
    fn into_set(self) -> ProtectedDocuments {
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
    authority: Mutex<Option<File>>,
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
                .map(|(tab, documents)| (tab, documents.into_set()))
                .collect::<Documents>()
        })
        .filter(|held| {
            held.values()
                .all(|entry| entry.whole_tab || entry.documents.iter().all(|id| valid_document(id)))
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
            authority: Mutex::new(authority),
            ..Self::default()
        }
    }

    /// Publish only tab and frame/loader ids. The blocking task owns the
    /// lock through rename so cancellation cannot leave an older write
    /// racing a newer hold. A failed write leaves the old state intact.
    async fn commit(
        &self,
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
        let mut authority = self.authority.lock().await;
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
        self.commit(held, next).await
    }

    async fn read_documents(&self) -> Option<Documents> {
        match &self.storage {
            Storage::Memory => Some(self.held.lock().await.clone()),
            Storage::Directory(directory) => read_directory(directory).await,
            Storage::Unavailable => None,
        }
    }

    async fn prune_closed(&self, documents: &Documents, open_tabs: &HashSet<TabId>) {
        let next = prune_closed_tabs(documents, open_tabs);
        if next == *documents {
            return;
        }
        let authority = self.authority.lock().await;
        if authority.is_none() {
            return;
        }
        let held = self.held.clone().lock_owned().await;
        if *held == *documents {
            let _ = self.commit(held, next).await;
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
        let mut documents = self.read_documents().await?;
        if documents.is_empty() {
            return Some(CapturePermit {
                holds: self,
                generation: self.generation.load(Ordering::SeqCst),
                tab,
                document: None,
            });
        }
        let open_tabs: HashSet<_> = browser
            .pages
            .list()
            .await
            .ok()?
            .into_iter()
            .map(|page| page.tab_id)
            .collect();
        let pruned = prune_closed_tabs(&documents, &open_tabs);
        if pruned != documents {
            self.prune_closed(&documents, &open_tabs).await;
            documents = pruned;
        }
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
    use crate::{BrowserSessionHooks, testing::TestConnection};

    #[tokio::test]
    async fn invalid_record_withholds_capture_and_cannot_be_overwritten() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(FILE);
        let browser = BrowserSession::new(TestConnection::new([]), BrowserSessionHooks::default());
        for damaged in ["{", r#"{"1":"frame:"}"#] {
            tokio::fs::write(&path, damaged).await?;
            let holds = CaptureHolds::open(dir.path()).await;
            assert!(holds.permit(&browser, TabId(2), PageId(7)).await.is_none());
            assert!(holds.hold(TabId(2), "frame:loader".into()).await.is_err());
            assert_eq!(tokio::fs::read_to_string(&path).await?, damaged);
        }
        Ok(())
    }

    #[test]
    fn a_restored_document_stays_protected_after_another_document_was_seen() {
        let mut held = decode(br#"{"2":"main:document-a"}"#).expect("legacy hold record");

        assert!(protects(&held, TabId(2), "main:document-a"));
        assert!(!protects(&held, TabId(2), "main:document-b"));

        // Visiting B does not erase A. A later back/restore to A is still held.
        add_document(&mut held, TabId(2), "main:document-b".into());
        let held = decode(&serde_json::to_vec(&held).expect("encode document history"))
            .expect("restore document history");
        assert!(protects(&held, TabId(2), "main:document-a"));
        assert!(protects(&held, TabId(2), "main:document-b"));
    }

    #[tokio::test]
    async fn stdio_first_keeps_http_camera_available_and_sharing_holds() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let first = CaptureHolds::open(dir.path()).await;
        let second = CaptureHolds::open(dir.path()).await;
        let browser = BrowserSession::new(TestConnection::new([]), BrowserSessionHooks::default());

        assert!(first.permit(&browser, TabId(2), PageId(7)).await.is_some());
        let camera_permit = second
            .permit(&browser, TabId(3), PageId(7))
            .await
            .expect("unprotected tab remains capturable");
        assert!(camera_permit.valid(&browser, PageId(7)).await);
        assert!(
            second
                .hold(TabId(2), "main:document-b".into())
                .await
                .is_err()
        );
        first
            .hold(TabId(2), "main:document-a".into())
            .await
            .unwrap();
        let shared = second.read_documents().await.expect("read owner's hold");
        assert!(protects(&shared, TabId(2), "main:document-a"));

        first
            .hold(TabId(3), "main:document-c".into())
            .await
            .unwrap();
        assert!(!camera_permit.valid(&browser, PageId(7)).await);

        drop(first);
        second
            .hold(TabId(2), "main:document-b".into())
            .await
            .unwrap();
        let shared = second.read_documents().await.expect("read updated holds");
        assert!(protects(&shared, TabId(2), "main:document-a"));
        assert!(protects(&shared, TabId(2), "main:document-b"));
    }

    #[test]
    fn capture_is_discarded_when_a_protected_document_returns() {
        let held = decode(br#"{"2":["main:document-a"]}"#).expect("document history");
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
