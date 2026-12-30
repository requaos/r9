//! Portable Arm Mali-G610 (Valhall v10 / arch10.8) Panthor CSF driver core.
//!
//! Register offsets, firmware header/entry formats and GPU/MMU feature fields
//! follow mainline Linux `drivers/gpu/drm/panthor` (`panthor_fw.c`,
//! `panthor_gpu.c`, `panthor_gpu_regs.h`, `panthor_fw_regs.h`,
//! `panthor_mmu_regs.h`).  All hardware access goes through the safe
//! [`MaliMmio`], [`MaliDma`], [`MaliPageTables`] and [`MaliPlatform`] traits so
//! the core is host-testable and `#![forbid(unsafe_code)]`.
//!
//! The CSF binary `arm/mali/arch10.8/mali_csffw.bin` is not committed to this
//! repository; it is pinned by size and SHA-256 in `firmware/mali/`.

#![forbid(unsafe_code)]

use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use port::Result;

// ---------------------------------------------------------------------------
// CSF firmware identity and pinned hash (firmware/mali/).
// ---------------------------------------------------------------------------

pub const MALI_CSF_FIRMWARE_PATH: &str = "arm/mali/arch10.8/mali_csffw.bin";
pub const MALI_CSF_FIRMWARE_SIZE: usize = 282_624;
pub const MALI_CSF_FIRMWARE_SHA256_HEX: &str =
    "a27847ea11f8efb3136340c3ba8aab413ae25145eeb4a7f64ff5edd829a2405b";
pub const MALI_CSF_FIRMWARE_SHA256: [u8; 32] = [
    0xa2, 0x78, 0x47, 0xea, 0x11, 0xf8, 0xef, 0xb3, 0x13, 0x63, 0x40, 0xc3, 0xba, 0x8a, 0xab, 0x41,
    0x3a, 0xe2, 0x51, 0x45, 0xee, 0xb4, 0xa7, 0xf6, 0x4f, 0xf5, 0xed, 0xd8, 0x29, 0xa2, 0x40, 0x5b,
];

pub const CSF_FW_BINARY_HEADER_MAGIC: u32 = 0xc3f1_3a6e;

pub const CSF_FW_BINARY_HEADER_MAJOR_MAX: u8 = 0;
pub const CSF_FW_HEADER_SIZE: usize = 20;

pub const CSF_FW_BINARY_ENTRY_TYPE_IFACE: u32 = 0;
pub const CSF_FW_BINARY_ENTRY_TYPE_CONFIG: u32 = 1;
pub const CSF_FW_BINARY_ENTRY_TYPE_FUTF_TEST: u32 = 2;
pub const CSF_FW_BINARY_ENTRY_TYPE_TRACE_BUFFER: u32 = 3;
pub const CSF_FW_BINARY_ENTRY_TYPE_TIMELINE_METADATA: u32 = 4;
pub const CSF_FW_BINARY_ENTRY_TYPE_BUILD_INFO_METADATA: u32 = 6;

pub const CSF_FW_BINARY_ENTRY_TYPE_MASK: u32 = 0xff;
pub const CSF_FW_BINARY_ENTRY_SIZE_SHIFT: u32 = 8;
pub const CSF_FW_BINARY_ENTRY_SIZE_MASK: u32 = 0xff << CSF_FW_BINARY_ENTRY_SIZE_SHIFT;
pub const CSF_FW_BINARY_ENTRY_UPDATE: u32 = 1 << 30;
pub const CSF_FW_BINARY_ENTRY_OPTIONAL: u32 = 1 << 31;

pub const CSF_FW_BINARY_IFACE_ENTRY_RD: u32 = 1 << 0;
pub const CSF_FW_BINARY_IFACE_ENTRY_WR: u32 = 1 << 1;
pub const CSF_FW_BINARY_IFACE_ENTRY_EX: u32 = 1 << 2;
pub const CSF_FW_BINARY_IFACE_ENTRY_CACHE_MODE_SHIFT: u32 = 3;
pub const CSF_FW_BINARY_IFACE_ENTRY_CACHE_MODE_MASK: u32 = 3 << 3;
pub const CSF_FW_BINARY_IFACE_ENTRY_CACHE_MODE_NONE: u32 = 0 << 3;
pub const CSF_FW_BINARY_IFACE_ENTRY_CACHE_MODE_CACHED: u32 = 1 << 3;
pub const CSF_FW_BINARY_IFACE_ENTRY_CACHE_MODE_UNCACHED_COHERENT: u32 = 2 << 3;
pub const CSF_FW_BINARY_IFACE_ENTRY_CACHE_MODE_CACHED_COHERENT: u32 = 3 << 3;
pub const CSF_FW_BINARY_IFACE_ENTRY_PROT: u32 = 1 << 5;
pub const CSF_FW_BINARY_IFACE_ENTRY_SHARED: u32 = 1 << 30;
pub const CSF_FW_BINARY_IFACE_ENTRY_ZERO: u32 = 1 << 31;
pub const CSF_FW_BINARY_IFACE_ENTRY_SUPPORTED_FLAGS: u32 = CSF_FW_BINARY_IFACE_ENTRY_RD
    | CSF_FW_BINARY_IFACE_ENTRY_WR
    | CSF_FW_BINARY_IFACE_ENTRY_EX
    | CSF_FW_BINARY_IFACE_ENTRY_CACHE_MODE_MASK
    | CSF_FW_BINARY_IFACE_ENTRY_PROT
    | CSF_FW_BINARY_IFACE_ENTRY_SHARED
    | CSF_FW_BINARY_IFACE_ENTRY_ZERO;

