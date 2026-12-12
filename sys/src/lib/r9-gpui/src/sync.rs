//! `R9Semaphore`, [`Rendezvous`] and the main-loop wake helper.
//!
//! Plan 9's `semacquire`/`semrelease` pair is the kernel primitive; this
//! safe userland form is built from `std::sync::{Mutex, Condvar}` and
//! carries the same counting semantics without a POSIX futex or pthread
//! call.  The wake helper is the `#|` notification seam: a writer calls
//! [`WakeHandle::wake`], the foreground loop waits in [`WakeHandle::wait`].

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// A counting semaphore.
#[derive(Debug)]
pub struct R9Semaphore {
    permits: Mutex<usize>,
    available: Condvar,
}

impl R9Semaphore {
    pub fn new(permits: usize) -> Arc<Self> {
        Arc::new(Self { permits: Mutex::new(permits), available: Condvar::new() })
    }

    /// Take one permit, blocking until one is available.
    pub fn acquire(&self) {
        let mut permits = self.permits.lock().expect("semaphore poisoned");
        while *permits == 0 {
            permits = self.available.wait(permits).expect("semaphore poisoned");
        }
        *permits -= 1;
    }

    /// Take one permit if one is available.
    pub fn try_acquire(&self) -> bool {
        let mut permits = self.permits.lock().expect("semaphore poisoned");
        if *permits == 0 {
            false
        } else {
            *permits -= 1;
            true
        }
    }

    /// Take one permit, refusing after `timeout`.
    pub fn acquire_timeout(&self, timeout: Duration) -> bool {
        let mut permits = self.permits.lock().expect("semaphore poisoned");
        if *permits > 0 {
            *permits -= 1;
            return true;
        }
        let Ok((mut permits, result)) = self.available.wait_timeout(permits, timeout) else {
            return false;
        };
        if result.timed_out() || *permits == 0 {
            false
        } else {
            *permits -= 1;
            true
        }
    }

    /// Return `count` permits and wake that many waiters.
    pub fn release(&self, count: usize) {
        if count == 0 {
            return;
        }
        let mut permits = self.permits.lock().expect("semaphore poisoned");
        *permits = permits.saturating_add(count);
        drop(permits);
        self.available.notify_all();
    }

    pub fn available(&self) -> usize {
        *self.permits.lock().expect("semaphore poisoned")
    }
}

/// The Plan 9 two-party rendezvous, as a one-slot mailbox.
#[derive(Debug, Default)]
pub struct Rendezvous<T> {
    slot: Mutex<Option<T>>,
    filled: Condvar,
}

impl<T> Rendezvous<T> {
    pub fn new() -> Self {
        Self { slot: Mutex::new(None), filled: Condvar::new() }
    }

    /// Hand a value to the peer.  Replaces an unread value.
    pub fn send(&self, value: T) {
        let mut slot = self.slot.lock().expect("rendezvous poisoned");
        *slot = Some(value);
        drop(slot);
        self.filled.notify_one();
    }

    pub fn recv(&self) -> T {
        let mut slot = self.slot.lock().expect("rendezvous poisoned");
        loop {
            if let Some(value) = slot.take() {
                return value;
            }
            slot = self.filled.wait(slot).expect("rendezvous poisoned");
        }
    }

    pub fn try_recv(&self) -> Option<T> {
        self.slot.lock().expect("rendezvous poisoned").take()
    }
}

#[derive(Debug)]
struct WakeState {
    pending: bool,
    stopped: bool,
}

/// The main-thread wake channel behind `#|` and timer completions.
#[derive(Clone, Debug)]
pub struct WakeHandle {
    inner: Arc<(Mutex<WakeState>, Condvar)>,
}

impl WakeHandle {
    pub fn new() -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(WakeState { pending: false, stopped: false }),
                Condvar::new(),
            )),
        }
    }

    pub fn wake(&self) {
        let (lock, ready) = &*self.inner;
        let mut state = lock.lock().expect("wake poisoned");
        state.pending = true;
        drop(state);
        ready.notify_one();
    }

    /// Block until a wake or timeout; returns whether one arrived.
    pub fn wait(&self, timeout: Duration) -> bool {
        let (lock, ready) = &*self.inner;
        let mut state = lock.lock().expect("wake poisoned");
        if state.pending {
            state.pending = false;
            return true;
        }
        let Ok((mut state, result)) = ready.wait_timeout(state, timeout) else {
            return false;
        };
        if state.pending {
            state.pending = false;
            true
        } else {
            let _ = result;
            false
        }
    }

    pub fn wait_indefinite(&self) {
        let (lock, ready) = &*self.inner;
        let mut state = lock.lock().expect("wake poisoned");
        while !state.pending && !state.stopped {
            state = ready.wait(state).expect("wake poisoned");
        }
        state.pending = false;
    }

    pub fn consume(&self) -> bool {
        let (lock, _) = &*self.inner;
        let mut state = lock.lock().expect("wake poisoned");
        std::mem::take(&mut state.pending)
    }

    pub fn stop(&self) {
        let (lock, ready) = &*self.inner;
        let mut state = lock.lock().expect("wake poisoned");
        state.stopped = true;
        drop(state);
        ready.notify_all();
    }

    pub fn is_stopped(&self) -> bool {
        let (lock, _) = &*self.inner;
        lock.lock().expect("wake poisoned").stopped
    }
}

impl Default for WakeHandle {
    fn default() -> Self {
        Self::new()
    }
}
