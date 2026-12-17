//! QLock: a sleeping mutex for process-context device state (Harvey's
//! `qlock`), built on the kproc block/wake hooks and the SMP-03
//! `prepare_block` seam that devpipe uses.
//!
//! A gate (a short MCS critical section) records the holder and the
//! parked pids; the payload sits in its own `Lock` that only the gate
//! holder ever takes, so it is never contended.  A contender parks
//! instead of spinning with IRQs masked. Release reserves the gate for
//! the oldest ticket. Timed rechecks can revoke an unclaimed reservation,
//! never an actual hold.
//!
//! Rules: [`QLock::with`] may block, so it must not run in interrupt
//! context, under any spin lock, or without a current process (boot code
//! uses [`QLock::with_spin`]).  [`QLock::try_with`] never blocks.  The
//! closure must not block or re-enter the same QLock; only
//! [`QLock::with_pauses`]'s `pause` may block, since it runs with no spin
//! lock held.

use crate::kproc::KprocHooks;
use crate::mcslock::{Lock, LockNode};
use ds::waitqueue::{Ticket, WaitQueue};

const HANDOFF_MS: u64 = 250;
const RECHECK_TICKS: u64 = 50;

fn clock_ms() -> u64 {
    crate::console::now_us().map_or_else(crate::smp::ticks, |us| us / 1000)
}

struct Gate {
    held: bool,
    owner: u64,
    waiters: WaitQueue,
    offered_ms: u64,
}

enum Claim {
    Acquired,
    Wait { wake: Option<u64> },
}

impl Gate {
    fn claim(&mut self, me: u64, ticket: Option<Ticket>, now: impl FnOnce() -> u64) -> Claim {
        if self.held {
            return Claim::Wait { wake: None };
        }
        if self.waiters.front().is_some() && self.waiters.front() != ticket {
            let now = now();
            if now.saturating_sub(self.offered_ms) < HANDOFF_MS {
                return Claim::Wait { wake: None };
            }
            self.waiters.pop();
            self.offered_ms = now;
        }
        if let Some(head) = self.waiters.front() {
            if ticket != Some(head) {
                return Claim::Wait { wake: self.waiters.front_pid() };
            }
            self.waiters.pop();
        }
        self.held = true;
        self.owner = me;
        Claim::Acquired
    }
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
    fn block_for(&self, ticks: u64);
    fn wake(&self, pids: &[u64]);
    fn now_ms(&self) -> u64 {
        clock_ms()
    }
}

impl Park for KprocHooks {
    fn current(&self) -> u64 {
        (self.current)()
    }
    fn prepare(&self) {
        crate::smp::prepare_block();
    }
    fn block_for(&self, ticks: u64) {
        (self.block_for)(ticks)
    }
    fn wake(&self, pids: &[u64]) {
        (self.wake)(pids)
    }
}

