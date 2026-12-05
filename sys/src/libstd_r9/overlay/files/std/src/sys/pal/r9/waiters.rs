//! The futex's waiters (plan 09-09, STD-04): per address, the threads
//! parked in `futex_wait` and not yet woken — the queue `futex_wake`
//! picks from, in the order they came.
//!
//! Plain memory, and nothing else: `futex` reaches a `Table` only under
//! `Locked`, and a node or an entry is made BEFORE that lock
//! (`Waiter::new`, `Entry::new`) and handed in.  So this file is also
//! compiled on the host, by `xtask`'s test `futex_waiters` — the way the
//! raw examples compile `raw.rs` by path — with `std`'s `crate::boxed`
//! answered by one module of that test.  The queue is where a waiter is
//! lost, and in a guest a lost waiter is only a hang.
//!
//! The queue is a chain of boxes, so a node owns what comes after it.
//! Taking one out puts its tail back on the link BEFORE the node returns
//! to its waiter, who frees it: until 2026-12-04 it did not, and the
//! first waiter woken on a futex freed every waiter queued behind it.

#![forbid(unsafe_code)]

use crate::boxed::Box;

/// How a waiter parks.
pub(super) enum Park {
    /// In rendezvous, until a waker comes to its tag.
    Rendezvous,
    /// Asleep for its timeout, until the waker posts `pid` a note.  The
    /// process is the waiter's own; `posted` is the waker's "the note is
    /// out".
    Note { pid: u32, posted: bool },
}

/// One waiter, queued on its futex's address from before its last look at
/// the futex until it has left its park.
pub(super) struct Waiter {
    tag: usize,
    park: Park,
    /// A waker has picked this waiter.
    picked: bool,
    next: Option<Box<Waiter>>,
}

impl Waiter {
    /// The node of the waiter `tag`, however it parks.  Made outside the
    /// lock: an allocation can grow the heap by one syscall.
    pub(super) fn new(tag: usize, park: Park) -> Box<Waiter> {
        Box::new(Waiter { tag, park, picked: false, next: None })
    }
}

/// What a waker takes from the queue: enough to wake the one waiter.
pub(super) struct Picked {
    pub(super) tag: usize,
    /// The process to post a note to; `None` for a rendezvous.
    pub(super) timed: Option<u32>,
}

/// The waiters of one futex, in the order they came: the first not yet
/// picked is the next a wake takes.
pub(super) struct Entry {
    addr: usize,
    head: Option<Box<Waiter>>,
    next: Option<Box<Entry>>,
}

impl Entry {
    /// An entry with nothing waiting, to link when the chain lacks
    /// `addr`.  Made outside the lock, as a waiter's node is.
    pub(super) fn new(addr: usize) -> Box<Entry> {
        Box::new(Entry { addr, head: None, next: None })
    }
}

/// Every futex with a waiter: one chain, short by nature — a family's
/// contended futexes are never more than its threads.
pub(super) struct Table {
    entries: Option<Box<Entry>>,
}

impl Table {
    pub(super) const fn new() -> Table {
        Table { entries: None }
    }

    /// Does the chain hold an entry for `addr`?
    pub(super) fn has(&mut self, addr: usize) -> bool {
        entry_at(&mut self.entries, addr).is_some()
    }

    /// Queue `waiter` on `addr`.  The entry is linked when the chain lacks
    /// it, and `spare` is dropped when another waiter linked one first.  A
    /// missing entry and no spare is `Err`: the waiter goes back.
    pub(super) fn queue(
        &mut self,
        addr: usize,
        waiter: Box<Waiter>,
        spare: Option<Box<Entry>>,
    ) -> Result<(), Box<Waiter>> {
        let entry = match entry_at(&mut self.entries, addr) {
            Some(entry) => entry,
            None => match spare {
                Some(spare) => link(&mut self.entries, spare),
                None => return Err(waiter),
            },
        };
        push_back(&mut entry.head, waiter);
        Ok(())
    }

    /// The first waiter of `addr` nobody has picked whose tag is below
    /// `before` — marked picked.
    pub(super) fn pick(&mut self, addr: usize, before: usize) -> Option<Picked> {
        pick_at(&mut self.entries, addr, before)
    }

    /// The waiter `tag`'s state: whether a waker picked it and — a timed
    /// one — whether its note is out.
    pub(super) fn state(&mut self, addr: usize, tag: usize) -> Option<(bool, bool)> {
        let entry = entry_at(&mut self.entries, addr)?;
        state_at(&mut entry.head, tag)
    }

    /// The waiter `tag`'s node, out of the queue — and its entry with it,
    /// when that was the last waiter there.
    pub(super) fn take(&mut self, addr: usize, tag: usize) -> Option<Box<Waiter>> {
        let waiter = entry_at(&mut self.entries, addr).and_then(|entry| take(&mut entry.head, tag));
        if waiter.is_some() {
            drop_if_empty(&mut self.entries, addr);
        }
        waiter
    }

