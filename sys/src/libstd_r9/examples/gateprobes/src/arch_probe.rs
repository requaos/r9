//! The one architecture boundary of `gateprobes`: the FP/SIMD register
//! file.  `fpprobe`'s contract is that the registers survive traps,
//! switches and notes, which a safe program cannot observe; the two
//! save/restore instructions below are the whole of the exemption.
//!
//! Everything else in this crate is `#![forbid(unsafe_code)]`.  Each
//! block carries its `SAFETY` reason, and clippy denies an undocumented
//! one.
#![allow(unsafe_code)]
#![allow(unexpected_cfgs)]
#![deny(clippy::undocumented_unsafe_blocks)]

use gateprobes::fp::{FpBackend, FpDiff, SysLeg};

pub struct Backend {
    entry: Vec<u8>,
    imp: imp::Imp,
}

impl Backend {
    /// Take the state this image started with, before any probe runs.
    pub fn new() -> Self {
        let imp = imp::Imp::new();
        let entry = imp.save();
        Self { entry, imp }
    }

    pub fn entry(&self) -> &[u8] {
        &self.entry
    }
}

impl FpBackend for Backend {
    fn save(&self) -> Vec<u8> {
        self.imp.save()
    }

    fn restore(&self, state: &[u8]) {
        self.imp.restore(state)
    }

    fn pattern(&self, seed: i32, round: i32) -> Vec<u8> {
        self.imp.pattern(seed, round)
    }

    fn default_state(&self) -> Vec<u8> {
        self.imp.default_state()
    }

    fn diff(&self, want: &[u8], got: &[u8]) -> Option<FpDiff> {
        self.imp.diff(want, got)
    }

    fn call_saved(&self, state: &[u8]) -> Vec<u8> {
        self.imp.call_saved(state)
    }

    fn syscall_window(&self, state: &[u8], leg: SysLeg, n: usize) -> Option<Vec<u8>> {
        self.imp.syscall_window(state, leg, n)
    }
}

#[cfg(not(target_os = "r9"))]
mod imp {
    use gateprobes::{FpBackend, FpDiff, ModelFp};

    pub struct Imp {
        model: ModelFp,
    }

    impl Imp {
        pub fn new() -> Self {
            Self { model: ModelFp::default() }
        }
    }

    impl FpBackend for Imp {
        fn save(&self) -> Vec<u8> {
            self.model.save()
        }

        fn restore(&self, state: &[u8]) {
            self.model.restore(state);
        }

        fn pattern(&self, seed: i32, round: i32) -> Vec<u8> {
            self.model.pattern(seed, round)
        }

        fn default_state(&self) -> Vec<u8> {
            self.model.default_state()
        }

        fn diff(&self, want: &[u8], got: &[u8]) -> Option<FpDiff> {
            self.model.diff(want, got)
        }
    }
}

#[cfg(all(target_os = "r9", target_arch = "aarch64"))]
mod imp {
    use gateprobes::fp::{FpBackend, FpDiff};

    const NW: usize = 66;
    const WFPCR: usize = 64;
    const WFPSR: usize = 65;

    pub struct Imp;

    impl Imp {
        pub fn new() -> Self {
            Self
        }
    }

    #[repr(align(16))]
    struct Words([u64; NW]);

    fn read_words(state: &[u8]) -> Words {
        let mut words = Words([0u64; NW]);
        let bytes = NW * 8;
        let n = state.len().min(bytes);
        let mut raw = [0u8; NW * 8];
        raw[..n].copy_from_slice(&state[..n]);
        for (word, chunk) in words.0.iter_mut().zip(raw.chunks_exact(8)) {
            *word = u64::from_le_bytes(chunk.try_into().expect("eight bytes"));
        }
        words
    }

    impl FpBackend for Imp {
        fn save(&self) -> Vec<u8> {
            let mut words = Words([0u64; NW]);
            // SAFETY: the buffer is NW u64s in a 16-byte aligned wrapper;
            // every q-pair offset is within it, and the instructions only
            // write the caller's stack buffer.
            unsafe {
                core::arch::asm!(
                    "stp q0, q1, [{p}, #0]",
                    "stp q2, q3, [{p}, #32]",
                    "stp q4, q5, [{p}, #64]",
                    "stp q6, q7, [{p}, #96]",
                    "stp q8, q9, [{p}, #128]",
                    "stp q10, q11, [{p}, #160]",
                    "stp q12, q13, [{p}, #192]",
                    "stp q14, q15, [{p}, #224]",
                    "stp q16, q17, [{p}, #256]",
                    "stp q18, q19, [{p}, #288]",
                    "stp q20, q21, [{p}, #320]",
                    "stp q22, q23, [{p}, #352]",
                    "stp q24, q25, [{p}, #384]",
                    "stp q26, q27, [{p}, #416]",
                    "stp q28, q29, [{p}, #448]",
                    "stp q30, q31, [{p}, #480]",
                    "mrs {t}, fpcr",
                    "str {t}, [{p}, #512]",
                    "mrs {t}, fpsr",
                    "str {t}, [{p}, #520]",
                    p = in(reg) words.0.as_mut_ptr(),
                    t = out(reg) _,
                    options(nostack)
                );
            }
            words.0.iter().flat_map(|word| word.to_le_bytes()).collect()
        }