pub const CSF_MCU_SHARED_REGION_START: u32 = 0x0400_0000;
pub const CSF_MCU_SHARED_REGION_SIZE: u32 = 0x0400_0000;

pub const MIN_CS_PER_CSG: u32 = 8;
pub const MAX_CS_PER_CSG: u32 = 32;
pub const MIN_CSGS: u32 = 3;
pub const MAX_CSGS: u32 = 31;

pub const CSF_GROUP_CONTROL_OFFSET: u32 = 0x1000;
pub const CSF_STREAM_CONTROL_OFFSET: u32 = 0x40;
pub const CSF_UNPRESERVED_REG_COUNT: u32 = 4;

pub const fn csf_iface_version_major(v: u32) -> u32 {
    v >> 24
}

pub const fn csf_iface_version_minor(v: u32) -> u32 {
    (v >> 16) & 0xff
}

pub const fn csf_iface_version_patch(v: u32) -> u32 {
    v & 0xffff
}

pub const fn csf_iface_version(major: u32, minor: u32, patch: u32) -> u32 {
    (major << 24) | (minor << 16) | patch
}

// ---------------------------------------------------------------------------
// Error strings (port::Result uses &'static str).
// ---------------------------------------------------------------------------

pub const ERR_FW_MISSING: &str = "mali: CSF firmware missing";
pub const ERR_FW_TRUNCATED: &str = "mali: CSF firmware truncated";
pub const ERR_FW_SIZE: &str = "mali: CSF firmware size mismatch";
pub const ERR_FW_HASH_MISMATCH: &str = "mali: CSF firmware hash mismatch";
pub const ERR_FW_MAGIC: &str = "mali: CSF firmware bad magic";
pub const ERR_FW_HEADER_VERSION: &str = "mali: CSF firmware unsupported header version";
pub const ERR_FW_CORRUPT: &str = "mali: CSF firmware corrupt header/entry";
pub const ERR_FW_ALIGN: &str = "mali: CSF firmware section not page/word aligned";
pub const ERR_FW_FLAGS: &str = "mali: CSF firmware unsupported section flags";
pub const ERR_FW_SECTION: &str = "mali: CSF firmware corrupt section range";
pub const ERR_FW_SHARED: &str = "mali: CSF firmware shared region not marked shared";
pub const ERR_FW_NO_SHARED: &str = "mali: CSF firmware shared region not found";
pub const ERR_FW_ENTRY_TYPE: &str = "mali: CSF firmware unsupported entry type";
pub const ERR_GPU_ID_ZERO: &str = "mali: GPU ID is zero";
pub const ERR_GPU_ARCH: &str = "mali: unsupported GPU architecture";
pub const ERR_GPU_MMU_FEATURES: &str = "mali: unsupported GPU MMU features";
pub const ERR_GPU_TIMEOUT: &str = "mali: GPU register timeout";
pub const ERR_GPU_NO_AS: &str = "mali: no GPU address space available";

// ---------------------------------------------------------------------------
// SHA-256 (FIPS 180-4), used to verify pinned firmware before any MMIO access.
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
    0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
    0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
    0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
    0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
    0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
    0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
    0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
    0xc67178f2,
];

/// Incremental SHA-256 state.
pub struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_len: u64,
}

impl Sha256 {
    pub fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            block: [0u8; 64],
            block_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.block_len != 0 {
            let take = core::cmp::min(64 - self.block_len, data.len());
            self.block[self.block_len..self.block_len + take].copy_from_slice(&data[..take]);
            self.block_len += take;
            data = &data[take..];
            if self.block_len == 64 {
                let block = self.block;
                self.compress(&block);
                self.block_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.block[..data.len()].copy_from_slice(data);
            self.block_len = data.len();
        }
    }

