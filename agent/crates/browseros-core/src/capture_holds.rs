//! Automatic pictures of native fills must follow the document across runs and
//! across the host and SDK's independent CDP sessions. Only the native TabId
//! identifies the same tab on both connections.

use crate::{BrowserSession, PageId, TabId, snapshot::DocumentId};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::{Mutex, OwnedMutexGuard};

const FILE: &str = "native-capture-holds.json";
type Documents = HashMap<TabId, DocumentId>;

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
    // Updated under the map lock, read without waiting for disk by a camera
    // that already has its pixels.
    generation: AtomicU64,
}

/// Check again after taking the picture. A fill can start and its document
/// can even be replaced while a camera is waiting for pixels.
pub struct CapturePermit<'a> {
    holds: &'a CaptureHolds,
    generation: u64,
}

impl CapturePermit<'_> {
    #[must_use]
    pub fn valid(&self) -> bool {
        self.holds.generation.load(Ordering::SeqCst) == self.generation
    }
}

pub(crate) fn valid_document(id: &str) -> bool {
    id.split_once(':')
        .is_some_and(|(frame, loader)| !frame.is_empty() && !loader.is_empty())
}

impl CaptureHolds {
    /// Restore before either camera starts. An unreadable record cannot
    /// safely be overwritten or treated as an empty set of holds.
    pub async fn open(directory: &Path) -> Self {
        let held = match tokio::fs::read(directory.join(FILE)).await {
            Ok(bytes) => serde_json::from_slice::<Documents>(&bytes)
                .ok()
                .filter(|held| held.values().all(|id| valid_document(id))),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Some(Documents::new()),
            Err(_) => None,
        };
        let Some(held) = held else {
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
        let held = self.held.clone().lock_owned().await;
        self.generation.fetch_add(1, Ordering::SeqCst);
        let mut next = held.clone();
        next.insert(tab, document);
        self.commit(held, next).await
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
        if matches!(self.storage, Storage::Unavailable) {
            return None;
        }
        let permit = {
            let held = self.held.lock().await;
            let permit = CapturePermit {
                holds: self,
                generation: self.generation.load(Ordering::SeqCst),
            };
            if !held.contains_key(&tab) {
                return Some(permit);
            }
            permit
        };
        let current = browser
            .main_document_id(page)
            .await
            .ok()?
            .filter(|id| valid_document(id))?;
        let held = self.held.clone().lock_owned().await;
        if !permit.valid() || held.get(&tab) == Some(&current) {
            return None;
        }
        let mut next = held.clone();
        if next.remove(&tab).is_some() {
            self.commit(held, next).await.ok()?;
        }
        Some(permit)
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
}
