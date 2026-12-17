//! QLock: a sleeping mutex for process-context device state (Harvey's
//! `qlock`), built on the kproc block/wake hooks and the SMP-03
//! `prepare_block` seam that devpipe uses.
//!
//! A gate (a short MCS critical section) records the holder and the
//! parked pids; the payload sits in its own `Lock` that only the gate
//! holder ever takes, so it is never contended.  A contender parks
//! instead of spinning with IRQs masked.  Release clears the gate and
//! wakes every parked pid; each re-competes (no handoff, so a stale or
//! exited pid can never strand the lock).  Not FIFO: a woken waiter can
//! lose to a newcomer.
//!
//! Rules: [`QLock::with`] may block, so it must not run in interrupt
//! context, under any spin lock, or without a current process (boot code
//! uses [`QLock::with_spin`]).  [`QLock::try_with`] never blocks.  The
//! closure must not block or re-enter the same QLock; only
//! [`QLock::with_pauses`]'s `pause` may block, since it runs with no spin
//! lock held.

use crate::kproc::KprocHooks;
use crate::mcslock::{Lock, LockNode};
use ds::clientset::ClientSet;

struct Gate {
    held: bool,
    owner: u64,
    waiters: ClientSet,
}

pub struct QLock<T> {
    gate: Lock<Gate>,
    data: Lock<T>,
}

/// How a contender parks and a releaser wakes; the kernel's is the kproc
/// hooks, host tests inject threads.
pub(crate) trait Park {
    fn current(&self) -> u64;
    fn prepare(&self);
    fn block(&self);
    fn wake(&self, pids: &[u64]);
}

impl Park for KprocHooks {
    fn current(&self) -> u64 {
        (self.current)()
    }
    fn prepare(&self) {
        crate::smp::prepare_block();
    }
    fn block(&self) {
        (self.block)()
    }
    fn wake(&self, pids: &[u64]) {
        (self.wake)(pids)
    }
}

impl<T> QLock<T> {
    pub const fn new(name: &'static str, data: T) -> QLock<T> {
        QLock {
            gate: Lock::new(name, Gate { held: false, owner: 0, waiters: ClientSet::new() }),
            data: Lock::new(name, data),
        }
    }

