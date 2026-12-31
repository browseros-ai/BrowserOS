//! Cheap filesystem fingerprints used by maintenance caches. A hit requires
//! the same path state plus metadata (size, mtime, ctime, inode and mode);
//! any external edit, replacement, permission change or deletion misses and
//! falls back to the normal read/parse/repair path.
//!
//! Timestamps can be coarse (two same-size edits in one tick share metadata),
//! so entries also remember when they were verified. A file whose timestamps
//! are within the racy window of that instant is content-checked by the
//! caller instead of being trusted on metadata alone.

use std::{
    fs,
    io::ErrorKind,
    path::Path,
    time::{Duration, SystemTime},
};

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

use sha2::{Digest, Sha256};

/// Filesystems may report timestamps with up to a couple of seconds of
/// granularity; anything changed this recently before a snapshot is rechecked.
const RACY_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileFingerprint {
    len: u64,
    modified: Option<SystemTime>,
    is_file: bool,
    is_dir: bool,
    is_symlink: bool,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    mode: u32,
    #[cfg(unix)]
    ctime: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
}

impl FileFingerprint {
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            is_file: metadata.is_file(),
            is_dir: metadata.is_dir(),
            is_symlink: metadata.file_type().is_symlink(),
            #[cfg(unix)]
            dev: metadata.dev(),
            #[cfg(unix)]
            ino: metadata.ino(),
            #[cfg(unix)]
            mode: metadata.mode(),
            #[cfg(unix)]
            ctime: metadata.ctime(),
            #[cfg(unix)]
            ctime_nsec: metadata.ctime_nsec(),
        }
    }

    fn changed_at(&self) -> Option<SystemTime> {
        let mut latest = self.modified;
        #[cfg(unix)]
        if self.ctime >= 0 {
            let ctime = SystemTime::UNIX_EPOCH.checked_add(Duration::new(
                self.ctime as u64,
                self.ctime_nsec.clamp(0, 999_999_999) as u32,
            ));
            if let Some(ctime) = ctime {
                latest = Some(latest.map_or(ctime, |modified| modified.max(ctime)));
            }
        }
        latest
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum PathState {
    #[default]
    Missing,
    /// The link itself (`lstat`) plus the followed file when it resolves.
    /// Reads follow symlinks, so both layers must stay unchanged for a hit.
    Present {
        link: FileFingerprint,
        followed: Option<FileFingerprint>,
    },
    /// Metadata itself failed (for example, permission denied). Never cached.
    Unavailable,
}

pub(crate) fn path_state(path: &Path) -> PathState {
    let link = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return PathState::Missing,
        Err(_) => return PathState::Unavailable,
    };
    let followed = match fs::metadata(path) {
        Ok(metadata) => Some(FileFingerprint::from_metadata(&metadata)),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(_) => return PathState::Unavailable,
    };
    PathState::Present {
        link: FileFingerprint::from_metadata(&link),
        followed,
    }
}

pub(crate) fn symlink_path_state(path: &Path) -> PathState {
    match fs::symlink_metadata(path) {
        Ok(metadata) => PathState::Present {
            link: FileFingerprint::from_metadata(&metadata),
            followed: None,
        },
        Err(error) if error.kind() == ErrorKind::NotFound => PathState::Missing,
        Err(_) => PathState::Unavailable,
    }
}

/// Whether this path may have changed after the snapshot without its metadata
/// changing (same-size write in the same timestamp tick). Missing paths are not
/// racy: their state changing to present already misses the fingerprint.
pub(crate) fn racy_since(state: &PathState, verified_at: SystemTime) -> bool {
    let PathState::Present { link, followed } = state else {
        return false;
    };
    let mut latest = link.changed_at();
    if let Some(followed) = followed
        && let Some(changed) = followed.changed_at()
    {
        latest = Some(latest.map_or(changed, |current| current.max(changed)));
    }
    match latest {
        Some(changed) => match verified_at.duration_since(changed) {
            Ok(age) => age < RACY_GRACE,
            // File timestamp is ahead of our snapshot clock: never trust metadata.
            Err(_) => true,
        },
        None => true,
    }
}

/// Digest of the exact bytes a read would see (following symlinks).
pub(crate) fn file_digest(path: &Path) -> Option<[u8; 32]> {
    fs::read(path).ok().map(|bytes| digest_bytes(&bytes))
}

pub(crate) fn digest_bytes(bytes: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}
