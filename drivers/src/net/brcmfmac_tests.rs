use std::collections::{BTreeMap, VecDeque};

use port::Result;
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
    rssi: i32,
    bssid: [u8; 6],
    ssid: Vec<u8>,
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
            rssi: -55,
            bssid: [0u8; 6],
            ssid: Vec::new(),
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
        if !self.fail_reply && ctrl.cmd == BRCMF_C_GET_VAR {
            if data.starts_with(b"cur_etheraddr\0") {
                reply_data = self.mac.to_vec();
            } else if data.starts_with(b"rssi\0") {
                reply_data = self.rssi.to_le_bytes().to_vec();
            }
        }
        if !self.fail_reply && ctrl.cmd == BRCMF_C_GET_BSSID {
            reply_data = self.bssid.to_vec();
        }
        if !self.fail_reply && ctrl.cmd == BRCMF_C_GET_SSID {
            reply_data = (self.ssid.len() as u32).to_le_bytes().to_vec();
            reply_data.extend_from_slice(&self.ssid);
            reply_data.resize(36, 0);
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
    assert_eq!(m.reg(SDIO_FUNC0, CCCR_IOEX) & (IOEX_FUNC1 | IOEX_FUNC2), IOEX_FUNC1);
    assert_eq!(m.reg(SDIO_FUNC0, CCCR_BUS_IF_CTRL) & BUS_IF_CTRL_4BIT, BUS_IF_CTRL_4BIT);
    assert_eq!(m.reg(SDIO_FUNC0, CCCR_HIGH_SPEED) & HIGH_SPEED_ENABLE, HIGH_SPEED_ENABLE);
    let f1 = u16::from(m.reg(SDIO_FUNC0, FBR_FUNC1_BLOCK_SIZE_LO))
        | (u16::from(m.reg(SDIO_FUNC0, FBR_FUNC1_BLOCK_SIZE_HI)) << 8);
    let f2 = u16::from(m.reg(SDIO_FUNC0, FBR_FUNC2_BLOCK_SIZE_LO))
        | (u16::from(m.reg(SDIO_FUNC0, FBR_FUNC2_BLOCK_SIZE_HI)) << 8);
    assert_eq!(f1, SDIO_F1_BLOCK_SIZE);
    assert_eq!(f2, SDIO_F2_BLOCK_SIZE);
    assert_eq!(
        m.reg(SDIO_FUNC1, SBSDIO_FUNC1_CHIPCLKCSR) & SBSDIO_ALP_AVAIL,
        SBSDIO_ALP_AVAIL
    );
    assert!(m.log.contains(&Op::Cmd52Write(
        SDIO_FUNC1,
        SBSDIO_FUNC1_CHIPCLKCSR,
        SBSDIO_FORCE_HW_CLKREQ_OFF | SBSDIO_ALP_AVAIL_REQ
    )));
    d.enable_ht_clock().unwrap();
    let m = d.bus();
    assert_eq!(
        m.reg(SDIO_FUNC1, SBSDIO_FUNC1_CHIPCLKCSR) & (SBSDIO_ALP_AVAIL | SBSDIO_HT_AVAIL),
        SBSDIO_ALP_AVAIL | SBSDIO_HT_AVAIL
    );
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
                incr: true,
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
    let reset_off = ((BCM43456_CR4_WRAP_BASE + BCMA_RESET_CTL) & SBSDIO_SB_OFT_ADDR_MASK)
        | SBSDIO_SB_ACCESS_2_4B_FLAG;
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

// ---------------------------------------------------------------------------
// Scan/event parsing, status queries, disconnect and WPA2-PSK handshake.
// ---------------------------------------------------------------------------

use crate::ap6256_bt_wpa::wpa2::InstalledKeys;
use port::netif::WifiSecurity;

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2), "odd hex length");
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

const fn ramp(start: u8) -> [u8; 32] {
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = start + i as u8;
        i += 1;
    }
    out
}

const AA: [u8; 6] = [0x00, 0x11, 0x22, 0x33, 0x44, 0x55];
const SPA: [u8; 6] = [0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB];
const SNONCE: [u8; 32] = ramp(0x20);
const PMK_HEX: &str = "f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e";
const TK_HEX: &str = "12cdd4448325c84079abcd76b1b89f8f";
const GTK_HEX: &str = "101112131415161718191a1b1c1d1e1f";
const MSG1_HEX: &str = "0203005f02008a00100000000000000001000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000";
const MSG2_HEX: &str = "0203007502010a00100000000000000001202122232425262728292a2b2c2d2e2f303132333435363738393a3b3c3d3e3f00000000000000000000000000000000000000000000000000000000000000004ff404ada53f32210f99d81034faeba8001630140100000fac040100000fac040100000fac020000";
const MSG3_HEX: &str = "0203007f0213ca00100000000000000002000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f000000000000000000000000000000000000000000000000000000000000000047292a558393a70349cffc86ae9937b90020abdae8a40a141d0cd4877b7f9b2df7464aedcdad13eb252580d5245c9be310b3";
const MSG4_HEX: &str = "0203005f02030a001000000000000000020000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000095f7cb061ee901a1751988e463f0dc540000";

fn put_le16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

