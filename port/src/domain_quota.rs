//! Serving-node domain quota client seam (plan 06-19).
//!
//! This module owns the local durable checkpoint adapter and exposes the
//! transport-independent `r9-domstate` client to later kernel charging work
//! (06-20). Request admission still uses the existing quota table until that
//! plan switches the charge path.

use alloc::vec;
use alloc::vec::Vec;

use r9_domstate::client::{
    CheckpointStore, LocalQuotaClient, MAX_SAFE_WINDOW,
};
use r9_domstate::{Error as DomError, Id};
use venti::blockdev::{DevError, DurableBlockDevice, require_durable};

const CHECKPOINT_LEN: usize = 192;
const CHECKPOINT_OFFSET: u64 = 0;

fn map_dev(_: DevError) -> DomError {
    DomError::new("domain quota: checkpoint device error")
}

/// Durable checkpoint store over a `/S`-style block device (write + barrier).
pub struct BlockCheckpointStore<D: DurableBlockDevice> {
    dev: D,
}

impl<D: DurableBlockDevice> BlockCheckpointStore<D> {
    pub fn new(dev: D) -> Result<Self, DomError> {
        require_durable(&dev).map_err(|_| DomError::new("domain quota: volatile checkpoint device refused"))?;
        if dev.size() < CHECKPOINT_LEN as u64 {
            return Err(DomError::new("domain quota: checkpoint device too small"));
        }
        Ok(Self { dev })
    }

    pub fn into_dev(self) -> D {
        self.dev
    }
}

impl<D: DurableBlockDevice> CheckpointStore for BlockCheckpointStore<D> {
    fn load(&mut self) -> Result<Option<Vec<u8>>, DomError> {
        let mut raw = vec![0u8; CHECKPOINT_LEN];
        self.dev.read_at(CHECKPOINT_OFFSET, &mut raw).map_err(map_dev)?;
        if raw.iter().all(|&b| b == 0) {
            Ok(None)
        } else {
            Ok(Some(raw))
        }
    }

    fn store(&mut self, bytes: &[u8]) -> Result<(), DomError> {
        if bytes.len() != CHECKPOINT_LEN {
            return Err(DomError::new("domain quota: checkpoint record length"));
        }
        self.dev.write_at(CHECKPOINT_OFFSET, bytes).map_err(map_dev)
    }

    fn flush(&mut self) -> Result<(), DomError> {
        DurableBlockDevice::flush(&mut self.dev).map_err(map_dev)
    }
}

/// Per-authority client with local checkpoint recovery and async backup seam.
pub struct DomainQuotaClient {
    local: LocalQuotaClient,
    pub authority: Id,
}

impl DomainQuotaClient {
    pub fn new(authority: Id) -> Self {
        Self { local: LocalQuotaClient::new(), authority }
    }

    pub fn with_local(authority: Id, local: LocalQuotaClient) -> Self {
        Self { local, authority }
    }

    pub fn restore<D: DurableBlockDevice>(
        &mut self,
        store: &mut BlockCheckpointStore<D>,
        snapshot: &[u8],
        now_unix_ms: u64,
    ) -> Result<(), DomError> {
        self.local.restore(store, snapshot, now_unix_ms)
    }

    pub fn admit(&mut self, bytes: u64, ops: u64) -> Result<(), DomError> {
        if bytes > MAX_SAFE_WINDOW || ops > MAX_SAFE_WINDOW {
            return Err(DomError::new("domain quota: spend window out of bounds"));
        }
        self.local.admit(bytes, ops)
    }

    pub fn checkpoint<D: DurableBlockDevice>(
        &mut self,
        store: &mut BlockCheckpointStore<D>,
    ) -> Result<Vec<u8>, DomError> {
        self.local.checkpoint_now(store)
    }

    pub fn cross_node_adoptable(&self, required_high_water_mark: u64) -> bool {
        self.local.cross_node_adoptable(required_high_water_mark)
    }

    pub fn local(&self) -> &LocalQuotaClient {
        &self.local
    }

    pub fn local_mut(&mut self) -> &mut LocalQuotaClient {
        &mut self.local
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_domstate::client::LocalCheckpoint;
    use venti::blockdev::{BlockDevice, DurabilityCapability};

    struct WriteThroughMem(Vec<u8>);

    impl BlockDevice for WriteThroughMem {
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
            let start = offset as usize;
            let end = start + buf.len();
            if end > self.0.len() {
                return Err(DevError::OutOfRange);
            }
            buf.copy_from_slice(&self.0[start..end]);
            Ok(())
        }
        fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
            let start = offset as usize;
            let end = start + buf.len();
            if end > self.0.len() {
                return Err(DevError::OutOfRange);
            }
            self.0[start..end].copy_from_slice(buf);
            Ok(())
        }
        fn flush(&mut self) -> Result<(), DevError> {
            Ok(())
        }
        fn size(&self) -> u64 {
            self.0.len() as u64
        }
    }

    impl DurableBlockDevice for WriteThroughMem {
        fn capability(&self) -> DurabilityCapability {
            DurabilityCapability::WriteThrough
        }
        fn flush(&mut self) -> Result<(), DevError> {
            Ok(())
        }
    }

    #[test]
    fn block_checkpoint_recovers_with_full_window_charge() {
        let dev = WriteThroughMem(vec![0u8; 4096]);
        let mut store = BlockCheckpointStore::new(dev).unwrap();
        let cp = LocalCheckpoint::new(
            1,
            [0x81; 16],
            [0x82; 16],
            3,
            4,
            5,
            1000,
            100,
            120,
            12,
            0,
            0,
            [0x12; 16],
            7,
            8,
            true,
        )
        .unwrap();
        let mut client = DomainQuotaClient::new([0x31; 16]);
        client.restore(&mut store, &cp.encode(), 0).unwrap();
        assert_eq!(client.local().checkpoint.as_ref().unwrap().remaining_bytes, 880);
        client.admit(50, 5).unwrap();
        let saved = client.checkpoint(&mut store).unwrap();
        assert_eq!(LocalCheckpoint::decode(&saved).unwrap().remaining_bytes, 830);
        assert!(client.cross_node_adoptable(8));
        // A stale restore is refused and cannot restore spent credit.
        assert!(client.restore(&mut store, &cp.encode(), 0).is_err());
    }
}
