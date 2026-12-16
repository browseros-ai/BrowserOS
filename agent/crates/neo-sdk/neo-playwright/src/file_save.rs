//! Error ownership for client-side saves on Neo's filesystem. Downloads and screenshots use
//! the same destination policy while retaining their own effect boundaries and messages.

use std::io;
#[cfg(windows)]
use std::{
    fs::File,
    path::{self, Path},
};

#[cfg(windows)]
use tempfile::Builder;
#[cfg(windows)]
use tokio::task;

use crate::ErrorCode;

/// A destination the script can fix is invalid input; disk/source failures belong to Neo.
pub(crate) const fn error_code(kind: io::ErrorKind) -> ErrorCode {
    match kind {
        io::ErrorKind::PermissionDenied
        | io::ErrorKind::NotADirectory
        | io::ErrorKind::IsADirectory
        | io::ErrorKind::ReadOnlyFilesystem
        | io::ErrorKind::InvalidFilename
        | io::ErrorKind::InvalidInput => ErrorCode::InvalidInput,
        _ => ErrorCode::Internal,
    }
}

/// Replace the destination with a new file. Opening an existing file for writing would
/// keep its old ACL, and a filesystem copy can carry attributes from the source file.
#[cfg(windows)]
pub(crate) async fn replace_private(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()> + Send + 'static,
) -> io::Result<()> {
    let path = path.to_owned();
    task::spawn_blocking(move || {
        clack_private_fs::validate_file_path(&path)?;
        let path = path::absolute(path)?;
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        clack_private_fs::create_dir_all(parent)?;
        let mut file = Builder::new().make_in(parent, clack_private_fs::create_new_file)?;
        write(file.as_file_mut())?;
        file.persist(path).map_err(|error| error.error)?;
        Ok(())
    })
    .await?
}