fn put_le32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn bss_record(
    bssid: [u8; 6],
    ssid: &[u8],
    rssi: i8,
    channel: u32,
    capability: u16,
    ies: &[u8],
) -> Vec<u8> {
    let len = BSS_INFO_HDR_LEN + ies.len();
    let mut r = vec![0u8; len];
    put_le32(&mut r, 0, 1);
    put_le32(&mut r, 4, len as u32);
    r[8..14].copy_from_slice(&bssid);
    put_le16(&mut r, 14, 100);
    put_le16(&mut r, 16, capability);
    r[18] = ssid.len() as u8;
    r[19..19 + ssid.len()].copy_from_slice(ssid);
    put_le32(&mut r, 52, 1);
    put_le32(&mut r, 56, channel);
    r[60] = rssi as u8;
    r[BSS_INFO_HDR_LEN..].copy_from_slice(ies);
    r
}

fn escan_result_payload(sync_id: u16, records: &[Vec<u8>]) -> Vec<u8> {
    let total = ESCAN_RESULT_HDR_LEN + records.iter().map(|r| (r.len() + 3) & !3).sum::<usize>();
    let mut out = vec![0u8; total];
    put_le32(&mut out, 0, total as u32);
    put_le32(&mut out, 4, 1);
    put_le16(&mut out, 8, sync_id);
    put_le16(&mut out, 10, records.len() as u16);
    let mut pos = ESCAN_RESULT_HDR_LEN;
    for rec in records {
        out[pos..pos + rec.len()].copy_from_slice(rec);
        pos += (rec.len() + 3) & !3;
    }
    out
}

fn event_payload(event_type: u32, status: u32, data: &[u8]) -> Vec<u8> {
    event_payload_ex(event_type, status, 0, [0u8; 6], data)
}

fn event_payload_ex(
    event_type: u32,
    status: u32,
    flags: u16,
    addr: [u8; 6],
    data: &[u8],
) -> Vec<u8> {
    let mut out = vec![0u8; BCM_EVENT_HDR_LEN + data.len()];
    put_le16(&mut out, 0, 1);
    put_le16(&mut out, 2, flags);
    put_le32(&mut out, 4, event_type);
    put_le32(&mut out, 8, status);
    put_le32(&mut out, 20, data.len() as u32);
    out[24..30].copy_from_slice(&addr);
    out[30..35].copy_from_slice(b"wlan0");
    out[46] = 0;
    out[47] = 0;
    out[BCM_EVENT_HDR_LEN..].copy_from_slice(data);
    out
}

fn link_event(up: bool, addr: [u8; 6]) -> Vec<u8> {
    let flags = if up { BRCMF_EVENT_MSG_LINK } else { 0 };
    event_payload_ex(BRCMF_E_LINK, 0, flags, addr, &[])
}

fn eapol_eth(dst: [u8; 6], src: [u8; 6], eapol: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ETH_HDR_LEN + eapol.len());
    out.extend_from_slice(&dst);
    out.extend_from_slice(&src);
    out.extend_from_slice(&0x888Eu16.to_be_bytes());
    out.extend_from_slice(eapol);
    out
}

fn data_channel_frame(seq: u8, eth: &[u8]) -> Vec<u8> {
    let mut payload = vec![0x20, 0x00, 0x00, 0x00];
    payload.extend_from_slice(eth);
    rx_sdpcm(seq, SDPCM_DATA_CHANNEL, 0, 8, &payload)
}

fn last_tx_eapol(mock: &MockSdio) -> Option<Vec<u8>> {
    for frame in mock.f2_tx.iter().rev() {
        if frame.len() < SDPCM_HDR_LEN {
            continue;
        }
        let Ok(hdr) = SdpcmHeader::parse(&frame[..SDPCM_HDR_LEN]) else { continue };
        if hdr.channel != SDPCM_DATA_CHANNEL {
            continue;
        }
        let payload = &frame[usize::from(hdr.data_off)..];
        if payload.len() < BCDC_DATA_HDR_LEN + ETH_HDR_LEN {
            continue;
        }
        let eth = &payload[BCDC_DATA_HDR_LEN..];
        if u16::from_be_bytes([eth[12], eth[13]]) == 0x888E {
            return Some(eth[ETH_HDR_LEN..].to_vec());
        }
    }
    None
}

fn rsn_ie(akm_type: u8) -> Vec<u8> {
    let mut body = vec![0x01, 0x00, 0x00, 0x0F, 0xAC, 0x04, 0x01, 0x00, 0x00, 0x0F, 0xAC, 0x04];
    body.extend_from_slice(&[0x01, 0x00, 0x00, 0x0F, 0xAC, akm_type]);
    let mut ie = vec![48u8, body.len() as u8];
    ie.extend_from_slice(&body);
    ie
}