    pub fn finish(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.block[self.block_len] = 0x80;
        self.block_len += 1;
        if self.block_len > 56 {
            for b in &mut self.block[self.block_len..64] {
                *b = 0;
            }
            let block = self.block;
            self.compress(&block);
            self.block = [0u8; 64];
            self.block_len = 0;
        }
        for b in &mut self.block[self.block_len..56] {
            *b = 0;
        }
        self.block[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.block;
        self.compress(&block);
        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7)
                ^ w[i - 15].rotate_right(18)
                ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17)
                ^ w[i - 2].rotate_right(19)
                ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    h.finish()
}

// ---------------------------------------------------------------------------
// CSF firmware binary format and validation.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CsfFirmwareHeader {
    pub magic: u32,
    pub major: u8,
    pub minor: u8,
    pub padding1: u16,
    pub version_hash: u32,
    pub padding2: u32,
    pub size: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CsfFirmwareSection<'a> {
    pub flags: u32,
    pub va_start: u32,
    pub va_end: u32,
    pub data: &'a [u8],
    pub name: &'a [u8],
}

impl CsfFirmwareSection<'_> {
    pub fn is_shared(&self) -> bool {
        self.flags & CSF_FW_BINARY_IFACE_ENTRY_SHARED != 0
    }

    pub fn is_writeable(&self) -> bool {
        self.flags & CSF_FW_BINARY_IFACE_ENTRY_WR != 0
    }

    pub fn is_executable(&self) -> bool {
        self.flags & CSF_FW_BINARY_IFACE_ENTRY_EX != 0
    }

    pub fn is_zero_filled(&self) -> bool {
        self.flags & CSF_FW_BINARY_IFACE_ENTRY_ZERO != 0
    }

    pub fn is_cached(&self) -> bool {
        (self.flags & CSF_FW_BINARY_IFACE_ENTRY_CACHE_MODE_MASK)
            == CSF_FW_BINARY_IFACE_ENTRY_CACHE_MODE_CACHED
    }

    pub fn size(&self) -> u32 {
        self.va_end - self.va_start
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsfFirmware<'a> {
    pub header: CsfFirmwareHeader,
    pub sections: Vec<CsfFirmwareSection<'a>>,
    pub shared_index: usize,
}

impl<'a> CsfFirmware<'a> {
    pub fn shared(&self) -> &CsfFirmwareSection<'a> {
        &self.sections[self.shared_index]
    }
}

fn le_u32(data: &[u8], off: usize) -> Result<u32> {
    let bytes = data.get(off..off + 4).ok_or(ERR_FW_TRUNCATED)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn le_u16(data: &[u8], off: usize) -> Result<u16> {
    let bytes = data.get(off..off + 2).ok_or(ERR_FW_TRUNCATED)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn trim_nul_tail(bytes: &[u8]) -> &[u8] {
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == 0 {
        end -= 1;
    }
    &bytes[..end]
}

/// Validate a firmware image against the pinned size and SHA-256 and parse it.
pub fn validate_csf_firmware(data: &[u8]) -> Result<CsfFirmware<'_>> {
    validate_csf_firmware_with_digest(data, &MALI_CSF_FIRMWARE_SHA256)
}

/// Validate a firmware image against a caller-supplied SHA-256 before parsing.
/// Used by host tests with synthetic firmware; production calls
/// [`validate_csf_firmware`] with the pinned digest.
pub fn validate_csf_firmware_with_digest<'a>(
    data: &'a [u8],
    expected_sha256: &[u8; 32],
) -> Result<CsfFirmware<'a>> {
    if data.is_empty() {
        return Err(ERR_FW_MISSING);
    }
    if data.len() < MALI_CSF_FIRMWARE_SIZE {
        return Err(ERR_FW_TRUNCATED);
    }
    if data.len() != MALI_CSF_FIRMWARE_SIZE {
        return Err(ERR_FW_SIZE);
    }
    if &sha256(data) != expected_sha256 {
        return Err(ERR_FW_HASH_MISMATCH);
    }
    parse_csf_firmware(data)
}

