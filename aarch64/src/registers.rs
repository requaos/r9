#![allow(non_upper_case_globals)]

use aarch64_cpu::registers::ESR_EL1;
use aarch64_cpu::registers::MIDR_EL1;
use aarch64_cpu::registers::Readable;
use bitstruct::bitstruct;
use core::fmt;
use num_enum::TryFromPrimitive;

// GPIO registers — the raspi3b/raspi4b console path (virt's PL011 uses
// the shared UART0_* offsets below).
#[cfg(any(test, not(platform = "virt")))]
pub const GPFSEL1: usize = 0x04; // GPIO function select register 1
#[cfg(any(test, not(platform = "virt")))]
pub const GPPUD: usize = 0x94; // GPIO pin pull up/down enable
#[cfg(any(test, not(platform = "virt")))]
pub const GPPUDCLK0: usize = 0x98; // GPIO pin pull up/down enable clock 0

// UART 0 (PL011) registers
pub const UART0_DR: usize = 0x00; // Data register
pub const UART0_FR: usize = 0x18; // Flag register
#[cfg(any(test, not(platform = "virt")))]
pub const UART0_IBRD: usize = 0x24; // Integer baud rate divisor
#[cfg(any(test, not(platform = "virt")))]
pub const UART0_FBRD: usize = 0x28; // Fractional baud rate divisor
pub const UART0_LCRH: usize = 0x2c; // Line control register
pub const UART0_CR: usize = 0x30; // Control register
pub const UART0_IMSC: usize = 0x38; // Interrupt mask set clear register
pub const UART0_ICR: usize = 0x44; // Interrupt clear register

// AUX registers, offset from aux_reg (the raspi Mini UART, SPI path)
#[cfg(any(test, not(platform = "virt")))]
pub const AUX_ENABLE: usize = 0x04; // AUX enable register (Mini Uart, SPIs)

// UART1 registers, offset from miniuart_reg
#[cfg(any(test, not(platform = "virt")))]
pub const AUX_MU_IO: usize = 0x00; // AUX IO data register
#[cfg(any(test, not(platform = "virt")))]
pub const AUX_MU_IER: usize = 0x04; // Mini Uart interrupt enable register
#[cfg(any(test, not(platform = "virt")))]
pub const AUX_MU_IIR: usize = 0x08; // Mini Uart interrupt identify register
#[cfg(any(test, not(platform = "virt")))]
pub const AUX_MU_LCR: usize = 0x0c; // Mini Uart line control register
#[cfg(any(test, not(platform = "virt")))]
pub const AUX_MU_MCR: usize = 0x10; // Mini Uart line control register
#[cfg(any(test, not(platform = "virt")))]
pub const AUX_MU_LSR: usize = 0x14; // Mini Uart line status register
#[cfg(any(test, not(platform = "virt")))]
pub const AUX_MU_CNTL: usize = 0x20; // Mini Uart control register
#[cfg(any(test, not(platform = "virt")))]
pub const AUX_MU_BAUD: usize = 0x28; // Mini Uart baudrate register

bitstruct! {
    #[derive(Copy, Clone)]
    pub struct MidrEl1(pub u64) {
        revision: u8 = 0..4;
        partnum: u16 = 4..16;
        architecture: u8 = 16..20;
        variant: u8 = 20..24;
        implementer: u16 = 24..32;
    }
}

impl MidrEl1 {
    pub fn read() -> Self {
        Self(if cfg!(test) { 0 } else { MIDR_EL1.extract().into() })
    }

    pub fn partnum_enum(&self) -> Result<PartNum, u16> {
        PartNum::try_from(self.partnum()).map_err(|e| e.number)
    }
}

impl fmt::Debug for MidrEl1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MidrEl1")
            .field("revision", &format_args!("{:#x}", self.revision()))
            .field(
                "partnum",
                &format_args!("{:?}", self.partnum_enum().unwrap_or(PartNum::Unknown)),
            )
            .field("architecture", &format_args!("{:#x}", self.architecture()))
            .field("variant", &format_args!("{:#x}", self.variant()))
            .field("implementer", &format_args!("{:#x}", self.implementer()))
            .finish()
    }
}

