//! ARM GICv3 ITS core for RK3588S GIC-600 (ITS0 0xFE64_0000, ITS1 0xFE66_0000).
//! MMIO sits behind [`ItsRegs`] and DMA memory behind [`ItsDma`]; zero unsafe.

use core::sync::atomic::Ordering;

use crate::Result;

pub const ITS0_BASE: u64 = 0xFE64_0000;
pub const ITS1_BASE: u64 = 0xFE66_0000;

pub const GITS_CTLR: usize = 0x0000;
pub const GITS_TYPER: usize = 0x0008;
pub const GITS_CBASER: usize = 0x0080;
pub const GITS_CWRITER: usize = 0x0088;
pub const GITS_CREADR: usize = 0x0090;
pub const GITS_BASER: usize = 0x0100;
pub const GITS_BASER_STRIDE: usize = 8;
pub const GITS_BASER_COUNT: usize = 8;
pub const GITS_TRANSLATER: u64 = 0x10040;

pub const GITS_CTLR_ENABLE: u32 = 1 << 0;
pub const GITS_CTLR_QUIESCENT: u32 = 1 << 31;

pub const ITS_PAGE_SIZE: u64 = 4096;
pub const ITS_CMD_SIZE: usize = 32;
pub const CMD_QUEUE_SIZE: usize = 64 * 1024;
pub const CMD_QUEUE_PAGES: u64 = CMD_QUEUE_SIZE as u64 / ITS_PAGE_SIZE;
pub const CMD_QUEUE_ENTRIES: usize = CMD_QUEUE_SIZE / ITS_CMD_SIZE;
pub const DEVICE_TABLE_PAGES: u32 = 64;
pub const COLLECTION_TABLE_PAGES: u32 = 1;
pub const DRAIN_POLL_LIMIT: usize = 100_000;

pub const GITS_BASER_VALID: u64 = 1 << 63;
pub const GITS_BASER_INDIRECT: u64 = 1 << 62;
pub const GITS_BASER_TYPE_SHIFT: u32 = 56;
pub const GITS_BASER_ENTRY_SIZE_SHIFT: u32 = 48;
pub const GITS_BASER_ENTRY_SIZE_MASK: u64 = 0x1f;
pub const GITS_BASER_SHAREABILITY_SHIFT: u32 = 10;
pub const GITS_BASER_INNER_CACHE_SHIFT: u32 = 59;
pub const GITS_BASER_OUTER_CACHE_SHIFT: u32 = 53;
pub const GITS_BASER_PAGE_SIZE_SHIFT: u32 = 8;
pub const GITS_BASER_ADDR_MASK: u64 = 0x0000_FFFF_FFFF_F000;
pub const GITS_BASER_TYPE_DEVICE: u8 = 1;
pub const GITS_BASER_TYPE_COLLECTION: u8 = 4;

pub const GITS_CBASER_VALID: u64 = 1 << 63;
pub const GITS_CBASER_SHAREABILITY_SHIFT: u32 = 10;
pub const GITS_CBASER_INNER_CACHE_SHIFT: u32 = 59;
pub const GITS_CBASER_OUTER_CACHE_SHIFT: u32 = 53;
pub const GITS_CBASER_ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;
pub const GITS_CBASER_SIZE_MASK: u64 = 0xff;

pub const GITS_CMD_MAPD: u8 = 0x08;
pub const GITS_CMD_MAPC: u8 = 0x09;
pub const GITS_CMD_MAPTI: u8 = 0x0a;
pub const GITS_CMD_INV: u8 = 0x0c;
pub const GITS_CMD_INVALL: u8 = 0x0d;
pub const GITS_CMD_SYNC: u8 = 0x05;

const CREADR_STALLED: u32 = 1 << 0;
const CREADR_OFFSET_MASK: u32 = 0x000F_FFE0;

const GIC_SHAREABILITY_NON_SHAREABLE: u64 = 0;
const GIC_SHAREABILITY_INNER_SHAREABLE: u64 = 1;
const GIC_CACHE_NC: u64 = 1;
const GIC_CACHE_RAWAMB: u64 = 7;

const CMD_OPCODE_MASK: u64 = 0xff;
const CMD_DEVICE_ID_SHIFT: u32 = 32;
const CMD_ITT_ADDR_MASK: u64 = 0x000F_FFFF_FFFF_FF00;
const CMD_TARGET_ADDR_MASK: u64 = 0x000F_FFFF_FFFF_0000;
const CMD_COLLECTION_MASK: u64 = 0xffff;
const CMD_SIZE_MASK: u64 = 0x1f;
const CMD_VALID: u64 = 1 << 63;

