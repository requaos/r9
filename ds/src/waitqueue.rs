//! FIFO tickets with a bounded cache of wake targets. Callers must retry on a timer.

const SLOTS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket(u64);

pub struct WaitQueue {
    head: u64,
    next: u64,
    pids: [Option<u64>; SLOTS],
}

impl WaitQueue {
    pub const EMPTY: Self = Self { head: 0, next: 0, pids: [None; SLOTS] };

    pub fn front(&self) -> Option<Ticket> {
        (self.head != self.next).then_some(Ticket(self.head))
    }

    pub fn front_pid(&self) -> Option<u64> {
        self.pids[self.head as usize % SLOTS]
    }

    /// Re-arm a live ticket in place. A skipped ticket rejoins at the tail.
    pub fn register(&mut self, pid: u64, previous: Option<Ticket>) -> Ticket {
        let live =
            previous.filter(|t| t.0.wrapping_sub(self.head) < self.next.wrapping_sub(self.head));
        let ticket = live.unwrap_or_else(|| {
            let ticket = Ticket(self.next);
            self.next = self.next.wrapping_add(1);
            ticket
        });
        if ticket.0.wrapping_sub(self.head) < SLOTS as u64 {
            self.pids[ticket.0 as usize % SLOTS] = Some(pid);
        }
        ticket
    }

    pub fn pop(&mut self) {
        assert!(self.head != self.next);
        self.pids[self.head as usize % SLOTS] = None;
        self.head = self.head.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_does_not_alias_the_head_or_lose_fifo_order_across_wrap() {
        let mut q = WaitQueue { head: u64::MAX - 1, next: u64::MAX - 1, ..WaitQueue::EMPTY };
        let tickets: Vec<_> = (0..=SLOTS as u64 + 1).map(|pid| q.register(pid, None)).collect();
        assert_eq!(q.front_pid(), Some(0));
        q.pop();
        assert_eq!(q.register(64, Some(tickets[SLOTS])), tickets[SLOTS]);
        for (pid, ticket) in tickets.iter().enumerate().skip(1) {
            assert_eq!(q.front(), Some(*ticket));
            assert_eq!(q.front_pid(), (pid <= SLOTS).then_some(pid as u64));
            q.pop();
        }
        assert_eq!(q.front(), None);
        assert_eq!(q.front_pid(), None);
    }
}