impl<T> QLock<T> {
    pub const fn new(name: &'static str, data: T) -> QLock<T> {
        QLock {
            gate: Lock::new(
                name,
                Gate { held: false, owner: 0, waiters: WaitQueue::EMPTY, offered_ms: 0 },
            ),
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
            let now = || park.map_or_else(clock_ms, Park::now_ms);
            if let Claim::Wait { .. } = g.claim(0, None, now) {
                return None;
            }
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
                if let Claim::Acquired = g.claim(0, None, clock_ms) {
                    return;
                }
            }
            crate::smp::poll_shootdown_if_pending();
            core::hint::spin_loop();
        }
    }

    fn acquire_park(&self, park: &impl Park) {
        let me = park.current();
        let mut ticket = None;
        loop {
            let node = LockNode::new();
            let mut g = self.gate.lock(&node);
            let Claim::Wait { wake } = g.claim(me, ticket, || park.now_ms()) else {
                return;
            };
            assert!(g.owner != me || me == 0, "qlock: recursive acquire");
            park.prepare();
            ticket = Some(g.waiters.register(me, ticket));
            drop(g);
            if let Some(pid) = wake {
                park.wake(&[pid]);
            }
            park.block_for(RECHECK_TICKS);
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
        let wake = {
            let node = LockNode::new();
            let mut g = self.gate.lock(&node);
            g.held = false;
            g.owner = 0;
            if g.waiters.front().is_none() {
                return;
            }
            g.offered_ms = park.map_or_else(clock_ms, Park::now_ms);
            g.waiters.front_pid()
        };
        if let Some(pid) = wake {
            match park {
                Some(p) => p.wake(&[pid]),
                None => {
                    if let Some(h) = crate::kproc::hooks() {
                        h.wake(&[pid]);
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
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;
    use std::vec::Vec;

    /// Thread parking with the kernel's wake_pending shape: a wake before
    /// the block is consumed by it.
    #[derive(Clone, Default)]
    struct Threads {
        flags: Arc<(Mutex<HashMap<u64, bool>>, Condvar)>,
        blocks: Arc<AtomicUsize>,
        now: Arc<AtomicU64>,
    }

    std::thread_local! {
        static PID: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
    }

    impl Park for Threads {
        fn now_ms(&self) -> u64 {
            self.now.load(Ordering::Relaxed)
        }
        fn current(&self) -> u64 {
            PID.with(|p| p.get())
        }
        fn prepare(&self) {
            self.flags.0.lock().unwrap().insert(self.current(), false);
        }
        fn block_for(&self, ticks: u64) {
            self.blocks.fetch_add(1, Ordering::Relaxed);
            let me = self.current();
            let (m, cv) = &*self.flags;
            let g = m.lock().unwrap();
            let (mut g, _) = cv
                .wait_timeout_while(g, Duration::from_millis(ticks), |g| {
                    !g.get(&me).copied().unwrap_or(false)
                })
                .unwrap();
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

    #[derive(Debug, PartialEq)]
    enum Event {
        Parked(u64),
        Wake(u64),
        Enter(u64),
    }

    use Event::*;

    struct Controlled {
        pid: u64,
        now: Arc<AtomicU64>,
        events: Sender<Event>,
        resume: Receiver<()>,
    }

    impl Park for Controlled {
        fn current(&self) -> u64 {
            self.pid
        }
        fn prepare(&self) {}
        fn block_for(&self, ticks: u64) {
            assert!(ticks > 0 && ticks < HANDOFF_MS);
            self.events.send(Parked(self.pid)).unwrap();
            self.resume.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        fn wake(&self, pids: &[u64]) {
            for &pid in pids {
                self.events.send(Wake(pid)).unwrap();
            }
        }
        fn now_ms(&self) -> u64 {
            self.now.load(Ordering::Relaxed)
        }
    }

    impl Controlled {
        fn owner() -> (Self, impl Fn(Event)) {
            let (events, rx) = channel();
            let owner = Self { pid: 1, now: Arc::default(), events, resume: channel().1 };
            (owner, move |event| {
                assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), event)
            })
        }

        fn waiter(
            &self,
            q: &'static QLock<()>,
            pid: u64,
        ) -> (Sender<()>, std::thread::JoinHandle<()>) {
            let (tx, resume) = channel();
            let p = Self { pid, now: self.now.clone(), events: self.events.clone(), resume };
            let join = std::thread::spawn(move || {
                q.acquire_park(&p);
                p.events.send(Enter(pid)).unwrap();
                q.release(Some(&p));
            });
            (tx, join)
        }
    }

    #[test]
    fn fifo_survives_a_note_and_the_releaser_joins_last() {
        static Q: QLock<()> = QLock::new("fifo", ());
        let (owner, expect) = Controlled::owner();
        Q.acquire_park(&owner);
        let (a, ja) = owner.waiter(&Q, u64::MAX);
        expect(Parked(u64::MAX));
        let (b, jb) = owner.waiter(&Q, 3);
        expect(Parked(3));
        let (c, jc) = owner.waiter(&Q, 7);
        expect(Parked(7));
        a.send(()).unwrap(); // note before release
        expect(Parked(u64::MAX));
        Q.release(Some(&owner));
        expect(Wake(u64::MAX));
        assert_eq!(Q.try_with_in(Some(&owner), |_| ()), None);
        let (d, jd) = owner.waiter(&Q, 1);
        expect(Parked(1));
        for (pid, tx, join, next) in
            [(u64::MAX, a, ja, Some(3)), (3, b, jb, Some(7)), (7, c, jc, Some(1)), (1, d, jd, None)]
        {
            tx.send(()).unwrap();
            expect(Enter(pid));
            if let Some(next) = next {
                expect(Wake(next));
            }
            join.join().unwrap();
        }
        assert_eq!(Q.try_with_in(Some(&owner), |_| ()), Some(()));
    }

    #[test]
    fn timed_rechecks_alone_skip_dead_and_frozen_heads_and_thaw_rejoins_last() {
        static Q: QLock<()> = QLock::new("timeout", ());
        let (owner, expect) = Controlled::owner();
        Q.acquire_park(&owner);
        Q.gate.lock(&LockNode::new()).waiters.register(2, None);
        let (a, ja) = owner.waiter(&Q, 3);
        expect(Parked(3));
        let (b, jb) = owner.waiter(&Q, 4);
        expect(Parked(4));
        let (c, jc) = owner.waiter(&Q, 5);
        expect(Parked(5));
        owner.now.store(10 * HANDOFF_MS, Ordering::Relaxed);
        Q.release(Some(&owner));
        expect(Wake(2));
        for head in [3, 4] {
            owner.now.fetch_add(HANDOFF_MS - 1, Ordering::Relaxed);
            c.send(()).unwrap();
            expect(Parked(5));
            owner.now.fetch_add(1, Ordering::Relaxed);
            c.send(()).unwrap();
            expect(Wake(head));
            expect(Parked(5));
        }
        a.send(()).unwrap();
        expect(Parked(3));
        b.send(()).unwrap();
        expect(Enter(4));
        expect(Wake(5));
        c.send(()).unwrap();
        expect(Enter(5));
        expect(Wake(3));
        a.send(()).unwrap();
        expect(Enter(3));
        for join in [ja, jb, jc] {
            join.join().unwrap();
        }
        assert_eq!(Q.try_with_in(Some(&owner), |_| ()), Some(()));
    }

    #[test]
    fn sole_live_sleeper_recovers_without_another_wake_or_arrival() {
        static Q: QLock<()> = QLock::new("orphan", ());
        let park = Threads::default();
        PID.with(|p| p.set(1));
        Q.acquire_park(&park);
        Q.gate.lock(&LockNode::new()).waiters.register(2, None);
        let (tx, rx) = channel();
        let p = park.clone();
        let waiter = std::thread::spawn(move || {
            PID.with(|id| id.set(3));
            Q.with_park(&p, |_| ());
            tx.send(()).unwrap();
        });
        let start = std::time::Instant::now();
        while park.blocks.load(Ordering::Relaxed) == 0 {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        Q.release(Some(&park));
        park.now.store(HANDOFF_MS, Ordering::Relaxed);
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        waiter.join().unwrap();
    }

    #[test]
    fn try_only_traffic_recovers_an_abandoned_reservation_without_queueing() {
        let q = QLock::new("abandoned", ());
        let (owner, expect) = Controlled::owner();
        q.acquire_park(&owner);
        q.gate.lock(&LockNode::new()).waiters.register(2, None);
        q.release(Some(&owner));
        expect(Wake(2));
        for now in [1, HANDOFF_MS - 1] {
            owner.now.store(now, Ordering::Relaxed);
            assert_eq!(q.try_with_in(Some(&owner), |_| ()), None);
        }
        owner.now.store(HANDOFF_MS, Ordering::Relaxed);
        assert_eq!(q.try_with_in(Some(&owner), |_| ()), Some(()));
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
