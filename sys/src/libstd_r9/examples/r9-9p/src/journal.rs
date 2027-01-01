//! Userland operation journal: in-memory idempotent mutation state for the
//! local `r9-9p` server.  The kernel serving-node journal adds the two-barrier
//! durable `R9DSOPR` record backend; both share the same operation key and
//! fingerprint rules.

use std::collections::BTreeMap;

use crate::operation::{OperationId, ERR_CONFLICT, ERR_JOURNAL_FULL};

pub const MAX_RECORDS: usize = 4096;
pub const MAX_REPLY_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_SINGLE_REPLY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OperationKey {
    pub export_id: [u8; 16],
    pub logical_session_id: [u8; 16],
    pub operation_id: OperationId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReconcileOutcome {
    NotApplied,
    Applied(Vec<u8>),
    RetryLater,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LookupOutcome {
    None,
    InFlight,
    Completed(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BeginOutcome {
    Execute,
    Completed(Vec<u8>),
    InFlight,
}

#[derive(Clone, Debug)]
struct Entry {
    fingerprint: [u8; 32],
    reply: Option<Vec<u8>>,
    fenced: bool,
}

#[derive(Clone, Debug, Default)]
pub struct OperationJournal {
    entries: BTreeMap<OperationKey, Entry>,
    reply_bytes: usize,
}

impl OperationJournal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn reply_bytes(&self) -> usize {
        self.reply_bytes
    }

    pub fn lookup(
        &self,
        key: OperationKey,
        fingerprint: [u8; 32],
    ) -> Result<LookupOutcome, &'static str> {
        let Some(entry) = self.entries.get(&key) else {
            return Ok(LookupOutcome::None);
        };
        if entry.fingerprint != fingerprint {
            return Err(ERR_CONFLICT);
        }
        if entry.fenced {
            return Err("operation journal: session fenced");
        }
        Ok(match &entry.reply {
            Some(reply) => LookupOutcome::Completed(reply.clone()),
            None => LookupOutcome::InFlight,
        })
    }

    pub fn remove_unresolved(&mut self, key: &OperationKey) {
        if self.entries.get(key).is_some_and(|entry| entry.reply.is_none()) {
            self.entries.remove(key);
        }
    }

    pub fn fence_local(&mut self, key: &OperationKey) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.fenced = true;
        }
    }

    pub fn reconcile_unresolved(
        &mut self,
        key: &OperationKey,
        outcome: &ReconcileOutcome,
    ) -> Result<Option<Vec<u8>>, &'static str> {
        let Some(entry) = self.entries.get(key) else {
            return Err("operation journal: unknown intent");
        };
        if let Some(reply) = &entry.reply {
            return Ok(Some(reply.clone()));
        }
        match outcome {
            ReconcileOutcome::NotApplied => {
                self.entries.remove(key);
                Ok(None)
            }
            ReconcileOutcome::Applied(reply) => {
                self.complete(key, reply)?;
                Ok(Some(reply.clone()))
            }
            ReconcileOutcome::RetryLater => {
                self.fence(key);
                Ok(None)
            }
        }
    }

    pub fn begin(
        &mut self,
        key: OperationKey,
        fingerprint: [u8; 32],
        reply_budget: usize,
    ) -> Result<BeginOutcome, &'static str> {
        if key.export_id == [0u8; 16]
            || key.logical_session_id == [0u8; 16]
            || key.operation_id == [0u8; 16]
        {
            return Err("operation id invalid");
        }
        if reply_budget > MAX_SINGLE_REPLY_BYTES
            || self.reply_bytes.saturating_add(reply_budget) > MAX_REPLY_BYTES
        {
            return Err(ERR_JOURNAL_FULL);
        }
        if let Some(entry) = self.entries.get(&key) {
            if entry.fingerprint != fingerprint {
                return Err(ERR_CONFLICT);
            }
            if entry.fenced {
                return Err("operation journal: session fenced");
            }
            return Ok(match &entry.reply {
                Some(reply) => BeginOutcome::Completed(reply.clone()),
                None => BeginOutcome::InFlight,
            });
        }
        if self.entries.len() >= MAX_RECORDS {
            return Err(ERR_JOURNAL_FULL);
        }
        self.entries.insert(key, Entry { fingerprint, reply: None, fenced: false });
        Ok(BeginOutcome::Execute)
    }

    pub fn complete(&mut self, key: &OperationKey, reply: &[u8]) -> Result<(), &'static str> {
        let Some(entry) = self.entries.get(key) else {
            return Err("operation journal: unknown intent");
        };
        if entry.reply.is_some() {
            return Err("operation journal: already completed");
        }
        if reply.len() > MAX_SINGLE_REPLY_BYTES
            || self.reply_bytes.saturating_add(reply.len()) > MAX_REPLY_BYTES
        {
            return Err(ERR_JOURNAL_FULL);
        }
        self.reply_bytes = self.reply_bytes.saturating_add(reply.len());
        if let Some(entry) = self.entries.get_mut(key) {
            entry.reply = Some(reply.to_vec());
        }
        Ok(())
    }

    pub fn fence(&mut self, key: &OperationKey) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.fenced = true;
        }
    }

    pub fn completed_reply(&self, key: &OperationKey) -> Option<&[u8]> {
        self.entries.get(key).and_then(|entry| entry.reply.as_deref())
    }

    pub fn unresolved_intents(&self) -> Vec<OperationKey> {
        self.entries
            .iter()
            .filter(|(_, entry)| entry.reply.is_none())
            .map(|(key, _)| *key)
            .collect()
    }
}