/// Parse the CSF firmware binary header and sections without hashing.
pub fn parse_csf_firmware(data: &[u8]) -> Result<CsfFirmware<'_>> {
    if data.len() < CSF_FW_HEADER_SIZE {
        return Err(ERR_FW_TRUNCATED);
    }
    let header = CsfFirmwareHeader {
        magic: le_u32(data, 0)?,
        minor: *data.get(4).ok_or(ERR_FW_TRUNCATED)?,
        major: *data.get(5).ok_or(ERR_FW_TRUNCATED)?,
        padding1: le_u16(data, 6)?,
        version_hash: le_u32(data, 8)?,
        padding2: le_u32(data, 12)?,
        size: le_u32(data, 16)?,
    };
    if header.magic != CSF_FW_BINARY_HEADER_MAGIC {
        return Err(ERR_FW_MAGIC);
    }
    if header.major != CSF_FW_BINARY_HEADER_MAJOR_MAX {
        return Err(ERR_FW_HEADER_VERSION);
    }
    let size = header.size as usize;
    if size < CSF_FW_HEADER_SIZE {
        return Err(ERR_FW_CORRUPT);
    }
    if size > data.len() {
        return Err(ERR_FW_TRUNCATED);
    }

    let mut sections = Vec::new();
    let mut shared_index = None;
    let mut offset = CSF_FW_HEADER_SIZE;
    while offset < size {
        let ehdr = le_u32(data, offset)?;
        let entry_type = ehdr & CSF_FW_BINARY_ENTRY_TYPE_MASK;
        let entry_size = ((ehdr & CSF_FW_BINARY_ENTRY_SIZE_MASK) >> CSF_FW_BINARY_ENTRY_SIZE_SHIFT)
            as usize;
        if entry_size < 4 || !entry_size.is_multiple_of(4) || !offset.is_multiple_of(4) {
            return Err(ERR_FW_CORRUPT);
        }
        let end = offset.checked_add(entry_size).ok_or(ERR_FW_CORRUPT)?;
        if end > size {
            return Err(ERR_FW_CORRUPT);
        }
        let payload = &data[offset + 4..end];
        match entry_type {
            CSF_FW_BINARY_ENTRY_TYPE_IFACE => {
                if payload.len() < 20 {
                    return Err(ERR_FW_SECTION);
                }
                let flags = le_u32(payload, 0)?;
                let va_start = le_u32(payload, 4)?;
                let va_end = le_u32(payload, 8)?;
                let data_start = le_u32(payload, 12)?;
                let data_end = le_u32(payload, 16)?;
                if data_end < data_start || va_end < va_start {
                    return Err(ERR_FW_SECTION);
                }
                if data_end as usize > data.len() {
                    return Err(ERR_FW_SECTION);
                }
                if !va_start.is_multiple_of(0x1000) || !va_end.is_multiple_of(0x1000) {
                    return Err(ERR_FW_ALIGN);
                }
                if flags & !CSF_FW_BINARY_IFACE_ENTRY_SUPPORTED_FLAGS != 0 {
                    return Err(ERR_FW_FLAGS);
                }
                if flags & CSF_FW_BINARY_IFACE_ENTRY_PROT != 0 {
                    offset = end;
                    continue;
                }
                if va_start == CSF_MCU_SHARED_REGION_START
                    && flags & CSF_FW_BINARY_IFACE_ENTRY_SHARED == 0
                {
                    return Err(ERR_FW_SHARED);
                }
                let section_size = (va_end - va_start) as usize;
                let data_size = (data_end - data_start) as usize;
                if data_size > section_size {
                    return Err(ERR_FW_SECTION);
                }
                if section_size != 0 {
                    if va_start == CSF_MCU_SHARED_REGION_START {
                        if shared_index.is_some() {
                            return Err(ERR_FW_CORRUPT);
                        }
                        shared_index = Some(sections.len());
                    }
                    sections.push(CsfFirmwareSection {
                        flags,
                        va_start,
                        va_end,
                        data: &data[data_start as usize..data_end as usize],
                        name: trim_nul_tail(&payload[20..]),
                    });
                }
            }
            CSF_FW_BINARY_ENTRY_TYPE_BUILD_INFO_METADATA => {
                if payload.len() < 8 {
                    return Err(ERR_FW_CORRUPT);
                }
            }
            CSF_FW_BINARY_ENTRY_TYPE_CONFIG
            | CSF_FW_BINARY_ENTRY_TYPE_FUTF_TEST
            | CSF_FW_BINARY_ENTRY_TYPE_TRACE_BUFFER
            | CSF_FW_BINARY_ENTRY_TYPE_TIMELINE_METADATA => {}
            _ => {
                if ehdr & CSF_FW_BINARY_ENTRY_OPTIONAL == 0 {
                    return Err(ERR_FW_ENTRY_TYPE);
                }
            }
        }
        offset = end;
    }
    let shared_index = shared_index.ok_or(ERR_FW_NO_SHARED)?;
    Ok(CsfFirmware { header, sections, shared_index })
}

// ---------------------------------------------------------------------------
// Valhall v10 (arch10.8) register map, from mainline Panthor headers.
// ---------------------------------------------------------------------------