/// Known IDs for midr_el1's partnum
#[derive(Debug, Eq, PartialEq, TryFromPrimitive)]
#[repr(u16)]
pub enum PartNum {
    Unknown = 0,
    RaspberryPi1 = 0xb76,
    RaspberryPi2 = 0xc07,
    RaspberryPi3 = 0xd03,
    RaspberryPi4 = 0xd08,
}

bitstruct! {
    #[derive(Copy, Clone)]
    pub struct EsrEl1(pub u64) {
        pub iss: u32 = 0..25;
        pub il: bool = 25;
        pub ec: u8 = 26..32;
        pub iss2: u8 = 32..37;
    }
}

impl EsrEl1 {
    /// Read ESR_EL1 live — the trap() entry path (syndrome registers
    /// are never TrapFrame fields, so a stale in-frame syndrome read cannot
    /// silently corrupt fault decode).
    pub fn read() -> Self {
        Self(if cfg!(test) { 0 } else { ESR_EL1.get() })
    }

    /// Try to convert the error into an ExceptionClass enum, or return the original number
    /// as the error.
    pub fn exception_class_enum(&self) -> Result<ExceptionClass, u8> {
        ExceptionClass::try_from(self.ec()).map_err(|e| e.number)
    }
}

impl fmt::Debug for EsrEl1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EsrEl1")
            .field("iss", &format_args!("{:#010x}", self.iss()))
            .field("il", &format_args!("{}", self.il()))
            .field("ec", &format_args!("{:?}", self.exception_class_enum()))
            .field("iss2", &format_args!("{:#04x}", self.iss2()))
            .finish()
    }
}

/// Exception class maps to ESR_EL1 EC bits[31:26]. We skip aarch32 exceptions.
#[derive(Debug, Eq, PartialEq, TryFromPrimitive)]
#[repr(u8)]
pub enum ExceptionClass {
    Unknown = 0,
    WaitFor = 1,
    FloatSimd = 7,
    Ls64 = 10,
    BranchTargetException = 13,
    IllegalExecutionState = 14,
    MsrMrsSystem = 24,
    Sve = 25,
    Tstart = 27,
    PointerAuthFailure = 28,
    Sme = 29,
    GranuleProtectionCheck = 30,
    InstructionAbortLowerEl = 32,
    InstructionAbortSameEl = 33,
    PcAlignmentFault = 34,
    DataAbortLowerEl = 36,
    DataAbortSameEl = 37,
    SpAlignmentFault = 38,
    MemoryOperationException = 39,
    TrappedFloatingPointException = 44,
    SError = 47,
    BreakpointLowerEl = 48,
    BreakpointSameEl = 49,
    SoftwareStepLowerEl = 50,
    SoftwareStepSameEl = 51,
    WatchpointLowerEl = 52,
    WatchpointSameEl = 53,
    Brk = 60,
}

bitstruct! {
    #[derive(Copy, Clone)]
    pub struct EsrEl1IssInstructionAbort(pub u32) {
        ifsc: u8 = 0..6;
        s1ptw: bool = 7;
        ea: bool = 9;
        fnv: bool = 10;
        set: u8 = 11..13;
    }
}

#[allow(dead_code)]
impl EsrEl1IssInstructionAbort {
    /// Decode the instruction-abort ISS.  Accepts both SameEl (the
    /// historical kernel-debug use) and LowerEl (the fault handler:
    /// the first user instruction fetch arrives as EC 0x20).
    pub fn from_esr_el1(r: EsrEl1) -> Option<EsrEl1IssInstructionAbort> {
        r.exception_class_enum()
            .ok()
            .filter(|ec| {
                *ec == ExceptionClass::InstructionAbortSameEl
                    || *ec == ExceptionClass::InstructionAbortLowerEl
            })
            .map(|_| EsrEl1IssInstructionAbort(r.iss()))
    }

    pub fn instruction_fault(&self) -> Result<InstructionFaultStatusCode, u8> {
        InstructionFaultStatusCode::try_from(self.ifsc()).map_err(|e| e.number)
    }
}