    /// The waker's word for a timed waiter: its note is out.
    pub(super) fn posted(&mut self, addr: usize, tag: usize) {
        if let Some(entry) = entry_at(&mut self.entries, addr) {
            mark_posted(&mut entry.head, tag);
        }
    }
}

/// The entry for `addr`, in two walks — where it is, then there.  A walk
/// that hands back a place it reached through a link it re-borrowed does
/// not pass the borrow checker (its third case): this one never has a
/// place still borrowed when it takes the next link.
fn entry_at<'a>(link: &'a mut Option<Box<Entry>>, addr: usize) -> Option<&'a mut Entry> {
    fn depth(mut at: Option<&Box<Entry>>, addr: usize) -> Option<usize> {
        let mut n = 0;
        while let Some(entry) = at {
            if entry.addr == addr {
                return Some(n);
            }
            at = entry.next.as_ref();
            n += 1;
        }
        None
    }
    let mut at = link;
    for _ in 0..depth(at.as_ref(), addr)? {
        at = &mut at.as_mut().expect("counted above").next;
    }
    at.as_deref_mut()
}

/// `spare` at the chain's end.
fn link(at: &mut Option<Box<Entry>>, spare: Box<Entry>) -> &mut Entry {
    match at {
        Some(entry) => link(&mut entry.next, spare),
        None => {
            *at = Some(spare);
            at.as_deref_mut().expect("linked above")
        }
    }
}

fn push_back(link: &mut Option<Box<Waiter>>, waiter: Box<Waiter>) {
    match link {
        None => *link = Some(waiter),
        Some(last) => push_back(&mut last.next, waiter),
    }
}

/// The waiter `tag` out of its queue.  What came after it was its own —
/// the node owns the rest — so the rest goes back on the link first:
/// the node is freed when its waiter has it, and must not take the queue
/// with it.
fn take(link: &mut Option<Box<Waiter>>, tag: usize) -> Option<Box<Waiter>> {
    match link {
        Some(waiter) if waiter.tag == tag => {
            let mut found = link.take().expect("matched above");
            *link = found.next.take();
            Some(found)
        }
        Some(waiter) => take(&mut waiter.next, tag),
        None => None,
    }
}

fn pick_at(link: &mut Option<Box<Entry>>, addr: usize, before: usize) -> Option<Picked> {
    match link {
        Some(entry) if entry.addr == addr => pick_waiter(&mut entry.head, before),
        Some(entry) => pick_at(&mut entry.next, addr, before),
        None => None,
    }
}

/// A timed waiter the note cannot reach (no pid) is passed over: it wakes
/// by its own deadline.
fn pick_waiter(link: &mut Option<Box<Waiter>>, before: usize) -> Option<Picked> {
    let Some(waiter) = link.as_mut() else { return None };
    if waiter.picked || waiter.tag >= before {
        return pick_waiter(&mut waiter.next, before);
    }
    let timed = match waiter.park {
        Park::Rendezvous => None,
        Park::Note { pid: 0, .. } => return pick_waiter(&mut waiter.next, before),
        Park::Note { pid, .. } => Some(pid),
    };
    waiter.picked = true;
    Some(Picked { tag: waiter.tag, timed })
}

fn state_at(link: &mut Option<Box<Waiter>>, tag: usize) -> Option<(bool, bool)> {
    match link {
        Some(waiter) if waiter.tag == tag => {
            let posted = match waiter.park {
                Park::Note { posted, .. } => posted,
                Park::Rendezvous => false,
            };
            Some((waiter.picked, posted))
        }
        Some(waiter) => state_at(&mut waiter.next, tag),
        None => None,
    }
}

fn mark_posted(link: &mut Option<Box<Waiter>>, tag: usize) {
    match link {
        Some(waiter) if waiter.tag == tag => {
            if let Park::Note { posted, .. } = &mut waiter.park {
                *posted = true;
            }
        }
        Some(waiter) => mark_posted(&mut waiter.next, tag),
        None => {}
    }
}

/// The entry for `addr` out of the chain, when nothing waits in it.  The
/// entries after it were its own, as a waiter's node owns its queue (see
/// `take`): they go back on the link before it is freed.
fn drop_if_empty(link: &mut Option<Box<Entry>>, addr: usize) {
    match link {
        Some(entry) if entry.addr == addr => {
            if entry.head.is_none() {
                let mut gone = link.take().expect("matched above");
                *link = gone.next.take();
            }
        }
        Some(entry) => drop_if_empty(&mut entry.next, addr),
        None => {}
    }
}