        fn restore(&self, state: &[u8]) {
            let words = read_words(state);
            // SAFETY: the source is NW initialized u64s in a 16-byte
            // aligned wrapper, and the loads read only within it; the two
            // MSRs take the saved control words.  No memory outside the
            // buffer is touched.
            unsafe {
                core::arch::asm!(
                    "ldp q0, q1, [{p}, #0]",
                    "ldp q2, q3, [{p}, #32]",
                    "ldp q4, q5, [{p}, #64]",
                    "ldp q6, q7, [{p}, #96]",
                    "ldp q8, q9, [{p}, #128]",
                    "ldp q10, q11, [{p}, #160]",
                    "ldp q12, q13, [{p}, #192]",
                    "ldp q14, q15, [{p}, #224]",
                    "ldp q16, q17, [{p}, #256]",
                    "ldp q18, q19, [{p}, #288]",
                    "ldp q20, q21, [{p}, #320]",
                    "ldp q22, q23, [{p}, #352]",
                    "ldp q24, q25, [{p}, #384]",
                    "ldp q26, q27, [{p}, #416]",
                    "ldp q28, q29, [{p}, #448]",
                    "ldp q30, q31, [{p}, #480]",
                    "ldr {t}, [{p}, #512]",
                    "msr fpcr, {t}",
                    "ldr {t}, [{p}, #520]",
                    "msr fpsr, {t}",
                    p = in(reg) words.0.as_ptr(),
                    t = out(reg) _,
                    options(nostack)
                );
            }
        }

        fn pattern(&self, seed: i32, round: i32) -> Vec<u8> {
            let mut words = Words([0u64; NW]);
            let mut x = ((seed as u64) << 56) | ((round as u64) << 40) | 0x5a5a;
            for (i, word) in words.0.iter_mut().take(WFPCR).enumerate() {
                x = x.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
                *word = x ^ i as u64;
            }
            words.0[WFPCR] = ((round as u64) & 3) << 22
                | ((seed as u64) & 1) << 24
                | (((seed as u64) >> 1) & 1) << 25
                | (((round as u64) >> 2) & 1) << 26;
            words.0[WFPSR] =
                (((seed + round) as u64) & 1) << 27 | (((seed * 7 + round) as u64) & 0x9f);
            words.0.iter().flat_map(|word| word.to_le_bytes()).collect()
        }

        fn default_state(&self) -> Vec<u8> {
            vec![0u8; NW * 8]
        }

        fn diff(&self, want: &[u8], got: &[u8]) -> Option<FpDiff> {
            let want = read_words(want);
            let got = read_words(got);
            let nbad = want.0.iter().zip(&got.0).filter(|(a, b)| a != b).count();
            let at = want.0.iter().zip(&got.0).position(|(a, b)| a != b)?;
            let field = if at < WFPCR {
                format!("q{}.{}", at / 2, if at & 1 == 1 { "hi" } else { "lo" })
            } else if at == WFPCR {
                "fpcr".to_string()
            } else {
                "fpsr".to_string()
            };
            Some(FpDiff {
                field,
                want: format!("{:x}", want.0[at]),
                got: format!("{:x}", got.0[at]),
                nbad,
            })
        }
    }
}

#[cfg(all(target_os = "r9", target_arch = "x86_64"))]
mod imp {
    use gateprobes::fp::{FpBackend, FpDiff, SysLeg};

    const NFX: usize = 512;
    /// XMM0-15 in the FXSAVE image: all caller-saved under the SysV ABI.
    const XMM: core::ops::Range<usize> = 160..416;
    const NSEC: usize = 53;
    const ERRSTR: usize = 41;
    const ERRMAX: usize = 128;

    #[repr(align(16))]
    struct Aligned([u8; NFX]);

    pub struct Imp;

    impl Imp {
        pub fn new() -> Self {
            Self
        }
    }

    fn put8(p: &mut [u8], at: usize, v: u64) {
        p[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }

    fn lcg(x: u64) -> u64 {
        x.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f)
    }

    fn visible(i: usize) -> bool {
        if i < 5 || (24..28).contains(&i) || (160..416).contains(&i) {
            return true;
        }
        (32..160).contains(&i) && (i - 32) % 16 < 10
    }

    fn field(i: usize) -> String {
        if i < 2 {
            return "fcw".into();
        }
        if i < 4 {
            return "fsw".into();
        }
        if i == 4 {
            return "ftw".into();
        }
        if i < 28 {
            return "mxcsr".into();
        }
        if i < 160 {
            return format!("st{}.byte{}", (i - 32) / 16, (i - 32) % 16);
        }
        format!("xmm{}.byte{}", (i - 160) / 16, (i - 160) % 16)
    }

