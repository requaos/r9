//! Synopsys DesignWare DW-MSHC SD/SDIO host controller (RK3588 SDIO/SDMMC).

use crate::Result;

pub const DESC_LEN: usize = 16;
pub const MAX_DESC_LEN: usize = 0x1000;
pub const MAX_DESC_COUNT: usize = 256;
pub const DEFAULT_POLL_LIMIT: usize = 100_000;

pub const CTRL: usize = 0x00;
pub const PWREN: usize = 0x04;
pub const CLKDIV: usize = 0x08;
pub const CLKENA: usize = 0x10;
pub const TMOUT: usize = 0x14;
pub const CTYPE: usize = 0x18;
pub const BLKSIZ: usize = 0x1C;
pub const BYTCNT: usize = 0x20;
pub const INTMASK: usize = 0x24;
pub const CMDARG: usize = 0x28;
pub const CMD: usize = 0x2C;
pub const RESP0: usize = 0x30;
pub const RESP1: usize = 0x34;
pub const RESP2: usize = 0x38;
pub const RESP3: usize = 0x3C;
pub const MINTSTS: usize = 0x40;
pub const RINTSTS: usize = 0x44;
pub const STATUS: usize = 0x48;
pub const FIFOTH: usize = 0x4C;
pub const PLDMND: usize = 0x60;
pub const UHS_REG: usize = 0x74;
pub const BMOD: usize = 0x80;
pub const DBADDR: usize = 0x88;
pub const IDSTS: usize = 0x8C;
pub const IDINTEN: usize = 0x90;
pub const FIFO_BASE: usize = 0x200;

pub const CTRL_CONTROLLER_RESET: u32 = 1 << 0;
pub const CTRL_FIFO_RESET: u32 = 1 << 1;
pub const CTRL_DMA_RESET: u32 = 1 << 2;
pub const CTRL_INT_ENABLE: u32 = 1 << 4;
pub const CTRL_USE_IDMAC: u32 = 1 << 25;

pub const PWREN_POWER_ENABLE: u32 = 1 << 0;
pub const CLKDIV_MASK: u32 = 0xFF;
pub const CLKENA_CCLK_ENABLE: u32 = 1 << 0;
pub const CTYPE_1BIT: u32 = 0;
pub const CTYPE_4BIT: u32 = 1 << 0;
pub const CTYPE_8BIT: u32 = 1 << 16;
pub const BLKSIZ_SIZE_MASK: u32 = 0xFFFF;
pub const DEFAULT_TIMEOUT: u32 = 0xFFFF_FFFF;

pub const CMD_INDEX_MASK: u32 = 0x3F;
pub const CMD_RESP_EXP: u32 = 1 << 6;
pub const CMD_RESP_LONG: u32 = 1 << 7;
pub const CMD_RESP_CRC: u32 = 1 << 8;
pub const CMD_DATA_EXP: u32 = 1 << 9;
pub const CMD_DATA_WRITE: u32 = 1 << 10;
pub const CMD_WAIT_PRVDATA: u32 = 1 << 13;
pub const CMD_UPDATE_CLK: u32 = 1 << 21;
pub const CMD_USE_HOLD_REG: u32 = 1 << 29;
pub const CMD_START_CMD: u32 = 1 << 31;

pub const RINTSTS_CD: u32 = 1 << 0;
pub const RINTSTS_RE: u32 = 1 << 1;
pub const RINTSTS_CMD_DONE: u32 = 1 << 2;
pub const RINTSTS_DTO: u32 = 1 << 3;
pub const RINTSTS_TXDR: u32 = 1 << 4;
pub const RINTSTS_RXDR: u32 = 1 << 5;
pub const RINTSTS_RCRC: u32 = 1 << 6;
pub const RINTSTS_DCRC: u32 = 1 << 7;
pub const RINTSTS_RTO: u32 = 1 << 8;
pub const RINTSTS_DRTO: u32 = 1 << 9;
pub const RINTSTS_HTO: u32 = 1 << 10;
pub const RINTSTS_FRUN: u32 = 1 << 11;
pub const RINTSTS_HLE: u32 = 1 << 12;
pub const RINTSTS_SBE: u32 = 1 << 13;
pub const RINTSTS_ACD: u32 = 1 << 14;
pub const RINTSTS_EBE: u32 = 1 << 15;
pub const RINTSTS_SDIO_INT: u32 = 1 << 16;

