//! Keeps the agent's `run` scripts in the session's run journal while ultrafast skills are on,
//! so saving the session as a skill can compile it. Flow runs and scripts that may hold secrets
//! are never kept.

use crate::{
    clock::now_epoch_ms,
    services::flow::journal::{self as run_journal, JournalEntry, RETENTION},
};
use std::sync::atomic::{AtomicI64, Ordering};

const SWEEP_EVERY_MS: i64 = 60 * 60 * 1000;
static LAST_SWEEP_MS: AtomicI64 = AtomicI64::new(0);

pub(crate) async fn append(
    dir: std::path::PathBuf,
    session: String,
    entry: JournalEntry,
) -> anyhow::Result<()> {
    let now = now_epoch_ms();
    let sweep = now - LAST_SWEEP_MS.load(Ordering::Relaxed) > SWEEP_EVERY_MS;
    if sweep {
        LAST_SWEEP_MS.store(now, Ordering::Relaxed);
    }
    tokio::task::spawn_blocking(move || {
        if sweep {
            run_journal::sweep(&dir, RETENTION);
        }
        run_journal::append(&dir, &session, &entry)
    })
    .await??;
    Ok(())
}
