use std::collections::{BTreeMap, VecDeque};

use crate::Result;
use crate::brcmfmac::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Cmd52Read(u8, u32),
    Cmd52Write(u8, u32, u8),
    Cmd53Read { func: u8, addr: u32, incr: bool, block_mode: bool, len: usize },
    Cmd53Write { func: u8, addr: u32, incr: bool, block_mode: bool, len: usize },
    Delay(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DcmdReq {
    cmd: u32,
    len: u32,
    flags: u32,
    set: bool,
    req_id: u16,
    payload: Vec<u8>,
}

struct MockSdio {
    regs: BTreeMap<(u8, u32), u8>,
    sbwin: u32,
    bp: BTreeMap<u32, u8>,
    ram_base: u32,
    ram: Vec<u8>,
    f2_rx: VecDeque<Vec<u8>>,
    f2_rx_pos: usize,
    f2_tx: Vec<Vec<u8>>,
    bp_writes: Vec<(u32, Vec<u8>)>,
    dcmd_reqs: Vec<DcmdReq>,
    log: Vec<Op>,
    clock_stall: bool,
    f2_ready_on_cr4_release: bool,
    auto_reply: bool,
    fail_reply: bool,
    cr4_stuck: bool,
    credit_window: u8,
    cr4_reset_reg: u32,
    mac: [u8; 6],
}

impl MockSdio {
    fn new() -> Self {
        let mut m = Self {
            regs: BTreeMap::new(),
            sbwin: 0,
            bp: BTreeMap::new(),
            ram_base: BCM43456_SOCRAM_BASE,
            ram: vec![0u8; BCM43456_SOCRAM_SIZE as usize],
            f2_rx: VecDeque::new(),
            f2_rx_pos: 0,
            f2_tx: Vec::new(),
            bp_writes: Vec::new(),
            dcmd_reqs: Vec::new(),
            log: Vec::new(),
            clock_stall: false,
            f2_ready_on_cr4_release: true,
            auto_reply: true,
            fail_reply: false,
            cr4_stuck: false,
            credit_window: 8,
            cr4_reset_reg: BCM43456_CR4_WRAP_BASE + BCMA_RESET_CTL,
            mac: [0x02, 0x00, 0x00, 0x00, 0x00, 0x01],
        };
        m.set_reg(SDIO_FUNC0, CCCR_IORX, IORX_FUNC1);
        m.set_bp32(CHIPCOMMON_CHIPID, 0x4345);
        m
    }

    fn reg(&self, func: u8, addr: u32) -> u8 {
        *self.regs.get(&(func, addr)).unwrap_or(&0)
    }

    fn set_reg(&mut self, func: u8, addr: u32, val: u8) {
        self.regs.insert((func, addr), val);
    }

    fn ram_offset(&self, addr: u32) -> Option<usize> {
        let off = addr.checked_sub(self.ram_base)? as usize;
        if off < self.ram.len() { Some(off) } else { None }
    }

    fn bp_read_byte(&self, addr: u32) -> u8 {
        match self.ram_offset(addr) {
            Some(off) => self.ram[off],
            None => *self.bp.get(&addr).unwrap_or(&0),
        }
    }

    fn bp_write_byte(&mut self, addr: u32, val: u8) {
        match self.ram_offset(addr) {
            Some(off) => self.ram[off] = val,
            None => {
                self.bp.insert(addr, val);
            }
        }
    }

    fn bp_read32(&self, addr: u32) -> u32 {
        u32::from_le_bytes([
            self.bp_read_byte(addr),
            self.bp_read_byte(addr.wrapping_add(1)),
            self.bp_read_byte(addr.wrapping_add(2)),
            self.bp_read_byte(addr.wrapping_add(3)),
        ])
    }

    fn set_bp32(&mut self, addr: u32, val: u32) {
        for (i, &b) in val.to_le_bytes().iter().enumerate() {
            self.bp_write_byte(addr.wrapping_add(i as u32), b);
        }
    }

    fn push_f2_rx(&mut self, frame: Vec<u8>) {
        self.f2_rx.push_back(frame);
    }

    fn handle_f2_tx(&mut self, frame: &[u8]) {
        if frame.len() < SDPCM_HDR_LEN {
            return;
        }
        let Ok(hdr) = SdpcmHeader::parse(&frame[..SDPCM_HDR_LEN]) else {
            return;
        };
        if hdr.channel != SDPCM_CONTROL_CHANNEL {
            return;
        }
        let payload = &frame[usize::from(hdr.data_off)..];
        if payload.len() < BCDC_CTRL_HDR_LEN {
            return;
        }
        let Ok(ctrl) = BcdcCtrlHeader::parse(&payload[..BCDC_CTRL_HDR_LEN]) else {
            return;
        };
        let data = &payload[BCDC_CTRL_HDR_LEN..];
        self.dcmd_reqs.push(DcmdReq {
            cmd: ctrl.cmd,
            len: ctrl.len,
            flags: ctrl.flags,
            set: ctrl.is_set(),
            req_id: ctrl.req_id(),
            payload: data.to_vec(),
        });
        if !self.auto_reply {
            return;
        }
        let mut reply_data = Vec::new();
        if !self.fail_reply && ctrl.cmd == BRCMF_C_GET_VAR && data.starts_with(b"cur_etheraddr\0") {
            reply_data = self.mac.to_vec();
        }
        let flags = if self.fail_reply {
            (u32::from(ctrl.req_id()) << BCDC_DCMD_ID_SHIFT) | BCDC_DCMD_ERROR
        } else {
            u32::from(ctrl.req_id()) << BCDC_DCMD_ID_SHIFT
        };
        let status = if self.fail_reply { 1 } else { 0 };
        let rhdr = BcdcCtrlHeader { cmd: ctrl.cmd, len: reply_data.len() as u32, flags, status };
        let mut rpayload = rhdr.encode().to_vec();
        rpayload.extend_from_slice(&reply_data);
        let shdr = SdpcmHeader {
            len: (SDPCM_HDR_LEN + rpayload.len()) as u16,
            seq: 0,
            channel: SDPCM_CONTROL_CHANNEL,
            next_len: 0,
            data_off: SDPCM_HDR_LEN as u8,
            flow_ctrl: 0,
            max_seq: hdr.seq.wrapping_add(self.credit_window),
        };
        let mut reply = shdr.encode().to_vec();
        reply.extend_from_slice(&rpayload);
        self.push_f2_rx(reply);
    }
}

impl SdioBus for MockSdio {
    fn cmd52_read(&mut self, func: u8, addr: u32) -> Result<u8> {
        self.log.push(Op::Cmd52Read(func, addr));
        Ok(self.reg(func, addr))
    }

    fn cmd52_write(&mut self, func: u8, addr: u32, val: u8) -> Result<()> {
        self.log.push(Op::Cmd52Write(func, addr, val));
        self.regs.insert((func, addr), val);
        if func == SDIO_FUNC1 {
            match addr {
                SBSDIO_FUNC1_SBADDRLOW => {
                    self.sbwin = (self.sbwin & 0xFFFF_00FF) | (u32::from(val) << 8);
                }
                SBSDIO_FUNC1_SBADDRMID => {
                    self.sbwin = (self.sbwin & 0xFF00_FFFF) | (u32::from(val) << 16);
                }
                SBSDIO_FUNC1_SBADDRHIGH => {
                    self.sbwin = (self.sbwin & 0x00FF_FFFF) | (u32::from(val) << 24);
                }
                SBSDIO_FUNC1_CHIPCLKCSR if !self.clock_stall => {
                    let mut status = self.reg(func, addr);
                    if val & SBSDIO_ALP_AVAIL_REQ != 0 {
                        status |= SBSDIO_ALP_AVAIL;
                    }
                    if val & SBSDIO_HT_AVAIL_REQ != 0 {
                        status |= SBSDIO_ALP_AVAIL | SBSDIO_HT_AVAIL;
                    }
                    self.regs.insert((func, addr), status);
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn cmd53_read(
        &mut self,
        func: u8,
        addr: u32,
        incr: bool,
        block_mode: bool,
        buf: &mut [u8],
    ) -> Result<()> {
        self.log.push(Op::Cmd53Read { func, addr, incr, block_mode, len: buf.len() });
        if func == SDIO_FUNC1 {
            let abs = self.sbwin + (addr & SBSDIO_SB_OFT_ADDR_MASK);
            if self.cr4_stuck && abs == self.cr4_reset_reg {
                for (i, b) in buf.iter_mut().enumerate() {
                    *b = u8::from(i == 0);
                }
                return Ok(());
            }
            for (i, b) in buf.iter_mut().enumerate() {
                *b = self.bp_read_byte(abs.wrapping_add(i as u32));
            }
            return Ok(());
        }
        if func == SDIO_FUNC2 {
            let mut filled = 0;
            if self.f2_rx.front().is_some_and(|frame| self.f2_rx_pos >= frame.len()) {
                self.f2_rx.pop_front();
                self.f2_rx_pos = 0;
            }
            if let Some(frame) = self.f2_rx.front() {
                let start = self.f2_rx_pos;
                let n = (frame.len() - start).min(buf.len());
                buf[..n].copy_from_slice(&frame[start..start + n]);
                filled = n;
                self.f2_rx_pos += n;
                if self.f2_rx_pos >= frame.len() {
                    self.f2_rx.pop_front();
                    self.f2_rx_pos = 0;
                }
            }
            for b in &mut buf[filled..] {
                *b = 0;
            }
        }
        Ok(())
    }

    fn cmd53_write(
        &mut self,
        func: u8,
        addr: u32,
        incr: bool,
        block_mode: bool,
        data: &[u8],
    ) -> Result<()> {
        self.log.push(Op::Cmd53Write { func, addr, incr, block_mode, len: data.len() });
        if func == SDIO_FUNC1 {
            let abs = self.sbwin + (addr & SBSDIO_SB_OFT_ADDR_MASK);
            for (i, &b) in data.iter().enumerate() {
                self.bp_write_byte(abs.wrapping_add(i as u32), b);
            }
            self.bp_writes.push((abs, data.to_vec()));
            if self.f2_ready_on_cr4_release
                && abs == self.cr4_reset_reg
                && data == &0u32.to_le_bytes()[..]
            {
                let iorx = self.reg(SDIO_FUNC0, CCCR_IORX);
                self.set_reg(SDIO_FUNC0, CCCR_IORX, iorx | F2_READY);
            }
            return Ok(());
        }
        if func == SDIO_FUNC2 {
            self.f2_tx.push(data.to_vec());
            self.handle_f2_tx(data);
        }
        Ok(())
    }

    fn delay_us(&mut self, us: u32) {
        self.log.push(Op::Delay(us));
    }
}

fn le32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn rx_sdpcm(seq: u8, channel: u8, flow_ctrl: u8, max_seq: u8, payload: &[u8]) -> Vec<u8> {
    let hdr = SdpcmHeader {
        len: (SDPCM_HDR_LEN + payload.len()) as u16,
        seq,
        channel,
        next_len: 0,
        data_off: SDPCM_HDR_LEN as u8,
        flow_ctrl,
        max_seq,
    };
    let mut frame = hdr.encode().to_vec();
    frame.extend_from_slice(payload);
    frame
}

fn control_reply_frame(
    cmd: u32,
    req_id: u16,
    error: bool,
    status: u32,
    data: &[u8],
    max_seq: u8,
) -> Vec<u8> {
    let flags = (u32::from(req_id) << BCDC_DCMD_ID_SHIFT) | if error { BCDC_DCMD_ERROR } else { 0 };
    let hdr = BcdcCtrlHeader { cmd, len: data.len() as u32, flags, status };
    let mut payload = hdr.encode().to_vec();
    payload.extend_from_slice(data);
    rx_sdpcm(0, SDPCM_CONTROL_CHANNEL, 0, max_seq, &payload)
}

fn eth_frame(extra: usize) -> Vec<u8> {
    let mut eth = vec![0u8; ETH_HDR_LEN];
    eth[0..6].copy_from_slice(&[0x02, 0x00, 0x00, 0x00, 0x00, 0x01]);
    eth[6..12].copy_from_slice(&[0x02, 0x00, 0x00, 0x00, 0x00, 0x02]);
    eth[12] = 0x08;
    eth[13] = 0x00;
    eth.extend((0..extra).map(|i| (i as u8).wrapping_mul(3)));
    eth
}

#[test]
fn sdio_init_configures_cccr_blocksizes_and_clock() {
    let mut d = Brcmf::new(MockSdio::new());
    d.init_sdio().unwrap();
    let m = d.bus();
    assert_eq!(m.reg(SDIO_FUNC0, CCCR_IOEX) & (IOEX_FUNC1 | IOEX_FUNC2), IOEX_FUNC1 | IOEX_FUNC2);
    assert_eq!(m.reg(SDIO_FUNC0, CCCR_BUS_IF_CTRL) & BUS_IF_CTRL_4BIT, BUS_IF_CTRL_4BIT);
    assert_eq!(m.reg(SDIO_FUNC0, CCCR_HIGH_SPEED) & HIGH_SPEED_ENABLE, HIGH_SPEED_ENABLE);
    let f1 = u16::from(m.reg(SDIO_FUNC0, FBR_FUNC1_BLOCK_SIZE_LO))
        | (u16::from(m.reg(SDIO_FUNC0, FBR_FUNC1_BLOCK_SIZE_HI)) << 8);
    let f2 = u16::from(m.reg(SDIO_FUNC0, FBR_FUNC2_BLOCK_SIZE_LO))
        | (u16::from(m.reg(SDIO_FUNC0, FBR_FUNC2_BLOCK_SIZE_HI)) << 8);
    assert_eq!(f1, SDIO_F1_BLOCK_SIZE);
    assert_eq!(f2, SDIO_F2_BLOCK_SIZE);
    assert_eq!(
        m.reg(SDIO_FUNC1, SBSDIO_FUNC1_CHIPCLKCSR) & (SBSDIO_ALP_AVAIL | SBSDIO_HT_AVAIL),
        SBSDIO_ALP_AVAIL | SBSDIO_HT_AVAIL
    );
    assert!(m.log.contains(&Op::Cmd52Write(
        SDIO_FUNC1,
        SBSDIO_FUNC1_CHIPCLKCSR,
        SBSDIO_FORCE_HW_CLKREQ_OFF | SBSDIO_ALP_AVAIL_REQ
    )));
    assert!(m.log.contains(&Op::Cmd52Write(
        SDIO_FUNC1,
        SBSDIO_FUNC1_CHIPCLKCSR,
        SBSDIO_HT_AVAIL_REQ
    )));
}

#[test]
fn clock_request_times_out_bounded() {
    let mut m = MockSdio::new();
    m.clock_stall = true;
    let cfg = BrcmfConfig { poll_limit: 4, poll_delay_us: 7, ..BrcmfConfig::default() };
    let mut d = Brcmf::with_config(m, cfg);
    assert!(d.init_sdio().is_err());
    let delays = d.bus().log.iter().filter(|op| **op == Op::Delay(7)).count();
    assert_eq!(delays, 4);
}

#[test]
fn backplane_window_switching_and_32bit_rw() {
    let mut m = MockSdio::new();
    m.set_bp32(CHIPCOMMON_CHIPID, 0x4345);
    let mut d = Brcmf::new(m);
    assert_eq!(d.backplane_read32(CHIPCOMMON_CHIPID).unwrap(), 0x4345);
    assert_eq!(d.current_backplane_window(), Some(CHIPCOMMON_BASE));
    {
        let m = d.bus();
        assert_eq!(m.reg(SDIO_FUNC1, SBSDIO_FUNC1_SBADDRLOW), 0x00);
        assert_eq!(m.reg(SDIO_FUNC1, SBSDIO_FUNC1_SBADDRMID), 0x00);
        assert_eq!(m.reg(SDIO_FUNC1, SBSDIO_FUNC1_SBADDRHIGH), 0x18);
        let last = m
            .log
            .iter()
            .rev()
            .find(|op| matches!(op, Op::Cmd53Read { func, .. } if *func == SDIO_FUNC1))
            .unwrap();
        assert_eq!(
            *last,
            Op::Cmd53Read {
                func: SDIO_FUNC1,
                addr: SBSDIO_SB_ACCESS_2_4B_FLAG,
                incr: false,
                block_mode: false,
                len: 4,
            }
        );
    }
    let addr = BCM43456_SOCRAM_BASE + 0x40;
    d.backplane_write32(addr, 0xCAFE_BABE).unwrap();
    assert_eq!(d.backplane_read32(addr).unwrap(), 0xCAFE_BABE);
    let m = d.bus();
    assert_eq!(m.reg(SDIO_FUNC1, SBSDIO_FUNC1_SBADDRLOW), 0x80);
    assert_eq!(m.reg(SDIO_FUNC1, SBSDIO_FUNC1_SBADDRMID), 0x19);
    assert_eq!(m.reg(SDIO_FUNC1, SBSDIO_FUNC1_SBADDRHIGH), 0x00);
    assert!(
        m.log.iter().any(|op| matches!(op, Op::Cmd53Write { func: SDIO_FUNC1, addr: 0x8040, .. }))
    );
    let low_writes = m
        .log
        .iter()
        .filter(|op| matches!(op, Op::Cmd52Write(SDIO_FUNC1, SBSDIO_FUNC1_SBADDRLOW, _)))
        .count();
    assert_eq!(low_writes, 2);
}

#[test]
fn backplane_bulk_rw_spans_windows() {
    let mut d = Brcmf::new(MockSdio::new());
    let addr = BCM43456_SOCRAM_BASE + 0x7FF0;
    let data: Vec<u8> = (0..32u8).collect();
    d.backplane_write(addr, &data).unwrap();
    let mut out = vec![0u8; data.len()];
    d.backplane_read(addr, &mut out).unwrap();
    assert_eq!(out, data);
    let m = d.bus();
    let writes = m
        .log
        .iter()
        .filter(|op| matches!(op, Op::Cmd53Write { func, .. } if *func == SDIO_FUNC1))
        .count();
    let reads = m
        .log
        .iter()
        .filter(|op| matches!(op, Op::Cmd53Read { func, .. } if *func == SDIO_FUNC1))
        .count();
    assert_eq!(writes, 2);
    assert_eq!(reads, 2);
}

#[test]
fn pack_nvram_strips_comments_blanks_and_pads() {
    let txt = b"# comment\n\n  boardrev=0x1234  \r\nmacaddr=00:11:22:33:44:55\nccode=US # inline\n";
    let packed = pack_nvram(txt);
    let mut expected = b"boardrev=0x1234\0macaddr=00:11:22:33:44:55\0ccode=US\0\0".to_vec();
    let len_words = (expected.len() / 4) as u32;
    let token = ((!len_words) << 16) | (len_words & 0xFFFF);
    expected.extend_from_slice(&token.to_le_bytes());
    assert_eq!(packed, expected);
    assert_eq!(packed.len(), 56);
    assert_eq!(le32(&packed[packed.len() - 4..]), 0xFFF2_000D);
}

#[test]
fn pack_nvram_footer_length_complement() {
    let packed = pack_nvram(b"a=1\n");
    assert_eq!(packed, vec![b'a', b'=', b'1', 0, 0, 0, 0, 0, 0x02, 0x00, 0xFD, 0xFF]);
    let footer = le32(&packed[packed.len() - 4..]);
    assert_eq!(footer & 0xFFFF, 2);
    assert_eq!(footer >> 16, !2u32 & 0xFFFF);
    assert!(packed[4..8].iter().all(|&b| b == 0));

    let empty = pack_nvram(b"# only comments\n\n");
    assert_eq!(empty, vec![0, 0, 0, 0, 0x01, 0x00, 0xFE, 0xFF]);
}

#[test]
fn probe_chip_checks_family() {
    let mut m = MockSdio::new();
    m.set_bp32(CHIPCOMMON_CHIPID, 0x4345);
    let mut d = Brcmf::new(m);
    assert_eq!(d.probe_chip().unwrap(), 0x4345);
    assert_eq!(d.chip_id(), Some(0x4345));

    let mut m2 = MockSdio::new();
    m2.set_bp32(CHIPCOMMON_CHIPID, 0x4330);
    let mut d2 = Brcmf::new(m2);
    assert!(d2.probe_chip().is_err());
    assert_eq!(d2.chip_id(), None);
}

#[test]
fn boot_uploads_firmware_nvram_and_releases_cr4() {
    let mut m = MockSdio::new();
    m.auto_reply = false;
    m.set_bp32(CHIPCOMMON_CHIPID, 0x4345);
    let mut fw = vec![0xAAu8; 2048];
    fw[..4].copy_from_slice(&0x1800u32.to_le_bytes());
    let nvram = b"boardrev=0x1234\nmacaddr=00:11:22:33:44:55\n";
    let packed = pack_nvram(nvram);
    let mut d = Brcmf::new(m);
    d.boot(&fw, nvram).unwrap();
    let nv_addr = d.nvram_address().unwrap();
    let expected_nv_addr = BCM43456_SOCRAM_BASE + BCM43456_SOCRAM_SIZE - packed.len() as u32;
    assert_eq!(nv_addr, expected_nv_addr);
    let m = d.bus();
    assert_eq!(&m.ram[..fw.len()], &fw[..]);
    let off = (nv_addr - BCM43456_SOCRAM_BASE) as usize;
    assert_eq!(&m.ram[off..off + packed.len()], &packed[..]);
    assert_eq!(m.bp_read32(0), 0x1800);

    let ioctl = BCM43456_CR4_WRAP_BASE + BCMA_IOCTL;
    let reset = BCM43456_CR4_WRAP_BASE + BCMA_RESET_CTL;
    assert_eq!(m.bp_read32(ioctl), BCMA_IOCTL_CLK);
    assert_eq!(m.bp_read32(reset), 0);
    let cr4_writes: Vec<(u32, u32)> = m
        .bp_writes
        .iter()
        .filter(|(a, _)| *a == ioctl || *a == reset)
        .map(|(a, v)| (*a, le32(v)))
        .collect();
    assert_eq!(
        cr4_writes,
        vec![
            (ioctl, ARMCR4_BCMA_IOCTL_CPUHALT | BCMA_IOCTL_FGC | BCMA_IOCTL_CLK),
            (reset, BCMA_RESET_CTL_RESET),
            (ioctl, BCMA_IOCTL_FGC | BCMA_IOCTL_CLK),
            (reset, 0),
            (ioctl, BCMA_IOCTL_CLK),
        ]
    );
    assert!(m.reg(SDIO_FUNC0, CCCR_IORX) & F2_READY != 0);
    let last_cr4_write = m
        .log
        .iter()
        .rposition(|op| matches!(op, Op::Cmd53Write { func, .. } if *func == SDIO_FUNC1))
        .unwrap();
    assert!(m.log[last_cr4_write + 1..].contains(&Op::Cmd52Read(SDIO_FUNC0, CCCR_IORX)));
}

#[test]
fn upload_firmware_validates_size() {
    let mut d = Brcmf::new(MockSdio::new());
    assert!(d.upload_firmware(&[1, 2, 3], b"a=1\n").is_err());
    let cfg = BrcmfConfig { ram_size: 64, ..BrcmfConfig::default() };
    let mut d2 = Brcmf::with_config(MockSdio::new(), cfg);
    let fw = vec![0u8; 64];
    assert!(d2.upload_firmware(&fw, b"a=1\n").is_err());
    assert_eq!(d2.nvram_address(), None);
}

#[test]
fn wait_f2_ready_times_out_bounded() {
    let cfg = BrcmfConfig { poll_limit: 5, poll_delay_us: 11, ..BrcmfConfig::default() };
    let mut d = Brcmf::with_config(MockSdio::new(), cfg);
    assert!(d.wait_f2_ready().is_err());
    let m = d.bus();
    let reads = m.log.iter().filter(|op| **op == Op::Cmd52Read(SDIO_FUNC0, CCCR_IORX)).count();
    assert_eq!(reads, 5);
    let delays = m.log.iter().filter(|op| **op == Op::Delay(11)).count();
    assert_eq!(delays, 5);
}

#[test]
fn release_cr4_timeout_is_bounded() {
    let mut m = MockSdio::new();
    m.cr4_stuck = true;
    let cfg = BrcmfConfig { poll_limit: 3, poll_delay_us: 5, ..BrcmfConfig::default() };
    let mut d = Brcmf::with_config(m, cfg);
    assert!(d.release_cr4(0).is_err());
    let reset_off = BCMA_RESET_CTL | SBSDIO_SB_ACCESS_2_4B_FLAG;
    let reads = d
        .bus()
        .log
        .iter()
        .filter(|op| {
            matches!(
                op,
                Op::Cmd53Read { func, addr, .. }
                    if *func == SDIO_FUNC1 && *addr == reset_off
            )
        })
        .count();
    assert_eq!(reads, 4);
}

#[test]
fn sdpcm_checksum_and_header_validation() {
    let mut d = Brcmf::new(MockSdio::new());
    assert_eq!(d.rx_poll().unwrap(), RxPacket::None);

    let mut bad = vec![0u8; 16];
    bad[0] = 12;
    bad[7] = 12;
    d.bus_mut().push_f2_rx(bad);
    assert!(d.rx_poll().is_err());

    let mut short = vec![0u8; 16];
    short[0] = 8;
    short[2..4].copy_from_slice(&(!8u16).to_le_bytes());
    d.bus_mut().push_f2_rx(short);
    assert!(d.rx_poll().is_err());

    let hdr = SdpcmHeader {
        len: 12,
        seq: 3,
        channel: SDPCM_EVENT_CHANNEL,
        next_len: 0,
        data_off: 12,
        flow_ctrl: 0,
        max_seq: 0,
    };
    let mut bad_off = hdr.encode().to_vec();
    bad_off[7] = 4;
    d.bus_mut().push_f2_rx(bad_off);
    assert!(d.rx_poll().is_err());

    let hdr = SdpcmHeader {
        len: 12,
        seq: 5,
        channel: SDPCM_EVENT_CHANNEL,
        next_len: 2,
        data_off: 12,
        flow_ctrl: 1,
        max_seq: 9,
    };
    let raw = hdr.encode();
    assert_eq!(SdpcmHeader::parse(&raw).unwrap(), hdr);
    assert_eq!(u16::from_le_bytes([raw[0], raw[1]]), 12);
    assert_eq!(u16::from_le_bytes([raw[2], raw[3]]), !12u16);
    assert!(SdpcmHeader::parse(&raw[..SDPCM_HDR_LEN - 1]).is_err());
    let mut bad_chk = raw;
    bad_chk[2] ^= 0x01;
    assert!(SdpcmHeader::parse(&bad_chk).is_err());
}

#[test]
fn sdpcm_credit_window_and_flow_control() {
    let mut m = MockSdio::new();
    m.auto_reply = false;
    let mut d = Brcmf::new(m);
    assert_eq!(d.tx_credits(), 0);

    d.bus_mut().push_f2_rx(rx_sdpcm(0, SDPCM_EVENT_CHANNEL, 0, 2, b"evt"));
    assert_eq!(d.rx_poll().unwrap(), RxPacket::Event(b"evt".to_vec()));
    assert_eq!(d.tx_max(), 2);
    assert_eq!(d.tx_credits(), 2);

    let eth = vec![0x11u8; 20];
    d.tx_frame(&eth).unwrap();
    assert_eq!(d.tx_seq(), 1);
    assert_eq!(d.tx_credits(), 1);
    d.tx_frame(&eth).unwrap();
    assert_eq!(d.tx_seq(), 2);
    assert_eq!(d.tx_credits(), 0);
    assert!(d.tx_frame(&eth).is_err());
    assert_eq!(d.bus().f2_tx.len(), 2);

    d.bus_mut().push_f2_rx(rx_sdpcm(1, SDPCM_EVENT_CHANNEL, 1, 10, b"x"));
    assert_eq!(d.rx_poll().unwrap(), RxPacket::Event(b"x".to_vec()));
    assert_eq!(d.flow_ctrl(), 1);
    assert_eq!(d.tx_credits(), 8);
    assert!(d.tx_frame(&eth).is_err());
    assert_eq!(d.bus().f2_tx.len(), 2);

    d.bus_mut().push_f2_rx(rx_sdpcm(2, SDPCM_EVENT_CHANNEL, 0, 10, b"y"));
    assert_eq!(d.rx_poll().unwrap(), RxPacket::Event(b"y".to_vec()));
    assert_eq!(d.flow_ctrl(), 0);
    d.tx_frame(&eth).unwrap();
    assert_eq!(d.tx_seq(), 3);
    assert_eq!(d.bus().f2_tx.len(), 3);
}

#[test]
fn get_mac_control_req_reply_and_reqid() {
    let mut m = MockSdio::new();
    m.mac = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    let mut d = Brcmf::new(m);
    assert_eq!(d.get_mac().unwrap(), [0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);
    assert_eq!(d.get_mac().unwrap(), [0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);
    {
        let m = d.bus();
        assert_eq!(m.dcmd_reqs.len(), 2);
        assert_eq!(m.dcmd_reqs[0].cmd, BRCMF_C_GET_VAR);
        assert!(!m.dcmd_reqs[0].set);
        assert_eq!(m.dcmd_reqs[0].req_id, 1);
        assert_eq!(m.dcmd_reqs[1].req_id, 2);
        assert!(m.dcmd_reqs[0].payload.starts_with(b"cur_etheraddr\0"));
        let frame = &m.f2_tx[0];
        let hdr = SdpcmHeader::parse(&frame[..SDPCM_HDR_LEN]).unwrap();
        assert_eq!(hdr.channel, SDPCM_CONTROL_CHANNEL);
        assert_eq!(hdr.seq, 0);
        assert_eq!(usize::from(hdr.data_off), SDPCM_HDR_LEN);
        assert_eq!(usize::from(hdr.len), frame.len());
        let ctrl = BcdcCtrlHeader::parse(&frame[SDPCM_HDR_LEN..SDPCM_HDR_LEN + BCDC_CTRL_HDR_LEN])
            .unwrap();
        assert_eq!(ctrl.cmd, BRCMF_C_GET_VAR);
        assert_eq!(ctrl.req_id(), 1);
        assert!(!ctrl.is_set());
    }

    let mut m2 = MockSdio::new();
    m2.auto_reply = false;
    let mut d2 = Brcmf::new(m2);
    d2.bus_mut().push_f2_rx(control_reply_frame(BRCMF_C_GET_VAR, 99, false, 0, &[0xAA; 6], 3));
    d2.bus_mut().push_f2_rx(control_reply_frame(
        BRCMF_C_GET_VAR,
        1,
        false,
        0,
        &[0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01],
        3,
    ));
    assert_eq!(d2.get_mac().unwrap(), [0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01]);
}

#[test]
fn bcdc_typed_set_commands() {
    let mut d = Brcmf::new(MockSdio::new());
    d.set_infra(true).unwrap();
    d.set_auth(0).unwrap();
    d.set_wsec(AES_ENABLED).unwrap();
    d.set_ssid(b"TestAP").unwrap();
    d.set_wpa_auth(WPA2_AUTH_PSK).unwrap();
    d.disable_arp_offload().unwrap();
    d.set_infra(false).unwrap();
    let before = d.bus().dcmd_reqs.len();
    assert!(d.set_ssid(&[b'a'; 33]).is_err());
    assert_eq!(d.bus().dcmd_reqs.len(), before);

    let m = d.bus();
    let reqs = &m.dcmd_reqs;
    assert_eq!(reqs.len(), 7);
    for (i, req) in reqs.iter().enumerate() {
        assert_eq!(req.req_id, (i + 1) as u16);
        assert!(req.set);
        assert_eq!(req.len as usize, req.payload.len());
    }
    assert_eq!(reqs[0].cmd, BRCMF_C_SET_INFRA);
    assert_eq!(reqs[0].payload, 1u32.to_le_bytes());
    assert_eq!(reqs[1].cmd, BRCMF_C_SET_AUTH);
    assert_eq!(reqs[1].payload, 0u32.to_le_bytes());
    assert_eq!(reqs[2].cmd, BRCMF_C_SET_WSEC);
    assert_eq!(reqs[2].payload, AES_ENABLED.to_le_bytes());
    assert_eq!(reqs[3].cmd, BRCMF_C_SET_SSID);
    assert_eq!(reqs[3].payload.len(), SSID_LE_LEN);
    assert_eq!(le32(&reqs[3].payload[0..4]), 6);
    assert_eq!(&reqs[3].payload[4..10], b"TestAP");
    assert!(reqs[3].payload[10..].iter().all(|&b| b == 0));
    assert_eq!(reqs[4].cmd, BRCMF_C_SET_VAR);
    assert!(reqs[4].payload.starts_with(b"wpa_auth\0"));
    assert_eq!(le32(&reqs[4].payload[9..13]), WPA2_AUTH_PSK);
    assert_eq!(reqs[5].cmd, BRCMF_C_SET_VAR);
    assert!(reqs[5].payload.starts_with(b"arp_ol\0"));
    assert_eq!(le32(&reqs[5].payload[7..11]), 0);
    assert_eq!(reqs[6].cmd, BRCMF_C_SET_INFRA);
    assert_eq!(reqs[6].payload, 0u32.to_le_bytes());
    for (i, frame) in m.f2_tx.iter().enumerate() {
        let hdr = SdpcmHeader::parse(&frame[..SDPCM_HDR_LEN]).unwrap();
        assert_eq!(hdr.channel, SDPCM_CONTROL_CHANNEL);
        assert_eq!(hdr.seq, i as u8);
    }
}

#[test]
fn bcdc_error_and_timeout() {
    let mut m = MockSdio::new();
    m.fail_reply = true;
    let mut d = Brcmf::new(m);
    assert!(d.get_mac().is_err());
    assert_eq!(d.bus().dcmd_reqs.len(), 1);

    let mut m2 = MockSdio::new();
    m2.auto_reply = false;
    let cfg = BrcmfConfig { ctrl_poll_limit: 3, poll_delay_us: 7, ..BrcmfConfig::default() };
    let mut d2 = Brcmf::with_config(m2, cfg);
    assert!(d2.get_mac().is_err());
    let m2 = d2.bus();
    let reads = m2
        .log
        .iter()
        .filter(|op| matches!(op, Op::Cmd53Read { func, .. } if *func == SDIO_FUNC2))
        .count();
    assert_eq!(reads, 3);
    let delays = m2.log.iter().filter(|op| **op == Op::Delay(7)).count();
    assert_eq!(delays, 3);
}

#[test]
fn set_key_installs_ccmp_ptk_and_gtk() {
    let mut d = Brcmf::new(MockSdio::new());
    let ptk = [0xABu8; 16];
    let gtk = [0xCDu8; 16];
    d.set_key(0, &ptk, true).unwrap();
    d.set_key(1, &gtk, false).unwrap();
    assert!(d.set_key(0, &[0u8; 15], true).is_err());
    assert!(d.set_key(4, &ptk, true).is_err());
    assert_eq!(d.bus().dcmd_reqs.len(), 2);

    let reqs = &d.bus().dcmd_reqs;
    for req in reqs {
        assert_eq!(req.cmd, BRCMF_C_SET_KEY);
        assert!(req.set);
        assert_eq!(req.payload.len(), WSEC_KEY_LEN);
    }
    let p = &reqs[0].payload;
    assert_eq!(le32(&p[0..4]), 0);
    assert_eq!(le32(&p[4..8]), 16);
    assert_eq!(&p[8..24], &ptk[..]);
    assert!(p[24..112].iter().all(|&b| b == 0));
    assert_eq!(le32(&p[112..116]), CRYPTO_ALGO_AES_CCM);
    assert_eq!(le32(&p[116..120]), 0);
    assert!(p[120..].iter().all(|&b| b == 0));

    let p = &reqs[1].payload;
    assert_eq!(le32(&p[0..4]), 1);
    assert_eq!(le32(&p[4..8]), 16);
    assert_eq!(&p[8..24], &gtk[..]);
    assert_eq!(le32(&p[112..116]), CRYPTO_ALGO_AES_CCM);
    assert_eq!(le32(&p[116..120]), BRCMF_KEY_FLAG_PRIMARY);
}

#[test]
fn tx_frame_ethernet_bcdc_framing() {
    let mut m = MockSdio::new();
    m.auto_reply = false;
    let mut d = Brcmf::new(m);
    d.bus_mut().push_f2_rx(rx_sdpcm(0, SDPCM_EVENT_CHANNEL, 0, 4, b"c"));
    assert_eq!(d.rx_poll().unwrap(), RxPacket::Event(b"c".to_vec()));

    let eth = eth_frame(20);
    d.tx_frame(&eth).unwrap();
    assert!(d.tx_frame(&[]).is_err());
    d.tx_frame(&eth).unwrap();
    {
        let m = d.bus();
        assert_eq!(m.f2_tx.len(), 2);
        let frame = &m.f2_tx[0];
        assert_eq!(frame.len(), SDPCM_HDR_LEN + BCDC_DATA_HDR_LEN + eth.len());
        let hdr = SdpcmHeader::parse(&frame[..SDPCM_HDR_LEN]).unwrap();
        assert_eq!(usize::from(hdr.len), frame.len());
        assert_eq!(hdr.seq, 0);
        assert_eq!(hdr.channel, SDPCM_DATA_CHANNEL);
        assert_eq!(usize::from(hdr.data_off), SDPCM_HDR_LEN);
        assert_eq!(hdr.next_len, 0);
        let raw_len = u16::from_le_bytes([frame[0], frame[1]]);
        let raw_chk = u16::from_le_bytes([frame[2], frame[3]]);
        assert_eq!(raw_chk, !raw_len);
        let bcdc = &frame[SDPCM_HDR_LEN..SDPCM_HDR_LEN + BCDC_DATA_HDR_LEN];
        assert_eq!(bcdc, &[0x20, 0x00, 0x00, 0x00]);
        assert_eq!(&frame[SDPCM_HDR_LEN + BCDC_DATA_HDR_LEN..], &eth[..]);
        let hdr2 = SdpcmHeader::parse(&m.f2_tx[1][..SDPCM_HDR_LEN]).unwrap();
        assert_eq!(hdr2.seq, 1);
    }
}

#[test]
fn rx_poll_demuxes_event_data_and_brcm_event() {
    let mut m = MockSdio::new();
    m.auto_reply = false;
    let mut d = Brcmf::new(m);

    d.bus_mut().push_f2_rx(rx_sdpcm(0, SDPCM_EVENT_CHANNEL, 0, 4, b"hello-evt"));
    assert_eq!(d.rx_poll().unwrap(), RxPacket::Event(b"hello-evt".to_vec()));

    let eth = eth_frame(70);
    assert!(eth.len() > SDPCM_RX_FIRST_READ);
    let mut bcdc_payload = vec![0x20, 0x00, 0x00, 0x00];
    bcdc_payload.extend_from_slice(&eth);
    d.bus_mut().push_f2_rx(rx_sdpcm(1, SDPCM_DATA_CHANNEL, 0, 4, &bcdc_payload));
    assert_eq!(d.rx_poll().unwrap(), RxPacket::Data(eth.clone()));

    let mut ev_eth = vec![0u8; ETH_HDR_LEN];
    ev_eth[12] = 0x88;
    ev_eth[13] = 0x6C;
    let ev_body = b"brcm-event-body".to_vec();
    ev_eth.extend_from_slice(&ev_body);
    let mut p = vec![0x20, 0x00, 0x00, 0x00];
    p.extend_from_slice(&ev_eth);
    d.bus_mut().push_f2_rx(rx_sdpcm(2, SDPCM_DATA_CHANNEL, 0, 4, &p));
    assert_eq!(d.rx_poll().unwrap(), RxPacket::Event(ev_body));

    let mut p2 = vec![0x20, 0x00, 0x00, 0x01];
    p2.extend_from_slice(b"FWSS");
    p2.extend_from_slice(&eth);
    d.bus_mut().push_f2_rx(rx_sdpcm(3, SDPCM_DATA_CHANNEL, 0, 4, &p2));
    assert_eq!(d.rx_poll().unwrap(), RxPacket::Data(eth));

    let mut p_bad = vec![0x00, 0x00, 0x00, 0x00];
    p_bad.extend_from_slice(&eth_frame(4));
    d.bus_mut().push_f2_rx(rx_sdpcm(4, SDPCM_DATA_CHANNEL, 0, 4, &p_bad));
    assert!(d.rx_poll().is_err());

    assert_eq!(d.rx_poll().unwrap(), RxPacket::None);
}

#[test]
fn control_wait_queues_interleaved_event() {
    let mut m = MockSdio::new();
    m.auto_reply = false;
    let mut d = Brcmf::new(m);
    d.bus_mut().push_f2_rx(rx_sdpcm(7, SDPCM_EVENT_CHANNEL, 0, 9, b"async-event"));
    d.bus_mut().push_f2_rx(control_reply_frame(
        BRCMF_C_GET_VAR,
        1,
        false,
        0,
        &[1, 2, 3, 4, 5, 6],
        9,
    ));
    assert_eq!(d.get_mac().unwrap(), [1, 2, 3, 4, 5, 6]);
    assert_eq!(d.pending_rx(), 1);
    assert_eq!(d.rx_poll().unwrap(), RxPacket::Event(b"async-event".to_vec()));
    assert_eq!(d.pending_rx(), 0);
    assert_eq!(d.rx_poll().unwrap(), RxPacket::None);
}