pub const GPU_ID: usize = 0x0;
pub const GPU_L2_FEATURES: usize = 0x4;
pub const GPU_CORE_FEATURES: usize = 0x8;
pub const GPU_TILER_FEATURES: usize = 0xc;
pub const GPU_MEM_FEATURES: usize = 0x10;
pub const GPU_MMU_FEATURES: usize = 0x14;
pub const GPU_AS_PRESENT: usize = 0x18;
pub const GPU_CSF_ID: usize = 0x1c;
pub const GPU_INT_BASE: usize = 0x20;
pub const GPU_INT_RAWSTAT: usize = GPU_INT_BASE;
pub const GPU_INT_CLEAR: usize = GPU_INT_BASE + 0x4;
pub const GPU_INT_MASK: usize = GPU_INT_BASE + 0x8;
pub const GPU_INT_STAT: usize = GPU_INT_BASE + 0xc;
pub const GPU_CMD: usize = 0x30;
pub const GPU_STATUS: usize = 0x34;
pub const GPU_FAULT_STATUS: usize = 0x3c;
pub const GPU_FAULT_ADDR: usize = 0x40;
pub const GPU_COHERENCY_FEATURES: usize = 0x300;
pub const GPU_COHERENCY_PROTOCOL: usize = 0x304;
pub const GPU_COHERENCY_NONE: u32 = 31;
pub const GPU_IRQ_FAULT: u32 = 1 << 0;
pub const GPU_IRQ_PROTM_FAULT: u32 = 1 << 1;
pub const GPU_IRQ_RESET_COMPLETED: u32 = 1 << 8;
pub const GPU_IRQ_POWER_CHANGED: u32 = 1 << 9;
pub const GPU_IRQ_POWER_CHANGED_ALL: u32 = 1 << 10;
pub const GPU_IRQ_CLEAN_CACHES_COMPLETED: u32 = 1 << 17;
pub const GPU_IRQ_DOORBELL_MIRROR: u32 = 1 << 18;
pub const GPU_IRQ_MCU_STATUS_CHANGED: u32 = 1 << 19;
pub const GPU_SOFT_RESET: u32 = 1 | (1 << 8);
pub const GPU_HARD_RESET: u32 = 1 | (2 << 8);
pub const CACHE_CLEAN: u32 = 1 << 0;
pub const CACHE_INV: u32 = 1 << 1;
pub const GPU_STATUS_ACTIVE: u32 = 1 << 0;
pub const GPU_STATUS_PWR_ACTIVE: u32 = 1 << 1;
pub const GPU_STATUS_PAGE_FAULT: u32 = 1 << 4;
pub const GPU_STATUS_PROTM_ACTIVE: u32 = 1 << 7;
pub const GPU_SHADER_PRESENT: usize = 0x100;
pub const GPU_TILER_PRESENT: usize = 0x110;
pub const GPU_L2_PRESENT: usize = 0x120;
pub const SHADER_READY: usize = 0x140;
pub const TILER_READY: usize = 0x150;
pub const L2_READY: usize = 0x160;
pub const SHADER_PWRON: usize = 0x180;
pub const TILER_PWRON: usize = 0x190;
pub const L2_PWRON: usize = 0x1a0;
pub const SHADER_PWROFF: usize = 0x1c0;
pub const TILER_PWROFF: usize = 0x1d0;
pub const L2_PWROFF: usize = 0x1e0;
pub const SHADER_PWRTRANS: usize = 0x200;
pub const TILER_PWRTRANS: usize = 0x210;
pub const L2_PWRTRANS: usize = 0x220;
pub const SHADER_PWRACTIVE: usize = 0x240;
pub const TILER_PWRACTIVE: usize = 0x250;
pub const L2_PWRACTIVE: usize = 0x260;
pub const GPU_REVID: usize = 0x280;

pub const MCU_CONTROL: usize = 0x700;
pub const MCU_STATUS: usize = 0x704;
pub const MCU_CONTROL_DISABLE: u32 = 0;
pub const MCU_CONTROL_ENABLE: u32 = 1;
pub const MCU_CONTROL_AUTO: u32 = 2;
pub const MCU_STATUS_DISABLED: u32 = 0;
pub const MCU_STATUS_ENABLED: u32 = 1;
pub const MCU_STATUS_HALT: u32 = 2;
pub const MCU_STATUS_FATAL: u32 = 3;