#[test]
fn parse_bss_info_and_escan_results() {
    let rec = bss_record([0xAA; 6], b"TestAP", -61, 6, CAPABILITY_PRIVACY, &[]);
    let bss = parse_bss_info_le(&rec).unwrap();
    assert_eq!(bss.bssid, [0xAA; 6]);
    assert_eq!(bss.ssid, b"TestAP".to_vec());
    assert_eq!(bss.rssi, -61);
    assert_eq!(bss.channel, 6);
    assert_eq!(bss.security, WifiSecurity::Wpa2);

    let open_rec = bss_record([0xBB; 6], b"OpenAP", -70, 11, 0, &[]);
    assert_eq!(parse_bss_info_le(&open_rec).unwrap().security, WifiSecurity::Open);
    let wpa3_rec =
        bss_record([0xCC; 6], b"SAEAP", -50, 36, CAPABILITY_PRIVACY, &rsn_ie(8));
    assert_eq!(parse_bss_info_le(&wpa3_rec).unwrap().security, WifiSecurity::Wpa3);
    let wpa2_rec =
        bss_record([0xDD; 6], b"PSKAP", -52, 44, CAPABILITY_PRIVACY, &rsn_ie(2));
    assert_eq!(parse_bss_info_le(&wpa2_rec).unwrap().security, WifiSecurity::Wpa2);

    let escan = escan_result_payload(7, &[rec.clone(), open_rec]);
    let parsed = parse_escan_result(&escan).unwrap();
    assert_eq!(parsed.sync_id, 7);
    assert_eq!(parsed.bss_count, 2);
    assert_eq!(parsed.entries.len(), 2);
    assert_eq!(parsed.entries[0].essid, b"TestAP".to_vec());
    assert_eq!(parsed.entries[1].channel, 11);

    // Event framing: direct event channel payload and 0x886C Ethernet-wrapped.
    let ev = event_payload(BRCMF_E_ESCAN_RESULT, 0, &escan);
    let (hdr, data) = parse_bcm_event(&ev).unwrap();
    assert_eq!(hdr.version, 1);
    assert_eq!(hdr.event_type, BRCMF_E_ESCAN_RESULT);
    assert_eq!(hdr.ifname, b"wlan0".to_vec());
    assert_eq!(data, escan);
    assert_eq!(parse_event_payload(&ev).unwrap(), BrcmfEvent::EscanResult(parsed.entries.clone()));
    let mut wrapped = vec![0u8; ETH_HDR_LEN];
    wrapped[12] = 0x88;
    wrapped[13] = 0x6C;
    wrapped.extend_from_slice(&ev);
    assert_eq!(parse_event_payload(&wrapped).unwrap(), BrcmfEvent::EscanResult(parsed.entries));
    let done = event_payload(BRCMF_E_SCAN_COMPLETE, 0, &[]);
    assert_eq!(parse_event_payload(&done).unwrap(), BrcmfEvent::ScanComplete);
    let other = event_payload(7, 3, &[]);
    assert_eq!(
        parse_event_payload(&other).unwrap(),
        BrcmfEvent::Other { event_type: 7, status: 3 }
    );

    // Malformed inputs.
    assert!(parse_bss_info_le(&[0u8; BSS_INFO_HDR_LEN - 1]).is_err());
    let mut bad = rec.clone();
    put_le32(&mut bad, 4, 63);
    assert!(parse_bss_info_le(&bad).is_err());
    let mut bad = rec.clone();
    put_le32(&mut bad, 4, 1000);
    assert!(parse_bss_info_le(&bad).is_err());
    let mut bad_ssid = rec;
    bad_ssid[18] = 33;
    assert!(parse_bss_info_le(&bad_ssid).is_err());
    assert!(parse_escan_result(&[0u8; 11]).is_err());
    let mut bad_escan = escan.clone();
    put_le32(&mut bad_escan, 0, 1000);
    assert!(parse_escan_result(&bad_escan).is_err());
    let mut bad_escan = escan;
    put_le16(&mut bad_escan, 10, 3);
    assert!(parse_escan_result(&bad_escan).is_err());
    assert!(parse_bcm_event(&[0u8; BCM_EVENT_HDR_LEN - 1]).is_err());
    let mut bad_event = event_payload(BRCMF_E_SCAN_COMPLETE, 0, &[]);
    put_le32(&mut bad_event, 20, 10);
    assert!(parse_bcm_event(&bad_event).is_err());
}