#[derive(Debug, Eq, PartialEq, TryFromPrimitive)]
#[repr(u8)]
pub enum InstructionFaultStatusCode {
    AddressSizeFaultLevel0 = 0,
    AddressSizeFaultLevel1 = 1,
    AddressSizeFaultLevel2 = 2,
    AddressSizeFaultLevel3 = 3,
    TranslationFaultLevel0 = 4,
    TranslationFaultLevel1 = 5,
    TranslationFaultLevel2 = 6,
    TranslationFaultLevel3 = 7,
    AccessFlagFaultLevel0 = 8,
    AccessFlagFaultLevel1 = 9,
    AccessFlagFaultLevel2 = 10,
    AccessFlagFaultLevel3 = 11,
    PermissionFaultLevel0 = 12,
    PermissionFaultLevel1 = 13,
    PermissionFaultLevel2 = 14,
    PermissionFaultLevel3 = 15,
    SyncExtAbortNotOnWalkOrUpdate = 16,
    SyncExtAbortOnWalkOrUpdateLevelNeg1 = 19,
    SyncExtAbortOnWalkOrUpdateLevel0 = 20,
    SyncExtAbortOnWalkOrUpdateLevel1 = 21,
    SyncExtAbortOnWalkOrUpdateLevel2 = 22,
    SyncExtAbortOnWalkOrUpdateLevel3 = 23,
    SyncParityOrEccErrOnMemAccessNotOnWalk = 24,
    SyncParityOrEccErrOnMemAccessOnWalkOrUpdateLevelNeg1 = 27,
    SyncParityOrEccErrOnMemAccessOnWalkOrUpdateLevel0 = 28,
    SyncParityOrEccErrOnMemAccessOnWalkOrUpdateLevel1 = 29,
    SyncParityOrEccErrOnMemAccessOnWalkOrUpdateLevel2 = 30,
    SyncParityOrEccErrOnMemAccessOnWalkOrUpdateLevel3 = 31,
    GranuleProtectFaultOnWalkOrUpdateLevelNeg1 = 35,
    GranuleProtectFaultOnWalkOrUpdateLevel0 = 36,
    GranuleProtectFaultOnWalkOrUpdateLevel1 = 37,
    GranuleProtectFaultOnWalkOrUpdateLevel2 = 38,
    GranuleProtectFaultOnWalkOrUpdateLevel3 = 39,
    GranuleProtectFaultNotOnWalkOrUpdateLevel = 40,
    AddressSizeFaultLevelNeg1 = 41,
    TranslationFaultLevelNeg1 = 43,
    TlbConflictAbort = 48,
    UnsupportedAtomicHardwareUpdateFault = 49,
}

bitstruct! {
    /// Data-abort ISS decode (EC 0x24/0x25) — mirrors the instruction-abort
    /// shape above, plus WnR (bit 6, write-not-read) per the donor
    /// faultarm64's `read = (type & (1<<6)) == 0`.
    #[derive(Copy, Clone)]
    pub struct EsrEl1IssDataAbort(pub u32) {
        dfsc: u8 = 0..6;
        /// Write-not-read: set when the faulting access is a write.
        pub wnr: bool = 6;
        s1ptw: bool = 7;
        ea: bool = 9;
        fnv: bool = 10;
        set: u8 = 11..13;
    }
}

#[allow(dead_code)] // the constructor family is exercised by cfg(test) tests; fault.rs constructs directly after its EC match
impl EsrEl1IssDataAbort {
    /// Decode the data-abort ISS for a lower-EL (user) data abort — the
    /// fault handler owns EC 0x24; same-EL (kernel) data aborts stay on the
    /// panic path.
    pub fn from_esr_el1(r: EsrEl1) -> Option<EsrEl1IssDataAbort> {
        r.exception_class_enum()
            .ok()
            .filter(|ec| *ec == ExceptionClass::DataAbortLowerEl)
            .map(|_| EsrEl1IssDataAbort(r.iss()))
    }

    pub fn data_fault(&self) -> Result<DataFaultStatusCode, u8> {
        DataFaultStatusCode::try_from(self.dfsc()).map_err(|e| e.number)
    }
}

