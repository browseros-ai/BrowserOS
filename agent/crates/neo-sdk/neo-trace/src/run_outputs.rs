//! The files a run keeps beside the trace, other than screenshots: the downloads Neo copied for
//! it and the byte values its reply was too large to carry, under `outputs/<run>/` beside
//! `trace.db`.
//!
//! ```text
//!  outputs/<run>/downloads.json      the run's downloads (RunDownload), written once at its end
//!  outputs/<run>/downloads/<index>   the bytes of each completed one
//!  outputs/<run>/blobs/<id>          each byte value the reply names as {"$neo":"blob","id"}
//! ```
//!
//! claw-sdk writes them when a run ends, before it answers the run, so a host that reads them
//! right after the reply finds them; nothing here goes through the writer task. The age sweep
//! deletes `outputs/<run>` with the run's rows. Blobs made under trace.values off instead
//! carry a durable absolute expiry and leave after ten minutes; downloads keep their retention.
//! The screenshot cap never touches them: it frees screenshot bytes only. Every path is
//! built from a typed id and an index, never from text read back, so no stored value can point
//! a read or a delete outside the directory.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::{io, str};

use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;
use tracing::warn;

use crate::{BlobId, EpochMillis, RunDownload, RunId, TraceError};

/// Whether the aggregate kept-output byte budget is applied (`NEO_REPLAY_BUDGET`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputBudgetMode {
    /// Count would-be evictions, keep everything (previous behavior).
    Off,
    /// Count and log would-be evictions, keep everything.
    Observe,
    /// Evict the least recently used run's outputs before new keeps when over budget.
    Enforce,
}

/// One run's kept-output accounting.
#[derive(Clone, Copy, Debug, Default)]
struct KeptEntry {
    blobs: u64,
    downloads: u64,
    manifest: u64,
    last_used: u64,
}

impl KeptEntry {
    fn total(&self) -> u64 {
        self.blobs
            .saturating_add(self.downloads)
            .saturating_add(self.manifest)
    }
}

#[derive(Debug)]
struct KeptBudget {
    max_bytes: u64,
    mode: OutputBudgetMode,
    runs: HashMap<RunId, KeptEntry>,
    tick: u64,
    evicted_runs: u64,
    would_evict_runs: u64,
}

impl Default for KeptBudget {
    fn default() -> Self {
        Self {
            max_bytes: 0,
            mode: OutputBudgetMode::Off,
            runs: HashMap::new(),
            tick: 0,
            evicted_runs: 0,
            would_evict_runs: 0,
        }
    }
}

impl KeptBudget {
    fn total_bytes(&self) -> u64 {
        self.runs.values().map(KeptEntry::total).sum()
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn entry(&mut self, run: RunId) -> &mut KeptEntry {
        self.runs.entry(run).or_default()
    }
}

/// A snapshot of kept-output budget accounting, for diagnostics and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputBudgetStats {
    /// Configured aggregate budget in bytes; `0` means unlimited.
    pub max_bytes: u64,
    /// Total kept bytes accounted across runs now.
    pub total_bytes: u64,
    /// Runs with kept-output accounting.
    pub runs: usize,
    /// Runs whose output directories were evicted under the budget.
    pub evicted_runs: u64,
    /// Runs that would have been evicted in `off`/`observe` mode.
    pub would_evict_runs: u64,
}

/// The outputs directory of one trace file. Cheap to clone.
#[derive(Clone, Debug)]
pub struct RunOutputs {
    root: Arc<Path>,
    /// Only runs with a durable expiry sidecar. Upkeep reads this list, never scans the disk.
    expiring: Arc<Mutex<HashMap<RunId, EpochMillis>>>,
    /// Aggregate kept-output budget: per-run bytes and LRU order (`P1-1`).
    kept: Arc<Mutex<KeptBudget>>,
}

impl RunOutputs {
    /// The `outputs` directory beside the trace file at `db`.
    pub(crate) fn beside(db: &Path) -> Self {
        let dir = db.parent().unwrap_or_else(|| Path::new("."));
        Self {
            root: Arc::from(dir.join("outputs")),
            expiring: Arc::default(),
            kept: Arc::default(),
        }
    }

