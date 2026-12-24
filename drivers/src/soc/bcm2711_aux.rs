//! BCM2711 auxiliary drivers: GPIO/pinmux, RNG200 TRNG, PM watchdog, and
//! VideoCore mailbox property tag encoders/parsers.

use port::Result;

pub const BCM2711_GPIO_BASE: usize = 0xFE20_0000;
pub const BCM2711_RNG_BASE: usize = 0xFE10_4000;
pub const BCM2711_PM_BASE: usize = 0xFE10_0000;

pub trait Mmio32 {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

impl<T: Mmio32 + ?Sized> Mmio32 for &T {
    fn read32(&self, off: usize) -> u32 {
        (**self).read32(off)
    }

    fn write32(&self, off: usize, val: u32) {
        (**self).write32(off, val);
    }
}

// ---------------------------------------------------------------------------
// GPIO / pinmux
// ---------------------------------------------------------------------------

pub const GPIO_PINS: usize = 58;
pub const GPFSEL0: usize = 0x00;
pub const GPFSEL1: usize = 0x04;
pub const GPFSEL2: usize = 0x08;
pub const GPFSEL3: usize = 0x0C;
pub const GPFSEL4: usize = 0x10;
pub const GPFSEL5: usize = 0x14;
pub const GPSET0: usize = 0x1C;
pub const GPSET1: usize = 0x20;
pub const GPCLR0: usize = 0x28;
pub const GPCLR1: usize = 0x2C;
pub const GPLEV0: usize = 0x34;
pub const GPLEV1: usize = 0x38;
pub const GPIO_PUP_PDN_CNTRL_REG0: usize = 0xE4;
pub const GPIO_PUP_PDN_CNTRL_REG1: usize = 0xE8;
pub const GPIO_PUP_PDN_CNTRL_REG2: usize = 0xEC;
pub const GPIO_PUP_PDN_CNTRL_REG3: usize = 0xF0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PinPull {
    None = 0,
    PullUp = 1,
    PullDown = 2,
}

impl PinPull {
    pub const fn bits(self) -> u32 {
        self as u32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinFn(u8);

impl PinFn {
    pub const INPUT: Self = Self(0);
    pub const OUTPUT: Self = Self(1);
    pub const ALT5: Self = Self(2);
    pub const ALT4: Self = Self(3);
    pub const ALT0: Self = Self(4);
    pub const ALT1: Self = Self(5);
    pub const ALT2: Self = Self(6);
    pub const ALT3: Self = Self(7);

    pub const fn new(bits: u8) -> Result<Self> {
        if bits > 7 {
            return Err("bcm2711 gpio: fsel out of range");
        }
        Ok(Self(bits))
    }

    pub const fn bits(self) -> u8 {
        self.0
    }
}

pub struct Gpio<M: Mmio32> {
    mmio: M,
}

impl<M: Mmio32> Gpio<M> {
    pub const fn new(mmio: M) -> Self {
        Self { mmio }
    }

    fn validate_pin(pin: usize) -> Result<()> {
        if pin >= GPIO_PINS {
            return Err("bcm2711 gpio: pin out of range");
        }
        Ok(())
    }

    fn bank_bit(pin: usize) -> Result<(usize, u32)> {
        Self::validate_pin(pin)?;
        Ok((pin / 32, 1u32 << (pin % 32)))
    }

    fn fsel_addr_shift(pin: usize) -> Result<(usize, u32)> {
        Self::validate_pin(pin)?;
        Ok((GPFSEL0 + (pin / 10) * 4, ((pin % 10) * 3) as u32))
    }

    fn pull_addr_shift(pin: usize) -> Result<(usize, u32)> {
        Self::validate_pin(pin)?;
        Ok((GPIO_PUP_PDN_CNTRL_REG0 + (pin / 16) * 4, ((pin % 16) * 2) as u32))
    }

    pub fn get_fn(&self, pin: usize) -> Result<PinFn> {
        let (reg, shift) = Self::fsel_addr_shift(pin)?;
        let bits = ((self.mmio.read32(reg) >> shift) & 0x7) as u8;
        Ok(PinFn(bits))
    }

    pub fn set_fn(&self, pin: usize, func: PinFn) -> Result<()> {
        let (reg, shift) = Self::fsel_addr_shift(pin)?;
        let mask = 0x7u32 << shift;
        let old = self.mmio.read32(reg);
        self.mmio.write32(reg, (old & !mask) | (u32::from(func.bits()) << shift));
        Ok(())
    }

    pub fn set(&self, pin: usize) -> Result<()> {
        let (bank, bit) = Self::bank_bit(pin)?;
        self.mmio.write32(GPSET0 + bank * 4, bit);
        Ok(())
    }

    pub fn clear(&self, pin: usize) -> Result<()> {
        let (bank, bit) = Self::bank_bit(pin)?;
        self.mmio.write32(GPCLR0 + bank * 4, bit);
        Ok(())
    }

    pub fn get(&self, pin: usize) -> Result<bool> {
        let (bank, bit) = Self::bank_bit(pin)?;
        Ok(self.mmio.read32(GPLEV0 + bank * 4) & bit != 0)
    }

    pub fn get_pull(&self, pin: usize) -> Result<PinPull> {
        let (reg, shift) = Self::pull_addr_shift(pin)?;
        match (self.mmio.read32(reg) >> shift) & 0x3 {
            0 => Ok(PinPull::None),
            1 => Ok(PinPull::PullUp),
            2 => Ok(PinPull::PullDown),
            _ => Err("bcm2711 gpio: invalid pull encoding"),
        }
    }

    pub fn set_pull(&self, pin: usize, pull: PinPull) -> Result<()> {
        let (reg, shift) = Self::pull_addr_shift(pin)?;
        let mask = 0x3u32 << shift;
        let old = self.mmio.read32(reg);
        self.mmio.write32(reg, (old & !mask) | (pull.bits() << shift));
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// RNG200 TRNG
// ---------------------------------------------------------------------------

pub const RNG_CTRL: usize = 0x00;
pub const RNG_FIFO_DATA: usize = 0x20;
pub const RNG_FIFO_COUNT: usize = 0x24;
pub const RNG_CTRL_ENABLE: u32 = 1;
pub const RNG_FIFO_COUNT_MASK: u32 = 0xFF;
pub const RNG_MAX_POLLS: usize = 10_000;

pub struct Rng200<M: Mmio32> {
    mmio: M,
}

impl<M: Mmio32> Rng200<M> {
    pub const fn new(mmio: M) -> Self {
        Self { mmio }
    }

    pub fn rng_init(&mut self) {
        let ctrl = self.mmio.read32(RNG_CTRL);
        self.mmio.write32(RNG_CTRL, ctrl | RNG_CTRL_ENABLE);
    }

    fn next_word(&self) -> Result<u32> {
        for _ in 0..RNG_MAX_POLLS {
            if self.mmio.read32(RNG_FIFO_COUNT) & RNG_FIFO_COUNT_MASK != 0 {
                return Ok(self.mmio.read32(RNG_FIFO_DATA));
            }
        }
        Err("bcm2711 rng: fifo timeout")
    }

    pub fn rng_u32(&mut self) -> Result<u32> {
        self.next_word()
    }

    pub fn rng_fill(&mut self, out: &mut [u8]) -> Result<()> {
        for chunk in out.chunks_mut(4) {
            let word = self.next_word()?;
            let bytes = word.to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// PM watchdog / reboot
// ---------------------------------------------------------------------------

pub const PM_RSTC: usize = 0x1C;
pub const PM_WDOG: usize = 0x24;
pub const PM_PASSWORD: u32 = 0x5A00_0000;
const PM_PASSWORD_FIELD_MASK: u32 = 0xFF00_0000;
pub const PM_RSTC_WRCFG_MASK: u32 = 0x30;
pub const PM_RSTC_WRCFG_CLEAR: u32 = 0x00;
pub const PM_RSTC_WRCFG_FULL_RESET: u32 = 0x20;
pub const PM_WDOG_TIME_SET: u32 = 0x000F_FFFF;
pub const PM_WDOG_MASK: u32 = PM_WDOG_TIME_SET;
pub const PM_WDOG_MAX_TICKS: u32 = PM_WDOG_TIME_SET;
pub const PM_REBOOT_TICKS: u32 = 10;

pub struct PmWatchdog<M: Mmio32> {
    mmio: M,
}

impl<M: Mmio32> PmWatchdog<M> {
    pub const fn new(mmio: M) -> Self {
        Self { mmio }
    }

    fn wdog_value(ticks: u32) -> Result<u32> {
        if ticks > PM_WDOG_MAX_TICKS {
            return Err("bcm2711 pm: watchdog ticks out of range");
        }
        Ok(PM_PASSWORD | ticks)
    }

    fn rstc_write(&self, cfg: u32) {
        let old = self.mmio.read32(PM_RSTC);
        let kept = old & !(PM_PASSWORD_FIELD_MASK | PM_RSTC_WRCFG_MASK);
        self.mmio.write32(PM_RSTC, PM_PASSWORD | kept | (cfg & PM_RSTC_WRCFG_MASK));
    }

    pub fn pm_wdog_set(&self, ticks: u32) -> Result<()> {
        self.mmio.write32(PM_WDOG, Self::wdog_value(ticks)?);
        Ok(())
    }

    pub fn pm_wdog_kick(&self, ticks: u32) -> Result<()> {
        self.mmio.write32(PM_WDOG, Self::wdog_value(ticks)?);
        Ok(())
    }

    pub fn pm_wdog_disarm(&self) {
        self.mmio.write32(PM_WDOG, PM_PASSWORD);
        self.rstc_write(PM_RSTC_WRCFG_CLEAR);
    }

    pub fn pm_reboot(&self) {
        self.mmio.write32(PM_WDOG, PM_PASSWORD | PM_REBOOT_TICKS);
        self.rstc_write(PM_RSTC_WRCFG_FULL_RESET);
    }

    pub fn pm_wdog_remaining(&self) -> u32 {
        self.mmio.read32(PM_WDOG) & PM_WDOG_TIME_SET
    }
}

// ---------------------------------------------------------------------------
// VideoCore mailbox property tags
// ---------------------------------------------------------------------------

pub const MBOX_REQUEST: u32 = 0x0000_0000;
pub const MBOX_RESPONSE_BIT: u32 = 0x8000_0000;
pub const MBOX_END_TAG: u32 = 0x0000_0000;
pub const VC_BUS_ALIAS_MASK: u32 = 0xC000_0000;
pub const ARM_PHYS_MASK: u32 = !VC_BUS_ALIAS_MASK;

pub const TAG_GET_BOARD_MAC: u32 = 0x0001_0003;
pub const TAG_SET_POWER_STATE: u32 = 0x0002_8001;
pub const TAG_SET_GPIO_STATE: u32 = 0x0003_8041;
pub const TAG_SET_GPIO_CONFIG: u32 = 0x0003_8043;
pub const TAG_GET_CLOCK_RATE: u32 = 0x0003_0002;
pub const TAG_NOTIFY_XHCI_RESET: u32 = 0x0003_0058;
pub const TAG_ALLOCATE_BUFFER: u32 = 0x0004_0001;
pub const TAG_GET_PITCH: u32 = 0x0004_0008;
pub const TAG_SET_PHYS_SIZE: u32 = 0x0004_8003;
pub const TAG_SET_VIRT_SIZE: u32 = 0x0004_8004;
pub const TAG_SET_DEPTH: u32 = 0x0004_8005;
pub const TAG_SET_PIXEL_ORDER: u32 = 0x0004_8006;
pub const TAG_SET_VIRTUAL_OFFSET: u32 = 0x0004_8009;

pub const PIXEL_ORDER_BGR: u32 = 0;
pub const PIXEL_ORDER_RGB: u32 = 1;
pub const FRAMEBUFFER_ALIGNMENT: u32 = 4096;

pub struct PropertyBuilder<'a> {
    buf: &'a mut [u32],
    words: usize,
}

impl<'a> PropertyBuilder<'a> {
    pub fn new(buf: &'a mut [u32]) -> Result<Self> {
        if buf.len() < 3 {
            return Err("bcm2711 mbox: buffer too small");
        }
        buf[0] = 0;
        buf[1] = MBOX_REQUEST;
        Ok(Self { buf, words: 2 })
    }

    /// Append a tag. `value_size` is the byte capacity of the payload and
    /// `request_len` the number of request bytes; payload is padded to words.
    pub fn push_tag(
        &mut self,
        id: u32,
        value_size: u32,
        request_len: u32,
        payload: &[u32],
    ) -> Result<()> {
        if request_len > value_size {
            return Err("bcm2711 mbox: request length exceeds value buffer");
        }
        let payload_words = (value_size as usize).div_ceil(4);
        if payload.len() != payload_words {
            return Err("bcm2711 mbox: payload length mismatch");
        }
        let need = 3usize.checked_add(payload_words).ok_or("bcm2711 mbox: buffer too small")?;
        let end = self.words.checked_add(need).ok_or("bcm2711 mbox: buffer too small")?;
        if end > self.buf.len() {
            return Err("bcm2711 mbox: buffer too small");
        }
        let base = self.words;
        self.buf[base] = id;
        self.buf[base + 1] = value_size;
        self.buf[base + 2] = request_len;
        for (i, &word) in payload.iter().enumerate() {
            self.buf[base + 3 + i] = word;
        }
        let rem = (value_size % 4) as usize;
        if rem != 0 {
            let mask = (1u32 << (rem * 8)) - 1;
            self.buf[base + 3 + payload_words - 1] &= mask;
        }
        self.words = end;
        Ok(())
    }

    pub fn finish(self) -> Result<usize> {
        let end = self.words.checked_add(1).ok_or("bcm2711 mbox: buffer too small")?;
        if end > self.buf.len() {
            return Err("bcm2711 mbox: buffer too small");
        }
        self.buf[self.words] = MBOX_END_TAG;
        let bytes = end * 4;
        self.buf[0] = bytes as u32;
        Ok(bytes)
    }
}

struct TagView<'a> {
    id: u32,
    value_size: u32,
    code: u32,
    payload: &'a [u32],
}

fn response_words(buf: &[u32]) -> Result<usize> {
    if buf.len() < 2 {
        return Err("bcm2711 mbox: truncated buffer");
    }
    let size = buf[0] as usize;
    if size < 8 || !size.is_multiple_of(4) {
        return Err("bcm2711 mbox: invalid buffer size");
    }
    if size > buf.len() * 4 {
        return Err("bcm2711 mbox: truncated buffer");
    }
    if buf[1] & MBOX_RESPONSE_BIT == 0 {
        return Err("bcm2711 mbox: request failed");
    }
    Ok(size / 4)
}

fn walk_tags<'a>(buf: &'a [u32], mut visit: impl FnMut(TagView<'a>) -> Result<()>) -> Result<()> {
    let words = response_words(buf)?;
    let mut idx = 2;
    loop {
        if idx >= words {
            return Err("bcm2711 mbox: missing end tag");
        }
        let id = buf[idx];
        if id == MBOX_END_TAG {
            return Ok(());
        }
        if words - idx < 3 {
            return Err("bcm2711 mbox: truncated tag header");
        }
        let value_size = buf[idx + 1];
        let code = buf[idx + 2];
        if code & MBOX_RESPONSE_BIT == 0 {
            return Err("bcm2711 mbox: tag failed");
        }
        if (code & !MBOX_RESPONSE_BIT) > value_size {
            return Err("bcm2711 mbox: tag response exceeds buffer");
        }
        let payload_words = (value_size as usize).div_ceil(4);
        let start = idx + 3;
        let end = start.checked_add(payload_words).ok_or("bcm2711 mbox: truncated tag payload")?;
        if end > words {
            return Err("bcm2711 mbox: truncated tag payload");
        }
        visit(TagView { id, value_size, code, payload: &buf[start..end] })?;
        idx = end;
    }
}

fn require_tag(tag: &TagView<'_>, min_bytes: usize) -> Result<()> {
    if (tag.value_size as usize) < min_bytes || tag.payload.len() * 4 < min_bytes {
        return Err("bcm2711 mbox: tag buffer too small");
    }
    if ((tag.code & !MBOX_RESPONSE_BIT) as usize) < min_bytes {
        return Err("bcm2711 mbox: short tag response");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FbInfo {
    pub phys_addr: u32,
    pub size: u32,
    pub pitch: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
}

pub fn build_framebuffer_request(
    buf: &mut [u32],
    width: u32,
    height: u32,
    depth: u32,
) -> Result<usize> {
    build_framebuffer_request_virtual(buf, width, height, width, height, depth)
}

/// Build a framebuffer request whose virtual surface may be taller than the
/// physical display, enabling mailbox `SET_VIRTUAL_OFFSET` page flipping.
pub fn build_framebuffer_request_virtual(
    buf: &mut [u32],
    width: u32,
    height: u32,
    virt_width: u32,
    virt_height: u32,
    depth: u32,
) -> Result<usize> {
    if width == 0 || height == 0 || virt_width == 0 || virt_height == 0 || depth == 0 {
        return Err("bcm2711 mbox: invalid framebuffer geometry");
    }
    let mut b = PropertyBuilder::new(buf)?;
    b.push_tag(TAG_SET_PHYS_SIZE, 8, 8, &[width, height])?;
    b.push_tag(TAG_SET_VIRT_SIZE, 8, 8, &[virt_width, virt_height])?;
    b.push_tag(TAG_SET_DEPTH, 4, 4, &[depth])?;
    b.push_tag(TAG_SET_PIXEL_ORDER, 4, 4, &[PIXEL_ORDER_RGB])?;
    b.push_tag(TAG_SET_VIRTUAL_OFFSET, 8, 8, &[0, 0])?;
    b.push_tag(TAG_ALLOCATE_BUFFER, 8, 8, &[FRAMEBUFFER_ALIGNMENT, 0])?;
    b.push_tag(TAG_GET_PITCH, 4, 0, &[0])?;
    b.finish()
}

pub fn parse_framebuffer_response(buf: &[u32]) -> Result<FbInfo> {
    let mut phys_size = None;
    let mut virt_size_seen = false;
    let mut depth = None;
    let mut pixel_order_seen = false;
    let mut alloc = None;
    let mut pitch = None;

    walk_tags(buf, |tag| {
        match tag.id {
            TAG_SET_PHYS_SIZE => {
                require_tag(&tag, 8)?;
                phys_size = Some((tag.payload[0], tag.payload[1]));
            }
            TAG_SET_VIRT_SIZE => {
                require_tag(&tag, 8)?;
                virt_size_seen = true;
            }
            TAG_SET_DEPTH => {
                require_tag(&tag, 4)?;
                depth = Some(tag.payload[0]);
            }
            TAG_SET_PIXEL_ORDER => {
                require_tag(&tag, 4)?;
                pixel_order_seen = true;
            }
            TAG_ALLOCATE_BUFFER => {
                require_tag(&tag, 8)?;
                alloc = Some((tag.payload[0], tag.payload[1]));
            }
            TAG_GET_PITCH => {
                require_tag(&tag, 4)?;
                pitch = Some(tag.payload[0]);
            }
            _ => {}
        }
        Ok(())
    })?;

    let (width, height) = phys_size.ok_or("bcm2711 mbox: missing phys size tag")?;
    if !virt_size_seen {
        return Err("bcm2711 mbox: missing virt size tag");
    }
    let depth = depth.ok_or("bcm2711 mbox: missing depth tag")?;
    if !pixel_order_seen {
        return Err("bcm2711 mbox: missing pixel order tag");
    }
    let (base, size) = alloc.ok_or("bcm2711 mbox: missing allocate buffer tag")?;
    let pitch = pitch.ok_or("bcm2711 mbox: missing pitch tag")?;
    Ok(FbInfo { phys_addr: base & ARM_PHYS_MASK, size, pitch, width, height, depth })
}

pub fn build_board_mac_request(buf: &mut [u32]) -> Result<usize> {
    let mut b = PropertyBuilder::new(buf)?;
    b.push_tag(TAG_GET_BOARD_MAC, 8, 0, &[0, 0])?;
    b.finish()
}

pub fn parse_board_mac_response(buf: &[u32]) -> Result<[u8; 6]> {
    let mut mac = None;
    walk_tags(buf, |tag| {
        if tag.id == TAG_GET_BOARD_MAC {
            require_tag(&tag, 6)?;
            let w0 = tag.payload[0];
            let w1 = tag.payload[1];
            mac = Some([
                w0 as u8,
                (w0 >> 8) as u8,
                (w0 >> 16) as u8,
                (w0 >> 24) as u8,
                w1 as u8,
                (w1 >> 8) as u8,
            ]);
        }
        Ok(())
    })?;
    mac.ok_or("bcm2711 mbox: missing board mac tag")
}

pub fn build_clock_rate_request(buf: &mut [u32], clock_id: u32) -> Result<usize> {
    let mut b = PropertyBuilder::new(buf)?;
    b.push_tag(TAG_GET_CLOCK_RATE, 4, 4, &[clock_id])?;
    b.finish()
}

pub fn parse_clock_rate_response(buf: &[u32]) -> Result<u32> {
    let mut rate = None;
    walk_tags(buf, |tag| {
        if tag.id == TAG_GET_CLOCK_RATE {
            require_tag(&tag, 4)?;
            rate = Some(tag.payload[0]);
        }
        Ok(())
    })?;
    rate.ok_or("bcm2711 mbox: missing clock rate tag")
}

pub fn build_set_power_state_request(buf: &mut [u32], device_id: u32, state: u32) -> Result<usize> {
    if state > 1 {
        return Err("bcm2711 mbox: invalid power state");
    }
    let mut b = PropertyBuilder::new(buf)?;
    b.push_tag(TAG_SET_POWER_STATE, 8, 8, &[device_id, state])?;
    b.finish()
}

pub fn parse_set_power_state_response(buf: &[u32]) -> Result<()> {
    let mut seen = false;
    walk_tags(buf, |tag| {
        if tag.id == TAG_SET_POWER_STATE {
            require_tag(&tag, 8)?;
            seen = true;
        }
        Ok(())
    })?;
    if !seen {
        return Err("bcm2711 mbox: missing power state tag");
    }
    Ok(())
}

pub fn build_set_gpio_state_request(
    buf: &mut [u32],
    gpio: u32,
    state: u32,
) -> Result<usize> {
    if state > 1 {
        return Err("bcm2711 mbox: invalid gpio state");
    }
    let mut b = PropertyBuilder::new(buf)?;
    b.push_tag(TAG_SET_GPIO_STATE, 8, 0, &[gpio, state])?;
    b.finish()
}

pub fn parse_set_gpio_state_response(buf: &[u32]) -> Result<()> {
    let mut seen = false;
    walk_tags(buf, |tag| {
        if tag.id == TAG_SET_GPIO_STATE {
            require_tag(&tag, 4)?;
            seen = true;
        }
        Ok(())
    })?;
    if !seen {
        return Err("bcm2711 mbox: missing gpio state tag");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn build_set_gpio_config_request(
    buf: &mut [u32],
    gpio: u32,
    direction: u32,
    polarity: u32,
    term_en: u32,
    term_pull_up: u32,
    state: u32,
) -> Result<usize> {
    if direction > 1 || polarity > 1 || term_en > 1 || term_pull_up > 1 || state > 1 {
        return Err("bcm2711 mbox: invalid gpio config");
    }
    let mut b = PropertyBuilder::new(buf)?;
    b.push_tag(
        TAG_SET_GPIO_CONFIG,
        24,
        0,
        &[gpio, direction, polarity, term_en, term_pull_up, state],
    )?;
    b.finish()
}

pub fn parse_set_gpio_config_response(buf: &[u32]) -> Result<()> {
    let mut seen = false;
    walk_tags(buf, |tag| {
        if tag.id == TAG_SET_GPIO_CONFIG {
            require_tag(&tag, 4)?;
            seen = true;
        }
        Ok(())
    })?;
    if !seen {
        return Err("bcm2711 mbox: missing gpio config tag");
    }
    Ok(())
}

pub fn build_notify_xhci_reset(buf: &mut [u32]) -> Result<usize> {
    let mut b = PropertyBuilder::new(buf)?;
    b.push_tag(TAG_NOTIFY_XHCI_RESET, 4, 4, &[0])?;
    b.finish()
}