#[test]
fn parse_real_bcm43455_bcdc_bcmeth_v109_escan_event() {
    // Build a real BCM43455 version-109 brcmf_bss_info_le (128B header + RSN IE).
    let rsn_ie: &[u8] = &[
        48, 20, 1, 0, 0x00, 0x0F, 0xAC, 4, 1, 0, 0x00, 0x0F, 0xAC, 4, 1, 0, 0x00, 0x0F, 0xAC, 2,
        0, 0,
    ];
    let mut bss = vec![0u8; 128 + rsn_ie.len()];
    let bss_len = bss.len() as u32;
    put_le32(&mut bss, 0, 109);
    put_le32(&mut bss, 4, bss_len);
    bss[8..14].copy_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
    put_le16(&mut bss, 16, CAPABILITY_PRIVACY);
    let ssid = b"Plan9Home";
    bss[18] = ssid.len() as u8;
    bss[19..19 + ssid.len()].copy_from_slice(ssid);
    put_le16(&mut bss, 72, 36); // chanspec
    bss[78..80].copy_from_slice(&(-52i16).to_le_bytes()); // RSSI
    bss[88] = 36; // ctl_ch
    put_le16(&mut bss, 116, 128); // ie_offset
    put_le32(&mut bss, 120, rsn_ie.len() as u32); // ie_length
    bss[128..].copy_from_slice(rsn_ie);

    let escan = escan_result_payload(1, &[bss]);

    // Build real SDPCM_EVENT_CHANNEL payload:
    // 4B BCDC + 14B Ethernet(0x886C) + 10B bcmeth_hdr(OUI 00:10:18 @ [5..8]) +
    // 48B big-endian wl_event_msg_t + escan data.
    let mut raw = Vec::new();
    raw.extend_from_slice(&[BCDC_DATA_FLAGS, 0, 0, 0]);
    raw.extend_from_slice(&[0u8; 12]);
    raw.extend_from_slice(&[0x88, 0x6C]);
    raw.extend_from_slice(&[0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x18, 0x00, 0x01]);
    let mut ev = vec![0u8; BCM_EVENT_HDR_LEN];
    ev[0..2].copy_from_slice(&2u16.to_be_bytes());
    ev[4..8].copy_from_slice(&BRCMF_E_ESCAN_RESULT.to_be_bytes());
    ev[8..12].copy_from_slice(&8u32.to_be_bytes()); // BRCMF_E_STATUS_PARTIAL
    ev[20..24].copy_from_slice(&(escan.len() as u32).to_be_bytes());
    raw.extend_from_slice(&ev);
    raw.extend_from_slice(&escan);

    let parsed = parse_event_payload(&raw).expect("real bcm43455 event");
    let BrcmfEvent::EscanResult(entries) = parsed else {
        panic!("expected EscanResult, got {parsed:?}");
    };
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].essid, b"Plan9Home");
    assert_eq!(entries[0].bssid, [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
    assert_eq!(entries[0].channel, 36);
    assert_eq!(entries[0].rssi, -52);
    assert_eq!(entries[0].security, WifiSecurity::Wpa2);
}


#[test]
fn scan_events_dedup_sort_and_scan_blocking() {
    let mut m = MockSdio::new();
    let r1 = bss_record([2; 6], b"Beta", -60, 6, CAPABILITY_PRIVACY, &[]);
    let r2 = bss_record([1; 6], b"Alpha", -40, 1, 0, &[]);
    let r3 = bss_record([2; 6], b"Beta", -30, 6, CAPABILITY_PRIVACY, &[]);
    let escan = escan_result_payload(1, &[r1, r2, r3]);
    m.push_f2_rx(rx_sdpcm(
        0,
        SDPCM_EVENT_CHANNEL,
        0,
        8,
        &event_payload(BRCMF_E_ESCAN_RESULT, 0, &escan),
    ));
    m.push_f2_rx(rx_sdpcm(
        1,
        SDPCM_EVENT_CHANNEL,
        0,
        8,
        &event_payload(BRCMF_E_SCAN_COMPLETE, 0, &[]),
    ));
    let mut d = Brcmf::new(m);
    let entries = d.scan_blocking(1).unwrap();
    assert!(d.scan_complete());
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].bssid, [2; 6]);
    assert_eq!(entries[0].rssi, -30);
    assert_eq!(entries[0].essid, b"Beta".to_vec());
    assert_eq!(entries[1].bssid, [1; 6]);
    assert_eq!(entries[1].rssi, -40);
    assert_eq!(entries[1].security, WifiSecurity::Open);
    let last_req = d.bus().dcmd_reqs.last().unwrap();
    assert_eq!(last_req.cmd, BRCMF_C_SET_VAR);
    assert!(last_req.set);
    assert!(last_req.payload.starts_with(b"escan\0"));
    assert_eq!(last_req.payload.len(), 6 + 74);
    assert_eq!(d.scan_results(), &entries[..]);
}

#[test]
fn short_event_frames_are_ignored_and_do_not_stall_rx() {
    let mut m = MockSdio::new();
    // A short event-channel packet (BDC header plus a few bytes, no full
    // wl_event_msg_t): real firmware sends these and Linux drops them.
    let short = [BCDC_DATA_FLAGS, 0, 0, 0, 1, 2, 3, 4];
    m.push_f2_rx(rx_sdpcm(0, SDPCM_EVENT_CHANNEL, 0, 8, &short));
    let escan = escan_result_payload(1, &[bss_record([1; 6], b"Alpha", -40, 1, 0, &[])]);
    m.push_f2_rx(rx_sdpcm(
        1,
        SDPCM_EVENT_CHANNEL,
        0,
        8,
        &event_payload(BRCMF_E_ESCAN_RESULT, 0, &escan),
    ));
    let mut d = Brcmf::new(m);
    assert_eq!(d.rx_next_frame().unwrap(), None);
    assert_eq!(d.scan_results().len(), 1);
    assert_eq!(d.scan_results()[0].essid, b"Alpha".to_vec());
}

#[test]
fn rx_next_frame_processes_eapol_and_returns_data() {
    let mut d = Brcmf::new(MockSdio::new());
    d.connect_wpa2_psk(b"IEEE", b"password", SPA, SNONCE).unwrap();
    let msg1 = hex_decode(MSG1_HEX);
    let msg1_frame = eapol_eth(SPA, AA, &msg1);
    d.bus_mut().push_f2_rx(data_channel_frame(0, &msg1_frame));
    assert_eq!(d.rx_next_frame().unwrap(), None);
    assert_eq!(hex_encode(&last_tx_eapol(d.bus()).unwrap()), MSG2_HEX);
    let msg3 = hex_decode(MSG3_HEX);
    let msg3_frame = eapol_eth(SPA, AA, &msg3);
    d.bus_mut().push_f2_rx(data_channel_frame(1, &msg3_frame));
    assert_eq!(d.rx_next_frame().unwrap(), None);
    assert!(d.is_connected());
    assert_eq!(hex_encode(&last_tx_eapol(d.bus()).unwrap()), MSG4_HEX);

    let data = eth_frame(30);
    d.bus_mut().push_f2_rx(data_channel_frame(2, &data));
    assert_eq!(d.rx_next_frame().unwrap(), Some(data));
    assert_eq!(d.rx_next_frame().unwrap(), None);
}

