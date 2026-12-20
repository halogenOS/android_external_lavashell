// SPDX-License-Identifier: GPL-3.0-only
use std::mem::ManuallyDrop;
use std::num::NonZeroUsize;
use std::ops::{Deref, DerefMut};
use std::sync::{Condvar, Mutex, PoisonError};

struct PoolState<T> {
    idle: Vec<T>,
    live: usize,
}

pub struct SlotPool<T> {
    capacity: NonZeroUsize,
    state: Mutex<PoolState<T>>,
    available: Condvar,
}

pub struct PooledSlot<'a, T> {
    pool: &'a SlotPool<T>,
    slot: ManuallyDrop<T>,
    discarded: bool,
}

struct LiveReservation<'a, T>(&'a SlotPool<T>);

impl<T> Drop for LiveReservation<'_, T> {
    fn drop(&mut self) {
        self.0.release_live_slot();
    }
}

impl<T> SlotPool<T> {
    #[must_use]
    pub const fn new(capacity: NonZeroUsize) -> Self {
        Self {
            capacity,
            state: Mutex::new(PoolState {
                idle: Vec::new(),
                live: 0,
            }),
            available: Condvar::new(),
        }
    }

    pub fn checkout<E>(
        &self,
        create: impl FnOnce() -> Result<T, E>,
    ) -> Result<PooledSlot<'_, T>, E> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(slot) = state.idle.pop() {
                return Ok(PooledSlot {
                    pool: self,
                    slot: ManuallyDrop::new(slot),
                    discarded: false,
                });
            }
            if state.live < self.capacity.get() {
                state.live += 1;
                break;
            }
            state = self
                .available
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        drop(state);

        let reservation = LiveReservation(self);
        let slot = create()?;
        std::mem::forget(reservation);
        Ok(PooledSlot {
            pool: self,
            slot: ManuallyDrop::new(slot),
            discarded: false,
        })
    }

    fn return_slot(&self, slot: T) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.idle.push(slot);
        drop(state);
        self.available.notify_one();
    }

    fn release_live_slot(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.live = state.live.saturating_sub(1);
        drop(state);
        self.available.notify_one();
    }
}

impl<T> PooledSlot<'_, T> {
    pub fn mark_discarded(&mut self) {
        self.discarded = true;
    }

    pub fn discard(mut self) {
        self.discarded = true;
    }
}

impl<T> Deref for PooledSlot<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.slot
    }
}

impl<T> DerefMut for PooledSlot<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.slot
    }
}

impl<T> Drop for PooledSlot<'_, T> {
    fn drop(&mut self) {
        // SAFETY: `ManuallyDrop::take` runs once inside `Drop` and `self.slot` is never read again.
        // Using `Option<T>` instead would require a panicking unwrap in `Deref` and `DerefMut`, which workspace lints deny.
        let slot = unsafe { ManuallyDrop::take(&mut self.slot) };
        if self.discarded || std::thread::panicking() {
            let release = LiveReservation(self.pool);
            drop(slot);
            drop(release);
        } else {
            self.pool.return_slot(slot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SlotPool;
    use std::convert::Infallible;
    use std::num::NonZeroUsize;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    const TWO: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1);

    #[test]
    fn returned_slots_are_reused_without_recreating() {
        let pool = SlotPool::new(TWO);
        let created = AtomicUsize::new(0);
        let mut first =
            match pool.checkout(|| Ok::<_, Infallible>(created.fetch_add(1, Ordering::Relaxed))) {
                Ok(slot) => slot,
                Err(never) => match never {},
            };
        assert_eq!(*first, 0);
        *first = 42;
        drop(first);

        let second =
            match pool.checkout(|| Ok::<_, Infallible>(created.fetch_add(1, Ordering::Relaxed))) {
                Ok(slot) => slot,
                Err(never) => match never {},
            };
        assert_eq!(*second, 42);
        assert_eq!(created.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn discarded_and_panicked_slots_are_replaced_on_next_checkout() {
        let pool = SlotPool::new(NonZeroUsize::MIN);
        let created = AtomicUsize::new(0);

        let first =
            match pool.checkout(|| Ok::<_, Infallible>(created.fetch_add(1, Ordering::Relaxed))) {
                Ok(slot) => slot,
                Err(never) => match never {},
            };
        assert_eq!(*first, 0);
        first.discard();

        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let second = match pool
                .checkout(|| Ok::<_, Infallible>(created.fetch_add(1, Ordering::Relaxed)))
            {
                Ok(slot) => slot,
                Err(never) => match never {},
            };
            assert_eq!(*second, 1);
            assert_eq!(*second, 999);
        }));
        assert!(panicked.is_err());

        let third =
            match pool.checkout(|| Ok::<_, Infallible>(created.fetch_add(1, Ordering::Relaxed))) {
                Ok(slot) => slot,
                Err(never) => match never {},
            };
        assert_eq!(*third, 2);
    }

    #[test]
    fn failed_creation_releases_capacity_for_the_next_caller() {
        let pool = SlotPool::<usize>::new(NonZeroUsize::MIN);
        let failed = pool.checkout(|| Err::<usize, u8>(7));
        assert!(matches!(failed, Err(7)));

        let recovered = match pool.checkout(|| Ok::<_, Infallible>(55)) {
            Ok(slot) => slot,
            Err(never) => match never {},
        };
        assert_eq!(*recovered, 55);
    }

    #[test]
    fn checkout_blocks_at_capacity_until_an_active_slot_is_returned() {
        let pool = SlotPool::new(NonZeroUsize::MIN);
        let created = AtomicUsize::new(0);
        let mut first =
            match pool.checkout(|| Ok::<_, Infallible>(created.fetch_add(1, Ordering::Relaxed))) {
                Ok(slot) => slot,
                Err(never) => match never {},
            };

        let (entered_tx, entered_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                assert!(entered_tx.send(()).is_ok());
                let mut second = match pool
                    .checkout(|| Ok::<_, Infallible>(created.fetch_add(1, Ordering::Relaxed)))
                {
                    Ok(slot) => slot,
                    Err(never) => match never {},
                };
                assert_eq!(*second, 7);
                *second = 9;
                drop(second);
                assert!(done_tx.send(()).is_ok());
            });
            assert!(entered_rx.recv().is_ok());
            *first = 7;
            drop(first);
            assert!(done_rx.recv().is_ok());
            assert!(worker.join().is_ok());
        });

        assert_eq!(created.load(Ordering::Relaxed), 1);
        let third =
            match pool.checkout(|| Ok::<_, Infallible>(created.fetch_add(1, Ordering::Relaxed))) {
                Ok(slot) => slot,
                Err(never) => match never {},
            };
        assert_eq!(*third, 9);
    }
}
