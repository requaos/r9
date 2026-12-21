//! Kernel context switch (`swtch`) shared with `swtch.S`.

#[cfg(not(test))]
core::arch::global_asm!(include_str!("swtch.S"));

#[derive(Copy, Clone)]
#[repr(C)]
pub struct Context {
    pub ra: u64,
    pub sp: u64,
    pub s0: u64,
    pub s1: u64,
    pub s2: u64,
    pub s3: u64,
    pub s4: u64,
    pub s5: u64,
    pub s6: u64,
    pub s7: u64,
    pub s8: u64,
    pub s9: u64,
    pub s10: u64,
    pub s11: u64,
}

const _: () = assert!(core::mem::size_of::<Context>() == 112);
const _: () = assert!(core::mem::offset_of!(Context, ra) == 0);
const _: () = assert!(core::mem::offset_of!(Context, sp) == 8);
const _: () = assert!(core::mem::offset_of!(Context, s11) == 104);

impl Context {
    pub const fn zero() -> Context {
        Context {
            ra: 0,
            sp: 0,
            s0: 0,
            s1: 0,
            s2: 0,
            s3: 0,
            s4: 0,
            s5: 0,
            s6: 0,
            s7: 0,
            s8: 0,
            s9: 0,
            s10: 0,
            s11: 0,
        }
    }

    pub fn set_return(&mut self, addr: u64) {
        self.ra = addr;
    }

    pub fn set_stack_pointer(&mut self, addr: u64) {
        self.sp = addr;
    }
}

impl core::fmt::Debug for Context {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Context")
            .field("ra", &format_args!("{:#018x}", self.ra))
            .field("sp", &format_args!("{:#018x}", self.sp))
            .finish()
    }
}

#[cfg(not(test))]
unsafe extern "C" {
    /// Save callee-saved registers + ra/sp into `from`, load `to`.
    ///
    /// # Safety
    /// Call with interrupts masked between live, disjoint contexts whose
    /// stacks are exclusively owned by this hart until hand-off.
    pub(crate) fn swtch(from: &mut Context, to: &Context);
}

#[cfg(test)]
pub(crate) unsafe fn swtch(_from: &mut Context, _to: &Context) {
    panic!("swtch is not available in host tests");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_layout_matches_asm() {
        assert_eq!(core::mem::size_of::<Context>(), 112);
        assert_eq!(core::mem::offset_of!(Context, ra), 0);
        assert_eq!(core::mem::offset_of!(Context, sp), 8);
        assert_eq!(core::mem::offset_of!(Context, s0), 16);
        assert_eq!(core::mem::offset_of!(Context, s11), 104);
        let mut c = Context::zero();
        c.set_return(0x8020_0000);
        c.set_stack_pointer(0x9000_0000);
        assert_eq!(c.ra, 0x8020_0000);
        assert_eq!(c.sp, 0x9000_0000);
    }
}
