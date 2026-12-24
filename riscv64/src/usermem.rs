//! Validated access to the calling process's user virtual addresses.
//!
//! RISC-V S-mode runs with sstatus.SUM set while handling a syscall, and
//! the process's Sv39 root is active in satp.  Constructors validate the
//! range against the process's segment map and fault in any missing pages
//! (attached segments and stack growth are demand-zero) before exposing a
//! slice; the borrow keeps the slice usable for the syscall's duration.

use alloc::vec::Vec;

use port::mem::PAGE_SIZE_4K;

use crate::proc::Proc;

pub struct UserSlice {
    ptr: *const u8,
    len: usize,
}

impl UserSlice {
    pub fn new(proc: &mut Proc, va: u64, len: u64) -> Result<UserSlice, &'static str> {
        proc.validate_user_range(va, len, false)?;
        ensure_range(proc, va, len, false)?;
        let ptr = core::ptr::with_exposed_provenance::<u8>(va as usize);
        Ok(UserSlice { ptr, len: len as usize })
    }

    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: construction validated the range against the segment map
        // and made every page resident with the process's own root active;
        // the borrow ties the slice to this guard.
        unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
    }

    pub fn read_u64(&self, off: usize) -> Option<u64> {
        if off.checked_add(8)? > self.len {
            return None;
        }
        // SAFETY: off+8 <= len is checked and the guarded range is resident;
        // user memory is ordinary cacheable RAM so read_unaligned is exact.
        Some(unsafe { self.ptr.add(off).cast::<u64>().read_unaligned() })
    }
}

pub struct UserSliceMut {
    ptr: *mut u8,
    len: usize,
}

impl UserSliceMut {
    pub fn new(proc: &mut Proc, va: u64, len: u64) -> Result<UserSliceMut, &'static str> {
        proc.validate_user_range(va, len, true)?;
        ensure_range(proc, va, len, true)?;
        let ptr = core::ptr::with_exposed_provenance_mut::<u8>(va as usize);
        Ok(UserSliceMut { ptr, len: len as usize })
    }

    pub fn as_slice_mut(&mut self) -> &mut [u8] {
        // SAFETY: construction validated the range writable and made every
        // page resident; the mutable borrow ties the slice to this guard.
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
    }

    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: as as_slice_mut, with a shared borrow.
        unsafe { core::slice::from_raw_parts(self.ptr.cast_const(), self.len) }
    }

    pub fn write_u64(&mut self, off: usize, val: u64) -> Option<()> {
        if off.checked_add(8)? > self.len {
            return None;
        }
        // SAFETY: off+8 <= len is checked and the writable range is resident.
        unsafe { self.ptr.add(off).cast::<u64>().write_unaligned(val) };
        Some(())
    }
}

fn ensure_range(proc: &mut Proc, va: u64, len: u64, writable: bool) -> Result<(), &'static str> {
    if len == 0 {
        return Ok(());
    }
    let start = va & !(PAGE_SIZE_4K as u64 - 1);
    let end = va.checked_add(len).ok_or("user range overflows")?;
    let mut page = start;
    while page < end {
        proc.ensure_user_page(page, writable)?;
        page += PAGE_SIZE_4K as u64;
    }
    Ok(())
}

pub struct UserString;

impl UserString {
    pub fn copy_from(proc: &mut Proc, va: u64, max: usize) -> Result<Vec<u8>, &'static str> {
        if va == 0 {
            return Err("null string pointer");
        }
        let mut out = Vec::new();
        loop {
            if out.len() >= max {
                return Err("string too long");
            }
            let addr = va.checked_add(out.len() as u64).ok_or("bad user address")?;
            proc.validate_user_range(addr, 1, false)?;
            let page = addr & !(PAGE_SIZE_4K as u64 - 1);
            proc.ensure_user_page(page, false)?;
            let t = proc.translate(addr).ok_or("bad user address")?;
            let b = crate::dma::read_u8(t.pa);
            if b == 0 {
                return Ok(out);
            }
            out.push(b);
        }
    }
}
