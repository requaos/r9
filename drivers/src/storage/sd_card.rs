//! Portable SD card bring-up over the shared SDHCI core.

use port::Result;

use super::sdhci::{
    BusVoltage, BusWidth, Command, Response, ResponseType, Sdhci, SdhciDma, SdhciRegs,
};

pub const SD_BLOCK_SIZE: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SdCardConfig {
    pub init_divider: u16,
    pub run_divider: u16,
    pub max_acmd41_polls: usize,
    pub acmd41_delay_us: u32,
}

impl Default for SdCardConfig {
    fn default() -> Self {
        Self { init_divider: 0x200, run_divider: 4, max_acmd41_polls: 200, acmd41_delay_us: 10_000 }
    }
}

pub trait CardDelay {
    fn delay_us(&self, us: u32);
}

pub struct NoCardDelay;

impl CardDelay for NoCardDelay {
    fn delay_us(&self, _us: u32) {}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SdCardInfo {
    pub rca: u16,
    pub high_capacity: bool,
    pub sectors: u64,
    pub bus_width: u8,
    pub cid: [u32; 4],
    pub csd: [u32; 4],
    pub mbr: [u8; SD_BLOCK_SIZE],
}

/// Decode an SD CSD v2.0 R2 response into 512-byte sectors.
///
/// The SDHCI R2 response omits the trailing CRC byte: SD bits [69:48] sit at
/// SDHCI word(1)[29:8], and CSD_STRUCTURE bits [127:126] sit at
/// word(3)[23:22] as used by the existing BCM2711 SDHCI bring-up.
pub fn decode_csd_sectors(csd: &Response) -> Result<u64> {
    let version = (csd.word(3) >> 22) & 0x3;
    if version != 1 {
        return Err("sd: unsupported CSD version");
    }
    let c_size = u64::from((csd.word(1) >> 8) & 0x3F_FFFF);
    Ok((c_size + 1) * 1024)
}

pub fn init_sd_card<R: SdhciRegs, D: SdhciDma, T: CardDelay>(
    host: &Sdhci<'_, R, D>,
    cfg: SdCardConfig,
    delay: &T,
) -> Result<SdCardInfo> {
    host.reset_all()?;
    host.set_bus_power(BusVoltage::V3_3)?;
    host.set_clock_divider(cfg.init_divider)?;
    host.go_idle_state()?;
    // CMD8: card version check; older cards reject it and that is fine.
    let _ = host.send_if_cond(1, 0xAA);

    let mut high_capacity = false;
    let mut ready = false;
    let mut failures = 0u32;
    let mut polls = 0usize;
    while polls < cfg.max_acmd41_polls {
        polls += 1;
        match host.sd_send_op_cond(0, 0x40FF_8000) {
            Ok(resp) => {
                failures = 0;
                let ocr = resp.word0();
                if ocr & (1 << 31) != 0 {
                    high_capacity = ocr & (1 << 30) != 0;
                    ready = true;
                    break;
                }
            }
            Err(_) => {
                failures += 1;
                if failures >= 8 {
                    break;
                }
            }
        }
        delay.delay_us(cfg.acmd41_delay_us);
    }
    if !ready {
        return Err("sd: card not ready");
    }

    let cid = host.all_send_cid()?;
    let rca = host.send_relative_addr()?;
    let csd = host.send_command(Command::new(9, u32::from(rca) << 16, ResponseType::R2))?;
    let sectors = decode_csd_sectors(&csd)?;
    host.select_card(rca)?;
    host.set_block_len(SD_BLOCK_SIZE as u32)?;
    host.set_clock_divider(cfg.run_divider)?;

    let mut bus_width = 4u8;
    if host.set_sd_bus_width_4bit(rca).is_err() {
        host.set_bus_width(BusWidth::Bits1)?;
        bus_width = 1;
    }

    let mut mbr = [0u8; SD_BLOCK_SIZE];
    if let Err(err) = host.read_blocks(0, SD_BLOCK_SIZE, &mut mbr) {
        if bus_width == 4 {
            let _ = host
                .app_cmd(rca)
                .and_then(|_| host.send_command(Command::new(6, 0, ResponseType::R1)));
            host.set_bus_width(BusWidth::Bits1)?;
            bus_width = 1;
            host.read_blocks(0, SD_BLOCK_SIZE, &mut mbr)?;
        } else {
            return Err(err);
        }
    }

    Ok(SdCardInfo { rca, high_capacity, sectors, bus_width, cid: cid.raw(), csd: csd.raw(), mbr })
}
