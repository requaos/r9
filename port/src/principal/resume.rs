use super::*;
use crate::migration_wire::{MigArch, ProcSnapHeader};
use crate::proc_mig::{ProcSnapThread, snapshot_login};

/// Only the two live integer registers and one of four fixed continuation points cross nodes.
#[derive(Debug, PartialEq, Eq)]
pub struct ChecksumResume {
    pub count: u64,
    pub sum: u64,
    pub step: usize,
}

pub fn checksum_resume(bytes: &[u8]) -> Result<ChecksumResume> {
    let (header, _, _) = ProcSnapHeader::decode_envelope(bytes).map_err(|_| EBADTEXT)?;
    if header.arch != MigArch::Aarch64
        || header.thread_count != 1
        || snapshot_login(bytes)?.is_none()
    {
        return Err(EBADTEXT);
    }
    let payload = bytes.get(64..64 + header.ureg_blob_bytes as usize).ok_or(EBADTEXT)?;
    let thread = ProcSnapThread::decode(payload)?;
    if thread.slot != 0
        || thread.wire_len() != payload.len()
        || thread.regs.len() != 808
        || thread.stack.len() != 16
    {
        return Err(EBADTEXT);
    }
    let reg = |n: usize| u64::from_le_bytes(thread.regs[n * 8..n * 8 + 8].try_into().unwrap());
    let step = match reg(32) {
        0x10010 => 16,
        0x10014 => 20,
        0x10018 => 24,
        0x1001c => 28,
        _ => return Err(EBADTEXT),
    };
    let count = reg(19);
    let sum = reg(20);
    let n = u128::from(count.checked_sub(u64::from(step == 20)).ok_or(EBADTEXT)?);
    let delta = reg(22).wrapping_add(u64::from(matches!(step, 20 | 24)));
    if count.checked_sub(reg(21)) != Some(delta) {
        return Err(EBADTEXT);
    }
    if count == 0 || sum != (n * (n + 1) / 2) as u64 {
        return Err(EBADTEXT);
    }
    Ok(ChecksumResume { count, sum, step })
}

pub(crate) fn posted(bytes: &[u8]) -> Result<(Principal, Option<ChecksumResume>)> {
    if bytes.starts_with(b"R9PSNAP1") {
        if !cfg!(target_arch = "aarch64") {
            return Err(EBADTEXT);
        }
        return Ok((
            crate::proc_mig::snapshot_principal(bytes)?.ok_or(EANONYMOUS)?,
            Some(checksum_resume(bytes)?),
        ));
    }
    Ok((ParsedLogin::decode(bytes).map_err(|_| EBADTEXT)?.login, None))
}

pub fn take_resume(pid: u64) -> Result<Option<ChecksumResume>> {
    let pid = key(pid)?;
    let node = LockNode::new();
    let mut t = TABLE.lock(&node);
    let Some(i) = t.find(pid) else { return Ok(None) };
    let s = t.instances.get_mut(i).ok_or(ENOSESSION)?;
    if s.revoked {
        return Err(EREVOKED);
    }
    Ok(s.resume.take())
}