    /// Sets the aggregate kept-output budget and whether it is applied. The server calls this
    /// once when opening the trace; `0` means unlimited. Default is unlimited (`Off`), preserving
    /// the behavior of direct callers.
    pub async fn configure_kept_budget(&self, max_bytes: u64, mode: OutputBudgetMode) {
        let mut kept = self.kept.lock().await;
        kept.max_bytes = max_bytes;
        kept.mode = mode;
    }

    /// The kept-output budget's current accounting.
    pub async fn kept_budget_stats(&self) -> OutputBudgetStats {
        let kept = self.kept.lock().await;
        OutputBudgetStats {
            max_bytes: kept.max_bytes,
            total_bytes: kept.total_bytes(),
            runs: kept.runs.len(),
            evicted_runs: kept.evicted_runs,
            would_evict_runs: kept.would_evict_runs,
        }
    }

    /// Reconciles the in-memory accounting with what is on disk under the outputs root.
    async fn scan_kept(&self) -> io::Result<()> {
        let mut measured: Vec<(RunId, KeptEntry)> = Vec::new();
        let mut dirs = match tokio::fs::read_dir(&self.root).await {
            Ok(dirs) => dirs,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut kept = self.kept.lock().await;
                kept.runs.clear();
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        while let Some(dir) = dirs.next_entry().await? {
            let Ok(run) = dir.file_name().to_string_lossy().parse::<RunId>() else {
                continue;
            };
            let mut entry = KeptEntry::default();
            entry.blobs = dir_size(&dir.path().join("blobs")).await?;
            entry.downloads = dir_size(&dir.path().join("downloads")).await?;
            entry.manifest = file_size(&self.manifest(run)).await?;
            measured.push((run, entry));
        }
        let mut kept = self.kept.lock().await;
        for (run, entry) in measured {
            let last_used = kept.next_tick();
            let entry = KeptEntry { last_used, ..entry };
            kept.runs.insert(run, entry);
        }
        Ok(())
    }

    /// Makes room for `incoming` bytes under `run` before a keep. In enforce mode, the least
    /// recently used runs' output directories (never `run`'s own) are removed until the budget
    /// fits; `off`/`observe` only count what would be evicted. A single run larger than the
    /// whole budget is still kept rather than breaking its reply contract, and the overshoot is
    /// logged.
    async fn make_room(&self, run: RunId, incoming: u64) -> io::Result<()> {
        loop {
            let (mode, max_bytes, over, victim) = {
                let mut kept = self.kept.lock().await;
                let max_bytes = kept.max_bytes;
                let mode = kept.mode;
                if max_bytes == 0 {
                    return Ok(());
                }
                let total = kept.total_bytes();
                if total.saturating_add(incoming) <= max_bytes {
                    return Ok(());
                }
                if mode != OutputBudgetMode::Enforce {
                    // Count potential victims without mutating state.
                    let mut candidates: Vec<(u64, u64, RunId)> = kept
                        .runs
                        .iter()
                        .filter(|(id, _)| **id != run)
                        .map(|(id, entry)| (entry.last_used, entry.total(), *id))
                        .collect();
                    candidates.sort_unstable_by_key(|(tick, _, _)| *tick);
                    let mut bytes = total;
                    let mut victims = 0u64;
                    for (_, size, _) in candidates {
                        if bytes.saturating_add(incoming) <= max_bytes {
                            break;
                        }
                        bytes = bytes.saturating_sub(size);
                        victims += 1;
                    }
                    if bytes.saturating_add(incoming) > max_bytes {
                        victims += 1;
                    }
                    kept.would_evict_runs = kept.would_evict_runs.saturating_add(victims);
                    return Ok(());
                }
                let victim = kept
                    .runs
                    .iter()
                    .filter(|(id, _)| **id != run)
                    .min_by_key(|(_, entry)| entry.last_used)
                    .map(|(id, _)| *id);
                (mode, max_bytes, true, victim)
            };
            let _ = (mode, over);
            let Some(victim) = victim else {
                tracing::warn!(
                    %run,
                    incoming,
                    max_bytes,
                    "a run's kept outputs exceed the aggregate budget on their own; keeping them intact"
                );
                return Ok(());
            };
            let dir = self.run_dir(victim);
            if let Err(error) = tokio::fs::remove_dir_all(&dir).await {
                if error.kind() != io::ErrorKind::NotFound {
                    tracing::warn!(
                        %victim,
                        %error,
                        "could not evict a run's kept outputs under the byte budget"
                    );
                    return Ok(());
                }
            }
            self.expiring.lock().await.remove(&victim);
            let mut kept = self.kept.lock().await;
            kept.runs.remove(&victim);
            kept.evicted_runs = kept.evicted_runs.saturating_add(1);
        }
    }

    /// Records `bytes` more blob bytes for `run` after a successful keep and refreshes its LRU.
    async fn record_blob(&self, run: RunId, bytes: u64) {
        let mut kept = self.kept.lock().await;
        let tick = kept.next_tick();
        let entry = kept.entry(run);
        entry.blobs = entry.blobs.saturating_add(bytes);
        entry.last_used = tick;
    }

    async fn record_download(&self, run: RunId, bytes: u64) {
        let mut kept = self.kept.lock().await;
        let tick = kept.next_tick();
        let entry = kept.entry(run);
        entry.downloads = entry.downloads.saturating_add(bytes);
        entry.last_used = tick;
    }

    async fn record_manifest(&self, run: RunId, bytes: u64) {
        let mut kept = self.kept.lock().await;
        let tick = kept.next_tick();
        let entry = kept.entry(run);
        entry.manifest = bytes;
        entry.last_used = tick;
    }

    async fn touch(&self, run: RunId) {
        let mut kept = self.kept.lock().await;
        let tick = kept.next_tick();
        if let Some(entry) = kept.runs.get_mut(&run) {
            entry.last_used = tick;
        }
    }

    async fn forget_recorded_blobs(&self, run: RunId) {
        let mut kept = self.kept.lock().await;
        if let Some(entry) = kept.runs.get_mut(&run) {
            entry.blobs = 0;
            if entry.total() == 0 {
                kept.runs.remove(&run);
            }
        }
    }

    /// The directory holding everything `run` kept.
    pub(crate) fn run_dir(&self, run: RunId) -> PathBuf {
        self.root.join(run.to_string())
    }

    fn manifest(&self, run: RunId) -> PathBuf {
        self.run_dir(run).join("downloads.json")
    }

    fn download_path(&self, run: RunId, index: u32) -> PathBuf {
        self.run_dir(run).join("downloads").join(index.to_string())
    }

    fn blob_path(&self, run: RunId, id: BlobId) -> PathBuf {
        self.run_dir(run).join("blobs").join(id.to_string())
    }

    fn blob_expiry(&self, run: RunId) -> PathBuf {
        self.run_dir(run).join("blob-expiry")
    }

    /// Records an absolute expiry before the first blob of a run recorded without values.
    /// The sidecar is independent of SQLite: a crash after output delivery but before the
    /// trace end commits must still preserve the caller's ten-minute fetch window.
    ///
    /// # Errors
    /// When the sidecar cannot be written. The caller must then write no blobs.
    pub async fn keep_blobs_until(&self, run: RunId, until: EpochMillis) -> io::Result<()> {
        let mut expiring = self.expiring.lock().await;
        tokio::fs::create_dir_all(self.run_dir(run)).await?;
        let path = self.blob_expiry(run);
        let partial = path.with_extension("partial");
        let mut file = tokio::fs::File::create(&partial).await?;
        file.write_all(until.millis().to_string().as_bytes())
            .await?;
        file.sync_all().await?;
        drop(file);
        tokio::fs::rename(partial, path).await?;
        // Publish the deadline durably before a blob can reach disk. Sync the new run entry
        // as well as its sidecar, so filesystem recovery cannot keep bytes without their lease.
        // Windows flushes the file above but cannot open directories for fsync.
        #[cfg(unix)]
        for directory in [self.run_dir(run), self.root.to_path_buf()] {
            tokio::fs::File::open(directory).await?.sync_all().await?;
        }
        expiring.insert(run, until);
        Ok(())
    }

    /// Restores the expiry list once at startup, including outputs whose run end never
    /// committed. Names are parsed as typed run ids; unrelated files cannot become delete paths.
    /// Expired blobs are removed before listeners serve, and future ones enter the upkeep list.
    /// An unreadable deadline would otherwise retain values indefinitely or prevent startup,
    /// so malformed contents count as already due; filesystem read and cleanup errors still fail.
    ///
    /// # Errors
    /// When output directories or an expiry sidecar cannot be read, or cleanup fails.
    pub async fn restore_blob_expiries(&self, now: EpochMillis) -> io::Result<()> {
        let mut dirs = match tokio::fs::read_dir(&self.root).await {
            Ok(dirs) => dirs,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let mut expiring = self.expiring.lock().await;
        while let Some(dir) = dirs.next_entry().await? {
            let Ok(run) = dir.file_name().to_string_lossy().parse::<RunId>() else {
                continue;
            };
            let bytes = match tokio::fs::read(self.blob_expiry(run)).await {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            let until = match str::from_utf8(&bytes)
                .ok()
                .and_then(|text| text.trim().parse::<i64>().ok())
            {
                Some(millis) => EpochMillis::from_millis(millis),
                None => {
                    warn!(%run, "invalid blob expiry; removing the run's blobs before startup");
                    now
                }
            };
            expiring.insert(run, until);
        }
        drop(expiring);
        self.scan_kept().await?;
        self.expire_blobs(now).await?;
        // A fresh process starts within its budget if the prior one outgrew it.
        let mode = self.kept.lock().await.mode;
        if mode == OutputBudgetMode::Enforce {
            self.make_room(RunId::new(), 0).await?;
        }
        Ok(())
    }

    /// Removes due blobs and their sidecars, leaving downloads and every on-mode output alone.
    /// The in-memory list bounds each minute pass to runs this process wrote or restored;
    /// failed deletes stay listed for the next pass. Retention may already have removed a run.
    ///
    /// # Errors
    /// When an expired blob folder or its sidecar cannot be removed.
    pub async fn expire_blobs(&self, now: EpochMillis) -> io::Result<()> {
        let due: Vec<RunId> = {
            let expiring = self.expiring.lock().await;
            expiring
                .iter()
                .filter_map(|(&run, &until)| (until <= now).then_some(run))
                .collect()
        };
        let mut failure = None;
        for run in due {
            let removed = async {
                self.forget_blobs(run).await?;
                match tokio::fs::remove_file(self.blob_expiry(run)).await {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                    _ => Ok(()),
                }
            }
            .await;
            match removed {
                Ok(()) => {
                    self.expiring.lock().await.remove(&run);
                }
                Err(error) => {
                    failure = Some(error);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }

    /// Writes blob `id` of `run`: bytes its reply names instead of carrying them.
    ///
    /// # Errors
    /// When the file cannot be written.
    pub async fn keep_blob(&self, run: RunId, id: BlobId, bytes: &[u8]) -> io::Result<()> {
        self.make_room(run, bytes.len() as u64).await?;
        let path = self.blob_path(run, id);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(path, bytes).await?;
        self.record_blob(run, bytes.len() as u64).await;
        Ok(())
    }

    /// Removes every blob `run` kept, and leaves its downloads: what a run whose reply named its
    /// blobs but could not keep them all does, so no reply-less bytes stay until the sweep.
    ///
    /// # Errors
    /// When the blobs exist but cannot be removed.
    pub async fn forget_blobs(&self, run: RunId) -> io::Result<()> {
        match tokio::fs::remove_dir_all(self.run_dir(run).join("blobs")).await {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        self.forget_recorded_blobs(run).await;
        Ok(())
    }

    /// Blob `id` of `run`, open for reading, with its length; `None` when the run has none such.
    ///
    /// # Errors
    /// When the file exists but cannot be opened.
    pub async fn open_blob(&self, run: RunId, id: BlobId) -> Result<Option<KeptFile>, TraceError> {
        let opened = open(&self.blob_path(run, id)).await?;
        if opened.is_some() {
            self.touch(run).await;
        }
        Ok(opened)
    }

    /// Copies the finished download at `source` in as download `index` of `run`, and answers how
    /// many bytes it kept. A copy, not a link: the browser's file stays the script's to change
    /// or replace, and what the host reads stays what the run downloaded. Only a whole copy
    /// appears under the download's name.
    ///
    /// # Errors
    /// When `source` cannot be read or the copy cannot be written.
    pub async fn keep_download(&self, run: RunId, index: u32, source: &Path) -> io::Result<u64> {
        let expected = tokio::fs::metadata(source)
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        self.make_room(run, expected).await?;
        let target = self.download_path(run, index);
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        // Through a temporary name, so a copy cut short is never served as the download.
        let partial = target.with_extension("partial");
        #[cfg(unix)]
        let size = tokio::fs::copy(source, &partial).await?;
        // On Windows keep the trace directory's inherited ACL and copy only the bytes.
        #[cfg(windows)]
        let size = {
            let mut input = tokio::fs::File::open(source).await?;
            let mut output = tokio::fs::File::create(&partial).await?;
            let size = tokio::io::copy(&mut input, &mut output).await?;
            output.flush().await?;
            size
        };
        tokio::fs::rename(&partial, &target).await?;
        self.record_download(run, size).await;
        Ok(size)
    }

    /// Records `run`'s downloads, once, after every file it kept. It goes through a temporary
    /// file and a rename, so a reader sees the whole list or none.
    ///
    /// # Errors
    /// When the list cannot be written.
    pub async fn record_downloads(&self, run: RunId, downloads: &[RunDownload]) -> io::Result<()> {
        let manifest = self.manifest(run);
        if let Some(parent) = manifest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let json = serde_json::to_vec(downloads).map_err(io::Error::other)?;
        let len = json.len() as u64;
        self.make_room(run, len).await?;
        let partial = manifest.with_extension("json.partial");
        tokio::fs::write(&partial, json).await?;
        tokio::fs::rename(&partial, &manifest).await?;
        self.record_manifest(run, len).await;
        Ok(())
    }

    /// `run`'s downloads, by index; none when the run recorded none.
    ///
    /// # Errors
    /// When the list exists but cannot be read.
    pub async fn downloads(&self, run: RunId) -> Result<Vec<RunDownload>, TraceError> {
        match tokio::fs::read(self.manifest(run)).await {
            Ok(json) => serde_json::from_slice(&json)
                .map_err(|error| TraceError::Corrupt(format!("run {run}'s downloads: {error}"))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(TraceError::Output(error)),
        }
    }

    /// The bytes Neo kept of download `index` of `run`, open for reading, with their length;
    /// `None` when it kept none.
    ///
    /// # Errors
    /// When the file exists but cannot be opened.
    pub async fn open_download(
        &self,
        run: RunId,
        index: u32,
    ) -> Result<Option<KeptFile>, TraceError> {
        let opened = open(&self.download_path(run, index)).await?;
        if opened.is_some() {
            self.touch(run).await;
        }
        Ok(opened)
    }
}

/// A file a run kept, open for reading.
#[derive(Debug)]
pub struct KeptFile {
    /// The file, at its start.
    pub file: tokio::fs::File,
    /// Its length in bytes.
    pub size: u64,
}

async fn file_size(path: &Path) -> io::Result<u64> {
    match tokio::fs::metadata(path).await {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error),
    }
}

async fn dir_size(path: &Path) -> io::Result<u64> {
    let mut stack = vec![path.to_path_buf()];
    let mut total = 0u64;
    while let Some(next) = stack.pop() {
        let mut entries = match tokio::fs::read_dir(&next).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        while let Some(entry) = entries.next_entry().await? {
            let metadata = entry.metadata().await?;
            if metadata.is_dir() {
                stack.push(entry.path());
            } else {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    Ok(total)
}

async fn open(path: &Path) -> Result<Option<KeptFile>, TraceError> {
    let file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(TraceError::Output(error)),
    };
    let size = file.metadata().await.map_err(TraceError::Output)?.len();
    Ok(Some(KeptFile { file, size }))
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::path::PathBuf;

    use tokio::io::AsyncReadExt;

    use super::{KeptFile, OutputBudgetMode, RunOutputs};
    use crate::{BlobId, DownloadStatus, EpochMillis, RunDownload, RunId};

    #[test]
    fn a_runs_outputs_live_in_its_own_directory_beside_the_trace_file() {
        let outputs = RunOutputs::beside(std::path::Path::new("/data/claw-sdk/trace.db"));
        let run = RunId::new();
        assert_eq!(
            outputs.run_dir(run),
            PathBuf::from(format!("/data/claw-sdk/outputs/{run}"))
        );
        assert_eq!(
            outputs.download_path(run, 2),
            PathBuf::from(format!("/data/claw-sdk/outputs/{run}/downloads/2"))
        );
        assert_eq!(
            outputs.blob_path(run, BlobId::new(1)),
            PathBuf::from(format!("/data/claw-sdk/outputs/{run}/blobs/b1"))
        );
    }

    #[tokio::test]
    async fn a_kept_blob_reads_back() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let outputs = RunOutputs::beside(&dir.path().join("trace.db"));
        let run = RunId::new();
        assert!(outputs.open_blob(run, BlobId::new(0)).await?.is_none());
        outputs.keep_blob(run, BlobId::new(0), b"\x89PNG").await?;
        let KeptFile { mut file, size } = outputs
            .open_blob(run, BlobId::new(0))
            .await?
            .ok_or("kept")?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).await?;
        assert_eq!((bytes.as_slice(), size), (&b"\x89PNG"[..], 4));
        Ok(())
    }

    #[tokio::test]
    async fn forgetting_blobs_keeps_the_runs_downloads() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let outputs = RunOutputs::beside(&dir.path().join("trace.db"));
        let run = RunId::new();
        outputs.forget_blobs(run).await?;
        let source = dir.path().join("statement.txt");
        tokio::fs::write(&source, b"balance").await?;
        outputs.keep_download(run, 0, &source).await?;
        outputs.keep_blob(run, BlobId::new(0), b"png").await?;
        outputs.forget_blobs(run).await?;
        assert!(outputs.open_blob(run, BlobId::new(0)).await?.is_none());
        assert!(outputs.open_download(run, 0).await?.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn a_kept_download_reads_back_with_its_record() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let outputs = RunOutputs::beside(&dir.path().join("trace.db"));
        let run = RunId::new();
        assert!(outputs.downloads(run).await?.is_empty());
        assert!(outputs.open_download(run, 0).await?.is_none());
        let source = dir.path().join("statement.txt");
        tokio::fs::write(&source, b"balance 42").await?;
        let size = outputs.keep_download(run, 0, &source).await?;
        // The browser's file is the script's: changing it later leaves the kept bytes alone.
        tokio::fs::write(&source, b"changed").await?;
        let record = RunDownload {
            index: 0,
            url: "https://example.com/statement.txt".to_owned(),
            suggested_filename: "statement.txt".to_owned(),
            path: Some(source.to_string_lossy().into_owned()),
            size: Some(size),
            state: DownloadStatus::Completed,
            failure: None,
        };
        outputs
            .record_downloads(run, std::slice::from_ref(&record))
            .await?;
        assert_eq!(outputs.downloads(run).await?, vec![record]);
        let KeptFile { mut file, size } = outputs.open_download(run, 0).await?.ok_or("kept")?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).await?;
        assert_eq!((bytes.as_slice(), size), (&b"balance 42"[..], 10));
        Ok(())
    }

    #[tokio::test]
    async fn kept_output_budget_enforce_evicts_lru_other_runs_and_keeps_the_current_run()
    -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let outputs = RunOutputs::beside(&dir.path().join("trace.db"));
        outputs
            .configure_kept_budget(10, OutputBudgetMode::Enforce)
            .await;
        let a = RunId::new();
        let b = RunId::new();
        let c = RunId::new();
        outputs.keep_blob(a, BlobId::new(0), b"aaaa").await?;
        outputs.keep_blob(b, BlobId::new(0), b"bbbb").await?;
        // Opening A refreshes its LRU order, so B is now the oldest and the eviction victim.
        assert!(outputs.open_blob(a, BlobId::new(0)).await?.is_some());
        outputs.keep_blob(c, BlobId::new(0), b"cccc").await?;
        let stats = outputs.kept_budget_stats().await;
        assert_eq!(stats.total_bytes, 8);
        assert_eq!(stats.runs, 2);
        assert_eq!(
            stats.evicted_runs, 1,
            "one older run's outputs were evicted"
        );
        assert!(
            outputs.open_blob(b, BlobId::new(0)).await?.is_none(),
            "the least recently used other run was evicted"
        );
        assert!(outputs.open_blob(a, BlobId::new(0)).await?.is_some());
        assert!(outputs.open_blob(c, BlobId::new(0)).await?.is_some());

        // A single run larger than the whole budget is kept intact, never evicting itself.
        let small = RunOutputs::beside(&dir.path().join("small.db"));
        small
            .configure_kept_budget(4, OutputBudgetMode::Enforce)
            .await;
        let d = RunId::new();
        small.keep_blob(d, BlobId::new(0), b"01234567").await?;
        small.keep_blob(d, BlobId::new(1), b"89ab").await?;
        assert!(small.open_blob(d, BlobId::new(0)).await?.is_some());
        assert!(small.open_blob(d, BlobId::new(1)).await?.is_some());
        let stats = small.kept_budget_stats().await;
        assert_eq!(stats.runs, 1);
        assert!(
            stats.total_bytes > stats.max_bytes,
            "the oversized run stays whole"
        );
        Ok(())
    }

    #[tokio::test]
    async fn kept_output_budget_observe_and_off_only_count_would_evict()
    -> Result<(), Box<dyn Error>> {
        for mode in [OutputBudgetMode::Observe, OutputBudgetMode::Off] {
            let dir = tempfile::tempdir()?;
            let outputs = RunOutputs::beside(&dir.path().join("trace.db"));
            outputs.configure_kept_budget(10, mode).await;
            let a = RunId::new();
            let b = RunId::new();
            outputs.keep_blob(a, BlobId::new(0), b"aaaaaa").await?;
            outputs.keep_blob(b, BlobId::new(0), b"bbbbbb").await?;
            let stats = outputs.kept_budget_stats().await;
            assert_eq!(stats.runs, 2, "{mode:?}: nothing was deleted");
            assert_eq!(stats.total_bytes, 12, "{mode:?}: bytes stay above budget");
            assert_eq!(stats.evicted_runs, 0, "{mode:?}: no eviction applied");
            assert_eq!(
                stats.would_evict_runs, 1,
                "{mode:?}: would-be victim counted"
            );
            assert!(outputs.open_blob(a, BlobId::new(0)).await?.is_some());
            assert!(outputs.open_blob(b, BlobId::new(0)).await?.is_some());
        }
        Ok(())
    }

    #[tokio::test]
    async fn restore_scans_kept_outputs_and_enforces_the_budget() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("trace.db");
        let writer = RunOutputs::beside(&db);
        let a = RunId::new();
        let b = RunId::new();
        writer.keep_blob(a, BlobId::new(0), b"aaaaa").await?;
        writer.keep_blob(b, BlobId::new(0), b"bbbbb").await?;
        assert_eq!(writer.kept_budget_stats().await.total_bytes, 10);

        let restored = RunOutputs::beside(&db);
        restored
            .configure_kept_budget(8, OutputBudgetMode::Enforce)
            .await;
        restored
            .restore_blob_expiries(EpochMillis::from_millis(0))
            .await?;
        let stats = restored.kept_budget_stats().await;
        assert_eq!(stats.runs, 1, "the restored scan applied the budget");
        assert_eq!(stats.total_bytes, 5);
        assert_eq!(stats.evicted_runs, 1);
        assert!(stats.total_bytes <= stats.max_bytes);
        let a_kept = restored.open_blob(a, BlobId::new(0)).await?.is_some();
        let b_kept = restored.open_blob(b, BlobId::new(0)).await?.is_some();
        assert!(a_kept ^ b_kept, "exactly one run's outputs survived");
        Ok(())
    }
}