pub const RINTSTS_CMD_ERRORS: u32 = RINTSTS_RE | RINTSTS_RCRC | RINTSTS_RTO | RINTSTS_HLE;
pub const RINTSTS_DATA_ERRORS: u32 =
    RINTSTS_DCRC | RINTSTS_DRTO | RINTSTS_HTO | RINTSTS_FRUN | RINTSTS_SBE | RINTSTS_EBE;
pub const RINTSTS_ERRORS: u32 = RINTSTS_CMD_ERRORS | RINTSTS_DATA_ERRORS;

pub const STATUS_DATA_BUSY: u32 = 1 << 9;
pub const STATUS_FIFO_COUNT_SHIFT: u32 = 17;
pub const STATUS_FIFO_COUNT_MASK: u32 = 0x1FF << STATUS_FIFO_COUNT_SHIFT;

pub const UHS_VOLT_18V: u32 = 1 << 0;

pub const BMOD_SWR: u32 = 1 << 0;
pub const BMOD_FB: u32 = 1 << 1;
pub const BMOD_DE: u32 = 1 << 7;

pub const PLDMND_POLL: u32 = 1;

pub const IDSTS_TI: u32 = 1 << 0;
pub const IDSTS_RI: u32 = 1 << 1;
pub const IDSTS_FBE: u32 = 1 << 2;
pub const IDSTS_DU: u32 = 1 << 4;
pub const IDSTS_CES: u32 = 1 << 5;
pub const IDSTS_NI: u32 = 1 << 16;
pub const IDSTS_ERRORS: u32 = IDSTS_FBE | IDSTS_DU | IDSTS_CES;
pub const IDSTS_CLEAR_ALL: u32 = IDSTS_TI | IDSTS_RI | IDSTS_ERRORS | IDSTS_NI;
pub const IDINTEN_DEFAULT: u32 = IDSTS_TI | IDSTS_RI | IDSTS_NI;

pub const DES0_DIC: u32 = 1 << 1;
pub const DES0_LAST: u32 = 1 << 2;
pub const DES0_FIRST: u32 = 1 << 3;
pub const DES0_CHAIN: u32 = 1 << 4;
pub const DES0_ER: u32 = 1 << 5;
pub const DES0_CES: u32 = 1 << 30;
pub const DES0_OWN: u32 = 1 << 31;
pub const DES1_BS1_MASK: u32 = 0x1FFF;

pub const SDIO_CMD5_VDD_MASK: u32 = 0x00FF_FFFF;
pub const SDIO_CMD5_S18R: u32 = 1 << 24;

pub const SDIO_CMD52_WRITE: u32 = 1 << 31;
pub const SDIO_CMD52_FUNC_SHIFT: u32 = 28;
pub const SDIO_CMD52_FUNC_MASK: u32 = 0x7;
pub const SDIO_CMD52_RAW: u32 = 1 << 27;
pub const SDIO_CMD52_ADDR_SHIFT: u32 = 9;
pub const SDIO_CMD52_ADDR_MASK: u32 = 0x1FFFF;
pub const SDIO_CMD52_DATA_MASK: u32 = 0xFF;

pub const SDIO_CMD53_WRITE: u32 = 1 << 31;
pub const SDIO_CMD53_FUNC_SHIFT: u32 = 28;
pub const SDIO_CMD53_FUNC_MASK: u32 = 0x7;
pub const SDIO_CMD53_BLOCK_MODE: u32 = 1 << 27;
pub const SDIO_CMD53_INCR_ADDR: u32 = 1 << 26;
pub const SDIO_CMD53_ADDR_SHIFT: u32 = 9;
pub const SDIO_CMD53_ADDR_MASK: u32 = 0x1FFFF;
pub const SDIO_CMD53_COUNT_MASK: u32 = 0x1FF;