    impl FpBackend for Imp {
        fn save(&self) -> Vec<u8> {
            let mut image = Aligned([0u8; NFX]);
            // SAFETY: FXSAVE64 writes exactly the 512-byte, 16-byte
            // aligned image the instruction requires, and `image` is
            // that.
            unsafe {
                core::arch::asm!("fxsave64 [{}]", in(reg) image.0.as_mut_ptr(), options(nostack));
            }
            image.0.to_vec()
        }

        fn restore(&self, state: &[u8]) {
            let mut image = Aligned([0u8; NFX]);
            let n = state.len().min(NFX);
            image.0[..n].copy_from_slice(&state[..n]);
            // SAFETY: FXRSTOR64 reads exactly the 512-byte, 16-byte
            // aligned image the instruction requires, and `image` is
            // that.
            unsafe {
                core::arch::asm!("fxrstor64 [{}]", in(reg) image.0.as_ptr(), options(nostack));
            }
        }

        fn call_saved(&self, state: &[u8]) -> Vec<u8> {
            let mut masked = state.to_vec();
            let end = masked.len().min(XMM.end);
            if XMM.start < end {
                masked[XMM.start..end].fill(0);
            }
            masked
        }

        fn syscall_window(&self, state: &[u8], leg: SysLeg, n: usize) -> Option<Vec<u8>> {
            if n == 0 {
                return None;
            }
            let mut image = Aligned([0u8; NFX]);
            let k = state.len().min(NFX);
            image.0[..k].copy_from_slice(&state[..k]);
            let mut saved = Aligned([0u8; NFX]);
            let mut errbuf = [0u8; ERRMAX];
            let call: [usize; 3] = match leg {
                SysLeg::Syscall => [NSEC, 0, 0],
                SysLeg::Errstr => [ERRSTR, errbuf.as_mut_ptr() as usize, ERRMAX],
            };
            // SAFETY: FXRSTOR64/FXSAVE64 take the two 512-byte, 16-byte
            // aligned images.  Each trap is the std stubs' frame (number in
            // BP, a return slot at [rsp], arguments above it), popped before
            // the next; BP is restored, the loop state rides r12-r15, which
            // the kernel keeps, and clobber_abi covers what a call may not.
            // ERRSTR writes only `errbuf`, and an even count swaps it back.
            unsafe {
                core::arch::asm!(
                    "fxrstor64 [{img}]",
                    "2:",
                    "push rbp",
                    "push qword ptr [r15 + 16]",
                    "push qword ptr [r15 + 8]",
                    "push 0",
                    "mov rbp, qword ptr [r15]",
                    "syscall",
                    "add rsp, 24",
                    "pop rbp",
                    "dec r14",
                    "jnz 2b",
                    "fxsave64 [r13]",
                    img = in(reg) image.0.as_ptr(),
                    in("r13") saved.0.as_mut_ptr(),
                    inout("r14") n => _,
                    in("r15") call.as_ptr(),
                    clobber_abi("C"),
                );
            }
            Some(saved.0.to_vec())
        }

        fn pattern(&self, seed: i32, round: i32) -> Vec<u8> {
            let mut b = vec![0u8; NFX];
            // FCW bit 6 is reserved and reads back as 1 on hardware.
            let fcw = 0x7fu32
                | ((seed as u32) & 3) << 8
                | ((((seed >> 2) as u32) + round as u32) & 3) << 10;
            b[0] = fcw as u8;
            b[1] = (fcw >> 8) as u8;
            b[4] = 0xff;
            let mx = 0x1f80u32
                | (((seed + round) as u32) & 3) << 13
                | ((seed as u32) & 1) << 15
                | (((seed * 7 + round) as u32) & 0x3f);
            b[24] = mx as u8;
            b[25] = (mx >> 8) as u8;
            let mut x = ((seed as u64) << 56) | ((round as u64) << 40) | 0x5a5a;
            for i in 0..8 {
                x = lcg(x);
                put8(&mut b, 32 + 16 * i, x);
                b[40 + 16 * i] = ((x >> 48) as u8) | 1;
                b[41 + 16 * i] = (x >> 56) as u8;
            }
            for i in 0..16 {
                x = lcg(x);
                put8(&mut b, 160 + 16 * i, x);
                x = lcg(x);
                put8(&mut b, 168 + 16 * i, x);
            }
            b
        }

        fn default_state(&self) -> Vec<u8> {
            let mut b = vec![0u8; NFX];
            b[0] = 0x7f;
            b[1] = 0x03;
            b[24] = 0x80;
            b[25] = 0x1f;
            b
        }

        fn diff(&self, want: &[u8], got: &[u8]) -> Option<FpDiff> {
            let mut nbad = 0;
            let mut first = None;
            for i in 0..NFX {
                if !visible(i) {
                    continue;
                }
                let a = want.get(i).copied().unwrap_or(0);
                let b = got.get(i).copied().unwrap_or(0);
                if a != b {
                    nbad += 1;
                    first.get_or_insert(i);
                }
            }
            let at = first?;
            Some(FpDiff {
                field: field(at),
                want: format!("{:02x}", want[at]),
                got: format!("{:02x}", got[at]),
                nbad,
            })
        }
    }
}