pub const JOB_INT_BASE: usize = 0x1000;
pub const JOB_INT_RAWSTAT: usize = JOB_INT_BASE;
pub const JOB_INT_CLEAR: usize = JOB_INT_BASE + 0x4;
pub const JOB_INT_MASK: usize = JOB_INT_BASE + 0x8;
pub const JOB_INT_STAT: usize = JOB_INT_BASE + 0xc;
pub const JOB_INT_GLOBAL_IF: u32 = 1 << 31;

pub const MMU_INT_BASE: usize = 0x2000;
pub const MMU_INT_RAWSTAT: usize = MMU_INT_BASE;
pub const MMU_INT_CLEAR: usize = MMU_INT_BASE + 0x4;
pub const MMU_INT_MASK: usize = MMU_INT_BASE + 0x8;
pub const MMU_INT_STAT: usize = MMU_INT_BASE + 0xc;
pub const MMU_AS_CONTROL_BASE: usize = 0x2400;
pub const MMU_AS_STRIDE: usize = 0x40;

pub const CSF_DOORBELL_BASE: usize = 0x80000;
pub const CSF_DOORBELL_STRIDE: usize = 0x10000;
pub const CSF_GLB_DOORBELL_ID: u32 = 0;

pub const fn csf_doorbell(id: u32) -> usize {
    CSF_DOORBELL_BASE + (id as usize) * CSF_DOORBELL_STRIDE
}

pub const fn job_int_csg_if(csg: u32) -> u32 {
    1 << csg
}

pub const fn mmu_int_as_fault(as_id: u32) -> u32 {
    1 << as_id
}

// ---------------------------------------------------------------------------
// Safe hardware abstraction traits.
// ---------------------------------------------------------------------------

pub trait MaliMmio {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);

    fn read64(&self, off: usize) -> u64 {
        let lo = self.read32(off) as u64;
        let hi = self.read32(off + 4) as u64;
        lo | (hi << 32)
    }

    fn write64(&self, off: usize, val: u64) {
        self.write32(off, val as u32);
        self.write32(off + 4, (val >> 32) as u32);
    }

    /// Optional bring-up marker sink (the OPi MMIO adapter routes this to
    /// the early UART; mocks and other backends ignore it).
    fn debug_marker(&self, _marker: &str) {}
}

impl<T: MaliMmio + ?Sized> MaliMmio for &T {
    fn read32(&self, off: usize) -> u32 {
        (**self).read32(off)
    }
    fn write32(&self, off: usize, val: u32) {
        (**self).write32(off, val)
    }
    fn read64(&self, off: usize) -> u64 {
        (**self).read64(off)
    }
    fn write64(&self, off: usize, val: u64) {
        (**self).write64(off, val)
    }
    fn debug_marker(&self, marker: &str) {
        (**self).debug_marker(marker)
    }
}

/// DMA backing memory for firmware sections, ring buffers and buffer objects.
pub trait MaliDma {
    /// Allocate `pages` contiguous zeroed 4 KiB pages, returning the physical
    /// base address (4 KiB aligned).
    fn alloc_pages(&mut self, pages: usize) -> Result<u64>;
    fn free_pages(&mut self, phys: u64, pages: usize) -> Result<()>;
    fn write(&mut self, phys: u64, offset: usize, data: &[u8]) -> Result<()>;
    fn read(&mut self, phys: u64, offset: usize, out: &mut [u8]) -> Result<()>;
    fn sync_for_device(&mut self, phys: u64, len: usize);
    fn sync_for_cpu(&mut self, phys: u64, len: usize);
    fn fence(&mut self, _order: Ordering) {}
}

/// Page-table memory used by the Mali GPU MMU (4 KiB tables, 64-bit PTEs).
pub trait MaliPageTables {
    fn alloc_table(&mut self) -> Result<u64>;
    fn free_table(&mut self, phys: u64) -> Result<()>;
    fn read_pte(&self, table: u64, index: usize) -> Result<u64>;
    fn write_pte(&mut self, table: u64, index: usize, pte: u64) -> Result<()>;
    fn sync_table(&mut self, table: u64, first: usize, count: usize);
    fn fence(&mut self, _order: Ordering) {}
}

/// Clock/reset/power controller implemented by the platform (or a host mock).
pub trait MaliPlatform {
    fn enable_power(&mut self) -> Result<()>;
    fn enable_clocks(&mut self) -> Result<()>;
    fn deassert_resets(&mut self) -> Result<()>;
    fn assert_resets(&mut self) -> Result<()> {
        Ok(())
    }
    fn disable_clocks(&mut self) -> Result<()> {
        Ok(())
    }
    fn disable_power(&mut self) -> Result<()> {
        Ok(())
    }
    fn wait_us(&mut self, _us: u32) {}
    /// Poll budget for a fence wait (each iteration waits 1 us).  Platforms
    /// with a real GPU override this to cover a frame; the mock default keeps
    /// the host tests' timeout bounded.
    fn wait_poll_limit(&self) -> u32 {
        super::mali_csf::WAIT_POLL_LIMIT
    }
    /// Optional bring-up marker sink (the OPi platform routes this to the
    /// early UART; the mock and other platforms ignore it).
    fn debug_marker(&mut self, _marker: &str) {}
    /// Optional bring-up value sink paired with `debug_marker`.
    fn debug_u64(&mut self, _label: &str, _value: u64) {}
}