#[test]
fn status_rssi_disconnect_queries() {
    let mut m = MockSdio::new();
    m.rssi = -47;
    m.bssid = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];
    m.ssid = b"HomeNet".to_vec();
    let mut d = Brcmf::new(m);
    assert_eq!(d.query_rssi().unwrap(), -47);
    assert_eq!(d.query_bssid().unwrap(), [0x10, 0x20, 0x30, 0x40, 0x50, 0x60]);
    assert_eq!(d.query_ssid().unwrap(), b"HomeNet".to_vec());
    d.connect_open(b"OpenNet").unwrap();
    assert!(!d.is_connected());
    let set_ssid = event_payload_ex(
        BRCMF_E_SET_SSID,
        BRCMF_E_STATUS_SUCCESS,
        0,
        [0x10, 0x20, 0x30, 0x40, 0x50, 0x60],
        &[],
    );
    d.handle_event_payload(&set_ssid).unwrap();
    assert!(!d.is_connected());
    d.handle_event_payload(&link_event(true, [0x10, 0x20, 0x30, 0x40, 0x50, 0x60])).unwrap();
    assert!(d.is_connected());
    let st = d.query_status().unwrap();
    assert_eq!(
        st,
        BrcmfStatus {
            connected: true,
            ssid: b"HomeNet".to_vec(),
            bssid: [0x10, 0x20, 0x30, 0x40, 0x50, 0x60],
            rssi: -47,
            channel: 0,
        }
    );
    let reqs = &d.bus().dcmd_reqs;
    assert!(reqs.iter().any(|r| r.cmd == BRCMF_C_GET_VAR && r.payload.starts_with(b"rssi\0")));
    assert!(reqs.iter().any(|r| r.cmd == BRCMF_C_GET_BSSID && !r.set));
    assert!(reqs.iter().any(|r| r.cmd == BRCMF_C_GET_SSID && !r.set));

    d.disconnect().unwrap();
    assert!(!d.is_connected());
    assert!(d.link_info().is_none());
    let last = d.bus().dcmd_reqs.last().unwrap();
    assert_eq!(last.cmd, BRCMF_C_DISASSOC);
    assert!(last.set);

    let mut m2 = MockSdio::new();
    m2.rssi = -47;
    m2.bssid = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];
    m2.ssid = b"HomeNet".to_vec();
    let mut d = Brcmf::new(m2);
    d.connect_open(b"OpenNet").unwrap();
    let reqs = &d.bus().dcmd_reqs;
    let tail = &reqs[reqs.len() - 5..];
    assert_eq!(tail[0].cmd, BRCMF_C_SET_INFRA);
    assert_eq!(tail[1].cmd, BRCMF_C_SET_AUTH);
    assert_eq!(tail[2].cmd, BRCMF_C_SET_WSEC);
    assert_eq!(tail[2].payload, 0u32.to_le_bytes());
    assert_eq!(tail[3].cmd, BRCMF_C_SET_VAR);
    assert!(tail[3].payload.starts_with(b"wpa_auth\0"));
    assert_eq!(tail[4].cmd, BRCMF_C_SET_SSID);
    assert_eq!(&tail[4].payload[4..11], b"OpenNet");
    assert!(d.connect_open(&[b'x'; 33]).is_err());
}

#[test]
fn wpa2_connect_and_eapol_handshake() {
    let mut d = Brcmf::new(MockSdio::new());
    d.connect_wpa2_psk(b"IEEE", b"password", SPA, SNONCE).unwrap();
    {
        let reqs = &d.bus().dcmd_reqs;
        assert_eq!(reqs.len(), 5);
        assert_eq!(reqs[0].cmd, BRCMF_C_SET_INFRA);
        assert_eq!(reqs[0].payload, 1u32.to_le_bytes());
        assert_eq!(reqs[1].cmd, BRCMF_C_SET_AUTH);
        assert_eq!(reqs[2].cmd, BRCMF_C_SET_WSEC);
        assert_eq!(reqs[2].payload, AES_ENABLED.to_le_bytes());
        assert_eq!(reqs[3].cmd, BRCMF_C_SET_VAR);
        assert!(reqs[3].payload.starts_with(b"wpa_auth\0"));
        assert_eq!(le32(&reqs[3].payload[9..13]), WPA2_AUTH_PSK);
        assert_eq!(reqs[4].cmd, BRCMF_C_SET_SSID);
        assert_eq!(&reqs[4].payload[4..8], b"IEEE");
    }

    let msg1_frame = eapol_eth(SPA, AA, &hex_decode(MSG1_HEX));
    assert!(d.handle_eapol_frame(&msg1_frame).unwrap().is_none());
    assert_eq!(hex_encode(&last_tx_eapol(d.bus()).unwrap()), MSG2_HEX);
    assert!(!d.is_connected());

    let msg3_frame = eapol_eth(SPA, AA, &hex_decode(MSG3_HEX));
    let keys = d.handle_eapol_frame(&msg3_frame).unwrap().unwrap();
    let tk: [u8; 16] = hex_decode(TK_HEX).try_into().unwrap();
    let gtk: [u8; 16] = hex_decode(GTK_HEX).try_into().unwrap();
    assert_eq!(keys, InstalledKeys { ptk_tk: tk, gtk: Some((gtk, 2)) });
    assert_eq!(hex_encode(&last_tx_eapol(d.bus()).unwrap()), MSG4_HEX);
    assert!(d.is_connected());
    assert_eq!(d.link_info().unwrap().bssid, AA);

    let reqs = &d.bus().dcmd_reqs;
    let key_reqs: Vec<&DcmdReq> = reqs.iter().filter(|r| r.cmd == BRCMF_C_SET_KEY).collect();
    assert_eq!(key_reqs.len(), 2);
    assert_eq!(le32(&key_reqs[0].payload[0..4]), 0);
    assert_eq!(&key_reqs[0].payload[8..24], &tk[..]);
    assert_eq!(le32(&key_reqs[0].payload[116..120]), 0);
    assert_eq!(le32(&key_reqs[1].payload[0..4]), 2);
    assert_eq!(&key_reqs[1].payload[8..24], &gtk[..]);
    assert_eq!(le32(&key_reqs[1].payload[116..120]), BRCMF_KEY_FLAG_PRIMARY);

    // A completed handshake rejects further EAPOL frames.
    assert!(d.handle_eapol_frame(&msg1_frame).is_err());
}