    /// Run `f` holding the lock, parking while another process holds it.
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        match crate::kproc::hooks() {
            Some(hooks) => self.with_park(&hooks, f),
            None => self.with_spin(f),
        }
    }

    /// Run `f` if the lock is free now; never blocks.
    pub fn try_with<R>(&self, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        self.try_with_in(None::<&KprocHooks>, f)
    }

    pub(crate) fn try_with_in<R>(
        &self,
        park: Option<&impl Park>,
        f: impl FnOnce(&mut T) -> R,
    ) -> Option<R> {
        {
            let node = LockNode::new();
            let mut g = self.gate.try_lock(&node)?;
            if g.held {
                return None;
            }
            g.held = true;
            g.owner = 0;
        }
        Some(self.run_and_release(park, f))
    }

    /// Run `f` holding the lock, spinning while it is held (boot context,
    /// no current process).
    pub fn with_spin<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        self.acquire_spin();
        self.run_and_release(None::<&KprocHooks>, f)
    }

    /// [`QLock::with`] for a long hold: `step` runs until it returns `Some`.
    /// Between steps the payload lock is dropped and `pause` runs with the
    /// QLock still held, so it may yield or sleep and no other holder
    /// interleaves.
    pub fn with_pauses<R>(
        &self,
        step: impl FnMut(&mut T) -> Option<R>,
        pause: impl FnMut(),
    ) -> R {
        match crate::kproc::hooks() {
            Some(hooks) => self.with_pauses_in(&hooks, step, pause),
            None => {
                self.acquire_spin();
                self.run_paused(None::<&KprocHooks>, step, pause)
            }
        }
    }

    pub(crate) fn with_pauses_in<R>(
        &self,
        park: &impl Park,
        step: impl FnMut(&mut T) -> Option<R>,
        pause: impl FnMut(),
    ) -> R {
        self.acquire_park(park);
        self.run_paused(Some(park), step, pause)
    }

    pub(crate) fn with_park<R>(&self, park: &impl Park, f: impl FnOnce(&mut T) -> R) -> R {
        self.acquire_park(park);
        self.run_and_release(Some(park), f)
    }

    fn acquire_spin(&self) {
        loop {
            {
                let node = LockNode::new();
                let mut g = self.gate.lock(&node);
                if !g.held {
                    g.held = true;
                    g.owner = 0;
                    return;
                }
            }
            crate::smp::poll_shootdown_if_pending();
            core::hint::spin_loop();
        }
    }

    fn acquire_park(&self, park: &impl Park) {
        let me = park.current();
        loop {
            let node = LockNode::new();
            let mut g = self.gate.lock(&node);
            if !g.held {
                g.held = true;
                g.owner = me;
                if let Ok(id) = u32::try_from(me) {
                    g.waiters.remove(id);
                }
                return;
            }
            assert!(g.owner != me || me == 0, "qlock: recursive acquire");
            match u32::try_from(me) {
                Ok(id) => {
                    park.prepare();
                    g.waiters.insert(id);
                    drop(g);
                    park.block();
                }
                Err(_) => {
                    drop(g);
                    crate::smp::poll_shootdown_if_pending();
                    core::hint::spin_loop();
                }
            }
        }
    }

    fn run_paused<R>(
        &self,
        park: Option<&impl Park>,
        mut step: impl FnMut(&mut T) -> Option<R>,
        mut pause: impl FnMut(),
    ) -> R {
        let out = loop {
            let done = {
                let node = LockNode::new();
                let mut data = self.data.lock(&node);
                step(&mut data)
            };
            match done {
                Some(out) => break out,
                None => pause(),
            }
        };
        self.release(park);
        out
    }

    fn run_and_release<R>(&self, park: Option<&impl Park>, f: impl FnOnce(&mut T) -> R) -> R {
        let out = {
            let node = LockNode::new();
            let mut data = self.data.lock(&node);
            f(&mut data)
        };
        self.release(park);
        out
    }

    fn release(&self, park: Option<&impl Park>) {
        let waiters = {
            let node = LockNode::new();
            let mut g = self.gate.lock(&node);
            g.held = false;
            g.owner = 0;
            core::mem::replace(&mut g.waiters, ClientSet::new())
        };
        if !waiters.is_empty() {
            let pids: alloc::vec::Vec<u64> = waiters.iter().map(u64::from).collect();
            match park {
                Some(p) => p.wake(&pids),
                None => {
                    if let Some(h) = crate::kproc::hooks() {
                        h.wake(&pids);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::vec::Vec;

    /// Thread parking with the kernel's wake_pending shape: a wake before
    /// the block is consumed by it.
    #[derive(Clone, Default)]
    struct Threads {
        flags: Arc<(Mutex<HashMap<u64, bool>>, Condvar)>,
        blocks: Arc<AtomicUsize>,
    }

    std::thread_local! {
        static PID: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
    }

    impl Park for Threads {
        fn current(&self) -> u64 {
            PID.with(|p| p.get())
        }
        fn prepare(&self) {
            self.flags.0.lock().unwrap().insert(self.current(), false);
        }
        fn block(&self) {
            self.blocks.fetch_add(1, Ordering::Relaxed);
            let me = self.current();
            let (m, cv) = &*self.flags;
            let mut g = m.lock().unwrap();
            while !g.get(&me).copied().unwrap_or(false) {
                g = cv.wait(g).unwrap();
            }
            g.insert(me, false);
        }
        fn wake(&self, pids: &[u64]) {
            let (m, cv) = &*self.flags;
            let mut g = m.lock().unwrap();
            for &p in pids {
                g.insert(p, true);
            }
            cv.notify_all();
        }
    }

    #[test]
    fn contenders_park_and_every_increment_lands() {
        static Q: QLock<u64> = QLock::new("qtest", 0);
        let park = Threads::default();
        let inside = Arc::new(AtomicBool::new(false));
        let threads: Vec<_> = (1..=4u64)
            .map(|pid| {
                let park = park.clone();
                let inside = inside.clone();
                std::thread::spawn(move || {
                    PID.with(|p| p.set(pid));
                    for _ in 0..200 {
                        Q.with_park(&park, |n| {
                            assert!(!inside.swap(true, Ordering::AcqRel), "two holders");
                            *n += 1;
                            std::thread::yield_now();
                            inside.store(false, Ordering::Release);
                        });
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(Q.with_spin(|n| *n), 800);
        assert!(park.blocks.load(Ordering::Relaxed) > 0, "some contender parked");
    }

    #[test]
    fn try_with_fails_while_held_and_never_parks() {
        static Q: QLock<u32> = QLock::new("qtry", 7);
        let park = Threads::default();
        PID.with(|p| p.set(9));
        Q.with_park(&park, |n| {
            assert!(Q.try_with(|_| ()).is_none());
            *n += 1;
        });
        assert_eq!(Q.try_with(|n| *n), Some(8));
        assert_eq!(park.blocks.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_waiter_parked_behind_try_with_is_woken_on_release() {
        static Q: QLock<u32> = QLock::new("qwake", 0);
        let park = Threads::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let p2 = park.clone();
        let waiter = Mutex::new(None);
        Q.try_with_in(Some(&park), |_| {
            *waiter.lock().unwrap() = Some(std::thread::spawn(move || {
                PID.with(|p| p.set(5));
                Q.with_park(&p2, |n| *n = 1);
                tx.send(()).unwrap();
            }));
            while park.blocks.load(Ordering::Relaxed) == 0 {
                std::thread::yield_now();
            }
        })
        .expect("free");
        rx.recv().unwrap();
        waiter.lock().unwrap().take().unwrap().join().unwrap();
        assert_eq!(Q.with_spin(|n| *n), 1);
    }

    #[test]
    fn pauses_keep_the_lock_and_a_parked_waiter_runs_after_the_last_step() {
        static Q: QLock<Vec<u32>> = QLock::new("qpause", Vec::new());
        let park = Threads::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let p2 = park.clone();
        let mut waiter = None;
        let mut steps = 0;
        let mut pauses = 0;
        PID.with(|p| p.set(3));
        let out = Q.with_pauses_in(
            &park,
            |v| {
                steps += 1;
                v.push(steps);
                (steps == 3).then_some(steps)
            },
            || {
                pauses += 1;
                assert!(Q.try_with(|_| ()).is_none(), "a pause released the lock");
                if waiter.is_none() {
                    let p2 = p2.clone();
                    let tx = tx.clone();
                    waiter = Some(std::thread::spawn(move || {
                        PID.with(|p| p.set(4));
                        Q.with_park(&p2, |v| v.push(99));
                        tx.send(()).unwrap();
                    }));
                    while park.blocks.load(Ordering::Relaxed) == 0 {
                        std::thread::yield_now();
                    }
                }
            },
        );
        assert_eq!((out, pauses), (3, 2));
        rx.recv().unwrap();
        waiter.take().unwrap().join().unwrap();
        assert_eq!(Q.with_spin(|v| v.clone()), [1, 2, 3, 99], "the waiter ran after every step");
    }
}