pub trait DwMshcRegs {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IdmacDesc {
    pub des0: u32,
    pub des1: u32,
    pub des2: u32,
    pub des3: u32,
}

impl IdmacDesc {
    pub const fn new(des0: u32, des1: u32, des2: u32, des3: u32) -> Self {
        Self { des0, des1, des2, des3 }
    }

    pub const fn own(&self) -> bool {
        self.des0 & DES0_OWN != 0
    }

    pub const fn card_error(&self) -> bool {
        self.des0 & DES0_CES != 0
    }

    pub const fn buffer_len(&self) -> usize {
        (self.des1 & DES1_BS1_MASK) as usize
    }
}

pub trait DwMshcDma {
    fn read_desc(&self, phys: u64) -> IdmacDesc;
    fn write_desc(&mut self, phys: u64, desc: IdmacDesc);
    fn sync_for_device(&self, phys: u64, len: usize);
    fn sync_for_cpu(&self, phys: u64, len: usize);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusWidth {
    Bit1,
    Bit4,
    Bit8,
}

impl BusWidth {
    pub const fn ctype(self) -> u32 {
        match self {
            Self::Bit1 => CTYPE_1BIT,
            Self::Bit4 => CTYPE_4BIT,
            Self::Bit8 => CTYPE_8BIT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BusConfig {
    pub bus_width: BusWidth,
    pub volt_1v8: bool,
    pub clk_div: u8,
    pub timeout: u32,
}

impl BusConfig {
    pub const fn new(bus_width: BusWidth, volt_1v8: bool, clk_div: u8) -> Self {
        Self { bus_width, volt_1v8, clk_div, timeout: DEFAULT_TIMEOUT }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponseType {
    None,
    Short,
    Long,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataDir {
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SdioCmd53 {
    pub write: bool,
    pub func: u8,
    pub block_mode: bool,
    pub incr_addr: bool,
    pub addr: u32,
    pub count: u16,
    pub block_size: u32,
}

impl SdioCmd53 {
    pub const fn arg(&self) -> u32 {
        sdio_cmd53_arg(
            self.write,
            self.func,
            self.block_mode,
            self.incr_addr,
            self.addr,
            self.count,
        )
    }

    pub const fn total_bytes(&self) -> u32 {
        let count = if self.count == 0 { 512 } else { self.count as u32 };
        if self.block_mode { self.block_size.saturating_mul(count) } else { count }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaSegment {
    pub phys: u64,
    pub len: usize,
}

impl DmaSegment {
    pub const fn new(phys: u64, len: usize) -> Self {
        Self { phys, len }
    }
}

pub const fn sdio_cmd5_arg(ocr: u32, s18r: bool) -> u32 {
    let mut arg = ocr & SDIO_CMD5_VDD_MASK;
    if s18r {
        arg |= SDIO_CMD5_S18R;
    }
    arg
}

pub const fn sdio_cmd52_arg(write: bool, func: u8, raw: bool, addr: u32, data: u8) -> u32 {
    let mut arg = (((func as u32) & SDIO_CMD52_FUNC_MASK) << SDIO_CMD52_FUNC_SHIFT)
        | ((addr & SDIO_CMD52_ADDR_MASK) << SDIO_CMD52_ADDR_SHIFT)
        | (data as u32);
    if write {
        arg |= SDIO_CMD52_WRITE;
    }
    if raw {
        arg |= SDIO_CMD52_RAW;
    }
    arg
}

pub const fn sdio_cmd53_arg(
    write: bool,
    func: u8,
    block_mode: bool,
    incr_addr: bool,
    addr: u32,
    count: u16,
) -> u32 {
    let mut arg = (((func as u32) & SDIO_CMD53_FUNC_MASK) << SDIO_CMD53_FUNC_SHIFT)
        | ((addr & SDIO_CMD53_ADDR_MASK) << SDIO_CMD53_ADDR_SHIFT)
        | ((count as u32) & SDIO_CMD53_COUNT_MASK);
    if write {
        arg |= SDIO_CMD53_WRITE;
    }
    if block_mode {
        arg |= SDIO_CMD53_BLOCK_MODE;
    }
    if incr_addr {
        arg |= SDIO_CMD53_INCR_ADDR;
    }
    arg
}

pub const fn sdio_r5_data(resp: u32) -> u8 {
    (resp & SDIO_CMD52_DATA_MASK) as u8
}

pub struct DwMshc<R, D> {
    regs: R,
    dma: D,
    poll_limit: usize,
}

impl<R: DwMshcRegs, D: DwMshcDma> DwMshc<R, D> {
    pub fn new(regs: R, dma: D) -> Self {
        Self { regs, dma, poll_limit: DEFAULT_POLL_LIMIT }
    }

    pub fn with_poll_limit(regs: R, dma: D, poll_limit: usize) -> Self {
        Self { regs, dma, poll_limit: poll_limit.max(1) }
    }

    pub fn poll_limit(&self) -> usize {
        self.poll_limit
    }

    fn wait_bits_clear(&self, off: usize, mask: u32, msg: &'static str) -> Result<()> {
        for _ in 0..self.poll_limit {
            if self.regs.read32(off) & mask == 0 {
                return Ok(());
            }
        }
        Err(msg)
    }

    fn reset_bit(&self, bit: u32, msg: &'static str) -> Result<()> {
        let val = self.regs.read32(CTRL) | bit;
        self.regs.write32(CTRL, val);
        self.wait_bits_clear(CTRL, bit, msg)
    }

    pub fn reset(&self) -> Result<()> {
        self.reset_bit(CTRL_CONTROLLER_RESET, "dw_mshc: controller reset timeout")?;
        self.reset_bit(CTRL_FIFO_RESET, "dw_mshc: FIFO reset timeout")?;
        self.reset_bit(CTRL_DMA_RESET, "dw_mshc: DMA reset timeout")?;
        self.regs.write32(RINTSTS, 0xFFFF_FFFF);
        Ok(())
    }

    pub fn update_clock(&self) -> Result<()> {
        self.regs.write32(CMD, CMD_UPDATE_CLK | CMD_WAIT_PRVDATA | CMD_START_CMD);
        self.wait_bits_clear(CMD, CMD_UPDATE_CLK, "dw_mshc: clock update timeout")
    }

    pub fn set_power(&self, enable: bool) {
        let val = self.regs.read32(PWREN);
        let val = if enable { val | PWREN_POWER_ENABLE } else { val & !PWREN_POWER_ENABLE };
        self.regs.write32(PWREN, val);
    }

    pub fn set_bus_width(&self, width: BusWidth) {
        self.regs.write32(CTYPE, width.ctype());
    }

    pub fn set_uhs_1v8(&self, enable: bool) {
        let val = self.regs.read32(UHS_REG);
        let val = if enable { val | UHS_VOLT_18V } else { val & !UHS_VOLT_18V };
        self.regs.write32(UHS_REG, val);
    }

    pub fn set_clock_div(&self, div: u8) -> Result<()> {
        self.regs.write32(CLKDIV, u32::from(div) & CLKDIV_MASK);
        self.update_clock()
    }

    pub fn set_clock_enable(&self, enable: bool) -> Result<()> {
        let val = self.regs.read32(CLKENA);
        let val = if enable { val | CLKENA_CCLK_ENABLE } else { val & !CLKENA_CCLK_ENABLE };
        self.regs.write32(CLKENA, val);
        self.update_clock()
    }

    pub fn enable_interrupts(&self, enable: bool) {
        let val = self.regs.read32(CTRL);
        let val = if enable { val | CTRL_INT_ENABLE } else { val & !CTRL_INT_ENABLE };
        self.regs.write32(CTRL, val);
    }

    pub fn set_timeout(&self, timeout: u32) {
        self.regs.write32(TMOUT, timeout);
    }

    pub fn set_fifoth(&self, fifoth: u32) {
        self.regs.write32(FIFOTH, fifoth);
    }

    pub fn init(&self, cfg: BusConfig) -> Result<()> {
        self.reset()?;
        self.set_timeout(cfg.timeout);
        self.set_power(true);
        self.set_bus_width(cfg.bus_width);
        self.set_uhs_1v8(cfg.volt_1v8);
        self.set_clock_div(cfg.clk_div)?;
        self.set_clock_enable(true)?;
        self.enable_interrupts(true);
        Ok(())
    }

    fn status_error(status: u32) -> &'static str {
        if status & RINTSTS_RTO != 0 {
            return "dw_mshc: response timeout";
        }
        if status & RINTSTS_DRTO != 0 {
            return "dw_mshc: data timeout";
        }
        if status & RINTSTS_RCRC != 0 {
            return "dw_mshc: response CRC error";
        }
        if status & RINTSTS_DCRC != 0 {
            return "dw_mshc: data CRC error";
        }
        if status & RINTSTS_RE != 0 {
            return "dw_mshc: response error";
        }
        "dw_mshc: command error"
    }

    pub fn send_command(
        &self,
        index: u8,
        arg: u32,
        response: ResponseType,
        check_crc: bool,
        data: Option<DataDir>,
    ) -> Result<[u32; 4]> {
        let mut cmd = u32::from(index & 0x3F) | CMD_USE_HOLD_REG;
        match response {
            ResponseType::None => {}
            ResponseType::Short => cmd |= CMD_RESP_EXP,
            ResponseType::Long => cmd |= CMD_RESP_EXP | CMD_RESP_LONG,
        }
        if check_crc {
            cmd |= CMD_RESP_CRC;
        }
        if let Some(dir) = data {
            cmd |= CMD_DATA_EXP | CMD_WAIT_PRVDATA;
            if dir == DataDir::Write {
                cmd |= CMD_DATA_WRITE;
            }
        }
        self.start_command(cmd, arg, response)
    }

    fn start_command(&self, cmd: u32, arg: u32, response: ResponseType) -> Result<[u32; 4]> {
        self.regs.write32(CMDARG, arg);
        if cmd & CMD_WAIT_PRVDATA != 0 {
            let mut idle = false;
            for _ in 0..self.poll_limit {
                if self.regs.read32(STATUS) & STATUS_DATA_BUSY == 0 {
                    idle = true;
                    break;
                }
            }
            if !idle {
                return Err("dw_mshc: card busy timeout");
            }
        }
        self.regs.write32(CMD, cmd | CMD_START_CMD);
        let mut status = 0u32;
        let mut done = false;
        for _ in 0..self.poll_limit {
            status = self.regs.read32(RINTSTS);
            if status & RINTSTS_ERRORS != 0 {
                break;
            }
            if status & RINTSTS_CMD_DONE != 0 {
                done = true;
                break;
            }
        }
        let ack = status & (RINTSTS_CMD_DONE | RINTSTS_ERRORS);
        if ack != 0 {
            self.regs.write32(RINTSTS, ack);
        }
        if status & RINTSTS_ERRORS != 0 {
            return Err(Self::status_error(status));
        }
        if !done {
            return Err("dw_mshc: command timeout");
        }
        let mut resp = [0u32; 4];
        match response {
            ResponseType::None => {}
            ResponseType::Short => resp[0] = self.regs.read32(RESP0),
            ResponseType::Long => {
                resp[0] = self.regs.read32(RESP0);
                resp[1] = self.regs.read32(RESP1);
                resp[2] = self.regs.read32(RESP2);
                resp[3] = self.regs.read32(RESP3);
            }
        }
        Ok(resp)
    }

    pub fn sd_cmd0(&self) -> Result<()> {
        self.send_command(0, 0, ResponseType::None, false, None).map(|_| ())
    }

    pub fn sd_cmd3(&self) -> Result<[u32; 4]> {
        self.send_command(3, 0, ResponseType::Short, true, None)
    }

    pub fn sd_cmd7(&self, rca: u16) -> Result<[u32; 4]> {
        self.send_command(7, u32::from(rca) << 16, ResponseType::Short, true, None)
    }

    pub fn sd_cmd17(&self, arg: u32) -> Result<[u32; 4]> {
        self.send_command(17, arg, ResponseType::Short, true, Some(DataDir::Read))
    }

    pub fn sd_cmd24(&self, arg: u32) -> Result<[u32; 4]> {
        self.send_command(24, arg, ResponseType::Short, true, Some(DataDir::Write))
    }

    fn set_block_regs(&self, blksiz: u32, bytcnt: u32) {
        self.regs.write32(BLKSIZ, blksiz & BLKSIZ_SIZE_MASK);
        self.regs.write32(BYTCNT, bytcnt);
    }

    fn wait_fifo(&self, bit: u32, msg: &'static str) -> Result<()> {
        for _ in 0..self.poll_limit {
            let status = self.regs.read32(RINTSTS);
            if status & RINTSTS_ERRORS != 0 {
                let ack = status & (RINTSTS_DTO | bit | RINTSTS_ERRORS);
                self.regs.write32(RINTSTS, ack);
                return Err(Self::status_error(status));
            }
            if status & bit != 0 {
                return Ok(());
            }
        }
        Err(msg)
    }

    fn finish_data(&self, fifo_bit: u32) -> Result<()> {
        let mut status = 0u32;
        let mut done = false;
        for _ in 0..self.poll_limit {
            status = self.regs.read32(RINTSTS);
            if status & RINTSTS_ERRORS != 0 {
                break;
            }
            if status & RINTSTS_DTO != 0 {
                done = true;
                break;
            }
        }
        let ack = status & (RINTSTS_DTO | fifo_bit | RINTSTS_ERRORS);
        if ack != 0 {
            self.regs.write32(RINTSTS, ack);
        }
        if status & RINTSTS_ERRORS != 0 {
            return Err(Self::status_error(status));
        }
        if !done {
            return Err("dw_mshc: data timeout");
        }
        for _ in 0..self.poll_limit {
            if self.regs.read32(STATUS) & STATUS_DATA_BUSY == 0 {
                return Ok(());
            }
        }
        Err("dw_mshc: card busy timeout")
    }

    pub fn pio_write(&self, data: &[u8]) -> Result<()> {
        for chunk in data.chunks(4) {
            self.wait_fifo(RINTSTS_TXDR, "dw_mshc: TX FIFO timeout")?;
            let mut word = 0u32;
            for (i, b) in chunk.iter().enumerate() {
                word |= u32::from(*b) << (i * 8);
            }
            self.regs.write32(FIFO_BASE, word);
        }
        self.finish_data(RINTSTS_TXDR)
    }

    pub fn pio_read(&self, out: &mut [u8]) -> Result<()> {
        for chunk in out.chunks_mut(4) {
            self.wait_fifo(RINTSTS_RXDR, "dw_mshc: RX FIFO timeout")?;
            let word = self.regs.read32(FIFO_BASE);
            let bytes = word.to_le_bytes();
            for (dst, src) in chunk.iter_mut().zip(bytes.iter()) {
                *dst = *src;
            }
        }
        self.finish_data(RINTSTS_RXDR)
    }

    pub fn read_block(&self, arg: u32, buf: &mut [u8]) -> Result<()> {
        if buf.is_empty() || buf.len() > BLKSIZ_SIZE_MASK as usize {
            return Err("dw_mshc: invalid block length");
        }
        self.set_block_regs(buf.len() as u32, buf.len() as u32);
        self.sd_cmd17(arg)?;
        self.pio_read(buf)
    }

    pub fn write_block(&self, arg: u32, data: &[u8]) -> Result<()> {
        if data.is_empty() || data.len() > BLKSIZ_SIZE_MASK as usize {
            return Err("dw_mshc: invalid block length");
        }
        self.set_block_regs(data.len() as u32, data.len() as u32);
        self.sd_cmd24(arg)?;
        self.pio_write(data)
    }

    pub fn sdio_cmd5(&self, ocr: u32, s18r: bool) -> Result<[u32; 4]> {
        self.send_command(5, sdio_cmd5_arg(ocr, s18r), ResponseType::Short, false, None)
    }

    pub fn sdio_cmd52(&self, write: bool, func: u8, raw: bool, addr: u32, data: u8) -> Result<u32> {
        let resp = self.send_command(
            52,
            sdio_cmd52_arg(write, func, raw, addr, data),
            ResponseType::Short,
            true,
            None,
        )?;
        Ok(resp[0])
    }

    pub fn sdio_cmd53_pio(&self, req: SdioCmd53, data: &mut [u8]) -> Result<()> {
        let total = req.total_bytes();
        if data.len() != total as usize {
            return Err("dw_mshc: transfer length mismatch");
        }
        if req.block_mode {
            if req.block_size == 0 {
                return Err("dw_mshc: zero block size");
            }
            self.set_block_regs(req.block_size, total);
        } else {
            self.set_block_regs(total, total);
        }
        let dir = if req.write { DataDir::Write } else { DataDir::Read };
        self.send_command(53, req.arg(), ResponseType::Short, true, Some(dir))?;
        if req.write { self.pio_write(data) } else { self.pio_read(data) }
    }

    pub fn sdio_cmd53_dma(
        &mut self,
        req: SdioCmd53,
        ring_phys: u64,
        segments: &[DmaSegment],
    ) -> Result<()> {
        let total = req.total_bytes();
        if Self::segment_total(segments)? != total as usize {
            return Err("dw_mshc: transfer length mismatch");
        }
        if req.block_mode {
            if req.block_size == 0 {
                return Err("dw_mshc: zero block size");
            }
            self.set_block_regs(req.block_size, total);
        } else {
            self.set_block_regs(total, total);
        }
        let dir = if req.write { DataDir::Write } else { DataDir::Read };
        let desc_count = self.prepare_idmac(ring_phys, segments)?;
        self.kick_idmac();
        if let Err(err) = self.send_command(53, req.arg(), ResponseType::Short, true, Some(dir)) {
            self.stop_idmac();
            return Err(err);
        }
        self.wait_idmac(ring_phys, segments, desc_count, dir)
    }

    pub fn enable_sdio_int(&self, enable: bool) {
        let mask = self.regs.read32(INTMASK);
        let mask = if enable { mask | RINTSTS_SDIO_INT } else { mask & !RINTSTS_SDIO_INT };
        self.regs.write32(INTMASK, mask);
    }

    pub fn sdio_int_pending(&self) -> bool {
        self.regs.read32(RINTSTS) & RINTSTS_SDIO_INT != 0
    }

    pub fn ack_sdio_int(&self) {
        self.regs.write32(RINTSTS, RINTSTS_SDIO_INT);
    }

    fn segment_total(segments: &[DmaSegment]) -> Result<usize> {
        if segments.is_empty() {
            return Err("dw_mshc: no DMA segments");
        }
        let mut total = 0usize;
        for seg in segments {
            if seg.len == 0 {
                return Err("dw_mshc: zero-length DMA segment");
            }
            total = total.checked_add(seg.len).ok_or("dw_mshc: DMA length overflow")?;
        }
        Ok(total)
    }

    fn prepare_idmac(&mut self, ring_phys: u64, segments: &[DmaSegment]) -> Result<usize> {
        let total_len = Self::segment_total(segments)?;
        if total_len == 0 {
            return Err("dw_mshc: no DMA segments");
        }
        if ring_phys > u64::from(u32::MAX) {
            return Err("dw_mshc: DMA address exceeds 32 bits");
        }
        let mut desc_count = 0usize;
        for seg in segments {
            if seg.phys > u64::from(u32::MAX) {
                return Err("dw_mshc: DMA address exceeds 32 bits");
            }
            let end =
                seg.phys.checked_add(seg.len as u64).ok_or("dw_mshc: DMA address overflow")?;
            if end > u64::from(u32::MAX) + 1 {
                return Err("dw_mshc: DMA address exceeds 32 bits");
            }
            let chunks = seg.len.div_ceil(MAX_DESC_LEN);
            desc_count = desc_count.checked_add(chunks).ok_or("dw_mshc: too many descriptors")?;
            if desc_count > MAX_DESC_COUNT {
                return Err("dw_mshc: too many descriptors");
            }
        }
        let ring_len = (desc_count * DESC_LEN) as u64;
        let ring_end = ring_phys.checked_add(ring_len).ok_or("dw_mshc: DMA address overflow")?;
        if ring_end > u64::from(u32::MAX) + 1 {
            return Err("dw_mshc: DMA address exceeds 32 bits");
        }

        let mut index = 0usize;
        for seg in segments {
            let mut offset = 0usize;
            while offset < seg.len {
                let chunk = (seg.len - offset).min(MAX_DESC_LEN);
                let desc_phys = ring_phys + (index as u64) * DESC_LEN as u64;
                let is_first = index == 0;
                let is_last = index + 1 == desc_count;
                let mut des0 = DES0_OWN;
                if !is_last {
                    des0 |= DES0_CHAIN | DES0_DIC;
                }
                if is_first {
                    des0 |= DES0_FIRST;
                }
                if is_last {
                    des0 |= DES0_LAST;
                }
                let next_phys = if is_last { 0 } else { desc_phys + DESC_LEN as u64 };
                let desc = IdmacDesc {
                    des0,
                    des1: chunk as u32 & DES1_BS1_MASK,
                    des2: (seg.phys + offset as u64) as u32,
                    des3: next_phys as u32,
                };
                self.dma.write_desc(desc_phys, desc);
                index += 1;
                offset += chunk;
            }
        }

        self.dma.sync_for_device(ring_phys, desc_count * DESC_LEN);
        for seg in segments {
            self.dma.sync_for_device(seg.phys, seg.len);
        }

        self.reset_bit(CTRL_DMA_RESET, "dw_mshc: DMA reset timeout")?;
        let bmod = self.regs.read32(BMOD);
        self.regs.write32(BMOD, bmod | BMOD_SWR);
        self.wait_bits_clear(BMOD, BMOD_SWR, "dw_mshc: IDMAC reset timeout")?;
        self.regs.write32(IDSTS, IDSTS_CLEAR_ALL);
        self.regs.write32(IDINTEN, IDINTEN_DEFAULT);
        self.regs.write32(DBADDR, ring_phys as u32);
        let ctrl = self.regs.read32(CTRL) | CTRL_USE_IDMAC;
        self.regs.write32(CTRL, ctrl);
        let bmod = self.regs.read32(BMOD) | BMOD_FB | BMOD_DE;
        self.regs.write32(BMOD, bmod);
        Ok(desc_count)
    }

    fn kick_idmac(&self) {
        self.regs.write32(PLDMND, PLDMND_POLL);
    }

    fn stop_idmac(&self) {
        let ctrl = self.regs.read32(CTRL) & !CTRL_USE_IDMAC;
        self.regs.write32(CTRL, ctrl);
        self.regs.write32(BMOD, 0);
    }

    fn wait_idmac(
        &self,
        ring_phys: u64,
        segments: &[DmaSegment],
        desc_count: usize,
        dir: DataDir,
    ) -> Result<()> {
        let want = match dir {
            DataDir::Read => IDSTS_RI,
            DataDir::Write => IDSTS_TI,
        };
        let mut idsts = 0u32;
        let mut done = false;
        for _ in 0..self.poll_limit {
            idsts = self.regs.read32(IDSTS);
            if idsts & IDSTS_ERRORS != 0 {
                break;
            }
            if idsts & want != 0 {
                done = true;
                break;
            }
        }
        let ack = idsts & IDSTS_CLEAR_ALL;
        if ack != 0 {
            self.regs.write32(IDSTS, ack);
        }
        if idsts & IDSTS_ERRORS != 0 {
            if idsts & IDSTS_FBE != 0 {
                return Err("dw_mshc: IDMAC fatal bus error");
            }
            if idsts & IDSTS_DU != 0 {
                return Err("dw_mshc: IDMAC descriptor unavailable");
            }
            return Err("dw_mshc: IDMAC card error");
        }
        if !done {
            return Err("dw_mshc: IDMAC timeout");
        }
        self.dma.sync_for_cpu(ring_phys, desc_count * DESC_LEN);
        for seg in segments {
            self.dma.sync_for_cpu(seg.phys, seg.len);
        }
        for i in 0..desc_count {
            let desc = self.dma.read_desc(ring_phys + (i as u64) * DESC_LEN as u64);
            if desc.card_error() {
                return Err("dw_mshc: IDMAC card error");
            }
        }
        Ok(())
    }

    pub fn idmac_transfer(
        &mut self,
        ring_phys: u64,
        dir: DataDir,
        segments: &[DmaSegment],
    ) -> Result<()> {
        let desc_count = self.prepare_idmac(ring_phys, segments)?;
        self.kick_idmac();
        self.wait_idmac(ring_phys, segments, desc_count, dir)
    }
}