#[test]
fn wpa2_psk_hex_and_invalid_paths() {
    let mut d = Brcmf::new(MockSdio::new());
    assert!(d.connect_wpa2_psk(b"IEEE", b"short", SPA, SNONCE).is_err());
    assert!(d.connect_wpa2_psk(b"", b"password", SPA, SNONCE).is_err());
    assert!(d.handle_eapol_frame(&eapol_eth(SPA, AA, &hex_decode(MSG1_HEX))).is_err());

    d.connect_wpa2_psk(b"IEEE", PMK_HEX.as_bytes(), SPA, SNONCE).unwrap();
    let msg3_frame = eapol_eth(SPA, AA, &hex_decode(MSG3_HEX));
    assert!(d.handle_eapol_frame(&msg3_frame).is_err(), "msg3 before msg1 rejected");
    let msg1_frame = eapol_eth(SPA, AA, &hex_decode(MSG1_HEX));
    d.handle_eapol_frame(&msg1_frame).unwrap();
    assert_eq!(hex_encode(&last_tx_eapol(d.bus()).unwrap()), MSG2_HEX);
    // Replaying msg1 while waiting for msg3 is rejected.
    assert!(d.handle_eapol_frame(&msg1_frame).is_err());
    let keys = d.handle_eapol_frame(&msg3_frame).unwrap().unwrap();
    assert_eq!(&keys.ptk_tk[..], &hex_decode(TK_HEX)[..]);
}

#[test]
fn wpa2_fwsup_requires_psk_sup_keyed_and_link_up() {
    let mut d = Brcmf::new(MockSdio::new());
    d.connect_wpa2_psk_fwsup(b"HomeWiFi", b"supersecret").unwrap();
    assert!(!d.is_connected());
    assert!(!d.link_up());
    assert!(d.bus().dcmd_reqs.iter().any(|r| r.cmd == BRCMF_C_SET_WSEC_PMK && r.payload.len() == 68));
    assert!(d.bus().dcmd_reqs.iter().any(|r| r.cmd == BRCMF_C_SET_WPA_AUTH));

    // PSK_SUP KEYED alone is not enough: wait for the real link-up event.
    let ev = event_payload_ex(BRCMF_E_PSK_SUP, BRCMF_SUP_KEYED, 0, AA, &[]);
    d.handle_event_payload(&ev).unwrap();
    assert!(!d.is_connected());
    assert!(d.link_info().is_none());
    assert_eq!(d.take_link_change(), None);
    assert!(!d.take_link_lost());

    d.handle_event_payload(&link_event(true, AA)).unwrap();
    assert!(d.is_connected());
    assert!(d.link_up());
    assert_eq!(d.link_info().unwrap().bssid, AA);
    assert_eq!(d.take_link_change(), Some(true));
    assert_eq!(d.association_generation(), 1);

    // Link-up before PSK_SUP also completes once both are present.
    let mut d2 = Brcmf::new(MockSdio::new());
    d2.connect_wpa2_psk_fwsup(b"HomeWiFi", b"supersecret").unwrap();
    d2.handle_event_payload(&link_event(true, AA)).unwrap();
    assert!(!d2.is_connected(), "link up without PSK KEYED is not associated");
    d2.handle_event_payload(&event_payload_ex(BRCMF_E_PSK_SUP, BRCMF_SUP_KEYED, 0, AA, &[]))
        .unwrap();
    assert!(d2.is_connected());
    assert_eq!(d2.link_info().unwrap().bssid, AA);
}

