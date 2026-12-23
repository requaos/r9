// The ACPI static-table mini-parser for qemu's q35 machine (X64-03) —
// the x86 analog of port/fdt.rs: heap-less, bounds-checked, error-typed,
// host-testable over synthetic byte fixtures.
//
// Scope (D-07): ONE parser serving both consumers — MCFG (the ECAM
// window pci.rs programs PCIEXBAR from) and MADT (the IOAPIC base+gsib
// and every IntSrcOverride 13-05's ioapic consumes) — plus the optional
// HPET base (best-effort, loud-by-absence only; timer.rs's calibration
// already works without it).  NO AML: static tables only.
//
// Discovery order (D-03's loader-mediated theme): the mb2 ACPI tags
// (14/15) embed the RSDP and 13-02's parser already signature-validated
// it and extracted the root-table address — that hint is preferred and
// this walk fully gates the root TABLE it names (signature + length +
// checksum before ANY entry pointer is derived, the 9k devacpi.c
// sdtchecksum idiom).  The EBDA/ROM scan (rsdsearch shape: the BDA
// 0x40:0x0E word to the EBDA's first KiB, then 0xE0000-0xFFFFF, both
// 16-byte-stepped, for "RSD PTR ") is the fallback — it validates the
// RSDP itself (rev>=2: 36-byte checksum + XSDT PA at offset 24; rev<2:
// 20-byte checksum + RSDT PA).
//
// Firmware tables are untrusted memory-resident data driving ECAM-window
// and interrupt-routing decisions (T-13-07): every table is verified
// signature + length + checksum BEFORE any pointer is derived from it;
// a failing table is a loud named error and NO partial facts — never a
// walk off the end, never a panic.

use super::mb2::AcpiRoot;

/// The RSDP signature every revision starts with.
const RSDP_SIG: &[u8; 8] = b"RSD PTR ";

/// An ACPI table header's fixed size (sig 4 + length 4 + checksum 1 +
/// revision 1 + oemid 6 + oemtableid 8 + oemrevision 4 + creatorid 4 +
/// creatorrevision 4).
pub const SDT_HEADER_SIZE: usize = 36;

/// Upper bound on any table this parser will read.
///
/// This is NOT an arbitrary small number: a full-size MADT must fit. The
/// worst case the parser itself can consume is `36 header + 8 MADT fixed
/// body + MAX_CPUS x 16 (x2APIC entries) + MAX_INTSRC_OVERRIDES x 10` =
/// 36 + 8 + 64*16 + 16*10 = 1228 bytes. A cap below that rejects a legal
/// 64-CPU MADT outright -- which `madt_cpu_overflow_is_capped_and_counted`
/// caught once the x86_64 bin's unit tests ran on an x86_64 host
/// (TABLE_CAP was 512, but 64 LAPIC entries alone need 556). Keep this
/// above the derivation; a lying table can still never steer a read past
/// the cap (T-13-07).
pub const TABLE_CAP: usize = 1280;

/// Headroom for MADT IntSrcOverride entries (live q35 reports a
/// handful; more is a loud TooManyEntries).
pub const MAX_INTSRC_OVERRIDES: usize = 16;

/// The most CPUs the MADT walk records: the portable SMP
/// core's bound (D-23 — never hard-code 2).  Enabled CPUs beyond the
/// cap are counted in `Madt::dropped_cpus` so the caller prints the
/// drop loudly (T-05-21: a cap, never a silent truncation).
pub const MAX_CPUS: usize = port::smp::MAX_CPUS;

/// How many named walk errors the facts struct carries; further ones are
/// dropped (the first failures are the loud ones).
pub const MAX_WALK_ERRORS: usize = 8;
/// The most DMA-remapping units (the DMAR table's DRHD structures) the
/// facts carry.
pub const MAX_DMAR_UNITS: usize = 8;
/// The most SRAT memory-affinity ranges the facts carry.
pub const MAX_SRAT_MEM: usize = 32;
/// The most SLIT localities the facts carry (16x16 distance matrix).
pub const MAX_SLIT_LOCALITIES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// A slice shorter than the fixed header it needs.
    BufferTooSmall,
    /// Signature mismatch (RSDP or table).
    BadSignature,
    /// The checksum does not sum to zero.
    BadChecksum,
    /// An implausible length (undercuts the header, exceeds TABLE_CAP).
    BadLength,
    /// A malformed or truncated entry (MCFG stride, MADT entry len).
    BadEntry,
    /// More entries of a kind than the facts struct carries.
    TooManyEntries,
    /// The RSDP scan found nothing.
    NotFound,
}

/// Every extraction goes through checked slice gets — never raw indexing
/// (the mb2.rs/fdt.rs discipline).
fn le_u16(bytes: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(off..off + 2)?.try_into().ok()?))
}

fn le_u32(bytes: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(off..off + 4)?.try_into().ok()?))
}

fn le_u64(bytes: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(off..off + 8)?.try_into().ok()?))
}

/// The sdtchecksum gate (devacpi.c idiom): every byte of the region must
/// sum to zero before anything inside it is trusted.
fn checksum_zero(bytes: &[u8]) -> bool {
    bytes.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) == 0
}

/// One MCFG allocation entry: {u64 base, u16 seg, u8 start_bus, u8
/// end_bus, u32 reserved} — the ECAM window's only source (the
/// no-hardcoded-window doctrine; pci.rs has NO constant fallback).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McfgEntry {
    pub base: u64,
    pub seg: u16,
    pub start_bus: u8,
    pub end_bus: u8,
}

/// One MADT type-1 IOAPIC entry: {id, reserved, u32 addr, u32 gsib} —
/// the physical IOAPIC and its GSI base, the facts 13-05 programs RTEs
/// against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IoApicEntry {
    pub id: u8,
    pub addr: u64,
    pub gsib: u32,
}

/// One MADT type-2 Interrupt Source Override: {bus, source, u32 gsi,
/// u16 flags} — an ISA-level input remapped to a different GSI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntSrcOverride {
    pub bus: u8,
    pub source: u8,
    pub gsi: u32,
    pub flags: u16,
}

/// One enabled processor the MADT declares: a type-0
/// Processor Local APIC entry or a type-9 Processor Local x2APIC entry
/// whose flags mark it enabled (bit 0) or online-capable (bit 1).  The
/// APIC ID space is unified in one field: a type-0 entry's 8-bit LAPIC
/// ID zero-extends; a type-9 entry carries the full 32-bit x2APIC ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MadtCpu {
    /// The LAPIC/x2APIC ID an ICR destination field names.
    pub apic_id: u32,
    /// The ACPI processor UID (the type-0 byte, or the type-9 dword).
    pub acpi_id: u32,
    /// True for a type-9 x2APIC entry (the 32-bit ID space).
    pub x2apic: bool,
}

/// The MADT's parsed facts (header-adjacent fields plus the walked
/// entries).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Madt {
    /// The local interrupt controller address at table offset 36 (the
    /// LAPIC's architectural base; printed as the lapic.rs cross-check).
    pub local_intc: u64,
    /// The FIRST type-1 entry (multiple IOAPICs are a multiprocessor
    /// shape this kernel does not grow yet; the walk still parses past
    /// them).
    pub ioapic: Option<IoApicEntry>,
    /// Every type-2 override, in table order.
    pub intsrc: [IntSrcOverride; MAX_INTSRC_OVERRIDES],
    pub nintsrc: usize,
    /// Every enabled or online-capable processor (type-0 LAPIC and
    /// type-9 x2APIC entries), in table order, capped at MAX_CPUS
    /// (SMP-01 — the INIT-SIPI-SIPI bring-up's target list).
    pub cpus: [MadtCpu; MAX_CPUS],
    pub ncpus: usize,
    /// Enabled CPUs the cap dropped (counted so the caller prints the
    /// drop loudly — T-05-21's never-silent rule).
    pub dropped_cpus: u32,
}

/// Provenance of the root-table walk — printed by the caller so every
/// gate log names where the facts came from (loader-mediated vs scan).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootInfo {
    /// The root table's physical address.
    pub table: u64,
    /// True when the table's own signature said XSDT (u64 entries);
    /// false when RSDT (u32 entries) — decided from the table, never
    /// from the hint.
    pub xsdt: bool,
    /// How many entry pointers the table carries.
    pub nentries: usize,
    /// "mb2 acpi tag" or "ebda/rom scan".
    pub via: &'static str,
}

/// One DMA-remapping unit: a DRHD structure of the DMAR table (Intel
/// VT-d).  The unit's registers are 4 KiB of MMIO at `base`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DmarUnit {
    /// The unit covers every function of its segment that no other unit
    /// names (the INCLUDE_PCI_ALL flag).
    pub includes_all: bool,
    pub segment: u16,
    pub base: u64,
}

impl DmarUnit {
    const NONE: DmarUnit = DmarUnit { includes_all: false, segment: 0, base: 0 };
}

/// The DMAR table: the width of the addresses devices on this machine
/// can form, and the units that translate them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dmar {
    pub host_address_width: u8,
    pub units: [DmarUnit; MAX_DMAR_UNITS],
    pub nunits: usize,
}

/// One SRAT memory-affinity range (type 1): a proximity domain and a
/// physical byte range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SratMemRange {
    pub domain: u32,
    pub base: u64,
    pub len: u64,
}

impl SratMemRange {
    const NONE: SratMemRange = SratMemRange { domain: 0, base: 0, len: 0 };
}

/// One SRAT processor-affinity entry (type 0 LAPIC or type 2 x2APIC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SratCpu {
    pub apic_id: u32,
    pub x2apic: bool,
    pub domain: u32,
}

impl SratCpu {
    const NONE: SratCpu = SratCpu { apic_id: 0, x2apic: false, domain: 0 };
}