/// Data-abort fault-status codes (DFSC) — the shared DFSC/IFSC encodings,
/// same table as InstructionFaultStatusCode above.
#[derive(Debug, Eq, PartialEq, TryFromPrimitive)]
#[repr(u8)]
pub enum DataFaultStatusCode {
    AddressSizeFaultLevel0 = 0,
    AddressSizeFaultLevel1 = 1,
    AddressSizeFaultLevel2 = 2,
    AddressSizeFaultLevel3 = 3,
    TranslationFaultLevel0 = 4,
    TranslationFaultLevel1 = 5,
    TranslationFaultLevel2 = 6,
    TranslationFaultLevel3 = 7,
    AccessFlagFaultLevel0 = 8,
    AccessFlagFaultLevel1 = 9,
    AccessFlagFaultLevel2 = 10,
    AccessFlagFaultLevel3 = 11,
    PermissionFaultLevel0 = 12,
    PermissionFaultLevel1 = 13,
    PermissionFaultLevel2 = 14,
    PermissionFaultLevel3 = 15,
    SyncExtAbortNotOnWalkOrUpdate = 16,
    SyncExtAbortOnWalkOrUpdateLevelNeg1 = 19,
    SyncExtAbortOnWalkOrUpdateLevel0 = 20,
    SyncExtAbortOnWalkOrUpdateLevel1 = 21,
    SyncExtAbortOnWalkOrUpdateLevel2 = 22,
    SyncExtAbortOnWalkOrUpdateLevel3 = 23,
    SyncParityOrEccErrOnMemAccessNotOnWalk = 24,
    SyncParityOrEccErrOnMemAccessOnWalkOrUpdateLevelNeg1 = 27,
    SyncParityOrEccErrOnMemAccessOnWalkOrUpdateLevel0 = 28,
    SyncParityOrEccErrOnMemAccessOnWalkOrUpdateLevel1 = 29,
    SyncParityOrEccErrOnMemAccessOnWalkOrUpdateLevel2 = 30,
    SyncParityOrEccErrOnMemAccessOnWalkOrUpdateLevel3 = 31,
    GranuleProtectFaultOnWalkOrUpdateLevelNeg1 = 35,
    GranuleProtectFaultOnWalkOrUpdateLevel0 = 36,
    GranuleProtectFaultOnWalkOrUpdateLevel1 = 37,
    GranuleProtectFaultOnWalkOrUpdateLevel2 = 38,
    GranuleProtectFaultOnWalkOrUpdateLevel3 = 39,
    GranuleProtectFaultNotOnWalkOrUpdateLevel = 40,
    AddressSizeFaultLevelNeg1 = 41,
    TranslationFaultLevelNeg1 = 43,
    TlbConflictAbort = 48,
    UnsupportedAtomicHardwareUpdateFault = 49,
}

/// Pure decision helper: does `ID_AA64ISAR0_EL1[19:16]` advertise ARMv8 CRC32
/// instructions (`crc32cx` / `crc32cb`; D-12, plan 17-02 task 6)?
#[cfg(any(test, dev_exec))]
pub fn has_crc32_from_isar0(isar0: u64) -> bool {
    ((isar0 >> 16) & 0xF) >= 1
}

/// Read `ID_AA64ISAR0_EL1` to test whether ARMv8 CRC32 instructions are
/// implemented on this core.
#[cfg(all(not(test), dev_exec))]
pub fn has_crc32() -> bool {
    let isar0: u64;
    // SAFETY: ID_AA64ISAR0_EL1 is an EL1-readable read-only feature register
    // with no side effects.
    unsafe {
        core::arch::asm!(
            "mrs {}, id_aa64isar0_el1",
            out(reg) isar0,
            options(nomem, nostack, preserves_flags),
        );
    }
    has_crc32_from_isar0(isar0)
}

