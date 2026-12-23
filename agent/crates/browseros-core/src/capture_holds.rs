//! Automatic pictures of native fills must follow the document across runs and
//! across the host and SDK's independent CDP sessions. Only the native TabId
//! identifies the same tab on both connections.

use crate::{BrowserSession, PageId, TabId, snapshot::DocumentId};
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
};

#[derive(Default)]
struct Documents {
    generation: u64,
    held: HashMap<TabId, DocumentId>,
}

/// Shared by the cockpit preview and embedded replay camera. A native
/// operation installs the hold at dispatch, even if its reply never arrives.
#[derive(Default)]
pub struct CaptureHolds(Mutex<Documents>);

/// Check again after taking the picture. A fill can start and its document
/// can even be replaced while a camera is waiting for pixels.
pub struct CapturePermit<'a> {
    holds: &'a CaptureHolds,
    generation: u64,
}

impl CapturePermit<'_> {
    #[must_use]
    pub fn valid(&self) -> bool {
        self.holds.lock().generation == self.generation
    }
}

pub(crate) fn valid_document(id: &str) -> bool {
    id.split_once(':')
        .is_some_and(|(frame, loader)| !frame.is_empty() && !loader.is_empty())
}

impl CaptureHolds {
    fn lock(&self) -> MutexGuard<'_, Documents> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn hold(&self, tab: TabId, document: DocumentId) {
        let mut documents = self.lock();
        documents.generation = documents.generation.wrapping_add(1);
        documents.held.insert(tab, document);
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
        let permit = {
            let documents = self.lock();
            let permit = CapturePermit {
                holds: self,
                generation: documents.generation,
            };
            if !documents.held.contains_key(&tab) {
                return Some(permit);
            }
            permit
        };
        let current = browser
            .main_document_id(page)
            .await
            .ok()?
            .filter(|id| valid_document(id))?;
        let mut documents = self.lock();
        if documents.generation != permit.generation || documents.held.get(&tab) == Some(&current) {
            return None;
        }
        documents.held.remove(&tab);
        Some(permit)
    }
}