impl<T: MaliPlatform + ?Sized> MaliPlatform for &mut T {
    fn enable_power(&mut self) -> Result<()> {
        (**self).enable_power()
    }
    fn enable_clocks(&mut self) -> Result<()> {
        (**self).enable_clocks()
    }
    fn deassert_resets(&mut self) -> Result<()> {
        (**self).deassert_resets()
    }
    fn assert_resets(&mut self) -> Result<()> {
        (**self).assert_resets()
    }
    fn disable_clocks(&mut self) -> Result<()> {
        (**self).disable_clocks()
    }
    fn disable_power(&mut self) -> Result<()> {
        (**self).disable_power()
    }
    fn wait_us(&mut self, us: u32) {
        (**self).wait_us(us)
    }
    fn wait_poll_limit(&self) -> u32 {
        (**self).wait_poll_limit()
    }
    fn debug_marker(&mut self, marker: &str) {
        (**self).debug_marker(marker)
    }
    fn debug_u64(&mut self, label: &str, value: u64) {
        (**self).debug_u64(label, value)
    }
}

pub const DEFAULT_POLL_LIMIT: u32 = 10_000;

// ---------------------------------------------------------------------------
// GPU identification and power/reset helpers.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaliGpuId {
    pub raw: u32,
    pub arch_major: u32,
    pub arch_minor: u32,
    pub arch_rev: u32,
    pub prod_major: u32,
    pub ver_major: u32,
    pub ver_minor: u32,
    pub ver_status: u32,
}

impl MaliGpuId {
    pub const fn decode(raw: u32) -> Self {
        Self {
            raw,
            arch_major: raw >> 28,
            arch_minor: (raw >> 24) & 0xf,
            arch_rev: (raw >> 20) & 0xf,
            prod_major: (raw >> 16) & 0xf,
            ver_major: (raw >> 12) & 0xf,
            ver_minor: (raw >> 4) & 0xf,
            ver_status: raw & 0xf,
        }
    }

    /// Mesa/Panthor 16-bit product ID, e.g. `0xa867` for Mali-G610.
    pub const fn product_id(&self) -> u32 {
        self.raw >> 16
    }