/// Hardware Castagnoli CRC32C using ARMv8 `crc32cx` / `crc32cb` (D-12, plan
/// 17-02 task 6).  Registered with `port::swap::set_crc32c_hook` at boot only
/// when [`has_crc32`] is true.
#[cfg(any(test, dev_exec))]
pub fn crc32c_hw(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    let mut chunks = data.chunks_exact(8);
    for chunk in chunks.by_ref() {
        let word = u64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        // SAFETY: only called when ID_AA64ISAR0_EL1.CRC32 >= 1; `crc32cx`
        // operates purely on GPR operands with no memory access.
        unsafe {
            core::arch::asm!(
                ".arch_extension crc",
                "crc32cx {crc:w}, {crc:w}, {word:x}",
                crc = inout(reg) crc,
                word = in(reg) word,
                options(pure, nomem, nostack),
            );
        }
    }
    for &byte in chunks.remainder() {
        // SAFETY: only called when ID_AA64ISAR0_EL1.CRC32 >= 1; `crc32cb`
        // operates purely on GPR operands with no memory access.
        unsafe {
            core::arch::asm!(
                ".arch_extension crc",
                "crc32cb {crc:w}, {crc:w}, {byte:w}",
                crc = inout(reg) crc,
                byte = in(reg) u32::from(byte),
                options(pure, nomem, nostack),
            );
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    // This test is useful for making sense of early-stage exceptions.  Qemu
    // will report an exception of the form below.  Copy the ESR value into
    // this test to break it down.
    //
    // Exception return from AArch64 EL2 to AArch64 EL1 PC 0x8006c
    // Taking exception 3 [Prefetch Abort] on CPU 0
    // ...from EL1 to EL1
    // ...with ESR 0x21/0x86000004
    // ...with FAR 0x80090
    // ...with ELR 0x80090
    // ...to EL1 PC 0x200 PSTATE 0x3c5
    #[test]
    fn test_parse_esr_el1() {
        let r = EsrEl1(0x86000004);
        assert_eq!(r.exception_class_enum().unwrap(), ExceptionClass::InstructionAbortSameEl);
        assert_eq!(
            EsrEl1IssInstructionAbort::from_esr_el1(r).unwrap().instruction_fault().unwrap(),
            InstructionFaultStatusCode::TranslationFaultLevel0
        );
    }

    #[test]
    fn test_parse_esr_el1_instruction_abort_lower_el() {
        // EC 0x20 (32) + IFSC 7 — the shape of a user text demand fault.
        let r = EsrEl1((32 << 26) | 7);
        assert_eq!(r.exception_class_enum().unwrap(), ExceptionClass::InstructionAbortLowerEl);
        assert_eq!(
            EsrEl1IssInstructionAbort::from_esr_el1(r).unwrap().instruction_fault().unwrap(),
            InstructionFaultStatusCode::TranslationFaultLevel3
        );
    }

    #[test]
    fn test_parse_esr_el1_data_abort_lower_el() {
        // EC 0x24 (36) + DFSC 6 + WnR — a user data-write demand fault.
        let r = EsrEl1((36 << 26) | 0x40 | 6);
        assert_eq!(r.exception_class_enum().unwrap(), ExceptionClass::DataAbortLowerEl);
        let iss = EsrEl1IssDataAbort::from_esr_el1(r).unwrap();
        assert_eq!(iss.data_fault().unwrap(), DataFaultStatusCode::TranslationFaultLevel2);
        assert!(iss.wnr());
        // A read fault clears WnR.
        let r = EsrEl1((36 << 26) | 6);
        let iss = EsrEl1IssDataAbort::from_esr_el1(r).unwrap();
        assert!(!iss.wnr());
        // Same-EL data aborts are kernel faults — the user decoder rejects them.
        let same_el = EsrEl1((37 << 26) | 6);
        assert!(EsrEl1IssDataAbort::from_esr_el1(same_el).is_none());
    }

    #[test]
    fn hardware_crc32c_matches_software_table() {
        assert!(has_crc32_from_isar0(1 << 16));
        assert!(!has_crc32_from_isar0(0));
        assert_eq!(crc32c_hw(b"123456789"), 0xE306_9283);
        assert_eq!(crc32c_hw(b""), 0);
        let mut page = [0u8; 4096];
        for (i, b) in page.iter_mut().enumerate() {
            *b = ((i * 73) ^ (i >> 3)) as u8;
        }
        for len in [0usize, 1, 7, 8, 9, 15, 63, 64, 4095, 4096] {
            assert_eq!(
                crc32c_hw(&page[..len]),
                port::swap::crc32c_sw(&page[..len]),
                "hw vs sw CRC32C mismatch at len={len}"
            );
        }
    }
}