#[test]
fn parse_link_and_psk_sup_event_fields() {
    let up = link_event(true, AA);
    let (hdr, data) = parse_bcm_event(&up).unwrap();
    assert_eq!(hdr.event_type, BRCMF_E_LINK);
    assert_eq!(hdr.flags & BRCMF_EVENT_MSG_LINK, BRCMF_EVENT_MSG_LINK);
    assert_eq!(hdr.addr, AA);
    assert!(data.is_empty());
    assert_eq!(
        parse_event_payload(&up).unwrap(),
        BrcmfEvent::Other { event_type: BRCMF_E_LINK, status: 0 }
    );

    let down = link_event(false, [0u8; 6]);
    let (hdr, _) = parse_bcm_event(&down).unwrap();
    assert_eq!(hdr.event_type, BRCMF_E_LINK);
    assert_eq!(hdr.flags & BRCMF_EVENT_MSG_LINK, 0);
    assert_eq!(hdr.addr, [0u8; 6]);

    let psk = event_payload_ex(BRCMF_E_PSK_SUP, BRCMF_SUP_KEYED, 0, AA, &[]);
    let (hdr, _) = parse_bcm_event(&psk).unwrap();
    assert_eq!(hdr.event_type, BRCMF_E_PSK_SUP);
    assert_eq!(hdr.status, BRCMF_SUP_KEYED);
    assert_eq!(hdr.addr, AA);
    assert_eq!(
        parse_event_payload(&psk).unwrap(),
        BrcmfEvent::Other { event_type: BRCMF_E_PSK_SUP, status: BRCMF_SUP_KEYED }
    );
}

#[test]
fn open_connect_requires_real_link_before_connected() {
    let mut d = Brcmf::new(MockSdio::new());
    d.connect_open(b"OpenNet").unwrap();
    assert!(!d.is_connected());
    assert!(!d.link_up());
    assert!(d.link_info().is_none());
    assert_eq!(d.take_link_change(), None);
    assert_eq!(d.association_generation(), 0);

    // SET_SSID success alone must not claim association.
    let set_ssid = event_payload_ex(
        BRCMF_E_SET_SSID,
        BRCMF_E_STATUS_SUCCESS,
        0,
        AA,
        &[],
    );
    d.handle_event_payload(&set_ssid).unwrap();
    assert!(!d.is_connected());
    assert!(d.link_info().is_none());

    d.handle_event_payload(&link_event(true, AA)).unwrap();
    assert!(d.is_connected());
    assert!(d.link_up());
    let info = d.link_info().unwrap();
    assert_eq!(info.bssid, AA);
    assert_eq!(d.take_link_change(), Some(true));
    assert_eq!(d.association_generation(), 1);

    // Link-up alone also completes an explicit open association.
    let mut d2 = Brcmf::new(MockSdio::new());
    d2.connect_open(b"OpenNet").unwrap();
    d2.handle_event_payload(&link_event(true, AA)).unwrap();
    assert!(d2.is_connected());
    assert_eq!(d2.link_info().unwrap().bssid, AA);
}

#[test]
fn firmware_link_down_after_established_connection_reports_loss() {
    let mut m = MockSdio::new();
    let rec = bss_record([0xAA; 6], b"HomeWiFi", -55, 6, CAPABILITY_PRIVACY, &[]);
    let escan = escan_result_payload(1, &[rec]);
    m.push_f2_rx(rx_sdpcm(
        0,
        SDPCM_EVENT_CHANNEL,
        0,
        8,
        &event_payload(BRCMF_E_ESCAN_RESULT, 0, &escan),
    ));
    m.push_f2_rx(rx_sdpcm(
        1,
        SDPCM_EVENT_CHANNEL,
        0,
        8,
        &event_payload(BRCMF_E_SCAN_COMPLETE, 0, &[]),
    ));
    let mut d = Brcmf::new(m);
    d.scan_blocking(1).unwrap();
    assert_eq!(d.scan_results().len(), 1);

    d.connect_open(b"HomeWiFi").unwrap();
    d.handle_event_payload(&event_payload_ex(
        BRCMF_E_SET_SSID,
        BRCMF_E_STATUS_SUCCESS,
        0,
        AA,
        &[],
    ))
    .unwrap();
    d.handle_event_payload(&link_event(true, AA)).unwrap();
    assert!(d.is_connected());
    assert_eq!(d.take_link_change(), Some(true));
    assert_eq!(d.link_info().unwrap().bssid, AA);

    d.handle_event_payload(&link_event(false, [0u8; 6])).unwrap();
    assert!(!d.is_connected());
    assert!(!d.link_up());
    assert!(d.link_info().is_none());
    assert!(d.take_link_lost(), "established link loss must be reported");
    assert!(!d.take_link_lost(), "loss signal is one-shot");
    assert_eq!(d.take_link_change(), Some(false));
    assert_eq!(d.association_generation(), 2);
    assert_eq!(d.scan_results().len(), 1, "scan results survive link loss");
    let st = d.query_status().unwrap();
    assert!(!st.connected);
    assert_eq!(st.bssid, [0u8; 6]);

    // Deauth/disassoc indications after an established link also produce loss.
    d.connect_open(b"HomeWiFi").unwrap();
    d.handle_event_payload(&link_event(true, AA)).unwrap();
    assert!(d.is_connected());
    d.take_link_change();
    d.handle_event_payload(&event_payload(BRCMF_E_DEAUTH_IND, 0, &[])).unwrap();
    assert!(!d.is_connected());
    assert!(d.take_link_lost());
    assert_eq!(d.take_link_change(), Some(false));
}