    pub const fn is_g610(&self) -> bool {
        self.arch_major == 10 && self.arch_minor == 8 && self.prod_major == 7
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaliGpuInfo {
    pub gpu_id: MaliGpuId,
    pub gpu_rev: u32,
    pub csf_id: u32,
    pub mmu_features: u32,
    pub va_bits: u32,
    pub pa_bits: u32,
    pub as_present: u32,
    pub shader_present: u64,
    pub tiler_present: u64,
    pub l2_present: u64,
    pub l2_features: u32,
    pub core_features: u32,
    pub tiler_features: u32,
    pub mem_features: u32,
    pub coherency_features: u32,
    pub shader_cores: u32,
}

impl MaliGpuInfo {
    pub fn read<M: MaliMmio + ?Sized>(mmio: &M) -> Result<Self> {
        let raw_id = mmio.read32(GPU_ID);
        if raw_id == 0 {
            return Err(ERR_GPU_ID_ZERO);
        }
        let gpu_id = MaliGpuId::decode(raw_id);
        if gpu_id.arch_major != 10 {
            return Err(ERR_GPU_ARCH);
        }
        let mmu_features = mmio.read32(GPU_MMU_FEATURES);
        let va_bits = mmu_features & 0xff;
        let pa_bits = (mmu_features >> 8) & 0xff;
        if !(12..=48).contains(&va_bits) || !(12..=48).contains(&pa_bits) {
            return Err(ERR_GPU_MMU_FEATURES);
        }
        let as_present = mmio.read32(GPU_AS_PRESENT);
        if as_present & 1 == 0 {
            return Err(ERR_GPU_NO_AS);
        }
        let shader_present = mmio.read64(GPU_SHADER_PRESENT);
        if shader_present == 0 {
            return Err(ERR_GPU_ARCH);
        }
        Ok(Self {
            gpu_id,
            gpu_rev: mmio.read32(GPU_REVID),
            csf_id: mmio.read32(GPU_CSF_ID),
            mmu_features,
            va_bits,
            pa_bits,
            as_present,
            shader_present,
            tiler_present: mmio.read64(GPU_TILER_PRESENT),
            l2_present: mmio.read64(GPU_L2_PRESENT),
            l2_features: mmio.read32(GPU_L2_FEATURES),
            core_features: mmio.read32(GPU_CORE_FEATURES),
            tiler_features: mmio.read32(GPU_TILER_FEATURES),
            mem_features: mmio.read32(GPU_MEM_FEATURES),
            coherency_features: mmio.read32(GPU_COHERENCY_FEATURES),
            shader_cores: shader_present.count_ones(),
        })
    }
}

pub fn gpu_set_coherency<M: MaliMmio + ?Sized>(mmio: &M, protocol: u32) {
    mmio.write32(GPU_COHERENCY_PROTOCOL, protocol);
}

/// Bring up the L2 cache block (`GPU_L2_PWRON` / `L2_READY`), matching
/// Panthor's `panthor_gpu_block_power_on` poll order.
pub fn gpu_l2_power_on<M: MaliMmio + ?Sized>(mmio: &M, polls: u32) -> Result<()> {
    let mut idle = false;
    for _ in 0..polls {
        if mmio.read64(L2_PWRTRANS) & 1 == 0 {
            idle = true;
            break;
        }
    }
    if !idle {
        return Err(ERR_GPU_TIMEOUT);
    }
    mmio.write64(L2_PWRON, 1);
    for _ in 0..polls {
        if mmio.read64(L2_READY) & 1 == 1 {
            return Ok(());
        }
    }
    Err(ERR_GPU_TIMEOUT)
}

/// Issue `GPU_CMD_SOFT_RESET` and wait for `GPU_IRQ_RESET_COMPLETED`.
pub fn gpu_soft_reset<M: MaliMmio + ?Sized>(mmio: &M, polls: u32) -> Result<()> {
    mmio.write32(GPU_INT_CLEAR, GPU_IRQ_RESET_COMPLETED);
    mmio.write32(GPU_CMD, GPU_SOFT_RESET);
    for _ in 0..polls {
        if mmio.read32(GPU_INT_RAWSTAT) & GPU_IRQ_RESET_COMPLETED != 0 {
            mmio.write32(GPU_INT_CLEAR, GPU_IRQ_RESET_COMPLETED);
            return Ok(());
        }
    }
    Err(ERR_GPU_TIMEOUT)
}

/// Issue `GPU_CMD => GPU_FLUSH_CACHES(CLEAN|INV, CLEAN|INV, 0)`.
pub fn gpu_flush_caches<M: MaliMmio + ?Sized>(mmio: &M, polls: u32) -> Result<()> {
    mmio.write32(GPU_INT_CLEAR, GPU_IRQ_CLEAN_CACHES_COMPLETED);
    let l2 = CACHE_CLEAN | CACHE_INV;
    let lsc = CACHE_CLEAN | CACHE_INV;
    mmio.write32(GPU_CMD, 4 | (((l2) | (lsc << 4)) << 8));
    for _ in 0..polls {
        if mmio.read32(GPU_INT_RAWSTAT) & GPU_IRQ_CLEAN_CACHES_COMPLETED != 0 {
            mmio.write32(GPU_INT_CLEAR, GPU_IRQ_CLEAN_CACHES_COMPLETED);
            return Ok(());
        }
    }
    Err(ERR_GPU_TIMEOUT)
}

// ---------------------------------------------------------------------------
// MMU fault decode (AS_FAULTSTATUS / AS_FAULTADDRESS).
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MmuFaultAccess {
    Atomic,
    Execute,
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MmuFault {
    pub as_id: u32,
    pub raw_status: u32,
    pub exception: u32,
    pub access: MmuFaultAccess,
    pub source_id: u32,
    pub address: u64,
}

pub fn decode_as_fault_status(raw: u32) -> Option<MmuFaultAccess> {
    match (raw >> 8) & 0x3 {
        0 => Some(MmuFaultAccess::Atomic),
        1 => Some(MmuFaultAccess::Execute),
        2 => Some(MmuFaultAccess::Read),
        3 => Some(MmuFaultAccess::Write),
        _ => None,
    }
}

pub fn decode_mmu_fault(as_id: u32, raw_status: u32, address: u64) -> Option<MmuFault> {
    let access = decode_as_fault_status(raw_status)?;
    Some(MmuFault {
        as_id,
        raw_status,
        exception: raw_status & 0xff,
        access,
        source_id: raw_status >> 16,
        address,
    })
}
