//! Zero-dependency non-poisoning lock helpers and bounded channel backpressure helpers.
//!
//! A panic in one gateway task must never cascade across unrelated tasks via `Mutex`/`RwLock`
//! poison panics. Every recovery emits a structured JSON diagnostic on stderr.

use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use tokio::sync::mpsc::{self, error::TrySendError};

/// Default bounded capacity for gateway outbound/control/telemetry/UI queues.
pub const DEFAULT_BOUNDED_QUEUE_CAP: usize = 512;

/// Acquires a [`Mutex`] guard, recovering via `PoisonError::into_inner()` with structured logging.
pub fn lock_unpoisoned<'a, T: ?Sized>(mutex: &'a Mutex<T>, label: &str) -> MutexGuard<'a, T> {
    mutex.lock().unwrap_or_else(|poisoned| {
        eprintln!(
            "{{\"level\":\"error\",\"component\":\"gateway.sync\",\"event\":\"mutex_poison_recovered\",\"lock\":{}}}",
            serde_json::to_string(label).unwrap_or_else(|_| "\"unknown\"".to_owned())
        );
        poisoned.into_inner()
    })
}

/// Acquires an [`RwLock`] read guard, recovering via `PoisonError::into_inner()` with structured logging.
pub fn read_unpoisoned<'a, T: ?Sized>(lock: &'a RwLock<T>, label: &str) -> RwLockReadGuard<'a, T> {
    lock.read().unwrap_or_else(|poisoned| {
        eprintln!(
            "{{\"level\":\"error\",\"component\":\"gateway.sync\",\"event\":\"rwlock_read_poison_recovered\",\"lock\":{}}}",
            serde_json::to_string(label).unwrap_or_else(|_| "\"unknown\"".to_owned())
        );
        poisoned.into_inner()
    })
}

/// Acquires an [`RwLock`] write guard, recovering via `PoisonError::into_inner()` with structured logging.
pub fn write_unpoisoned<'a, T: ?Sized>(
    lock: &'a RwLock<T>,
    label: &str,
) -> RwLockWriteGuard<'a, T> {
    lock.write().unwrap_or_else(|poisoned| {
        eprintln!(
            "{{\"level\":\"error\",\"component\":\"gateway.sync\",\"event\":\"rwlock_write_poison_recovered\",\"lock\":{}}}",
            serde_json::to_string(label).unwrap_or_else(|_| "\"unknown\"".to_owned())
        );
        poisoned.into_inner()
    })
}

/// Ergonomic non-poisoning extension trait for [`Mutex`].
pub trait UnpoisonedMutexExt<T: ?Sized> {
    /// Acquires the mutex guard without panicking on poison.
    fn lock_unpoisoned(&self, label: &str) -> MutexGuard<'_, T>;
}

impl<T: ?Sized> UnpoisonedMutexExt<T> for Mutex<T> {
    fn lock_unpoisoned(&self, label: &str) -> MutexGuard<'_, T> {
        lock_unpoisoned(self, label)
    }
}

/// Ergonomic non-poisoning extension trait for [`RwLock`].
pub trait UnpoisonedRwLockExt<T: ?Sized> {
    /// Acquires a shared read guard without panicking on poison.
    fn read_unpoisoned(&self, label: &str) -> RwLockReadGuard<'_, T>;

    /// Acquires an exclusive write guard without panicking on poison.
    fn write_unpoisoned(&self, label: &str) -> RwLockWriteGuard<'_, T>;
}

impl<T: ?Sized> UnpoisonedRwLockExt<T> for RwLock<T> {
    fn read_unpoisoned(&self, label: &str) -> RwLockReadGuard<'_, T> {
        read_unpoisoned(self, label)
    }

    fn write_unpoisoned(&self, label: &str) -> RwLockWriteGuard<'_, T> {
        write_unpoisoned(self, label)
    }
}

/// Outcome of a non-blocking bounded channel send (`try_send`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundedSendOutcome {
    Sent,
    Full,
    Closed,
}

/// Attempts a non-blocking `try_send` on a bounded `mpsc::Sender<T>`, emitting a structured
/// backpressure diagnostic on saturation (`TrySendError::Full`) instead of blocking or growing
/// memory without bound.
pub fn try_send_bounded<T>(
    tx: &mpsc::Sender<T>,
    value: T,
    channel_label: &str,
) -> BoundedSendOutcome {
    match tx.try_send(value) {
        Ok(()) => BoundedSendOutcome::Sent,
        Err(TrySendError::Full(_)) => {
            eprintln!(
                "{{\"level\":\"warn\",\"component\":\"gateway.channel\",\"event\":\"channel_saturated\",\"channel\":{},\"capacity\":{}}}",
                serde_json::to_string(channel_label).unwrap_or_else(|_| "\"unknown\"".to_owned()),
                tx.max_capacity()
            );
            BoundedSendOutcome::Full
        }
        Err(TrySendError::Closed(_)) => BoundedSendOutcome::Closed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn poisoned_mutex_and_rwlock_recover_inner_state_without_panicking() {
        let m = Arc::new(Mutex::new(41_u64));
        let m_panic = Arc::clone(&m);
        let _ = std::thread::spawn(move || {
            let mut g = m_panic.lock().unwrap();
            *g = 42;
            panic!("simulated task panic holding mutex");
        })
        .join();
        assert!(m.is_poisoned());
        assert_eq!(*m.lock_unpoisoned("test mutex"), 42);

        let rw = Arc::new(RwLock::new("before".to_owned()));
        let rw_panic = Arc::clone(&rw);
        let _ = std::thread::spawn(move || {
            let mut g = rw_panic.write().unwrap();
            *g = "after".to_owned();
            panic!("simulated task panic holding rwlock");
        })
        .join();
        assert!(rw.is_poisoned());
        assert_eq!(rw.read_unpoisoned("test rwlock").as_str(), "after");
        *rw.write_unpoisoned("test rwlock write") = "recovered".to_owned();
        assert_eq!(rw.read_unpoisoned("test rwlock").as_str(), "recovered");
    }

    #[test]
    fn try_send_bounded_reports_full_non_blockingly_without_deadlock() {
        let (tx, mut rx) = mpsc::channel::<u32>(2);
        assert_eq!(
            try_send_bounded(&tx, 1, "test.ch"),
            BoundedSendOutcome::Sent
        );
        assert_eq!(
            try_send_bounded(&tx, 2, "test.ch"),
            BoundedSendOutcome::Sent
        );
        assert_eq!(
            try_send_bounded(&tx, 3, "test.ch"),
            BoundedSendOutcome::Full
        );
        assert_eq!(rx.try_recv().ok(), Some(1));
        assert_eq!(
            try_send_bounded(&tx, 4, "test.ch"),
            BoundedSendOutcome::Sent
        );
        drop(rx);
        assert_eq!(
            try_send_bounded(&tx, 5, "test.ch"),
            BoundedSendOutcome::Closed
        );
    }
}