/// MMIO seam over the ITS control frame. Host mocks implement this directly.
pub trait ItsRegs {
    fn read32(&self, offset: usize) -> u32;
    fn write32(&self, offset: usize, value: u32);
    fn read64(&self, offset: usize) -> u64;
    fn write64(&self, offset: usize, value: u64);
}

/// DMA seam: command ring and table physical bases plus cache maintenance.
pub trait ItsDma {
    fn cmdq_base(&self) -> u64;
    fn device_table_base(&self) -> u64;
    fn collection_table_base(&self) -> u64;
    fn lpi_table_base(&self) -> u64;
    fn write64(&self, phys: u64, word: u64);
    fn sync_for_device(&self, phys: u64, len: usize);

    fn fence(&self, order: Ordering) {
        core::sync::atomic::fence(order);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BaserSlot {
    pub slot: usize,
    pub table_type: u8,
    pub entry_size: u32,
    pub page_size: u32,
    pub pages: u32,
    pub raw: u64,
}

impl BaserSlot {
    pub fn parse(slot: usize, raw: u64) -> Result<Self> {
        let page_size = match (raw >> GITS_BASER_PAGE_SIZE_SHIFT) & 0x3 {
            0 => 4096,
            1 => 16_384,
            2 => 65_536,
            _ => return Err("ITS BASER reserved page size"),
        };
        Ok(Self {
            slot,
            table_type: ((raw >> GITS_BASER_TYPE_SHIFT) & 0x7) as u8,
            entry_size: (((raw >> GITS_BASER_ENTRY_SIZE_SHIFT) & GITS_BASER_ENTRY_SIZE_MASK)
                as u32)
                + 1,
            page_size,
            pages: ((raw & 0xff) as u32) + 1,
            raw,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableSlots {
    pub device: BaserSlot,
    pub collection: BaserSlot,
}

pub fn discover_tables<R: ItsRegs>(regs: &R) -> Result<TableSlots> {
    let mut device = None;
    let mut collection = None;
    for slot in 0..GITS_BASER_COUNT {
        let raw = regs.read64(GITS_BASER + slot * GITS_BASER_STRIDE);
        let table_type = ((raw >> GITS_BASER_TYPE_SHIFT) & 0x7) as u8;
        match table_type {
            GITS_BASER_TYPE_DEVICE if device.is_none() => {
                device = Some(BaserSlot::parse(slot, raw)?);
            }
            GITS_BASER_TYPE_COLLECTION if collection.is_none() => {
                collection = Some(BaserSlot::parse(slot, raw)?);
            }
            _ => {}
        }
    }
    Ok(TableSlots {
        device: device.ok_or("ITS device table slot missing")?,
        collection: collection.ok_or("ITS collection table slot missing")?,
    })
}

fn attr_bits(
    dma_noncoherent: bool,
    share_shift: u32,
    inner_shift: u32,
    outer_shift: u32,
) -> u64 {
    let (share, cache) = if dma_noncoherent {
        (GIC_SHAREABILITY_NON_SHAREABLE, GIC_CACHE_NC)
    } else {
        (GIC_SHAREABILITY_INNER_SHAREABLE, GIC_CACHE_RAWAMB)
    };
    (share << share_shift) | (cache << inner_shift) | (cache << outer_shift)
}

fn build_cbaser(cmdq_base: u64, dma_noncoherent: bool) -> u64 {
    (cmdq_base & GITS_CBASER_ADDR_MASK)
        | ((CMD_QUEUE_PAGES - 1) & GITS_CBASER_SIZE_MASK)
        | attr_bits(
            dma_noncoherent,
            GITS_CBASER_SHAREABILITY_SHIFT,
            GITS_CBASER_INNER_CACHE_SHIFT,
            GITS_CBASER_OUTER_CACHE_SHIFT,
        )
        | GITS_CBASER_VALID
}

fn build_baser(
    slot: &BaserSlot,
    base: u64,
    pages: u32,
    dma_noncoherent: bool,
) -> Result<u64> {
    if slot.entry_size == 0 || slot.entry_size > 32 {
        return Err("ITS BASER invalid entry size");
    }
    if pages == 0 || pages > 256 {
        return Err("ITS BASER invalid page count");
    }
    Ok((base & GITS_BASER_ADDR_MASK)
        | (u64::from(slot.table_type) << GITS_BASER_TYPE_SHIFT)
        | (u64::from(slot.entry_size - 1) << GITS_BASER_ENTRY_SIZE_SHIFT)
        | (u64::from(pages - 1) & 0xff)
        | attr_bits(
            dma_noncoherent,
            GITS_BASER_SHAREABILITY_SHIFT,
            GITS_BASER_INNER_CACHE_SHIFT,
            GITS_BASER_OUTER_CACHE_SHIFT,
        )
        | GITS_BASER_VALID)
}

fn cmd_word0(opcode: u8, device_id: Option<u32>) -> u64 {
    let devid = match device_id {
        Some(id) => u64::from(id) << CMD_DEVICE_ID_SHIFT,
        None => 0,
    };
    (u64::from(opcode) & CMD_OPCODE_MASK) | devid
}

/// MAPD: device_id, ITT address, Size field (log2(ITEs) - 1), Valid.
pub fn encode_mapd(device_id: u32, itt_addr: u64, size: u8, valid: bool) -> [u64; 4] {
    [
        cmd_word0(GITS_CMD_MAPD, Some(device_id)),
        u64::from(size) & CMD_SIZE_MASK,
        (itt_addr & CMD_ITT_ADDR_MASK) | if valid { CMD_VALID } else { 0 },
        0,
    ]
}

/// MAPC: collection id, redistributor target address, Valid.
pub fn encode_mapc(collection: u16, target_addr: u64, valid: bool) -> [u64; 4] {
    [
        cmd_word0(GITS_CMD_MAPC, None),
        0,
        (u64::from(collection) & CMD_COLLECTION_MASK)
            | (target_addr & CMD_TARGET_ADDR_MASK)
            | if valid { CMD_VALID } else { 0 },
        0,
    ]
}

/// MAPTI: device_id, event/phys ids, collection id.
pub fn encode_mapti(
    device_id: u32,
    event_id: u32,
    phys_id: u32,
    collection: u16,
) -> [u64; 4] {
    [
        cmd_word0(GITS_CMD_MAPTI, Some(device_id)),
        u64::from(event_id) | (u64::from(phys_id) << 32),
        u64::from(collection) & CMD_COLLECTION_MASK,
        0,
    ]
}

/// INV: invalidate one device/event mapping.
pub fn encode_inv(device_id: u32, event_id: u32) -> [u64; 4] {
    [cmd_word0(GITS_CMD_INV, Some(device_id)), u64::from(event_id), 0, 0]
}

/// INVALL: invalidate all mappings in a collection.
pub fn encode_invall(collection: u16) -> [u64; 4] {
    [
        cmd_word0(GITS_CMD_INVALL, None),
        0,
        u64::from(collection) & CMD_COLLECTION_MASK,
        0,
    ]
}

/// SYNC: wait for ITS command completion targeting a redistributor.
pub fn encode_sync(target_addr: u64) -> [u64; 4] {
    [
        cmd_word0(GITS_CMD_SYNC, None),
        0,
        target_addr & CMD_TARGET_ADDR_MASK,
        0,
    ]
}

/// MSI-X doorbell: physical address and event id for GITS_TRANSLATER.
pub fn msix_doorbell(its_base: u64, event_id: u32) -> (u64, u32) {
    (its_base + GITS_TRANSLATER, event_id)
}

pub struct Its<R: ItsRegs, D: ItsDma> {
    regs: R,
    dma: D,
    its_base: u64,
    dma_noncoherent: bool,
    typer: u64,
    device_slot: BaserSlot,
    collection_slot: BaserSlot,
    lpi_table_base: u64,
    cmdq_base: u64,
    cwriter_offset: u32,
}

impl<R: ItsRegs, D: ItsDma> Its<R, D> {
    pub fn new(regs: R, dma: D, its_base: u64, dma_noncoherent: bool) -> Result<Self> {
        let cmdq_base = dma.cmdq_base();
        let device_base = dma.device_table_base();
        let collection_base = dma.collection_table_base();
        let lpi_table_base = dma.lpi_table_base();
        for base in [cmdq_base, device_base, collection_base, lpi_table_base] {
            if base & (ITS_PAGE_SIZE - 1) != 0 {
                return Err("ITS DMA base not 4K aligned");
            }
        }

        let typer = regs.read64(GITS_TYPER);
        let slots = discover_tables(&regs)?;

        let ctlr = regs.read32(GITS_CTLR);
        if ctlr & GITS_CTLR_ENABLE != 0 {
            regs.write32(GITS_CTLR, ctlr & !GITS_CTLR_ENABLE);
        }
        regs.write64(GITS_CBASER, build_cbaser(cmdq_base, dma_noncoherent));
        let device_baser =
            build_baser(&slots.device, device_base, DEVICE_TABLE_PAGES, dma_noncoherent)?;
        regs.write64(
            GITS_BASER + slots.device.slot * GITS_BASER_STRIDE,
            device_baser,
        );
        let collection_baser = build_baser(
            &slots.collection,
            collection_base,
            COLLECTION_TABLE_PAGES,
            dma_noncoherent,
        )?;
        regs.write64(
            GITS_BASER + slots.collection.slot * GITS_BASER_STRIDE,
            collection_baser,
        );
        regs.write32(GITS_CWRITER, 0);
        regs.write32(
            GITS_CTLR,
            (ctlr & !GITS_CTLR_ENABLE) | GITS_CTLR_ENABLE,
        );

        Ok(Self {
            regs,
            dma,
            its_base,
            dma_noncoherent,
            typer,
            device_slot: slots.device,
            collection_slot: slots.collection,
            lpi_table_base,
            cmdq_base,
            cwriter_offset: 0,
        })
    }

    pub fn typer(&self) -> u64 {
        self.typer
    }

    pub fn device_slot(&self) -> BaserSlot {
        self.device_slot
    }

    pub fn collection_slot(&self) -> BaserSlot {
        self.collection_slot
    }

    pub fn lpi_table_base(&self) -> u64 {
        self.lpi_table_base
    }

    pub fn dma_noncoherent(&self) -> bool {
        self.dma_noncoherent
    }

    pub fn cwriter_offset(&self) -> u32 {
        self.cwriter_offset
    }

    pub fn msix_doorbell(&self, event_id: u32) -> (u64, u32) {
        crate::gicv3_its::msix_doorbell(self.its_base, event_id)
    }

    fn drain(&self, target: u32) -> Result<()> {
        for _ in 0..DRAIN_POLL_LIMIT {
            let raw = self.regs.read32(GITS_CREADR);
            if raw & CREADR_STALLED != 0 {
                return Err("ITS command queue stalled");
            }
            if (raw & CREADR_OFFSET_MASK) == target {
                return Ok(());
            }
        }
        Err("ITS command queue drain timeout")
    }

    pub fn submit(&mut self, cmd: [u64; 4]) -> Result<()> {
        let offset = self.cwriter_offset;
        let raw = self.regs.read32(GITS_CREADR);
        if raw & CREADR_STALLED != 0 {
            return Err("ITS command queue stalled");
        }
        let creadr = raw & CREADR_OFFSET_MASK;
        let next = (offset + ITS_CMD_SIZE as u32) % CMD_QUEUE_SIZE as u32;
        if next == creadr {
            return Err("ITS command queue full");
        }

        let entry_phys = self.cmdq_base + u64::from(offset);
        for (i, word) in cmd.iter().enumerate() {
            self.dma
                .write64(entry_phys + (i as u64) * 8, *word);
        }
        self.dma.sync_for_device(entry_phys, ITS_CMD_SIZE);
        self.dma.fence(Ordering::Release);
        self.regs.write32(GITS_CWRITER, next);
        self.cwriter_offset = next;
        self.drain(next)
    }

    pub fn mapd(
        &mut self,
        device_id: u32,
        itt_addr: u64,
        size: u8,
        valid: bool,
    ) -> Result<()> {
        self.submit(encode_mapd(device_id, itt_addr, size, valid))
    }

    pub fn mapc(
        &mut self,
        collection: u16,
        target_addr: u64,
        valid: bool,
    ) -> Result<()> {
        self.submit(encode_mapc(collection, target_addr, valid))
    }

    pub fn mapti(
        &mut self,
        device_id: u32,
        event_id: u32,
        phys_id: u32,
        collection: u16,
    ) -> Result<()> {
        self.submit(encode_mapti(device_id, event_id, phys_id, collection))
    }

    pub fn inv(&mut self, device_id: u32, event_id: u32) -> Result<()> {
        self.submit(encode_inv(device_id, event_id))
    }

    pub fn invall(&mut self, collection: u16) -> Result<()> {
        self.submit(encode_invall(collection))
    }

    pub fn sync(&mut self, target_addr: u64) -> Result<()> {
        self.submit(encode_sync(target_addr))
    }
}
