//! A run's whole-page snapshot calls, as each snapshot op itself timed its call: when that call's
//! own timeout passes on Rust's clock.
//!
//! A v1 snapshot's call goes on after its tree: the prelude reads the tab's delta baseline and
//! records the text as pending (`page.snapshotBaseline`, `page.snapshotPending`). The tree op
//! answers with the id of its call (`snapshotCall`), and both baseline ops name it. Whether that
//! call's timeout has passed is decided here, from what the tree op recorded, and never from
//! anything the realm says: the script shares the realm, so a deadline it reported, or an error
//! it built with a timeout's name and fields, proves nothing. A baseline op whose call's timeout
//! passed fails as that call's `wait_timeout` in the phase it names, with its own op id, which
//! the prelude either passes on or answers by returning the snapshot it holds (neo-playwright-js
//! `snapshot-late.ts`).
//!
//! Each call has its own id, so two snapshots of one tab in flight at once are each held to their
//! own deadline, and one with no timeout to none. A script can name an id itself, but only ever
//! gets Rust's answer about a snapshot call it really made: an unknown id has no deadline.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

/// The most snapshot calls one run keeps (`NEO_SNAPSHOT_CALLS_CAP`; `0` disables the cap).
/// Snapshot ops take one entry each; a run that snapshots many tabs or calls keeps only the
/// newest when the cap is reached.
const DEFAULT_MAX_TAKEN: usize = 4_096;

/// How long after its deadline a call stays lookup-able. The baseline ops follow their tree op
/// shortly, and a late reply may still name the call; past this window the entry is stale and
/// the next take prunes it.
const CALL_GRACE: Duration = Duration::from_secs(60);

fn configured_max_taken() -> usize {
    static VALUE: OnceLock<usize> = OnceLock::new();
    *VALUE.get_or_init(|| {
        let name = "NEO_SNAPSHOT_CALLS_CAP";
        match std::env::var(name) {
            Ok(raw) => match raw.trim().parse::<usize>() {
                Ok(value) => value,
                Err(_) => DEFAULT_MAX_TAKEN,
            },
            Err(_) => DEFAULT_MAX_TAKEN,
        }
    })
}

/// One run's whole-page snapshot calls by id. Owned by the run's `RunState`, so it ends with the
/// run.
#[derive(Debug)]
pub(crate) struct SnapshotCalls {
    inner: Mutex<Calls>,
    max_taken: usize,
    pruned: AtomicU64,
}

impl Default for SnapshotCalls {
    fn default() -> Self {
        Self::with_cap(configured_max_taken())
    }
}

#[derive(Debug, Default)]
struct Calls {
    /// The last id handed out; ids start at 1.
    last: u32,
    /// Insertion order for the oldest-first eviction past the cap.
    next_serial: u64,
    /// Each call's timeout and deadline; `None` for a call with no timeout (`timeout: 0`).
    taken: HashMap<u32, Entry>,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    serial: u64,
    taken: Option<Taken>,
}

/// A whole page's tree, taken by a call whose timeout passes at `deadline`.
#[derive(Clone, Copy, Debug)]
struct Taken {
    /// The call's timeout, for the message.
    timeout: Duration,
    /// When it passes: the tree op's start plus that timeout.
    deadline: Instant,
}

impl SnapshotCalls {
    /// A whole page's tree was taken by a call whose timeout is `timeout`, passing at
    /// `deadline`; the call's id, which the tree op answers with. A call with no timeout
    /// (`timeout: 0`) has none to pass.
    pub(crate) fn taken(&self, timeout: Option<Duration>, deadline: Option<Instant>) -> u32 {
        let mut calls = self.lock();
        calls.last = calls.last.wrapping_add(1);
        let id = calls.last;
        let taken = timeout
            .zip(deadline)
            .map(|(timeout, deadline)| Taken { timeout, deadline });
        calls.next_serial = calls.next_serial.wrapping_add(1);
        let serial = calls.next_serial;
        calls.taken.insert(id, Entry { serial, taken });
        let removed = calls.prune(Instant::now(), self.max_taken);
        if removed > 0 {
            self.pruned.fetch_add(removed, Ordering::Relaxed);
        }
        id
    }

    /// Entries this run still remembers.
    #[must_use]
    pub(crate) fn retained(&self) -> usize {
        self.lock().taken.len()
    }

    /// Entries pruned past the cap or after their grace window since this run started.
    #[must_use]
    pub(crate) fn pruned_total(&self) -> u64 {
        self.pruned.load(Ordering::Relaxed)
    }

    /// The timeout of call `id` if it had passed by `now`; `None` while it has not, for a call
    /// with no timeout, and for an id this run never handed out.
    pub(crate) fn passed(&self, id: u32, now: Instant) -> Option<Duration> {
        self.lock()
            .taken
            .get(&id)
            .map(|entry| entry.taken)
            .flatten()
            .filter(|taken| now >= taken.deadline)
            .map(|taken| taken.timeout)
    }

    fn lock(&self) -> MutexGuard<'_, Calls> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl SnapshotCalls {
    /// A store keeping at most `max_taken` calls (`0` disables the cap). `Default` uses the
    /// configured cap; tests build small ones directly.
    pub(crate) fn with_cap(max_taken: usize) -> Self {
        Self {
            inner: Mutex::new(Calls::default()),
            max_taken,
            pruned: AtomicU64::new(0),
        }
    }
}

