//! The embedded camera appends JPEGs to one anonymous file per active run.
//! A reader holds its own slice after the host drops the run. The last drop
//! releases the file, including on cancellation or failed audit publication.

use crate::{OperationId, RetentionPolicy, RunId, Shot};
use futures_util::future::BoxFuture;
use std::collections::BTreeMap;
use std::io::{self, SeekFrom};
use std::sync::{Arc, Mutex, PoisonError};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use tokio::task::spawn_blocking;

/// The writer registers readers before acknowledging the host's trace flush.
/// Only the camera and the host's background attachment task do file I/O.
#[derive(Clone, Default)]
pub struct ReplayPictures {
    active: Arc<Mutex<BTreeMap<RunId, Pending>>>,
}

#[derive(Default)]
struct Pending {
    file: Arc<AsyncMutex<Option<File>>>,
    readers: BTreeMap<u32, oneshot::Receiver<(u64, usize)>>,
}

/// Owns the unclaimed pictures for one embedded call.
pub struct ReplayRun {
    id: RunId,
    pictures: ReplayPictures,
}

impl ReplayPictures {
    /// Reserve a fresh id before the first operation can reach the writer.
    #[must_use]
    pub fn start(&self) -> ReplayRun {
        let id = RunId::new();
        self.active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, Pending::default());
        ReplayRun {
            id,
            pictures: self.clone(),
        }
    }

    pub(crate) fn register(&self, op: OperationId) -> Option<ReplayWriter> {
        let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        let pending = active.get_mut(&op.run)?;
        let (send, read) = oneshot::channel();
        pending.readers.insert(op.seq, read);
        Some(ReplayWriter {
            file: Arc::clone(&pending.file),
            send,
        })
    }
}

impl ReplayRun {
    /// The id to use for this call's trace.
    #[must_use]
    pub fn id(&self) -> RunId {
        self.id
    }

    /// Move the single-use reader to its audit row. A withheld or dropped job
    /// closes the channel without a file range.
    pub fn take(&self, op: OperationId) -> Option<BoxFuture<'static, Option<Vec<u8>>>> {
        if op.run != self.id {
            return None;
        }
        let mut active = self
            .pictures
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let pending = active.get_mut(&self.id)?;
        let read = pending.readers.remove(&op.seq)?;
        let file = Arc::clone(&pending.file);
        Some(Box::pin(async move {
            let (offset, size) = read.await.ok()?;
            let mut file = file.lock().await;
            let file = file.as_mut()?;
            file.seek(SeekFrom::Start(offset)).await.ok()?;
            let mut jpeg = vec![0; size];
            file.read_exact(&mut jpeg).await.ok()?;
            Some(jpeg)
        }))
    }
}

impl Drop for ReplayRun {
    fn drop(&mut self) {
        self.pictures
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
    }
}

/// The camera's half of a replay picture.
pub struct ReplayWriter {
    file: Arc<AsyncMutex<Option<File>>>,
    send: oneshot::Sender<(u64, usize)>,
}

impl ReplayWriter {
    /// Stage the JPEG within the trace's screenshot budget. Never evict an
    /// earlier operation to admit a newer one.
    pub async fn store(self, jpeg: &[u8]) -> Shot {
        if self.send.is_closed() {
            return Shot::Dropped;
        }
        match self.append(jpeg).await {
            Ok(offset) => {
                if self.send.send((offset, jpeg.len())).is_ok() {
                    Shot::Transferred
                } else {
                    Shot::Dropped
                }
            }
            Err(error) => {
                tracing::warn!(%error, "could not stage replay screenshot");
                Shot::Dropped
            }
        }
    }

    async fn append(&self, jpeg: &[u8]) -> io::Result<u64> {
        let mut file = self.file.lock().await;
        let file = match file.as_mut() {
            Some(file) => file,
            None => file.insert(File::from_std(spawn_blocking(tempfile::tempfile).await??)),
        };
        let offset = file.seek(SeekFrom::End(0)).await?;
        let len = u64::try_from(jpeg.len()).unwrap_or(u64::MAX);
        if offset.saturating_add(len) > RetentionPolicy::default().screenshot_cap {
            return Err(io::Error::other("replay staging budget exhausted"));
        }
        file.write_all(jpeg).await?;
        file.flush().await?;
        Ok(offset)
    }
}

#[cfg(test)]
mod tests {
    use super::{OperationId, ReplayPictures, Shot};

    #[tokio::test]
    async fn dropping_one_run_releases_only_its_unclaimed_pictures() -> Result<(), &'static str> {
        let pictures = ReplayPictures::default();
        let stopped = pictures.start();
        let run = pictures.start();
        let abandoned = OperationId::new(stopped.id(), 1);
        let writer = pictures.register(abandoned).ok_or("stopped")?;
        let first = OperationId::new(run.id(), 1);
        let second = OperationId::new(run.id(), 2);
        let a = pictures.register(first).ok_or("first")?;
        let b = pictures.register(second).ok_or("second")?;
        assert!(stopped.take(first).is_none());
        drop(stopped);
        assert_eq!(writer.store(&[1]).await, Shot::Dropped);
        assert!(pictures.register(abandoned).is_none());
        assert_eq!(b.store(&[2, 3]).await, Shot::Transferred);
        let read_a = run.take(first).ok_or("first reader")?;
        let read_b = run.take(second).ok_or("second reader")?;
        drop(run);
        assert_eq!(read_b.await, Some(vec![2, 3]));
        assert_eq!(a.store(&[4]).await, Shot::Transferred);
        assert_eq!(read_a.await, Some(vec![4]));
        Ok(())
    }
}