#[test]
fn link_down_while_associating_is_not_reported_as_loss() {
    let mut d = Brcmf::new(MockSdio::new());
    d.connect_wpa2_psk_fwsup(b"HomeWiFi", b"supersecret").unwrap();
    d.handle_event_payload(&link_event(false, [0u8; 6])).unwrap();
    assert!(!d.is_connected());
    assert!(!d.take_link_lost());
    assert_eq!(d.take_link_change(), None);

    // Still associating: a real link up + PSK KEYED completes normally.
    d.handle_event_payload(&event_payload_ex(BRCMF_E_PSK_SUP, BRCMF_SUP_KEYED, 0, AA, &[]))
        .unwrap();
    d.handle_event_payload(&link_event(true, AA)).unwrap();
    assert!(d.is_connected());
    assert!(!d.take_link_lost());
    assert_eq!(d.take_link_change(), Some(true));

    // Explicit open association: link-down is temporary too, not loss.
    let mut d2 = Brcmf::new(MockSdio::new());
    d2.connect_open(b"OpenNet").unwrap();
    d2.handle_event_payload(&link_event(false, [0u8; 6])).unwrap();
    assert!(!d2.is_connected());
    assert!(!d2.take_link_lost());
    assert_eq!(d2.take_link_change(), None);

    // Deauth while associating is a connect error, not established loss.
    let mut d3 = Brcmf::new(MockSdio::new());
    d3.connect_open(b"OpenNet").unwrap();
    d3.handle_event_payload(&event_payload(BRCMF_E_DEAUTH_IND, 0, &[])).unwrap();
    assert!(!d3.is_connected());
    assert!(!d3.take_link_lost());
    assert_eq!(d3.assoc_error(), Some("wifi: association rejected"));
}

#[test]
fn rx_next_frame_folds_link_events_and_preserves_scan() {
    let mut m = MockSdio::new();
    let rec = bss_record(AA, b"HomeWiFi", -55, 6, CAPABILITY_PRIVACY, &[]);
    let escan = escan_result_payload(1, &[rec]);
    m.push_f2_rx(rx_sdpcm(
        0,
        SDPCM_EVENT_CHANNEL,
        0,
        8,
        &event_payload(BRCMF_E_ESCAN_RESULT, 0, &escan),
    ));
    m.push_f2_rx(rx_sdpcm(
        1,
        SDPCM_EVENT_CHANNEL,
        0,
        8,
        &event_payload(BRCMF_E_SCAN_COMPLETE, 0, &[]),
    ));
    let mut d = Brcmf::new(m);
    d.scan_blocking(1).unwrap();
    assert_eq!(d.scan_results().len(), 1);

    d.connect_open(b"HomeWiFi").unwrap();
    d.bus_mut().push_f2_rx(rx_sdpcm(
        2,
        SDPCM_EVENT_CHANNEL,
        0,
        8,
        &event_payload_ex(BRCMF_E_SET_SSID, BRCMF_E_STATUS_SUCCESS, 0, AA, &[]),
    ));
    d.bus_mut().push_f2_rx(rx_sdpcm(
        3,
        SDPCM_EVENT_CHANNEL,
        0,
        8,
        &link_event(true, AA),
    ));
    assert_eq!(d.rx_next_frame().unwrap(), None);
    assert!(d.is_connected());
    assert_eq!(d.link_info().unwrap().bssid, AA);

    d.bus_mut().push_f2_rx(rx_sdpcm(
        4,
        SDPCM_EVENT_CHANNEL,
        0,
        8,
        &link_event(false, [0u8; 6]),
    ));
    assert_eq!(d.rx_next_frame().unwrap(), None);
    assert!(!d.is_connected());
    assert!(!d.link_up());
    assert!(d.take_link_lost());
    assert_eq!(d.take_link_change(), Some(false));
    assert_eq!(d.scan_results().len(), 1);
}

#[test]
fn disconnect_clears_loss_and_transition_signals() {
    let mut d = Brcmf::new(MockSdio::new());
    d.connect_open(b"OpenNet").unwrap();
    d.handle_event_payload(&link_event(true, AA)).unwrap();
    assert!(d.is_connected());
    d.take_link_change();
    d.disconnect().unwrap();
    assert!(!d.is_connected());
    assert!(!d.link_up());
    assert!(!d.take_link_lost());
    assert_eq!(d.take_link_change(), None);
    assert_eq!(d.association_generation(), 1);

    // disconnect after a pending unexpected loss must clear the signal.
    d.connect_open(b"OpenNet").unwrap();
    d.handle_event_payload(&link_event(true, AA)).unwrap();
    d.handle_event_payload(&link_event(false, [0u8; 6])).unwrap();
    d.disconnect().unwrap();
    assert!(!d.take_link_lost());
    assert_eq!(d.take_link_change(), None);
}

#[test]
fn enable_sdio_irq_sets_cccr_intx_bits() {
    let mut d = Brcmf::new(MockSdio::new());
    d.enable_sdio_irq().unwrap();
    let val = d.bus().regs.get(&(SDIO_FUNC0, CCCR_INTX)).copied().unwrap_or(0);
    assert_eq!(val & (INTX_IENM | INTX_IEN1 | INTX_IEN2), INTX_IENM | INTX_IEN1 | INTX_IEN2);
}