impl Calls {
    /// Drops entries past their deadline + [`CALL_GRACE`], then oldest entries past the cap;
    /// returns how many went. Within the grace window a passed call still answers, as the
    /// baseline op that names it may arrive after its tree op timed out.
    fn prune(&mut self, now: Instant, max_taken: usize) -> u64 {
        let before = self.taken.len();
        self.taken.retain(|_, entry| {
            entry
                .taken
                .is_none_or(|taken| taken.deadline + CALL_GRACE > now)
        });
        if max_taken > 0 && self.taken.len() > max_taken {
            let mut order: Vec<(u64, u32)> = self
                .taken
                .iter()
                .map(|(id, entry)| (entry.serial, *id))
                .collect();
            order.sort_unstable_by_key(|(serial, _)| *serial);
            let remove = self.taken.len() - max_taken;
            for (_, id) in order.into_iter().take(remove) {
                self.taken.remove(&id);
            }
        }
        u64::try_from(before - self.taken.len()).unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::{CALL_GRACE, SnapshotCalls};

    const TIMEOUT: Duration = Duration::from_millis(5_000);

    #[test]
    fn a_call_times_out_only_once_its_own_deadline_passed() {
        let calls = SnapshotCalls::default();
        let start = Instant::now();
        let deadline = start + TIMEOUT;
        let call = calls.taken(Some(TIMEOUT), Some(deadline));
        assert_eq!(calls.passed(call, start), None, "at the start");
        assert_eq!(
            calls.passed(call, deadline - Duration::from_millis(1)),
            None,
            "1 ms before"
        );
        assert_eq!(calls.passed(call, deadline), Some(TIMEOUT), "on it");
        assert_eq!(
            calls.passed(call, deadline + Duration::from_millis(640)),
            Some(TIMEOUT),
            "640 ms after, as the owner's run 2"
        );
    }

    #[test]
    fn calls_in_flight_together_are_each_held_to_their_own_deadline() {
        let calls = SnapshotCalls::default();
        let now = Instant::now();
        let late = calls.taken(Some(TIMEOUT), Some(now));
        let unlimited = calls.taken(None, None);
        let later = calls.taken(Some(TIMEOUT), Some(now + TIMEOUT));
        assert_ne!(late, unlimited);
        assert_eq!(calls.passed(late, now), Some(TIMEOUT));
        assert_eq!(
            calls.passed(unlimited, now + Duration::from_secs(3_600)),
            None,
            "timeout 0 stays unlimited beside a call that timed out"
        );
        assert_eq!(calls.passed(later, now), None);
    }

    #[test]
    fn an_id_this_run_never_handed_out_has_no_deadline() {
        let calls = SnapshotCalls::default();
        let late = Instant::now() + Duration::from_secs(3_600);
        assert_eq!(calls.passed(1, late), None);
        let call = calls.taken(Some(TIMEOUT), Some(Instant::now()));
        assert_eq!(calls.passed(call.wrapping_add(1), late), None);
    }

    /// Past the cap the oldest snapshot call leaves, while a call inside its grace window still
    /// answers; after the grace window the next take prunes expired entries.
    #[test]
    fn tests_that_snapshot_calls_are_pruned_past_the_cap() {
        let calls = SnapshotCalls::with_cap(2);
        let now = Instant::now();
        let first = calls.taken(Some(TIMEOUT), Some(now + TIMEOUT));
        let second = calls.taken(Some(TIMEOUT), Some(now + TIMEOUT));
        let third = calls.taken(Some(TIMEOUT), Some(now + TIMEOUT));
        assert_eq!(calls.retained(), 2);
        assert_eq!(calls.pruned_total(), 1);
        assert_eq!(
            calls.passed(first, now + TIMEOUT),
            None,
            "the oldest call left"
        );
        assert_eq!(calls.passed(second, now + TIMEOUT), Some(TIMEOUT));
        assert_eq!(calls.passed(third, now + TIMEOUT), Some(TIMEOUT));
    }

    #[tokio::test(start_paused = true)]
    async fn tests_that_an_expired_snapshot_call_leaves_after_grace() {
        let calls = SnapshotCalls::with_cap(0);
        let start = Instant::now();
        let old = calls.taken(Some(TIMEOUT), Some(start));
        tokio::time::advance(TIMEOUT + Duration::from_millis(1)).await;
        assert_eq!(
            calls.passed(old, Instant::now()),
            Some(TIMEOUT),
            "inside the grace window it still answers"
        );
        let fresh = calls.taken(Some(TIMEOUT), Some(Instant::now() + TIMEOUT));
        assert_eq!(calls.retained(), 2, "still inside the grace window");
        tokio::time::advance(CALL_GRACE + Duration::from_millis(1)).await;
        let newer = calls.taken(Some(TIMEOUT), Some(Instant::now() + TIMEOUT));
        assert_eq!(calls.retained(), 2, "the old call was pruned at this take");
        assert_eq!(calls.pruned_total(), 1);
        assert_eq!(calls.passed(old, Instant::now()), None);
        assert_eq!(calls.passed(fresh, Instant::now()), Some(TIMEOUT));
        assert_eq!(
            calls.passed(newer, Instant::now() + TIMEOUT),
            Some(TIMEOUT)
        );
    }
}
