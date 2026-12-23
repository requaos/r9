//! Per-session callback correlation (locked specification §6.2).
//!
//! Control callbacks share the server callback tag space `0x8000..=0xFFFE`.
//! Each pending entry records its kind and, for lease callbacks, the QID
//! path and lease generation so an acknowledgement is matched by tag *and*
//! kind and cannot be confused with a future RAS event.

use alloc::collections::BTreeMap;

use crate::lease::{CALLBACK_TAG_FIRST, CALLBACK_TAG_LAST};

/// The kind of a pending server callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallbackKind {
    /// `Tlease_revoke` / `Rlease_ack`.
    LeaseRevoke,
    /// `Tfault_event` / `Rfault_ack` (P3).
    RasEvent,
}

/// One pending callback record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingCallback {
    /// Callback tag (`0x8000..=0xFFFE`).
    pub tag: u16,
    /// Which producer owns the tag.
    pub kind: CallbackKind,
    /// The lease QID path for [`CallbackKind::LeaseRevoke`].
    pub qid_path: Option<u64>,
    /// The lease generation for [`CallbackKind::LeaseRevoke`].
    pub lease_gen: Option<u64>,
}

/// Callback correlation failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallbackError {
    /// The bounded table is full.
    Capacity,
    /// The tag is unknown or already retired.
    UnknownTag,
    /// The acknowledgement names a different callback kind.
    KindMismatch,
    /// The lease acknowledgement QID or generation disagrees.
    IdentityMismatch,
}

/// Bounded per-session pending-callback table.
pub struct PendingCallbacks {
    next_tag: u16,
    capacity: usize,
    entries: BTreeMap<u16, PendingCallback>,
}

impl PendingCallbacks {
    /// Build a table with at most `capacity` pending callbacks.
    pub fn new(capacity: usize) -> PendingCallbacks {
        PendingCallbacks { next_tag: CALLBACK_TAG_FIRST, capacity, entries: BTreeMap::new() }
    }

    /// Number of pending entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when no callback is pending.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The maximum number of simultaneous pending callbacks.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Whether `tag` currently has a pending callback.
    pub fn contains(&self, tag: u16) -> bool {
        self.entries.contains_key(&tag)
    }

    /// Iterate over the pending entries in tag order.
    pub fn iter(&self) -> impl Iterator<Item = PendingCallback> + '_ {
        self.entries.values().copied()
    }

    /// Allocate a fresh tag for `kind`.
    pub fn alloc(
        &mut self,
        kind: CallbackKind,
        qid_path: Option<u64>,
        lease_gen: Option<u64>,
    ) -> Result<u16, CallbackError> {
        if self.entries.len() >= self.capacity {
            return Err(CallbackError::Capacity);
        }
        let start = self.next_tag;
        let mut tag = start;
        loop {
            if !self.entries.contains_key(&tag) {
                self.entries.insert(
                    tag,
                    PendingCallback { tag, kind, qid_path, lease_gen },
                );
                self.next_tag = if tag == CALLBACK_TAG_LAST { CALLBACK_TAG_FIRST } else { tag + 1 };
                return Ok(tag);
            }
            tag = if tag == CALLBACK_TAG_LAST { CALLBACK_TAG_FIRST } else { tag + 1 };
            if tag == start {
                return Err(CallbackError::Capacity);
            }
        }
    }

    /// Record a tag allocated elsewhere (for example by the shared lease
    /// hub) so acknowledgement validation stays per session.
    pub fn insert(
        &mut self,
        tag: u16,
        kind: CallbackKind,
        qid_path: Option<u64>,
        lease_gen: Option<u64>,
    ) -> Result<(), CallbackError> {
        if !(CALLBACK_TAG_FIRST..=CALLBACK_TAG_LAST).contains(&tag) {
            return Err(CallbackError::UnknownTag);
        }
        if !self.entries.contains_key(&tag) && self.entries.len() >= self.capacity {
            return Err(CallbackError::Capacity);
        }
        self.entries.insert(tag, PendingCallback { tag, kind, qid_path, lease_gen });
        Ok(())
    }

    /// Peek a pending entry.
    pub fn get(&self, tag: u16) -> Option<PendingCallback> {
        self.entries.get(&tag).copied()
    }

    /// Validate and retire a lease acknowledgement by tag and kind, checking
    /// the QID and generation as well.
    pub fn take_lease_ack(
        &mut self,
        tag: u16,
        qid_path: u64,
        lease_gen: u64,
    ) -> Result<PendingCallback, CallbackError> {
        let entry = self.entries.get(&tag).copied().ok_or(CallbackError::UnknownTag)?;
        if entry.kind != CallbackKind::LeaseRevoke {
            return Err(CallbackError::KindMismatch);
        }
        if entry.qid_path != Some(qid_path) || entry.lease_gen != Some(lease_gen) {
            return Err(CallbackError::IdentityMismatch);
        }
        self.entries.remove(&tag);
        Ok(entry)
    }

    /// Validate and retire a RAS acknowledgement by tag and kind.
    pub fn take_ras_ack(&mut self, tag: u16) -> Result<PendingCallback, CallbackError> {
        let entry = self.entries.get(&tag).copied().ok_or(CallbackError::UnknownTag)?;
        if entry.kind != CallbackKind::RasEvent {
            return Err(CallbackError::KindMismatch);
        }
        self.entries.remove(&tag);
        Ok(entry)
    }

    /// Drop a pending entry without an acknowledgement (timeout/teardown).
    pub fn remove(&mut self, tag: u16) -> Option<PendingCallback> {
        self.entries.remove(&tag)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_per_session_and_kind_correlated() {
        let mut a = PendingCallbacks::new(4);
        let mut b = PendingCallbacks::new(4);
        let tag_a = a.alloc(CallbackKind::LeaseRevoke, Some(7), Some(3)).unwrap();
        let tag_b = b.alloc(CallbackKind::LeaseRevoke, Some(7), Some(3)).unwrap();
        assert_eq!(tag_a, CALLBACK_TAG_FIRST);
        assert_eq!(tag_b, CALLBACK_TAG_FIRST, "a fresh session starts its own range");
        assert_eq!(a.take_lease_ack(tag_a, 7, 4), Err(CallbackError::IdentityMismatch));
        assert_eq!(a.take_lease_ack(tag_a, 7, 3).unwrap().qid_path, Some(7));
        assert_eq!(a.take_lease_ack(tag_a, 7, 3), Err(CallbackError::UnknownTag));
        let ras = a.alloc(CallbackKind::RasEvent, None, None).unwrap();
        assert_eq!(a.take_lease_ack(ras, 0, 0), Err(CallbackError::KindMismatch));
        assert_eq!(a.take_ras_ack(ras).unwrap().kind, CallbackKind::RasEvent);
    }

    #[test]
    fn capacity_is_bounded() {
        let mut pending = PendingCallbacks::new(2);
        pending.alloc(CallbackKind::RasEvent, None, None).unwrap();
        pending.alloc(CallbackKind::RasEvent, None, None).unwrap();
        assert_eq!(pending.alloc(CallbackKind::RasEvent, None, None), Err(CallbackError::Capacity));
    }
}
