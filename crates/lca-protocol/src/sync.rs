//! The one way to take a lock whose holder may have panicked.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Lock `mutex`, also when a thread panicked while holding it. The data behind these
/// locks stays usable, and a second panic would take the session down.
pub fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::lock;
    use std::sync::{Arc, Mutex};

    // Verifies: gh #755 - a poisoned lock still opens and its data stays usable.
    #[test]
    #[cfg_attr(target_family = "wasm", ignore = "needs a thread")]
    fn a_poisoned_lock_still_opens() {
        let shared = Arc::new(Mutex::new(7u32));
        let held = shared.clone();
        let _ = std::thread::spawn(move || {
            let _guard = lock(&held);
            panic!("poison the lock");
        })
        .join();
        assert!(shared.is_poisoned(), "the lock is poisoned");
        *lock(&shared) += 1;
        assert_eq!(*lock(&shared), 8, "the data is still usable");
    }
}
