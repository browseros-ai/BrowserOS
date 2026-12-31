//! Metadata-fingerprint caches for skill maintenance. Every periodic pass
//! still resolves targets and stats files, but unchanged manifests, ownership
//! markers and SKILL.md contents reuse the previous parse or hash instead of
//! reading and SHA-256 hashing them again. A single metadata change misses;
//! files touched inside the timestamp racy window are content-checked.

use std::{
    collections::HashMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::SystemTime,
};

use sha2::{Digest, Sha256};

use crate::{
    error::Error,
    fingerprint::{
        PathState, digest_bytes, file_digest, path_state, racy_since, symlink_path_state,
    },
};

use super::manifest::{
    MANIFEST_FILE, MARKER_FILE, OwnershipMarker, SkillManifest, parse_manifest, parse_marker,
};

#[derive(Debug, Clone)]
struct CachedManifest {
    state: PathState,
    manifest: SkillManifest,
    digest: [u8; 32],
    verified_at: SystemTime,
}

#[derive(Debug, Clone)]
struct CachedMarker {
    state: PathState,
    marker: Option<OwnershipMarker>,
    digest: [u8; 32],
    verified_at: SystemTime,
}

#[derive(Debug, Clone)]
struct CachedHash {
    state: PathState,
    hash: Option<String>,
    verified_at: SystemTime,
}

#[derive(Debug, Default)]
struct CacheState {
    manifests: HashMap<PathBuf, CachedManifest>,
    markers: HashMap<PathBuf, CachedMarker>,
    content_hashes: HashMap<PathBuf, CachedHash>,
}

/// Shared across `SkillReconciler` clones so the server's per-pass clone keeps
/// cache hits; access is serialized by the inner mutex.
#[derive(Debug, Default)]
pub(crate) struct SkillCache {
    state: Mutex<CacheState>,
}

impl SkillCache {
    fn lock(&self) -> MutexGuard<'_, CacheState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn read_manifest(&self, workspace_dir: &Path) -> Result<SkillManifest, Error> {
        let path = workspace_dir.join(MANIFEST_FILE);
        let before = path_state(&path);
        if matches!(before, PathState::Present { .. }) {
            let cached = self.lock().manifests.get(&path).cloned();
            if let Some(cached) = cached
                && cached.state == before
            {
                if !racy_since(&before, cached.verified_at) {
                    return Ok(cached.manifest);
                }
                if file_digest(&path) == Some(cached.digest) {
                    let mut entries = self.lock();
                    if let Some(stored) = entries.manifests.get_mut(&path)
                        && stored.verified_at == cached.verified_at
                        && stored.digest == cached.digest
                        && stored.state == before
                    {
                        stored.verified_at = SystemTime::now();
                    }
                    return Ok(cached.manifest);
                }
            }
        }
        let raw = match fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Ok(SkillManifest::default());
            }
            Err(error) => return Err(Error::io("read", path, error)),
        };
        let after = path_state(&path);
        let manifest = parse_manifest(&path, &raw)?;
        // Parse and digest the exact same bytes; only cache when the file did
        // not move underneath the read.
        if before == after && matches!(after, PathState::Present { .. }) {
            self.lock().manifests.insert(
                path,
                CachedManifest {
                    state: after,
                    manifest: manifest.clone(),
                    digest: digest_bytes(raw.as_bytes()),
                    verified_at: SystemTime::now(),
                },
            );
        }
        Ok(manifest)
    }

    pub(crate) fn invalidate_manifest(&self, workspace_dir: &Path) {
        self.lock()
            .manifests
            .remove(&workspace_dir.join(MANIFEST_FILE));
    }

    pub(crate) fn read_marker(&self, target: &Path) -> Result<Option<OwnershipMarker>, Error> {
        let path = target.join(MARKER_FILE);
        let before = path_state(&path);
        if matches!(before, PathState::Present { .. }) {
            let cached = self.lock().markers.get(&path).cloned();
            if let Some(cached) = cached
                && cached.state == before
            {
                if !racy_since(&before, cached.verified_at) {
                    return Ok(cached.marker);
                }
                if file_digest(&path) == Some(cached.digest) {
                    let mut entries = self.lock();
                    if let Some(stored) = entries.markers.get_mut(&path)
                        && stored.verified_at == cached.verified_at
                        && stored.digest == cached.digest
                        && stored.state == before
                    {
                        stored.verified_at = SystemTime::now();
                    }
                    return Ok(cached.marker);
                }
            }
        }
        let raw = match fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(Error::io("read", path, error)),
        };
        let after = path_state(&path);
        let marker = parse_marker(&raw);
        if before == after && matches!(after, PathState::Present { .. }) {
            self.lock().markers.insert(
                path,
                CachedMarker {
                    state: after,
                    marker: marker.clone(),
                    digest: digest_bytes(raw.as_bytes()),
                    verified_at: SystemTime::now(),
                },
            );
        }
        Ok(marker)
    }

    pub(crate) fn read_content_hash(&self, path: &Path) -> Result<Option<String>, Error> {
        let before = symlink_path_state(path);
        if matches!(before, PathState::Present { .. }) {
            let cached = self.lock().content_hashes.get(path).cloned();
            if let Some(cached) = cached
                && cached.state == before
            {
                if !racy_since(&before, cached.verified_at) {
                    return Ok(cached.hash);
                }
                // Hashes already encode content; recompute once for a recent file
                // and keep the new timestamp so later passes can trust metadata.
                let hash = read_content_hash(path)?;
                let fresh_state = symlink_path_state(path);
                if matches!(fresh_state, PathState::Present { .. }) {
                    self.lock().content_hashes.insert(
                        path.to_path_buf(),
                        CachedHash {
                            state: fresh_state,
                            hash: hash.clone(),
                            verified_at: SystemTime::now(),
                        },
                    );
                }
                return Ok(hash);
            }
        }
        let hash = read_content_hash(path)?;
        let after = symlink_path_state(path);
        if before == after && matches!(after, PathState::Present { .. }) {
            self.lock().content_hashes.insert(
                path.to_path_buf(),
                CachedHash {
                    state: after,
                    hash: hash.clone(),
                    verified_at: SystemTime::now(),
                },
            );
        }
        Ok(hash)
    }

    /// Drops cached marker and instruction hash for a target we just changed,
    /// so the next pass re-reads even on filesystems with coarse timestamps.
    pub(crate) fn invalidate_target(&self, target: &Path) {
        let mut state = self.lock();
        state.markers.remove(&target.join(MARKER_FILE));
        state.content_hashes.remove(&target.join("SKILL.md"));
    }
}

fn read_content_hash(path: &Path) -> Result<Option<String>, Error> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_file() => return Ok(None),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::io("inspect", path, error)),
    }
    match fs::read(path) {
        Ok(content) => Ok(Some(content_hash(&content))),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::io("read", path, error)),
    }
}

pub(crate) fn content_hash(content: &[u8]) -> String {
    format!("{:x}", Sha256::digest(content))
}