/// Parsed SRAT facts: enabled memory ranges and processor affinities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Srat {
    pub mem: [SratMemRange; MAX_SRAT_MEM],
    pub nmem: usize,
    pub cpus: [SratCpu; MAX_CPUS],
    pub ncpus: usize,
}

/// Parsed SLIT relative-distance matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slit {
    pub localities: usize,
    pub distances: [u8; MAX_SLIT_LOCALITIES * MAX_SLIT_LOCALITIES],
}

impl Slit {
    /// Matrix distance from `from` to `to`, when both are in the matrix.
    #[allow(dead_code)]
    pub fn distance(&self, from: u32, to: u32) -> Option<u8> {
        let from = from as usize;
        let to = to as usize;
        if from >= self.localities || to >= self.localities {
            return None;
        }
        self.distances.get(from * self.localities + to).copied()
    }
}

/// The parsed ACPI facts, published by value.  Every Option absent is a
/// fact the firmware did not provide or a table that failed its gate —
/// the caller prints each absence loudly (loud-by-absence; the gates,
/// not the kernel, assert presence).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Acpi {
    pub root: Option<RootInfo>,
    pub mcfg: Option<McfgEntry>,
    /// The IOMMU the firmware reports (SCALE-AUDIT M12): the Intel DMAR
    /// table's units, present only when the whole table passed its gates;
    /// and whether an AMD IVRS table is there (not parsed).
    pub dmar: Option<Dmar>,
    pub ivrs: bool,
    /// MADT facts (present only when the whole MADT passed its gates —
    /// no partial table ever).
    pub madt: Option<Madt>,
    /// SRAT facts (memory affinity ranges and processor proximity domains);
    /// malformed tables fail closed to `None` (domain 0 fallback).
    pub srat: Option<Srat>,
    /// SLIT relative-distance matrix; absent on single-domain firmware.
    pub slit: Option<Slit>,
    /// The HPET base (best-effort: any malformation is a plain absence,
    /// not a walk error — the timer calibrates without it).
    pub hpet: Option<u64>,
    /// The named loud errors the walk recorded — the caller prints each
    /// ("q35: acpi <label>: <err>" lines).
    pub errors: [(&'static str, ParseError); MAX_WALK_ERRORS],
    pub nerrors: usize,
}

impl Acpi {
    const fn empty() -> Acpi {
        Acpi {
            root: None,
            mcfg: None,
            dmar: None,
            ivrs: false,
            madt: None,
            srat: None,
            slit: None,
            hpet: None,
            errors: [( "", ParseError::NotFound); MAX_WALK_ERRORS],
            nerrors: 0,
        }
    }

    fn push_error(&mut self, label: &'static str, err: ParseError) {
        if self.nerrors < MAX_WALK_ERRORS {
            self.errors[self.nerrors] = (label, err);
            self.nerrors += 1;
        }
    }
}

/// Physical-memory reads the walk runs over.  The kernel implements this
/// over l.S's identity map of the first 4 GiB; host tests implement it
/// over a synthetic memory image — the walk itself stays pure and
/// unsafe-free.
pub trait PhysMem {
    /// Copy `buf.len()` bytes at physical address `pa` into `buf`; false
    /// when the range is unreadable (outside the map).
    fn read_phys(&self, pa: u64, buf: &mut [u8]) -> bool;
}

/// Validate an RSDP byte slice and extract the root-table address:
/// rev>=2 — signature, 36-byte checksum, XSDT PA at offset 24; rev<2 —
/// signature, 20-byte checksum, RSDT PA at offset 16 (the devacpi.c
/// acpirsdptr flow).
pub fn rsdp_root(bytes: &[u8]) -> Result<AcpiRoot, ParseError> {
    if bytes.len() < 20 {
        return Err(ParseError::BufferTooSmall);
    }
    if bytes[..8] != *RSDP_SIG {
        return Err(ParseError::BadSignature);
    }
    let rev = bytes[15];
    if rev >= 2 {
        if bytes.len() < 36 {
            return Err(ParseError::BufferTooSmall);
        }
        if !checksum_zero(&bytes[..36]) {
            return Err(ParseError::BadChecksum);
        }
        let len = le_u32(bytes, 20).ok_or(ParseError::BadLength)? as usize;
        if len < 36 {
            return Err(ParseError::BadLength);
        }
        let xsdt = le_u64(bytes, 24).ok_or(ParseError::BadLength)?;
        Ok(AcpiRoot { table: xsdt, xsdt: true })
    } else {
        if !checksum_zero(&bytes[..20]) {
            return Err(ParseError::BadChecksum);
        }
        let rsdt = le_u32(bytes, 16).ok_or(ParseError::BadLength)? as u64;
        Ok(AcpiRoot { table: rsdt, xsdt: false })
    }
}

/// Parse a fully-validated MCFG table (header included): the first
/// allocation entry.  Entries region must hold at least one 16-byte
/// entry and divide evenly — anything else is BadEntry, and no partial
/// entry is ever returned.
pub fn parse_mcfg(bytes: &[u8]) -> Result<McfgEntry, ParseError> {
    const MCFG_BODY_FIXED: usize = 8; // u64 reserved before the entries
    const MCFG_ENTRY_SIZE: usize = 16; // {u64 base, u16 seg, u8 s, u8 e, u32 rsvd}
    let len = bytes.len();
    if len < SDT_HEADER_SIZE + MCFG_BODY_FIXED + MCFG_ENTRY_SIZE {
        return Err(ParseError::BadLength);
    }
    let entries = len - SDT_HEADER_SIZE - MCFG_BODY_FIXED;
    if !entries.is_multiple_of(MCFG_ENTRY_SIZE) {
        return Err(ParseError::BadEntry);
    }
    Ok(McfgEntry {
        base: le_u64(bytes, 44).ok_or(ParseError::BadLength)?,
        seg: le_u16(bytes, 52).ok_or(ParseError::BadLength)?,
        start_bus: bytes[54],
        end_bus: bytes[55],
    })
}

/// Parse a fully-validated DMAR table (header included): the host
/// address width and every DRHD structure.  Other structures (reserved
/// memory ranges, ATSR, ...) are stepped over by their length.  A length
/// that undercuts a structure's head or overruns the table is BadEntry,
/// and more units than the facts carry is TooManyEntries — never a
/// panic, never a partial Dmar.
pub fn parse_dmar(bytes: &[u8]) -> Result<Dmar, ParseError> {
    const DMAR_WIDTH_OFF: usize = SDT_HEADER_SIZE; // 1 byte width, 1 flags, 10 reserved
    const DMAR_STRUCTURES_OFF: usize = SDT_HEADER_SIZE + 12;
    const DMAR_DRHD: u16 = 0;
    const DMAR_HEAD_SIZE: usize = 4; // {u16 type, u16 length}
    const DMAR_DRHD_SIZE: usize = 16; // {u8 flags, u8 rsvd, u16 segment, u64 base}
    const DMAR_INCLUDE_PCI_ALL: u8 = 1;
    let len = bytes.len();
    if len < DMAR_STRUCTURES_OFF {
        return Err(ParseError::BadLength);
    }
    let mut dmar = Dmar {
        host_address_width: bytes[DMAR_WIDTH_OFF],
        units: [DmarUnit::NONE; MAX_DMAR_UNITS],
        nunits: 0,
    };
    let mut at = DMAR_STRUCTURES_OFF;
    while at < len {
        let kind = le_u16(bytes, at).ok_or(ParseError::BadLength)?;
        let size = usize::from(le_u16(bytes, at + 2).ok_or(ParseError::BadLength)?);
        if size < DMAR_HEAD_SIZE || at.checked_add(size).is_none_or(|end| end > len) {
            return Err(ParseError::BadEntry);
        }
        if kind == DMAR_DRHD {
            if size < DMAR_DRHD_SIZE || dmar.nunits == MAX_DMAR_UNITS {
                return Err(if size < DMAR_DRHD_SIZE { ParseError::BadEntry } else { ParseError::TooManyEntries });
            }
            dmar.units[dmar.nunits] = DmarUnit {
                includes_all: bytes[at + 4] & DMAR_INCLUDE_PCI_ALL != 0,
                segment: le_u16(bytes, at + 6).ok_or(ParseError::BadEntry)?,
                base: le_u64(bytes, at + 8).ok_or(ParseError::BadEntry)?,
            };
            dmar.nunits += 1;
        }
        at += size;
    }
    Ok(dmar)
}

/// Parse a fully-validated MADT (header included): the local-intc
/// address, the first IOAPIC entry, and every IntSrcOverride.  An entry
/// whose length undercuts its type's fixed body or overruns the table is
/// BadEntry — never a panic, never a partial Madt.
pub fn parse_madt(bytes: &[u8]) -> Result<Madt, ParseError> {
    const MADT_LAPIC_ADDR: usize = 36; // u32 local intc address
    const MADT_FLAGS: usize = 40; // u32 flags (PCAT_COMPAT lives here)
    // The header's fixed tail is lapic_addr + flags — the first entry
    // lands at 44 (the live q35 MADT's type-0 LAPIC entry sits exactly
    // there; an off-by-four read the first synthetic fixtures shared,
    // found against SeaBIOS's real table).
    const MADT_FIRST_ENTRY: usize = MADT_FLAGS + 4;
    const IOAPIC_ENTRY_LEN: usize = 12; // {ty, len, id, rsvd, u32 addr, u32 gsib}
    const INTSRC_ENTRY_LEN: usize = 10; // {ty, len, bus, src, u32 gsi, u16 flags}
    // Type-0 Processor Local APIC — {ty, len, uid, apic id,
    // u32 flags}; type-9 Processor Local x2APIC — {ty, len, u16 rsvd,
    // u32 x2apic id, u32 flags, u32 uid}.  Longer records are tolerated
    // (walked on their declared length — forward compatibility);
    // shorter ones are BadEntry, never a partial read.
    const LAPIC_ENTRY_LEN: usize = 8;
    const X2APIC_ENTRY_LEN: usize = 16;
    const EMPTY_CPU: MadtCpu = MadtCpu { apic_id: 0, acpi_id: 0, x2apic: false };
    let len = bytes.len();
    if len < MADT_FIRST_ENTRY {
        return Err(ParseError::BadLength);
    }
    let mut madt = Madt {
        local_intc: le_u32(bytes, MADT_LAPIC_ADDR).ok_or(ParseError::BadLength)? as u64,
        ioapic: None,
        intsrc: [IntSrcOverride { bus: 0, source: 0, gsi: 0, flags: 0 }; MAX_INTSRC_OVERRIDES],
        nintsrc: 0,
        cpus: [EMPTY_CPU; MAX_CPUS],
        ncpus: 0,
        dropped_cpus: 0,
    };
    let mut off = MADT_FIRST_ENTRY;
    while off < len {
        let ty = bytes.get(off).copied().ok_or(ParseError::BadEntry)?;
        let elen = bytes.get(off + 1).copied().ok_or(ParseError::BadEntry)? as usize;
        if elen < 2 || off.checked_add(elen).is_none_or(|end| end > len) {
            return Err(ParseError::BadEntry);
        }
        match ty {
            0 => {
                // Processor Local APIC: {uid@+2, apic id@+3,
                // u32 flags@+4}.  Recorded when enabled (bit 0) or
                // online-capable (bit 1); flags == 0 is a skipped
                // disabled CPU, never an error.
                if elen < LAPIC_ENTRY_LEN {
                    return Err(ParseError::BadEntry);
                }
                let flags = le_u32(bytes, off + 4).ok_or(ParseError::BadEntry)?;
                if flags & 0b11 != 0 {
                    record_cpu(&mut madt, MadtCpu {
                        apic_id: u32::from(bytes[off + 3]),
                        acpi_id: u32::from(bytes[off + 2]),
                        x2apic: false,
                    });
                }
            }
            1 => {
                if elen < IOAPIC_ENTRY_LEN {
                    return Err(ParseError::BadEntry);
                }
                let e = IoApicEntry {
                    id: bytes[off + 2],
                    addr: le_u32(bytes, off + 4).ok_or(ParseError::BadEntry)? as u64,
                    gsib: le_u32(bytes, off + 8).ok_or(ParseError::BadEntry)?,
                };
                if madt.ioapic.is_none() {
                    madt.ioapic = Some(e);
                }
            }
            2 => {
                if elen < INTSRC_ENTRY_LEN {
                    return Err(ParseError::BadEntry);
                }
                if madt.nintsrc == MAX_INTSRC_OVERRIDES {
                    return Err(ParseError::TooManyEntries);
                }
                madt.intsrc[madt.nintsrc] = IntSrcOverride {
                    bus: bytes[off + 2],
                    source: bytes[off + 3],
                    gsi: le_u32(bytes, off + 4).ok_or(ParseError::BadEntry)?,
                    flags: le_u16(bytes, off + 8).ok_or(ParseError::BadEntry)?,
                };
                madt.nintsrc += 1;
            }
            9 => {
                // Processor Local x2APIC: {u16 rsvd@+2, u32
                // x2apic id@+4, u32 flags@+8, u32 uid@+12}.  The full
                // 32-bit ID is kept — the x2APIC ICR destination is
                // 32 bits wide (unlike the type-0 byte).
                if elen < X2APIC_ENTRY_LEN {
                    return Err(ParseError::BadEntry);
                }
                let flags = le_u32(bytes, off + 8).ok_or(ParseError::BadEntry)?;
                if flags & 0b11 != 0 {
                    record_cpu(&mut madt, MadtCpu {
                        apic_id: le_u32(bytes, off + 4).ok_or(ParseError::BadEntry)?,
                        acpi_id: le_u32(bytes, off + 12).ok_or(ParseError::BadEntry)?,
                        x2apic: true,
                    });
                }
            }
            // Every other entry kind: walked past on its own declared
            // length — validated above, so this is forward
            // compatibility, not a silent skip.
            _ => {}
        }
        off += elen;
    }
    Ok(madt)
}

/// Record an enabled/online-capable processor, capped at
/// MAX_CPUS; an overflow is counted in `dropped_cpus` so the caller
/// prints the drop loudly (T-05-21: never a silent truncation).
fn record_cpu(madt: &mut Madt, cpu: MadtCpu) {
    if madt.ncpus < MAX_CPUS {
        madt.cpus[madt.ncpus] = cpu;
        madt.ncpus += 1;
    } else {
        madt.dropped_cpus = madt.dropped_cpus.saturating_add(1);
    }
}

/// Parse a fully-validated SRAT table (header included).  Memory-affinity
/// entries (type 1) and processor-affinity entries (type 0 LAPIC / type 2
/// x2APIC) are recorded when enabled; disabled entries are skipped.  Any
/// truncated, overrunning, short, or out-of-range entry fails the whole
/// table (`Err`), never a partial Srat — malformed firmware falls back to
/// domain 0.
pub fn parse_srat(bytes: &[u8]) -> Result<Srat, ParseError> {
    const SRAT_FIRST_ENTRY: usize = SDT_HEADER_SIZE + 4; // u32 reserved
    let len = bytes.len();
    if len < SRAT_FIRST_ENTRY {
        return Err(ParseError::BadLength);
    }
    let mut srat = Srat {
        mem: [SratMemRange::NONE; MAX_SRAT_MEM],
        nmem: 0,
        cpus: [SratCpu::NONE; MAX_CPUS],
        ncpus: 0,
    };
    let mut at = SRAT_FIRST_ENTRY;
    while at < len {
        let ty = bytes.get(at).copied().ok_or(ParseError::BadEntry)?;
        let elen = usize::from(bytes.get(at + 1).copied().ok_or(ParseError::BadEntry)?);
        if elen < 2 || at.checked_add(elen).is_none_or(|end| end > len) {
            return Err(ParseError::BadEntry);
        }
        match ty {
            0 => {
                // Processor Local APIC Affinity, 16 bytes: {type, len,
                // proximity_domain_lo@2, apic_id@3, flags@4, local_sapic_eid@8,
                // proximity_domain_hi[3]@9, clock_domain@12}.
                if elen < 16 {
                    return Err(ParseError::BadEntry);
                }
                let flags = le_u32(bytes, at + 4).ok_or(ParseError::BadEntry)?;
                if flags & 1 != 0 {
                    let domain = u32::from(bytes[at + 2])
                        | (u32::from(bytes[at + 9]) << 8)
                        | (u32::from(bytes[at + 10]) << 16)
                        | (u32::from(bytes[at + 11]) << 24);
                    if domain > u32::from(u16::MAX) {
                        return Err(ParseError::BadEntry);
                    }
                    if srat.ncpus == MAX_CPUS {
                        return Err(ParseError::TooManyEntries);
                    }
                    srat.cpus[srat.ncpus] = SratCpu {
                        apic_id: u32::from(bytes[at + 3]),
                        x2apic: false,
                        domain,
                    };
                    srat.ncpus += 1;
                }
            }
            1 => {
                // Memory Affinity, 40 bytes: {type, len, domain@2 u32,
                // reserved@6, base@8 u64, length@16 u64, reserved@24,
                // flags@28 u32, reserved@32 u64}.
                if elen < 40 {
                    return Err(ParseError::BadEntry);
                }
                let flags = le_u32(bytes, at + 28).ok_or(ParseError::BadEntry)?;
                if flags & 1 != 0 {
                    let domain = le_u32(bytes, at + 2).ok_or(ParseError::BadEntry)?;
                    if domain > u32::from(u16::MAX) {
                        return Err(ParseError::BadEntry);
                    }
                    let base = le_u64(bytes, at + 8).ok_or(ParseError::BadEntry)?;
                    let mlen = le_u64(bytes, at + 16).ok_or(ParseError::BadEntry)?;
                    if mlen == 0 || base.checked_add(mlen).is_none() {
                        return Err(ParseError::BadEntry);
                    }
                    if srat.nmem == MAX_SRAT_MEM {
                        return Err(ParseError::TooManyEntries);
                    }
                    srat.mem[srat.nmem] = SratMemRange { domain, base, len: mlen };
                    srat.nmem += 1;
                }
            }
            2 => {
                // Processor Local x2APIC Affinity, 24 bytes: {type, len,
                // reserved@2 u16, domain@4 u32, x2apic_id@8 u32,
                // flags@12 u32, clock_domain@16 u32, reserved@20 u32}.
                if elen < 24 {
                    return Err(ParseError::BadEntry);
                }
                let flags = le_u32(bytes, at + 12).ok_or(ParseError::BadEntry)?;
                if flags & 0b11 != 0 {
                    let domain = le_u32(bytes, at + 4).ok_or(ParseError::BadEntry)?;
                    if domain > u32::from(u16::MAX) {
                        return Err(ParseError::BadEntry);
                    }
                    if srat.ncpus == MAX_CPUS {
                        return Err(ParseError::TooManyEntries);
                    }
                    srat.cpus[srat.ncpus] = SratCpu {
                        apic_id: le_u32(bytes, at + 8).ok_or(ParseError::BadEntry)?,
                        x2apic: true,
                        domain,
                    };
                    srat.ncpus += 1;
                }
            }
            _ => {}
        }
        at += elen;
    }
    Ok(srat)
}

/// Parse a fully-validated SLIT table (header included): `num_localities`
/// at offset 36 and its row-major `n * n` distance matrix at offset 44.
/// Zero, oversized, or truncated matrices fail closed (`Err`).
pub fn parse_slit(bytes: &[u8]) -> Result<Slit, ParseError> {
    const SLIT_COUNT_OFF: usize = SDT_HEADER_SIZE;
    const SLIT_MATRIX_OFF: usize = SDT_HEADER_SIZE + 8;
    if bytes.len() < SLIT_MATRIX_OFF {
        return Err(ParseError::BadLength);
    }
    let count = le_u64(bytes, SLIT_COUNT_OFF).ok_or(ParseError::BadLength)?;
    let count = usize::try_from(count).map_err(|_| ParseError::BadLength)?;
    if count == 0 {
        return Err(ParseError::BadEntry);
    }
    if count > MAX_SLIT_LOCALITIES {
        return Err(ParseError::TooManyEntries);
    }
    let cells = count.checked_mul(count).ok_or(ParseError::BadLength)?;
    let end = SLIT_MATRIX_OFF.checked_add(cells).ok_or(ParseError::BadLength)?;
    if bytes.len() < end {
        return Err(ParseError::BadEntry);
    }
    let mut distances = [0u8; MAX_SLIT_LOCALITIES * MAX_SLIT_LOCALITIES];
    distances[..cells].copy_from_slice(&bytes[SLIT_MATRIX_OFF..end]);
    Ok(Slit { localities: count, distances })
}

/// The HPET base (best-effort): the GAS at table offset 40 must name
/// system memory, with the u64 address at offset 44; any malformation or
/// absence yields None — the loud-by-absence case the caller prints.
pub fn parse_hpet(bytes: &[u8]) -> Option<u64> {
    // 36 header + 4 block id + the 12-byte GAS covers the address at
    // offset 44..52; the trailing HPET-number/min-tick fields are not
    // needed for the base.
    const HPET_GAS_OFF: usize = 40;
    const HPET_ADDR_OFF: usize = 44;
    if bytes.len() < HPET_ADDR_OFF + 8 {
        return None;
    }
    // GAS address-space id 0 = system memory (anything else is not the
    // MMIO HPET this platform would use).
    if bytes[HPET_GAS_OFF] != 0 {
        return None;
    }
    le_u64(bytes, HPET_ADDR_OFF)
}

/// Read and fully validate a table at `pa`.  `want` names the expected
/// 4-byte signature; `None` accepts XSDT or RSDT (the root table — its
/// own signature selects the entry width, never the hint).  Returns:
/// `Ok(None)` — signature mismatch (not the wanted table; not an error),
/// `Ok(Some(len))` — validated, `buf[..len]` is the table,
/// `Err(e)` — a loud named gate failure.
fn fetch_table(
    mem: &impl PhysMem,
    pa: u64,
    want: Option<&[u8; 4]>,
    buf: &mut [u8; TABLE_CAP],
) -> Result<Option<usize>, ParseError> {
    let mut hdr = [0u8; SDT_HEADER_SIZE];
    if !mem.read_phys(pa, &mut hdr) {
        return Err(ParseError::BufferTooSmall);
    }
    let sig: [u8; 4] = hdr[..4].try_into().unwrap();
    let matches = match want {
        Some(w) => sig == *w,
        None => sig == *b"XSDT" || sig == *b"RSDT",
    };
    if !matches {
        return Ok(None);
    }
    let len = le_u32(&hdr, 4).ok_or(ParseError::BadLength)? as usize;
    if !(SDT_HEADER_SIZE..=TABLE_CAP).contains(&len) {
        return Err(ParseError::BadLength);
    }
    if !mem.read_phys(pa, &mut buf[..len]) {
        return Err(ParseError::BufferTooSmall);
    }
    // The sdtchecksum gate: no pointer inside the table is read before
    // the whole-table sum passes (T-13-07).
    if !checksum_zero(&buf[..len]) {
        return Err(ParseError::BadChecksum);
    }
    Ok(Some(len))
}

/// Walk the root table's entries, parsing MCFG/MADT/HPET when their
/// signatures appear.  Each sub-table is fully gated before parsing; a
/// failure is recorded and the walk continues (no partial facts).
fn walk_root_table(mem: &impl PhysMem, root: AcpiRoot, via: &'static str, acpi: &mut Acpi) {
    let mut root_buf = [0u8; TABLE_CAP];
    let mut tbl = [0u8; TABLE_CAP];
    let len = match fetch_table(mem, root.table, None, &mut root_buf) {
        Ok(Some(len)) => len,
        // The signature check inside fetch_table passed for the root
        // kinds only; Ok(None) is unreachable here — treat it as a bad
        // signature anyway so the arm is total.
        Ok(None) | Err(ParseError::BadSignature) => {
            acpi.push_error("root table", ParseError::BadSignature);
            return;
        }
        Err(e) => {
            acpi.push_error("root table", e);
            return;
        }
    };
    let xsdt = root_buf[..4] == *b"XSDT";
    let (stride, nentries) = if xsdt {
        (8usize, (len - SDT_HEADER_SIZE) / 8)
    } else {
        (4usize, (len - SDT_HEADER_SIZE) / 4)
    };
    acpi.root = Some(RootInfo { table: root.table, xsdt, nentries, via });
    for i in 0..nentries {
        let off = SDT_HEADER_SIZE + i * stride;
        let pa = if xsdt {
            le_u64(&root_buf[..len], off).unwrap_or(0)
        } else {
            u64::from(le_u32(&root_buf[..len], off).unwrap_or(0))
        };
        let mut sig = [0u8; 4];
        if !mem.read_phys(pa, &mut sig) {
            acpi.push_error("root entry", ParseError::BufferTooSmall);
            continue;
        }
        if sig == *b"MCFG" {
            match fetch_table(mem, pa, Some(b"MCFG"), &mut tbl) {
                Ok(Some(tlen)) => match parse_mcfg(&tbl[..tlen]) {
                    Ok(entry) => acpi.mcfg = Some(entry),
                    Err(e) => acpi.push_error("mcfg table", e),
                },
                Ok(None) => {}
                Err(e) => acpi.push_error("mcfg table", e),
            }
        } else if sig == *b"APIC" {
            match fetch_table(mem, pa, Some(b"APIC"), &mut tbl) {
                Ok(Some(tlen)) => match parse_madt(&tbl[..tlen]) {
                    Ok(madt) => acpi.madt = Some(madt),
                    Err(e) => acpi.push_error("madt table", e),
                },
                Ok(None) => {}
                Err(e) => acpi.push_error("madt table", e),
            }
        } else if sig == *b"SRAT" {
            match fetch_table(mem, pa, Some(b"SRAT"), &mut tbl) {
                Ok(Some(tlen)) => match parse_srat(&tbl[..tlen]) {
                    Ok(srat) => acpi.srat = Some(srat),
                    Err(e) => acpi.push_error("srat table", e),
                },
                Ok(None) => {}
                Err(e) => acpi.push_error("srat table", e),
            }
        } else if sig == *b"SLIT" {
            match fetch_table(mem, pa, Some(b"SLIT"), &mut tbl) {
                Ok(Some(tlen)) => match parse_slit(&tbl[..tlen]) {
                    Ok(slit) => acpi.slit = Some(slit),
                    Err(e) => acpi.push_error("slit table", e),
                },
                Ok(None) => {}
                Err(e) => acpi.push_error("slit table", e),
            }
        } else if sig == *b"HPET" {
            // Best-effort: gate failures here are plain absences, not
            // walk errors (the timer calibrates without the HPET).
            if let Ok(Some(tlen)) = fetch_table(mem, pa, Some(b"HPET"), &mut tbl) {
                acpi.hpet = parse_hpet(&tbl[..tlen]);
            }
        } else if sig == *b"DMAR" {
            // The reported IOMMU: a failure is a named error (the boot
            // says the table is there and unreadable), never a panic.
            match fetch_table(mem, pa, Some(b"DMAR"), &mut tbl) {
                Ok(Some(tlen)) => match parse_dmar(&tbl[..tlen]) {
                    Ok(dmar) => acpi.dmar = Some(dmar),
                    Err(e) => acpi.push_error("dmar table", e),
                },
                Ok(None) => {}
                Err(e) => acpi.push_error("dmar table", e),
            }
        } else if sig == *b"IVRS" {
            acpi.ivrs = true;
        }
    }
}

/// Scan one 16-byte-stepped region for a checksum-valid RSDP (the
/// rsdscan half of devacpi.c's rsdsearch).
fn rsdp_scan_region(mem: &impl PhysMem, base: u64, len: u64) -> Option<AcpiRoot> {
    let mut cand = [0u8; 36];
    let mut sig = [0u8; 8];
    let mut off = 0u64;
    while off < len {
        let pa = base + off;
        if mem.read_phys(pa, &mut sig)
            && sig == *RSDP_SIG
            && mem.read_phys(pa, &mut cand)
            && let Ok(root) = rsdp_root(&cand)
        {
            return Some(root);
        }
        off += 16;
    }
    None
}

/// The EBDA/ROM RSDP scan (devacpi.c rsdsearch): the BDA 0x40:0x0E word
/// names the EBDA segment — its first KiB first — then the BIOS ROM
/// window 0xE0000-0xFFFFF.
fn scan_for_rsdp(mem: &impl PhysMem) -> Option<AcpiRoot> {
    let mut bda = [0u8; 2];
    if mem.read_phys(0x40E, &mut bda) {
        let ebda = (u16::from_le_bytes(bda) as u64) << 4;
        if ebda != 0
            && let Some(root) = rsdp_scan_region(mem, ebda, 1024)
        {
            return Some(root);
        }
    }
    rsdp_scan_region(mem, 0xE_0000, 0x2_0000)
}

/// The full walk: resolve the root table (mb2 hint first, EBDA/ROM scan
/// as fallback), gate it, then find MCFG/MADT/HPET by signature over the
/// entry pointers — each fully gated before parsing.  Returns the facts
/// with every failure recorded as a named error for the caller to print.
pub fn discover(mem: &impl PhysMem, mb2_root: Option<AcpiRoot>) -> Acpi {
    let mut acpi = Acpi::empty();
    // Loader-mediated root first (D-03's theme): the mb2 ACPI tags
    // embedded the RSDP and 13-02's parser signature-validated it and
    // extracted this address; the TABLE it names is fully gated below.
    match mb2_root {
        Some(root) if root.table != 0 => {
            walk_root_table(mem, root, "mb2 acpi tag", &mut acpi)
        }
        Some(_) => acpi.push_error("rsdp", ParseError::BadLength), // zero table address
        None => {}
    }
    if acpi.root.is_none() {
        // The fallback arm: the EBDA/ROM scan (cross-check when the
        // loader's hint proved unusable).
        match scan_for_rsdp(mem) {
            Some(root) => walk_root_table(mem, root, "ebda/rom scan", &mut acpi),
            None if mb2_root.is_none() => acpi.push_error("rsdp", ParseError::NotFound),
            None => {}
        }
    }
    acpi
}

/// The kernel's PhysMem: l.S's bootidentitypt3 identity-maps the first
/// 4 GiB PA==VA, and every table this walk touches (EBDA, the RSDP/XSDT
/// in the ACPI-reclaimable low window, and later the MCFG-named ECAM
/// base) lives inside it.  Host tests supply their own image; this impl
/// compiles everywhere (read_volatile is core) but only the kernel ever
/// constructs it.
pub struct IdentityMem;

impl PhysMem for IdentityMem {
    fn read_phys(&self, pa: u64, buf: &mut [u8]) -> bool {
        let Some(end) = pa.checked_add(buf.len() as u64) else {
            return false;
        };
        if end > 0x1_0000_0000 {
            return false;
        }
        for (k, b) in buf.iter_mut().enumerate() {
            // SAFETY: pa+k is inside the identity-mapped first 4 GiB
            // (the bound checked above); the volatile byte read keeps
            // firmware RAM reads unfused and unelided — the mb2-stash
            // discipline (tables may live in memory other firmware
            // could touch; volatile is the conservative floor).
            *b = unsafe { core::ptr::read_volatile((pa + k as u64) as usize as *const u8) };
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ------------------------------------------------------------------
    // Host fixtures: a synthetic physical-memory image plus builders for
    // every table, checksums patched to spec (ACPI on x86 is
    // little-endian).  The checksum offsets live here with the builders
    // that patch them: the SDT header's at offset 9, the RSDP's own
    // first checksum right after its 8-byte signature at offset 8.
    // ------------------------------------------------------------------
    const SDT_CSUM_OFF: usize = 9;
    const RSDP_CSUM_OFF: usize = 8;

    struct Image {
        mem: Vec<u8>,
    }

    impl Image {
        fn new(size: usize) -> Image {
            Image { mem: vec![0; size] }
        }

        fn put(&mut self, pa: u64, bytes: &[u8]) {
            let p = pa as usize;
            self.mem[p..p + bytes.len()].copy_from_slice(bytes);
        }
    }

    impl PhysMem for Image {
        fn read_phys(&self, pa: u64, buf: &mut [u8]) -> bool {
            let start = pa as usize;
            match start.checked_add(buf.len()) {
                Some(end) if end <= self.mem.len() => {
                    buf.copy_from_slice(&self.mem[start..end]);
                    true
                }
                _ => false,
            }
        }
    }

    /// Patch an SDT header's checksum (offset 9) so the whole table sums
    /// to zero.
    fn sdt_csum(t: &mut [u8]) {
        let sum = t
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != SDT_CSUM_OFF)
            .fold(0u8, |a, (_, b)| a.wrapping_add(*b));
        t[SDT_CSUM_OFF] = 0u8.wrapping_sub(sum);
    }

    /// One ACPI table: a 36-byte header (sig, length, patched checksum)
    /// plus the body.
    fn sdt(sig: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut t = Vec::with_capacity(SDT_HEADER_SIZE + body.len());
        t.extend_from_slice(sig);
        t.extend_from_slice(&((SDT_HEADER_SIZE + body.len()) as u32).to_le_bytes());
        t.push(0); // checksum — patched below
        t.push(1); // revision
        t.extend_from_slice(b"R9R9R9"); // OEMID
        t.extend_from_slice(b"R9TBLID1"); // OEM table id
        t.extend_from_slice(&42u32.to_le_bytes()); // OEM revision
        t.extend_from_slice(b"R9CR"); // creator id
        t.extend_from_slice(&1u32.to_le_bytes()); // creator revision
        assert_eq!(t.len(), SDT_HEADER_SIZE);
        t.extend_from_slice(body);
        sdt_csum(&mut t);
        t
    }

    /// A revision-2 RSDP (36 bytes, 36-byte checksum patched, XSDT PA at
    /// offset 24).
    fn rsdp_v2(xsdt_pa: u64) -> Vec<u8> {
        let mut r = Vec::new();
        r.extend_from_slice(b"RSD PTR ");
        r.push(0); // checksum — patched below
        r.extend_from_slice(b"BOCHS "); // OEMID
        r.push(2); // revision
        r.extend_from_slice(&0u32.to_le_bytes()); // rsdt address (unused)
        r.extend_from_slice(&36u32.to_le_bytes()); // length
        r.extend_from_slice(&xsdt_pa.to_le_bytes());
        r.push(0); // extended checksum
        r.extend_from_slice(&[0u8; 3]); // reserved
        assert_eq!(r.len(), 36);
        let sum = r
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != RSDP_CSUM_OFF)
            .fold(0u8, |a, (_, b)| a.wrapping_add(*b));
        r[RSDP_CSUM_OFF] = 0u8.wrapping_sub(sum);
        r
    }

    /// A revision-0 RSDP (20 bytes, 20-byte checksum patched, RSDT PA at
    /// offset 16).
    fn rsdp_v1(rsdt_pa: u32) -> Vec<u8> {
        let mut r = Vec::new();
        r.extend_from_slice(b"RSD PTR ");
        r.push(0);
        r.extend_from_slice(b"BOCHS ");
        r.push(0); // revision
        r.extend_from_slice(&rsdt_pa.to_le_bytes());
        assert_eq!(r.len(), 20);
        let sum = r
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != RSDP_CSUM_OFF)
            .fold(0u8, |a, (_, b)| a.wrapping_add(*b));
        r[RSDP_CSUM_OFF] = 0u8.wrapping_sub(sum);
        r
    }

    fn xsdt_table(entries: &[u64]) -> Vec<u8> {
        let mut body = Vec::new();
        for e in entries {
            body.extend_from_slice(&e.to_le_bytes());
        }
        sdt(b"XSDT", &body)
    }

    fn rsdt_table(entries: &[u32]) -> Vec<u8> {
        let mut body = Vec::new();
        for e in entries {
            body.extend_from_slice(&e.to_le_bytes());
        }
        sdt(b"RSDT", &body)
    }

    /// A DMAR table: the width, no flags, the reserved bytes, then each
    /// unit as a DRHD structure (type 0) — and, between them, an RMRR
    /// structure (type 1) to step over.
    fn dmar_table(width: u8, units: &[(bool, u16, u64)]) -> Vec<u8> {
        let mut body = Vec::new();
        body.push(width);
        body.push(0);
        body.extend_from_slice(&[0u8; 10]);
        for (i, &(all, segment, base)) in units.iter().enumerate() {
            if i == 1 {
                body.extend_from_slice(&1u16.to_le_bytes()); // RMRR
                body.extend_from_slice(&24u16.to_le_bytes());
                body.extend_from_slice(&[0u8; 20]);
            }
            body.extend_from_slice(&0u16.to_le_bytes()); // DRHD
            body.extend_from_slice(&16u16.to_le_bytes());
            body.push(u8::from(all));
            body.push(0);
            body.extend_from_slice(&segment.to_le_bytes());
            body.extend_from_slice(&base.to_le_bytes());
        }
        sdt(b"DMAR", &body)
    }

    /// The golden DMAR parses its width and its units —INCLUDE_PCI_ALL
    /// and all — with the reserved-memory range between them stepped
    /// over; a missing table is no units and no IVRS.
    #[test]
    fn golden_dmar_parses_the_units_and_the_walk_finds_it() {
        let units = [(true, 0u16, 0xFED9_0000u64), (false, 1, 0x1_8000_0000)];
        let dmar = parse_dmar(&dmar_table(39, &units)).expect("the golden DMAR parses");
        assert_eq!(dmar.host_address_width, 39);
        assert_eq!(dmar.nunits, 2);
        assert_eq!(dmar.units[0], DmarUnit { includes_all: true, segment: 0, base: 0xFED9_0000 });
        assert_eq!(dmar.units[1], DmarUnit { includes_all: false, segment: 1, base: 0x1_8000_0000 });

        // Through the walk, by signature.
        let mut img = Image::new(0x100_1000);
        img.put(MCFG_PA, &dmar_table(48, &units[..1]));
        img.put(XSDT_PA, &xsdt_table(&[MCFG_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));
        let acpi = discover(&img, Some(AcpiRoot { table: XSDT_PA, xsdt: true }));
        assert_eq!(acpi.dmar.expect("the walk found the DMAR").nunits, 1);
        assert!(!acpi.ivrs);
        assert_eq!(acpi.nerrors, 0, "no MCFG or MADT is an absence, not an error here");

        let mut img = Image::new(0x100_1000);
        img.put(MCFG_PA, &sdt(b"IVRS", &[0u8; 8]));
        img.put(XSDT_PA, &xsdt_table(&[MCFG_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));
        let acpi = discover(&img, Some(AcpiRoot { table: XSDT_PA, xsdt: true }));
        assert!(acpi.dmar.is_none());
        assert!(acpi.ivrs, "an AMD IVRS table is noted, not parsed");

        let mut img = Image::new(0x100_1000);
        img.put(XSDT_PA, &xsdt_table(&[]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));
        let acpi = discover(&img, Some(AcpiRoot { table: XSDT_PA, xsdt: true }));
        assert!(acpi.dmar.is_none() && !acpi.ivrs);
    }

    /// A structure that undercuts its head, a DRHD shorter than its
    /// body, a length running past the table, a table with no room for
    /// the width, and more units than the facts carry: each is a loud
    /// named error — and the walk records it, never panicking.
    #[test]
    fn bad_dmar_structures_are_loud_and_never_panic() {
        assert_eq!(parse_dmar(&sdt(b"DMAR", &[0u8; 4])), Err(ParseError::BadLength));
        assert_eq!(parse_dmar(&dmar_table(39, &[(true, 0, 0xFED9_0000); MAX_DMAR_UNITS + 1])), Err(ParseError::TooManyEntries));
        let mut run = Image::new(0x100_1000);

        // A DRHD whose length is 3: under the head.
        let mut body = vec![39u8, 0];
        body.extend_from_slice(&[0u8; 10]);
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&3u16.to_le_bytes());
        body.extend_from_slice(&[0u8; 13]);
        assert_eq!(parse_dmar(&sdt(b"DMAR", &body)), Err(ParseError::BadEntry));
        // Through the walk: a named error.
        run.put(MCFG_PA, &sdt(b"DMAR", &body));
        run.put(XSDT_PA, &xsdt_table(&[MCFG_PA]));
        run.put(0xE_0000, &rsdp_v2(XSDT_PA));
        let acpi = discover(&run, Some(AcpiRoot { table: XSDT_PA, xsdt: true }));
        assert!(acpi.dmar.is_none());
        assert_eq!(acpi.errors[..acpi.nerrors], [("dmar table", ParseError::BadEntry)]);

        // A DRHD of 8 bytes: under its body's.
        let mut body = vec![39u8, 0];
        body.extend_from_slice(&[0u8; 10]);
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&8u16.to_le_bytes());
        body.extend_from_slice(&[0u8; 4]);
        assert_eq!(parse_dmar(&sdt(b"DMAR", &body)), Err(ParseError::BadEntry));

        // A length past the table's end.
        let mut body = vec![39u8, 0];
        body.extend_from_slice(&[0u8; 10]);
        body.extend_from_slice(&4u16.to_le_bytes());
        body.extend_from_slice(&64u16.to_le_bytes());
        body.extend_from_slice(&[0u8; 8]);
        assert_eq!(parse_dmar(&sdt(b"DMAR", &body)), Err(ParseError::BadEntry));
    }

    fn mcfg_table(entry: &McfgEntry) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&0u64.to_le_bytes()); // reserved
        body.extend_from_slice(&entry.base.to_le_bytes());
        body.extend_from_slice(&entry.seg.to_le_bytes());
        body.push(entry.start_bus);
        body.push(entry.end_bus);
        body.extend_from_slice(&0u32.to_le_bytes()); // reserved
        sdt(b"MCFG", &body)
    }

    fn ioapic_entry(id: u8, addr: u64, gsib: u32) -> Vec<u8> {
        let mut e = vec![1u8, 12, id, 0];
        e.extend_from_slice(&(addr as u32).to_le_bytes());
        e.extend_from_slice(&gsib.to_le_bytes());
        e
    }

    fn intsrc_entry(bus: u8, source: u8, gsi: u32, flags: u16) -> Vec<u8> {
        let mut e = vec![2u8, 10, bus, source];
        e.extend_from_slice(&gsi.to_le_bytes());
        e.extend_from_slice(&flags.to_le_bytes());
        e
    }

    /// A type-0 LAPIC entry — {type, len, uid, apic id, u32 flags},
    /// exactly the declared 8 bytes — walked past untouched.
    fn lapic_entry() -> Vec<u8> {
        let mut e = vec![0u8, 8, 0, 2];
        e.extend_from_slice(&1u32.to_le_bytes());
        e
    }

    /// A type-0 LAPIC entry with explicit fields — {type 0,
    /// len 8, uid, apic id, u32 flags}.
    fn lapic_entry_with(uid: u8, apic_id: u8, flags: u32) -> Vec<u8> {
        let mut e = vec![0u8, 8, uid, apic_id];
        e.extend_from_slice(&flags.to_le_bytes());
        e
    }

    /// A type-9 Processor Local x2APIC entry — {type 9, len,
    /// u16 rsvd, u32 x2apic id, u32 flags, u32 uid}, exactly the
    /// declared 16 bytes.
    fn x2apic_entry_with(x2apic_id: u32, uid: u32, flags: u32) -> Vec<u8> {
        let mut e = vec![9u8, 16, 0, 0];
        e.extend_from_slice(&x2apic_id.to_le_bytes());
        e.extend_from_slice(&flags.to_le_bytes());
        e.extend_from_slice(&uid.to_le_bytes());
        e
    }

    fn madt_table(local_intc: u32, entries: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&local_intc.to_le_bytes());
        // The flags dword (PCAT_COMPAT) sits between the address and the
        // entries — the live q35 MADT carries 1 here.
        body.extend_from_slice(&1u32.to_le_bytes());
        body.extend_from_slice(entries);
        sdt(b"APIC", &body)
    }

    fn hpet_table(base: u64) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&0u32.to_le_bytes()); // block id (table offset 36)
        // GAS at table offset 40: space 0 (system memory), width, bit
        // offset, access size (4 bytes), then the u64 address at table
        // offset 44 — the GAS is 12 bytes total.
        body.extend_from_slice(&[0u8, 64, 0, 0]);
        body.extend_from_slice(&base.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes()); // HPET number
        body.extend_from_slice(&0u32.to_le_bytes()); // min tick
        body.extend_from_slice(&0u32.to_le_bytes()); // page protection
        sdt(b"HPET", &body)
    }

    const XSDT_PA: u64 = 0x100_0000;
    const MCFG_PA: u64 = 0x100_0100;
    const MADT_PA: u64 = 0x100_0200;
    const HPET_PA: u64 = 0x100_0300;

    /// The golden MCFG entry every positive test expects: q35's default
    /// 256 MiB window over the whole bus range.
    const GOLDEN_MCFG: McfgEntry =
        McfgEntry { base: 0xb000_0000, seg: 0, start_bus: 0, end_bus: 255 };

    // Test 1: the golden MCFG chain — a synthetic rev-2 RSDP (correct
    // 36-byte checksum, XSDT PA at offset 24) -> XSDT (valid header, one
    // entry) -> MCFG (header checksummed, one entry) parses to exactly
    // that (base, bus range), via all three discovery arms: the EBDA/ROM
    // scan, the loader-mediated mb2 hint (the live channel's shape), and
    // a rev-1 RSDP over an RSDT's u32 entries.
    #[test]
    fn golden_mcfg_chain_parses_base_and_bus_range() {
        let mut img = Image::new(0x100_1000);
        img.put(MCFG_PA, &mcfg_table(&GOLDEN_MCFG));
        img.put(XSDT_PA, &xsdt_table(&[MCFG_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));

        // (a) the scan arm: no hint, RSDP in the ROM region.
        let acpi = discover(&img, None);
        assert_eq!(acpi.mcfg, Some(GOLDEN_MCFG), "scan arm must parse the golden MCFG");
        assert_eq!(acpi.nerrors, 0);
        let root = acpi.root.expect("root provenance present");
        assert_eq!(root.table, XSDT_PA);
        assert!(root.xsdt);
        assert_eq!(root.nentries, 1);
        assert_eq!(root.via, "ebda/rom scan");

        // (b) the mb2-hint arm (the live q35 channel's shape: tag 14
        // names the RSDT, here the XSDT equivalent).
        let acpi = discover(&img, Some(AcpiRoot { table: XSDT_PA, xsdt: true }));
        assert_eq!(acpi.mcfg, Some(GOLDEN_MCFG), "mb2 hint arm must parse the golden MCFG");
        assert_eq!(acpi.root.expect("root").via, "mb2 acpi tag");
        assert_eq!(acpi.nerrors, 0);

        // (c) rev-1 RSDP over an RSDT (u32 entries).
        let mut img = Image::new(0x100_1000);
        img.put(MCFG_PA, &mcfg_table(&GOLDEN_MCFG));
        img.put(XSDT_PA, &rsdt_table(&[MCFG_PA as u32]));
        img.put(0xE_0000, &rsdp_v1(XSDT_PA as u32));
        let acpi = discover(&img, None);
        assert_eq!(acpi.mcfg, Some(GOLDEN_MCFG), "rev-1/rsdt arm must parse");
        let root = acpi.root.expect("root");
        assert!(!root.xsdt, "the table's own signature decides the entry width");
        assert_eq!(acpi.nerrors, 0);
    }

    // Test 2: the golden MADT — one IOAPIC entry (type 1) and two
    // IntSrcOverride entries (type 2) parse to the IOAPIC base+gsib and
    // both overrides preserved in table order, with the type-0 LAPIC
    // entry walked past untouched.
    #[test]
    fn golden_madt_parses_ioapic_and_overrides() {
        let mut entries = Vec::new();
        entries.extend_from_slice(&lapic_entry());
        entries.extend_from_slice(&ioapic_entry(8, 0xFEC0_0000, 0));
        entries.extend_from_slice(&intsrc_entry(0, 0, 2, 0));
        entries.extend_from_slice(&intsrc_entry(0, 5, 5, 0xf));
        let mut img = Image::new(0x100_1000);
        img.put(MADT_PA, &madt_table(0xFEE0_0000, &entries));
        img.put(XSDT_PA, &xsdt_table(&[MADT_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));

        let acpi = discover(&img, None);
        assert_eq!(acpi.nerrors, 0);
        let madt = acpi.madt.expect("golden MADT must parse");
        assert_eq!(madt.local_intc, 0xFEE0_0000);
        assert_eq!(madt.ioapic, Some(IoApicEntry { id: 8, addr: 0xFEC0_0000, gsib: 0 }));
        assert_eq!(madt.nintsrc, 2);
        assert_eq!(madt.intsrc[0], IntSrcOverride { bus: 0, source: 0, gsi: 2, flags: 0 });
        assert_eq!(madt.intsrc[1], IntSrcOverride { bus: 0, source: 5, gsi: 5, flags: 0xf });
    }

    // Test 3: a bad checksum is a loud named error — the MCFG's checksum
    // byte does not sum the table to zero, so no pointer is derived from
    // it and no partial entry exists; the (valid) root walk itself is
    // unaffected.
    #[test]
    fn bad_table_checksum_is_a_loud_named_error() {
        let mut img = Image::new(0x100_1000);
        let mut mcfg = mcfg_table(&GOLDEN_MCFG);
        mcfg[SDT_CSUM_OFF] ^= 1; // break the whole-table sum
        img.put(MCFG_PA, &mcfg);
        img.put(XSDT_PA, &xsdt_table(&[MCFG_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));

        let acpi = discover(&img, None);
        assert_eq!(acpi.mcfg, None, "no pointer derived from an unchecksummed table");
        assert!(acpi.root.is_some(), "the valid root walk is unaffected");
        assert!(
            acpi.errors[..acpi.nerrors].contains(&("mcfg table", ParseError::BadChecksum)),
            "the failure is a loud named error, got {:?}",
            &acpi.errors[..acpi.nerrors]
        );
    }

    // Test 4: bad signature/length — (a) a root table whose signature is
    // neither XSDT nor RSDT; (b) an MCFG whose length field overruns the
    // memory behind it.  Both are loud named errors with no facts.
    #[test]
    fn bad_signature_and_overrunning_length_are_loud() {
        // (a) wrong root signature.
        let mut img = Image::new(0x100_1000);
        img.put(MCFG_PA, &mcfg_table(&GOLDEN_MCFG));
        img.put(XSDT_PA, &xsdt_table(&[MCFG_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));
        img.mem[XSDT_PA as usize + 2] = b'X'; // "XSXT"

        let acpi = discover(&img, Some(AcpiRoot { table: XSDT_PA, xsdt: true }));
        assert_eq!(acpi.root, None);
        assert_eq!(acpi.mcfg, None);
        assert!(
            acpi.errors[..acpi.nerrors].contains(&("root table", ParseError::BadSignature)),
            "root signature failure is loud, got {:?}",
            &acpi.errors[..acpi.nerrors]
        );

        // (b) an MCFG length that overruns the buffer behind it: the
        // header claims 0x200 bytes but the image ends 0x80 into the
        // table — the full read is refused loudly, no partial parse.
        let mut img = Image::new(MCFG_PA as usize + 0x80);
        let mut mcfg = mcfg_table(&GOLDEN_MCFG);
        mcfg[4..8].copy_from_slice(&0x200u32.to_le_bytes());
        sdt_csum(&mut mcfg); // keep the sum honest; the LENGTH is the defect
        img.put(MCFG_PA, &mcfg);
        img.put(XSDT_PA, &xsdt_table(&[MCFG_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));

        let acpi = discover(&img, None);
        assert_eq!(acpi.mcfg, None);
        assert!(
            acpi.errors[..acpi.nerrors].contains(&("mcfg table", ParseError::BufferTooSmall)),
            "overrunning length is loud, got {:?}",
            &acpi.errors[..acpi.nerrors]
        );
    }

    // Test 5: truncation — a MADT entry cut mid-structure (its declared
    // length overruns the table) is a loud named error; never a panic,
    // never a partial Madt.
    #[test]
    fn truncated_madt_entry_is_loud_and_never_panics() {
        let mut entries = Vec::new();
        entries.extend_from_slice(&ioapic_entry(8, 0xFEC0_0000, 0));
        // An IntSrcOverride whose declared length (10) runs past the
        // table's end: only its first 4 bytes are inside.
        entries.extend_from_slice(&[2u8, 10, 0, 9]);
        let mut img = Image::new(0x100_1000);
        img.put(MADT_PA, &madt_table(0xFEE0_0000, &entries));
        img.put(XSDT_PA, &xsdt_table(&[MADT_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));

        let acpi = discover(&img, None);
        assert_eq!(acpi.madt, None, "no partial MADT");
        assert!(
            acpi.errors[..acpi.nerrors].contains(&("madt table", ParseError::BadEntry)),
            "truncated entry is loud, got {:?}",
            &acpi.errors[..acpi.nerrors]
        );

        // The HPET best-effort arm rides the same walk: a present HPET
        // parses, and its absence (as below) is simply None.
        let mut img = Image::new(0x100_1000);
        img.put(HPET_PA, &hpet_table(0xFED0_0000));
        img.put(XSDT_PA, &xsdt_table(&[HPET_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));
        let acpi = discover(&img, None);
        assert_eq!(acpi.hpet, Some(0xFED0_0000));
        assert_eq!(acpi.nerrors, 0);
    }

    // Test 6: the MADT records enabled type-0 LAPIC processors
    // with their exact APIC IDs and skips a disabled (flags == 0) entry —
    // two enabled plus one disabled yields exactly two records, and the
    // IOAPIC walk beside them is unaffected.
    #[test]
    fn madt_records_enabled_lapic_cpus_and_skips_disabled() {
        let mut entries = Vec::new();
        entries.extend_from_slice(&lapic_entry_with(0, 0, 1)); // BSP, enabled
        entries.extend_from_slice(&lapic_entry_with(1, 1, 1)); // CPU 1, enabled
        entries.extend_from_slice(&lapic_entry_with(2, 2, 0)); // disabled — skipped
        entries.extend_from_slice(&ioapic_entry(8, 0xFEC0_0000, 0));
        let mut img = Image::new(0x100_1000);
        img.put(MADT_PA, &madt_table(0xFEE0_0000, &entries));
        img.put(XSDT_PA, &xsdt_table(&[MADT_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));

        let acpi = discover(&img, None);
        assert_eq!(acpi.nerrors, 0);
        let madt = acpi.madt.expect("MADT parses");
        assert_eq!(madt.ncpus, 2, "exactly the two enabled CPUs are recorded");
        assert_eq!(
            madt.cpus[0],
            MadtCpu { apic_id: 0, acpi_id: 0, x2apic: false },
            "table order preserved"
        );
        assert_eq!(madt.cpus[1], MadtCpu { apic_id: 1, acpi_id: 1, x2apic: false });
        assert_eq!(madt.dropped_cpus, 0);
        assert_eq!(madt.ioapic, Some(IoApicEntry { id: 8, addr: 0xFEC0_0000, gsib: 0 }));
    }

    // Test 7: an online-capable CPU (flags bit 1, the ACPI
    // "may be enabled later" mark) is recorded even with bit 0 clear —
    // the enabled-or-online-capable rule.
    #[test]
    fn madt_records_online_capable_cpus() {
        let mut entries = Vec::new();
        entries.extend_from_slice(&lapic_entry_with(0, 0, 1)); // enabled
        entries.extend_from_slice(&lapic_entry_with(3, 3, 2)); // online-capable only
        let mut img = Image::new(0x100_1000);
        img.put(MADT_PA, &madt_table(0xFEE0_0000, &entries));
        img.put(XSDT_PA, &xsdt_table(&[MADT_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));

        let madt = discover(&img, None).madt.expect("MADT parses");
        assert_eq!(madt.ncpus, 2, "online-capable counts as a bring-up candidate");
        assert_eq!(madt.cpus[1].apic_id, 3);
    }

    // Test 8: type-9 x2APIC entries (elen >= 16) yield the full
    // 32-bit x2APIC ID; an undersized or truncated record is a loud
    // BadEntry — never a panic, never a partial Madt.
    #[test]
    fn madt_x2apic_entries_extract_32bit_ids_and_reject_malformed() {
        // (a) the golden shape: two enabled type-9 entries with IDs no
        // 8-bit space could carry.
        let mut entries = Vec::new();
        entries.extend_from_slice(&x2apic_entry_with(0x0000_0100, 0, 1));
        entries.extend_from_slice(&x2apic_entry_with(0xFFFF_FF01, 1, 1));
        let mut img = Image::new(0x100_1000);
        img.put(MADT_PA, &madt_table(0xFEE0_0000, &entries));
        img.put(XSDT_PA, &xsdt_table(&[MADT_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));

        let acpi = discover(&img, None);
        assert_eq!(acpi.nerrors, 0);
        let madt = acpi.madt.expect("type-9 MADT parses");
        assert_eq!(madt.ncpus, 2);
        assert_eq!(
            madt.cpus[0],
            MadtCpu { apic_id: 0x0000_0100, acpi_id: 0, x2apic: true },
            "the full 32-bit x2APIC ID is extracted"
        );
        assert_eq!(madt.cpus[1], MadtCpu { apic_id: 0xFFFF_FF01, acpi_id: 1, x2apic: true });

        // (b) an undersized type-9 (declared 12 < 16) is a loud named
        // error with no partial Madt.
        let mut entries = Vec::new();
        entries.extend_from_slice(&x2apic_entry_with(0x100, 0, 1));
        let mut short = vec![9u8, 12, 0, 0];
        short.extend_from_slice(&0x200u32.to_le_bytes());
        short.extend_from_slice(&1u32.to_le_bytes()); // 12 bytes total
        entries.extend_from_slice(&short);
        let mut img = Image::new(0x100_1000);
        img.put(MADT_PA, &madt_table(0xFEE0_0000, &entries));
        img.put(XSDT_PA, &xsdt_table(&[MADT_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));

        let acpi = discover(&img, None);
        assert_eq!(acpi.madt, None, "no partial MADT from an undersized type-9");
        assert!(
            acpi.errors[..acpi.nerrors].contains(&("madt table", ParseError::BadEntry)),
            "undersized type-9 is loud, got {:?}",
            &acpi.errors[..acpi.nerrors]
        );

        // (c) a truncated type-9 (declared 16, table ends mid-record)
        // is the same loud BadEntry — never a panic.
        let mut entries = Vec::new();
        entries.extend_from_slice(&x2apic_entry_with(0x100, 0, 1));
        entries.extend_from_slice(&[9u8, 16, 0, 0, 0x77]); // 5 of 16 bytes
        let mut img = Image::new(0x100_1000);
        img.put(MADT_PA, &madt_table(0xFEE0_0000, &entries));
        img.put(XSDT_PA, &xsdt_table(&[MADT_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));

        let acpi = discover(&img, None);
        assert_eq!(acpi.madt, None, "no partial MADT from a truncated type-9");
        assert!(
            acpi.errors[..acpi.nerrors].contains(&("madt table", ParseError::BadEntry)),
            "truncated type-9 is loud, got {:?}",
            &acpi.errors[..acpi.nerrors]
        );
    }

    /// Type-0 Processor Local APIC Affinity (16 bytes): domain split into
    /// low byte @2 and high 3 bytes @9..12.
    fn srat_cpu_entry(domain: u32, apic_id: u8, flags: u32) -> Vec<u8> {
        let mut e = vec![0u8, 16, (domain & 0xff) as u8, apic_id];
        e.extend_from_slice(&flags.to_le_bytes());
        e.push(0); // local SAPIC EID
        e.push(((domain >> 8) & 0xff) as u8);
        e.push(((domain >> 16) & 0xff) as u8);
        e.push(((domain >> 24) & 0xff) as u8);
        e.extend_from_slice(&0u32.to_le_bytes()); // clock domain
        assert_eq!(e.len(), 16);
        e
    }

    /// Type-1 Memory Affinity (40 bytes).
    fn srat_mem_entry(domain: u32, base: u64, len: u64, flags: u32) -> Vec<u8> {
        let mut e = vec![1u8, 40];
        e.extend_from_slice(&domain.to_le_bytes());
        e.extend_from_slice(&0u16.to_le_bytes());
        e.extend_from_slice(&base.to_le_bytes());
        e.extend_from_slice(&len.to_le_bytes());
        e.extend_from_slice(&0u32.to_le_bytes());
        e.extend_from_slice(&flags.to_le_bytes());
        e.extend_from_slice(&0u64.to_le_bytes());
        assert_eq!(e.len(), 40);
        e
    }

    /// Type-2 Processor Local x2APIC Affinity (24 bytes).
    fn srat_x2apic_entry(domain: u32, x2apic_id: u32, flags: u32) -> Vec<u8> {
        let mut e = vec![2u8, 24, 0, 0];
        e.extend_from_slice(&domain.to_le_bytes());
        e.extend_from_slice(&x2apic_id.to_le_bytes());
        e.extend_from_slice(&flags.to_le_bytes());
        e.extend_from_slice(&0u32.to_le_bytes());
        e.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(e.len(), 24);
        e
    }

    fn srat_table(entries: &[u8]) -> Vec<u8> {
        let mut body = 0u32.to_le_bytes().to_vec();
        body.extend_from_slice(entries);
        sdt(b"SRAT", &body)
    }

    fn slit_table(localities: u64, distances: &[u8]) -> Vec<u8> {
        let mut body = localities.to_le_bytes().to_vec();
        body.extend_from_slice(distances);
        sdt(b"SLIT", &body)
    }

    #[test]
    fn golden_srat_and_slit_parse_memory_cpu_and_distance_maps() {
        let mut entries = Vec::new();
        entries.extend_from_slice(&srat_cpu_entry(0, 0, 1));
        entries.extend_from_slice(&srat_cpu_entry(1, 1, 0)); // disabled: skipped
        entries.extend_from_slice(&srat_cpu_entry(1, 2, 1));
        entries.extend_from_slice(&srat_x2apic_entry(1, 0x100, 1));
        entries.extend_from_slice(&srat_mem_entry(0, 0x0, 0x4000_0000, 1));
        entries.extend_from_slice(&srat_mem_entry(1, 0x4000_0000, 0x4000_0000, 1));
        entries.extend_from_slice(&srat_mem_entry(1, 0, 0x1000, 0)); // disabled
        let srat = parse_srat(&srat_table(&entries)).expect("golden SRAT parses");
        assert_eq!(srat.nmem, 2);
        assert_eq!(srat.mem[0], SratMemRange { domain: 0, base: 0, len: 0x4000_0000 });
        assert_eq!(srat.mem[1], SratMemRange { domain: 1, base: 0x4000_0000, len: 0x4000_0000 });
        assert_eq!(srat.ncpus, 3, "the disabled CPU entry is skipped");
        assert_eq!(srat.cpus[0], SratCpu { apic_id: 0, x2apic: false, domain: 0 });
        assert_eq!(srat.cpus[1], SratCpu { apic_id: 2, x2apic: false, domain: 1 });
        assert_eq!(srat.cpus[2], SratCpu { apic_id: 0x100, x2apic: true, domain: 1 });

        let slit = parse_slit(&slit_table(2, &[10, 20, 20, 10])).expect("golden SLIT parses");
        assert_eq!(slit.localities, 2);
        assert_eq!(slit.distance(0, 0), Some(10));
        assert_eq!(slit.distance(0, 1), Some(20));
        assert_eq!(slit.distance(1, 0), Some(20));
        assert_eq!(slit.distance(2, 0), None);

        // The root-table walk finds both tables through the validated XSDT.
        const SRAT_PA: u64 = 0x100_0400;
        const SLIT_PA: u64 = 0x100_0500;
        let mut img = Image::new(0x100_1000);
        img.put(SRAT_PA, &srat_table(&entries));
        img.put(SLIT_PA, &slit_table(2, &[10, 20, 20, 10]));
        img.put(XSDT_PA, &xsdt_table(&[SRAT_PA, SLIT_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));
        let acpi = discover(&img, None);
        assert_eq!(acpi.nerrors, 0);
        assert_eq!(acpi.srat, Some(srat));
        assert_eq!(acpi.slit, Some(slit));
    }

    #[test]
    fn malformed_srat_slit_fail_closed_to_domain_zero_fallback() {
        // Truncated / overrunning entry.
        let mut bad = 0u32.to_le_bytes().to_vec();
        bad.extend_from_slice(&[0u8, 16, 0, 0, 0]);
        assert_eq!(parse_srat(&sdt(b"SRAT", &bad)), Err(ParseError::BadEntry));
        // Undersized memory-affinity entry (declared 16 < 40).
        let mut short = 0u32.to_le_bytes().to_vec();
        short.extend_from_slice(&[1u8, 16, 0, 0]);
        assert_eq!(parse_srat(&sdt(b"SRAT", &short)), Err(ParseError::BadEntry));
        // Proximity domain beyond u16::MAX is rejected, never truncated.
        let mut entries = 0u32.to_le_bytes().to_vec();
        entries.extend_from_slice(&srat_cpu_entry(0x1_0000, 0, 1));
        assert_eq!(parse_srat(&sdt(b"SRAT", &entries)), Err(ParseError::BadEntry));
        // Overflowing base + length.
        let mut entries = 0u32.to_le_bytes().to_vec();
        entries.extend_from_slice(&srat_mem_entry(0, u64::MAX - 0xfff, 0x2000, 1));
        assert_eq!(parse_srat(&sdt(b"SRAT", &entries)), Err(ParseError::BadEntry));

        // Zero, oversized, and truncated SLIT matrices.
        assert_eq!(parse_slit(&slit_table(0, &[])), Err(ParseError::BadEntry));
        assert_eq!(
            parse_slit(&slit_table((MAX_SLIT_LOCALITIES + 1) as u64, &[])),
            Err(ParseError::TooManyEntries)
        );
        assert_eq!(parse_slit(&slit_table(2, &[10, 20, 20])), Err(ParseError::BadEntry));

        // A malformed SRAT table discovered through the root is a loud named
        // error and leaves srat None (the domain-0 single-domain fallback).
        const SRAT_PA: u64 = 0x100_0600;
        let mut img = Image::new(0x100_1000);
        img.put(SRAT_PA, &sdt(b"SRAT", &bad));
        img.put(XSDT_PA, &xsdt_table(&[SRAT_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));
        let acpi = discover(&img, None);
        assert_eq!(acpi.srat, None);
        assert!(acpi.errors[..acpi.nerrors].contains(&("srat table", ParseError::BadEntry)));
    }

    // Test 9 (SMP-01, T-05-21): enabled CPUs beyond MAX_CPUS are counted
    // as dropped, never recorded past the cap (a loud-by-count
    // truncation, not a silent one).
    #[test]
    fn madt_cpu_overflow_is_capped_and_counted() {
        let mut entries = Vec::new();
        for i in 0..(MAX_CPUS + 1) {
            entries.extend_from_slice(&lapic_entry_with(i as u8, i as u8, 1));
        }
        let mut img = Image::new(0x100_1000);
        img.put(MADT_PA, &madt_table(0xFEE0_0000, &entries));
        img.put(XSDT_PA, &xsdt_table(&[MADT_PA]));
        img.put(0xE_0000, &rsdp_v2(XSDT_PA));

        let madt = discover(&img, None).madt.expect("MADT parses");
        assert_eq!(madt.ncpus, MAX_CPUS, "the cap holds");
        assert_eq!(madt.dropped_cpus, 1, "the overflow is counted");
        assert_eq!(madt.cpus[0].apic_id, 0);
        assert_eq!(madt.cpus[MAX_CPUS - 1].apic_id, (MAX_CPUS - 1) as u32);
    }
}
