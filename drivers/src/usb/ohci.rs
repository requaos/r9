//! Minimal OHCI host driver for the RK3588 USB 2.0 companion ports.
//!
//! The Orange Pi 5 Pro's three white USB 2.0 ports hang off two EHCI/OHCI
//! companion pairs.  Low- and full-speed HID devices (wired mice, wireless
//! keyboard receivers) attach to the OHCI side, so this driver implements the
//! subset needed for HID boot-protocol keyboards and mice: control transfers,
//! one interrupt-IN endpoint per HID interface, and root-port reset/power.
//!
//! The driver is deliberately synchronous and polled from the kernel tick via
//! the platform's `poll_usb_hid` hook; it does not use OHCI interrupts.

#![forbid(unsafe_code)]

use alloc::vec::Vec;
use alloc::collections::VecDeque;

use port::Result;

use super::usb_hid::{
    CursorState, HidPointerEvent, MouseReportLayout, MouseSample, decode_mouse_report,
    decode_pointer_report, hid_usage_to_char, parse_mouse_report_descriptor,
};

// ---------------------------------------------------------------------------
// Register offsets and bits (OHCI spec / Linux ohci.h).
// ---------------------------------------------------------------------------

const HcRevision: usize = 0x00;
const HcControl: usize = 0x04;
const HcCommandStatus: usize = 0x08;
const HcInterruptStatus: usize = 0x0c;
const HcInterruptEnable: usize = 0x10;
const HcInterruptDisable: usize = 0x14;
const HcHCCA: usize = 0x18;
const HcControlHeadED: usize = 0x20;
const HcBulkHeadED: usize = 0x28;
const HcDoneHead: usize = 0x30;
const HcFmInterval: usize = 0x34;
const HcPeriodicStart: usize = 0x40;
const HcRhDescriptorA: usize = 0x48;
const HcRhDescriptorB: usize = 0x4c;
const HcRhStatus: usize = 0x50;
const HcRhPortStatus1: usize = 0x54;

const OHCI_CTRL_CBSR: u32 = 3 << 0;
const OHCI_CTRL_PLE: u32 = 1 << 2;
const OHCI_CTRL_IE: u32 = 1 << 3;
const OHCI_CTRL_CLE: u32 = 1 << 4;
const OHCI_CTRL_BLE: u32 = 1 << 5;
const OHCI_CTRL_HCFS: u32 = 3 << 6;
const OHCI_CTRL_RWC: u32 = 1 << 9;
const OHCI_USB_RESET: u32 = 0 << 6;
const OHCI_USB_OPER: u32 = 2 << 6;

const OHCI_HCR: u32 = 1 << 0;
const OHCI_CLF: u32 = 1 << 1;
const OHCI_BLF: u32 = 1 << 2;

const OHCI_INTR_WDH: u32 = 1 << 1;
const OHCI_INTR_MIE: u32 = 1 << 31;

const RH_A_NDP: u32 = 0xff << 0;
const RH_A_NPS: u32 = 1 << 9;
const RH_A_NOCP: u32 = 1 << 12;
const RH_A_OCPM: u32 = 1 << 11;
const RH_A_POTPGT: u32 = 0xff << 24;
const RH_B_PPCM: u32 = 0xffff_0000;

const RH_HS_LPSC: u32 = 1 << 16;
const RH_PS_CCS: u32 = 0x0000_0001;
const RH_PS_PES: u32 = 0x0000_0002;
const RH_PS_PRS: u32 = 0x0000_0010;
const RH_PS_PPS: u32 = 0x0000_0100;
const RH_PS_LSDA: u32 = 0x0000_0200;
const RH_PS_CSC: u32 = 0x0001_0000;
const RH_PS_PESC: u32 = 0x0002_0000;
const RH_PS_PSSC: u32 = 0x0004_0000;
const RH_PS_OCIC: u32 = 0x0008_0000;
const RH_PS_PRSC: u32 = 0x0010_0000;

const TD_CC: u32 = 0xf000_0000;
const TD_T_DATA0: u32 = 0x0200_0000;
const TD_T_DATA1: u32 = 0x0300_0000;
const TD_T_TOGGLE: u32 = 0;
const TD_DP_SETUP: u32 = 0x0000_0000;
const TD_DP_IN: u32 = 0x0010_0000;
const TD_DP_OUT: u32 = 0x0008_0000;
const TD_R: u32 = 0x0004_0000;
const TD_CC_SHIFT: u32 = 28;
const TD_CC_NOERROR: u32 = 0;
const TD_CC_NOT_ACCESSED: u32 = 0xf;
const TD_PTR_MASK: u32 = !0x1f;

const ED_LOWSPEED: u32 = 1 << 13;
const ED_IN: u32 = 2 << 11;
const ED_H: u32 = 0x01;
const ED_C: u32 = 0x02;
const ED_PTR_MASK: u32 = !0x0f;

const FI: u32 = 0x2edf;
const LSTHRESH: u32 = 0x628;
const FIT: u32 = 1 << 31;

// ---------------------------------------------------------------------------
// Trait seams for MMIO and DMA.
// ---------------------------------------------------------------------------

pub trait OhciRegs {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

impl<T: OhciRegs + ?Sized> OhciRegs for &T {
    fn read32(&self, off: usize) -> u32 {
        (**self).read32(off)
    }
    fn write32(&self, off: usize, val: u32) {
        (**self).write32(off, val)
    }
}

/// Opaque DMA buffer handle.
pub type OhciBuf = usize;

pub trait OhciDma {
    fn alloc(&mut self, size: usize) -> Result<OhciBuf>;
    fn phys(&self, buf: OhciBuf) -> u64;
    fn write32(&mut self, buf: OhciBuf, off: usize, val: u32);
    fn read32(&self, buf: OhciBuf, off: usize) -> u32;
    fn write_bytes(&mut self, buf: OhciBuf, off: usize, data: &[u8]);
    fn read_bytes(&self, buf: OhciBuf, off: usize, out: &mut [u8]);
    fn sync_for_device(&mut self, buf: OhciBuf, off: usize, len: usize);
    fn sync_for_cpu(&mut self, buf: OhciBuf, off: usize, len: usize);
}

// ---------------------------------------------------------------------------
// Descriptor helpers.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HidKind {
    Keyboard,
    Mouse,
}

#[derive(Clone, Copy)]
struct EndpointDesc {
    address: u8,
    max_packet: u16,
    interval: u8,
}

#[derive(Clone, Copy)]
struct InterfaceDesc {
    number: u8,
    class: u8,
    subclass: u8,
    protocol: u8,
    report_len: u16,
    endpoint: Option<EndpointDesc>,
}

struct ConfigDesc {
    value: u8,
    interfaces: Vec<InterfaceDesc>,
}

fn parse_config(bytes: &[u8]) -> Option<ConfigDesc> {
    if bytes.len() < 9 || bytes[0] < 9 || bytes[1] != 2 {
        return None;
    }
    let total = usize::from(u16::from_le_bytes([bytes[2], bytes[3]])).min(bytes.len());
    let value = bytes[5];
    let mut interfaces = Vec::new();
    let mut current: Option<InterfaceDesc> = None;
    let mut off = 0usize;
    while off + 2 <= total {
        let len = usize::from(bytes[off]);
        let ty = bytes[off + 1];
        if len < 2 || off + len > total {
            break;
        }
        match ty {
            4 if len >= 9 => {
                if let Some(iface) = current.take() {
                    interfaces.push(iface);
                }
                current = Some(InterfaceDesc {
                    number: bytes[off + 2],
                    class: bytes[off + 5],
                    subclass: bytes[off + 6],
                    protocol: bytes[off + 7],
                    report_len: 0,
                    endpoint: None,
                });
            }
            5 if len >= 7 => {
                let address = bytes[off + 2];
                let attributes = bytes[off + 3];
                let mps = u16::from_le_bytes([bytes[off + 4], bytes[off + 5]]) & 0x07ff;
                let interval = bytes[off + 6];
                if (attributes & 3) == 3
                    && address & 0x80 != 0
                    && let Some(iface) = current.as_mut()
                    && iface.endpoint.is_none()
                {
                    iface.endpoint = Some(EndpointDesc {
                        address,
                        max_packet: mps.max(1),
                        interval,
                    });
                }
            }
            0x21 if len >= 9 => {
                if let Some(iface) = current.as_mut() {
                    iface.report_len = u16::from_le_bytes([bytes[off + 7], bytes[off + 8]]);
                }
            }
            _ => {}
        }
        off += len;
    }
    if let Some(iface) = current {
        interfaces.push(iface);
    }
    Some(ConfigDesc { value, interfaces })
}

// ---------------------------------------------------------------------------
// Endpoint state.
// ---------------------------------------------------------------------------

struct OhciEndpoint {
    page: OhciBuf,
    ed_phys: u64,
    td_phys: [u64; 2],
    data_phys: u64,
    data_len: usize,
    dummy: usize,
    pending: usize,
    kind: HidKind,
    report_protocol: bool,
    mouse_layout: Option<MouseReportLayout>,
    last_keys: [u8; 6],
    last_mods: u8,
}

impl OhciEndpoint {
    fn pending_off(&self) -> usize {
        0x10 + self.pending * 0x10
    }
    fn dummy_off(&self) -> usize {
        0x10 + self.dummy * 0x10
    }
}

const PAGE_ED: usize = 0x00;
const PAGE_TD0: usize = 0x10;
const PAGE_TD1: usize = 0x20;
const PAGE_DATA: usize = 0x40;
const PAGE_SIZE: usize = 0x1000;

// Control-transfer layout in one page.
const CTRL_ED: usize = 0x00;
const CTRL_TD_BASE: usize = 0x10;
const CTRL_TD_SLOTS: usize = 8;
const CTRL_SETUP: usize = 0x100;
const CTRL_DATA: usize = 0x120;
const CTRL_DATA_MAX: usize = 512;
const CTRL_HCCA: usize = 0x400;

// ---------------------------------------------------------------------------
// OHCI host.
// ---------------------------------------------------------------------------

pub struct OhciHidHost<'a, R: OhciRegs, D: OhciDma> {
    regs: &'a R,
    dma: &'a mut D,
    delay_us: fn(u32),
    hcca: OhciBuf,
    ctrl: OhciBuf,
    ctrl_dummy: usize,
    ports: u8,
    endpoints: Vec<OhciEndpoint>,
    kbd_bytes: VecDeque<u8>,
    cursor: CursorState,
    enum_error: Option<&'static str>,
    last_vid: u16,
    last_pid: u16,
    last_class: u8,
    last_ifaces: u8,
    next_address: u8,
    mouse_reports: u64,
    kbd_reports: u64,
    intr_errors: u64,
    last_intr_cc: u8,
    last_raw: [u8; 8],
    last_len: u8,
    hub_addr: u8,
    hub_mps: u16,
    hub_low: bool,
    hub_port: u8,
}

/// Snapshot of OHCI controller/endpoint state for bring-up diagnostics.
#[derive(Clone, Copy, Debug, Default)]
pub struct OhciPollDebug {
    pub port: u32,
    pub control: u32,
    pub intr: u32,
    pub frame: u32,
    pub done_head: u32,
    pub hcca0: u32,
    pub fm_interval: u32,
    pub periodic_start: u32,
    pub ed_info: u32,
    pub ed_head: u32,
    pub ed_tail: u32,
    pub pending_info: u32,
    pub pending_phys: u32,
    pub dummy_info: u32,
    pub pending_idx: u8,
    pub dummy_idx: u8,
    pub td0_info: u32,
    pub td1_info: u32,
    pub last_len: u8,
    pub last_raw: [u8; 8],
}

impl<'a, R: OhciRegs, D: OhciDma> OhciHidHost<'a, R, D> {
    pub fn init(regs: &'a R, dma: &'a mut D, delay_us: fn(u32)) -> Result<Self> {
        port::println!("ohci init: start");
        let revision = regs.read32(HcRevision);
        if revision & 0xff != 0x10 {
            return Err("ohci: unexpected revision");
        }
        // Disable interrupts; this driver polls.
        regs.write32(HcInterruptDisable, OHCI_INTR_MIE);
        let _ = regs.read32(HcControl);

        port::println!("ohci init: rev={revision:#x}");
        // Put the controller into reset state and wait for it to settle.
        let mut control = regs.read32(HcControl) & OHCI_CTRL_RWC;
        control |= OHCI_USB_RESET;
        regs.write32(HcControl, control);
        let _ = regs.read32(HcControl);
        delay_us(50_000);
        port::println!("ohci init: reset state done");

        // Host Controller Reset.
        regs.write32(HcCommandStatus, OHCI_HCR);
        for _ in 0..1000 {
            if regs.read32(HcCommandStatus) & OHCI_HCR == 0 {
                break;
            }
            delay_us(1);
        }
        port::println!("ohci init: hcr done");

        let rh_a = regs.read32(HcRhDescriptorA);
        let ports = (rh_a & RH_A_NDP) as u8;
        port::println!("ohci init: rh_a={rh_a:#x} ports={ports}");

        let hcca = dma.alloc(PAGE_SIZE)?;
        let ctrl = dma.alloc(PAGE_SIZE)?;
        for off in (0..PAGE_SIZE).step_by(4) {
            dma.write32(hcca, off, 0);
            dma.write32(ctrl, off, 0);
        }
        dma.sync_for_device(hcca, 0, PAGE_SIZE);
        dma.sync_for_device(ctrl, 0, PAGE_SIZE);
        // Prepare the control ED before enabling the controller so it never
        // fetches an ED from address 0.
        let ctrl_ed_phys = dma.phys(ctrl) as u32 + CTRL_ED as u32;
        let td0_phys = dma.phys(ctrl) as u32 + PAGE_TD0 as u32;
        dma.write32(ctrl, CTRL_ED + 0, 8 << 16);
        dma.write32(ctrl, CTRL_ED + 4, td0_phys);
        dma.write32(ctrl, CTRL_ED + 8, td0_phys);
        dma.write32(ctrl, CTRL_ED + 12, 0);
        dma.write32(ctrl, PAGE_TD0 + 0, TD_CC);
        dma.write32(ctrl, PAGE_TD0 + 4, 0);
        dma.write32(ctrl, PAGE_TD0 + 8, td0_phys);
        dma.write32(ctrl, PAGE_TD0 + 12, 0);
        dma.sync_for_device(ctrl, 0, 0x100);
        port::println!("ohci init: dma allocated ed={ctrl_ed_phys:#x} hcca={:#x}", dma.phys(hcca));

        regs.write32(HcControlHeadED, ctrl_ed_phys);
        regs.write32(HcBulkHeadED, 0);
        regs.write32(HcHCCA, dma.phys(hcca) as u32);

        // Frame interval and periodic start.
        let fi = FI;
        let fminterval = fi | (FSMP(fi) << 16);
        let fit = regs.read32(HcFmInterval) & FIT;
        regs.write32(HcFmInterval, (fit ^ FIT) | fminterval);
        regs.write32(HcPeriodicStart, (9 * fi / 10) & 0x3fff);
        regs.write32(0x44, LSTHRESH); // HcLSThreshold
        port::println!("ohci init: frame interval done");

        // Start controller in operational state (lists are enabled lazily,
        // matching Linux: only control after the ED is linked, periodic after
        // the first ED is installed in HCCA).
        let old_control = regs.read32(HcControl);
        port::println!("ohci init: old control={old_control:#x}");
        control = (old_control & OHCI_CTRL_RWC) | OHCI_CTRL_CBSR | OHCI_USB_OPER;
        regs.write32(HcControl, control);
        port::println!("ohci init: wrote control={control:#x}");
        regs.write32(HcInterruptStatus, !0);
        port::println!("ohci init: cleared interrupt status");
        regs.write32(HcInterruptEnable, 0);
        port::println!("ohci init: operational");

        // Root hub: per-port over-current reporting, power all ports.
        let mut a = regs.read32(HcRhDescriptorA);
        a &= !RH_A_NOCP;
        a |= RH_A_OCPM;
        regs.write32(HcRhDescriptorA, a);
        regs.write32(HcRhStatus, RH_HS_LPSC);
        regs.write32(HcRhDescriptorB, RH_B_PPCM);
        for port in 1..=ports {
            let off = HcRhPortStatus1 + usize::from(port - 1) * 4;
            let _ = regs.write32(off, RH_PS_PPS);
        }
        let potpgt_ms = (a >> 23) & 0x1fe;
        port::println!("ohci init: root hub powered potpgt_ms={potpgt_ms}");
        // Let the PHY and port VBUS settle before the first connect check.
        delay_us(potpgt_ms.clamp(100, 1000) * 1000);
        port::println!("ohci init: settle done");

        let mut host = Self {
            regs,
            dma,
            delay_us,
            hcca,
            ctrl,
            ctrl_dummy: 0,
            ports,
            endpoints: Vec::new(),
            kbd_bytes: VecDeque::new(),
            cursor: CursorState::default(),
            enum_error: None,
            last_vid: 0,
            last_pid: 0,
            last_class: 0,
            last_ifaces: 0,
            next_address: 1,
            mouse_reports: 0,
            kbd_reports: 0,
            intr_errors: 0,
            last_intr_cc: 0,
            last_raw: [0; 8],
            last_len: 0,
            hub_addr: 0,
            hub_mps: 0,
            hub_low: false,
            hub_port: 0,
        };
        host.init_control_ed();
        Ok(host)
    }

    fn init_control_ed(&mut self) {
        let td0_phys = self.dma.phys(self.ctrl) + PAGE_TD0 as u64;
        self.dma.write32(self.ctrl, CTRL_ED + 0, 8 << 16); // FA 0, MPS 8
        self.dma.write32(self.ctrl, CTRL_ED + 4, td0_phys as u32); // tail
        self.dma.write32(self.ctrl, CTRL_ED + 8, td0_phys as u32); // head
        self.dma.write32(self.ctrl, CTRL_ED + 12, 0);
        self.dma.write32(self.ctrl, PAGE_TD0 + 0, TD_CC);
        self.dma.write32(self.ctrl, PAGE_TD0 + 4, 0);
        self.dma.write32(self.ctrl, PAGE_TD0 + 8, td0_phys as u32);
        self.dma.write32(self.ctrl, PAGE_TD0 + 12, 0);
        self.dma.sync_for_device(self.ctrl, 0, 0x100);
        let ed_phys = self.dma.phys(self.ctrl) + CTRL_ED as u64;
        self.regs.write32(HcControlHeadED, ed_phys as u32);
    }

    pub fn ports(&self) -> u8 {
        self.ports
    }

    pub fn port_status_raw(&self, port: u8) -> u32 {
        self.port_status(port)
    }

    pub fn last_enum_error(&self) -> Option<&'static str> {
        self.enum_error
    }

    pub fn last_device(&self) -> (u16, u16, u8, u8) {
        (self.last_vid, self.last_pid, self.last_class, self.last_ifaces)
    }

    pub fn set_screen(&mut self, width: u32, height: u32) {
        self.cursor.set_screen(width, height);
    }

    pub fn kbd_pending(&self) -> bool {
        !self.kbd_bytes.is_empty()
    }

    /// Interrupt-endpoint counters: (mouse reports, keyboard reports, errors, last completion code).
    pub fn poll_stats(&self) -> (u64, u64, u64, u8) {
        (self.mouse_reports, self.kbd_reports, self.intr_errors, self.last_intr_cc)
    }

    /// Read back controller and first-endpoint state for diagnostics.
    pub fn debug_state(&mut self) -> OhciPollDebug {
        self.dma.sync_for_cpu(self.hcca, 0, 0x100);
        let mut dbg = OhciPollDebug {
            port: self.port_status(1),
            control: self.regs.read32(HcControl),
            intr: self.regs.read32(HcInterruptStatus),
            frame: self.dma.read32(self.hcca, 0x80) & 0xffff,
            done_head: self.dma.read32(self.hcca, 0x84),
            hcca0: self.dma.read32(self.hcca, 0),
            fm_interval: self.regs.read32(HcFmInterval),
            periodic_start: self.regs.read32(HcPeriodicStart),
            last_len: self.last_len,
            last_raw: self.last_raw,
            ..OhciPollDebug::default()
        };
        if let Some(ep) = self.endpoints.first() {
            let page = ep.page;
            let p_off = ep.pending_off();
            let d_off = ep.dummy_off();
            self.dma.sync_for_cpu(page, 0, PAGE_DATA + 64);
            dbg.ed_info = self.dma.read32(page, PAGE_ED);
            dbg.ed_tail = self.dma.read32(page, PAGE_ED + 4);
            dbg.ed_head = self.dma.read32(page, PAGE_ED + 8);
            dbg.pending_info = self.dma.read32(page, p_off);
            dbg.pending_phys = self.dma.read32(page, p_off + 4);
            dbg.dummy_info = self.dma.read32(page, d_off);
            dbg.pending_idx = ep.pending as u8;
            dbg.dummy_idx = ep.dummy as u8;
            dbg.td0_info = self.dma.read32(page, PAGE_TD0);
            dbg.td1_info = self.dma.read32(page, PAGE_TD1);
        }
        dbg
    }

    /// Query the downstream port of the enumerated hub (bring-up diagnostics).
    pub fn hub_port_status_debug(&mut self) -> Option<(u8, u16, u16)> {
        if self.hub_addr == 0 || self.hub_port == 0 {
            return None;
        }
        let port = self.hub_port;
        let (status, change) =
            self.hub_port_status(self.hub_addr, self.hub_mps, self.hub_low, port).ok()?;
        Some((port, status, change))
    }

    pub fn pop_kbd_bytes(&mut self, out: &mut [u8]) -> usize {
        let mut n = 0;
        while n < out.len() {
            let Some(b) = self.kbd_bytes.pop_front() else { break };
            out[n] = b;
            n += 1;
        }
        n
    }

    fn clear_done(&mut self) {
        self.dma.sync_for_cpu(self.hcca, 0x80, 8);
        let done = self.dma.read32(self.hcca, 0x84);
        if done != 0 {
            self.dma.write32(self.hcca, 0x84, 0);
            self.dma.sync_for_device(self.hcca, 0x80, 8);
        }
        self.regs.write32(HcInterruptStatus, OHCI_INTR_WDH);
    }

    fn port_status(&self, port: u8) -> u32 {
        self.regs.read32(HcRhPortStatus1 + usize::from(port.saturating_sub(1)) * 4)
    }

    fn reset_port(&mut self, port: u8) -> Result<u32> {
        let off = HcRhPortStatus1 + usize::from(port - 1) * 4;
        let initial = self.port_status(port);
        if initial & RH_PS_CCS == 0 {
            return Err("ohci: port not connected");
        }
        // Clear stale change bits first.
        let _ = self.regs.write32(off, RH_PS_CSC | RH_PS_PESC | RH_PS_PSSC | RH_PS_OCIC | RH_PS_PRSC);
        // Issue a 50 ms reset as repeated short pulses, matching the hub spec.
        for _ in 0..5 {
            let _ = self.regs.write32(off, RH_PS_PRS);
            for _ in 0..20 {
                if self.port_status(port) & RH_PS_PRS == 0 {
                    break;
                }
                (self.delay_us)(500);
            }
            (self.delay_us)(9_000);
            let _ = self.regs.write32(off, RH_PS_PRSC);
        }
        let status = self.port_status(port);
        let _ = self.regs.write32(off, RH_PS_CSC | RH_PS_PESC | RH_PS_PSSC | RH_PS_OCIC | RH_PS_PRSC);
        if status & RH_PS_CCS == 0 {
            return Err("ohci: device disconnected during reset");
        }
        if status & RH_PS_PES == 0 {
            return Err("ohci: port not enabled after reset");
        }
        Ok(status)
    }

    // -- Control transfers -------------------------------------------------

    fn control_ed_info(&self) -> u32 {
        self.dma.read32(self.ctrl, CTRL_ED + 0)
    }

    /// Park the control ED on `dummy` after an error or an unsettled completion.
    fn reset_control_ed(&mut self, dummy: u32) {
        self.dma.write32(self.ctrl, CTRL_ED + 4, dummy);
        self.dma.write32(self.ctrl, CTRL_ED + 8, dummy);
        self.dma.sync_for_device(self.ctrl, CTRL_ED, 16);
    }

    fn set_control_device(&mut self, address: u8, max_packet: u16, low_speed: bool) {
        let mut info = u32::from(address) & 0x7f;
        info |= (u32::from(max_packet) & 0x7ff) << 16;
        if low_speed {
            info |= ED_LOWSPEED;
        }
        self.dma.write32(self.ctrl, CTRL_ED + 0, info);
        self.dma.sync_for_device(self.ctrl, CTRL_ED, 16);
    }

    fn control_transfer(
        &mut self,
        address: u8,
        max_packet: u16,
        low_speed: bool,
        setup: [u8; 8],
        data_out: Option<&[u8]>,
        data_in: Option<&mut [u8]>,
    ) -> Result<usize> {
        self.set_control_device(address, max_packet, low_speed);
        self.clear_done();

        let data_len = data_out.map_or(0, |d| d.len()).max(data_in.as_ref().map_or(0, |d| d.len()));
        if data_len > CTRL_DATA_MAX {
            return Err("ohci: control data too large");
        }
        let d = self.ctrl_dummy;
        let td = |idx: usize| self.dma.phys(self.ctrl) + (CTRL_TD_BASE + idx * 0x10) as u64;
        let td_data = td((d + 1) % CTRL_TD_SLOTS);
        let td_status = td((d + 2) % CTRL_TD_SLOTS);
        let td_next = td((d + 3) % CTRL_TD_SLOTS);

        self.dma.write_bytes(self.ctrl, CTRL_SETUP, &setup);
        if let Some(out) = data_out {
            self.dma.write_bytes(self.ctrl, CTRL_DATA, out);
        }
        // Clear data buffer for IN.
        if data_in.is_some() {
            let zeros = [0u8; CTRL_DATA_MAX];
            self.dma.write_bytes(self.ctrl, CTRL_DATA, &zeros[..data_len]);
        }

        let setup_off = CTRL_TD_BASE + d * 0x10;
        let setup_next = if data_len > 0 { td_data } else { td_status };
        self.dma.write32(self.ctrl, setup_off + 0, TD_CC | TD_DP_SETUP | TD_T_DATA0);
        self.dma.write32(self.ctrl, setup_off + 4, self.dma.phys(self.ctrl) as u32 + CTRL_SETUP as u32);
        self.dma.write32(self.ctrl, setup_off + 8, setup_next as u32);
        self.dma.write32(self.ctrl, setup_off + 12, self.dma.phys(self.ctrl) as u32 + CTRL_SETUP as u32 + 7);

        let data_idx = (d + 1) % CTRL_TD_SLOTS;
        let data_off = CTRL_TD_BASE + data_idx * 0x10;
        if data_len > 0 {
            let is_out = data_out.is_some();
            let info = TD_CC | TD_R | TD_T_DATA1 | if is_out { TD_DP_OUT } else { TD_DP_IN };
            self.dma.write32(self.ctrl, data_off + 0, info);
            self.dma.write32(self.ctrl, data_off + 4, self.dma.phys(self.ctrl) as u32 + CTRL_DATA as u32);
            self.dma.write32(self.ctrl, data_off + 8, td_status as u32);
            self.dma.write32(
                self.ctrl,
                data_off + 12,
                self.dma.phys(self.ctrl) as u32 + CTRL_DATA as u32 + data_len as u32 - 1,
            );
        } else {
            self.dma.write32(self.ctrl, data_off + 0, TD_CC);
            self.dma.write32(self.ctrl, data_off + 4, 0);
            self.dma.write32(self.ctrl, data_off + 8, td_status as u32);
            self.dma.write32(self.ctrl, data_off + 12, 0);
        }

        let status_idx = (d + 2) % CTRL_TD_SLOTS;
        let status_off = CTRL_TD_BASE + status_idx * 0x10;
        let status_dp = if data_out.is_some() || data_len == 0 { TD_DP_IN } else { TD_DP_OUT };
        self.dma.write32(self.ctrl, status_off + 0, TD_CC | TD_T_DATA1 | status_dp);
        self.dma.write32(self.ctrl, status_off + 4, 0);
        self.dma.write32(self.ctrl, status_off + 8, td_next as u32);
        self.dma.write32(self.ctrl, status_off + 12, 0);

        // The next dummy TD is empty.
        let next_idx = (d + 3) % CTRL_TD_SLOTS;
        let next_off = CTRL_TD_BASE + next_idx * 0x10;
        self.dma.write32(self.ctrl, next_off + 0, TD_CC);
        self.dma.write32(self.ctrl, next_off + 4, 0);
        self.dma.write32(self.ctrl, next_off + 8, td_next as u32);
        self.dma.write32(self.ctrl, next_off + 12, 0);

        // Link the control ED's tail to the new dummy.
        self.dma.write32(self.ctrl, CTRL_ED + 4, td_next as u32);
        // Clear a halt bit on the ED head before submitting.
        let head = self.dma.read32(self.ctrl, CTRL_ED + 8) & !ED_H;
        self.dma.write32(self.ctrl, CTRL_ED + 8, head);
        // The setup and data buffers live past 0x100; clean the whole control
        // page region the controller reads.
        self.dma.sync_for_device(self.ctrl, 0, CTRL_DATA + CTRL_DATA_MAX);

        // Kick the control list.
        let ctl = self.regs.read32(HcControl);
        if ctl & OHCI_CTRL_CLE == 0 {
            self.regs.write32(HcControl, ctl | OHCI_CTRL_CLE);
        }
        self.regs.write32(HcCommandStatus, OHCI_CLF);

        let mut done = false;
        let mut cc = TD_CC_NOT_ACCESSED;
        for _ in 0..100 {
            self.dma.sync_for_cpu(self.ctrl, status_off, 16);
            let info = self.dma.read32(self.ctrl, status_off + 0);
            cc = (info >> TD_CC_SHIFT) & 0xf;
            if cc != TD_CC_NOT_ACCESSED {
                done = true;
                break;
            }
            // If an earlier TD failed, the controller halts and the status TD
            // stays NotAccessed; inspect setup/data TDs for an error CC.
            self.dma.sync_for_cpu(self.ctrl, setup_off, 16);
            let setup_cc = (self.dma.read32(self.ctrl, setup_off) >> TD_CC_SHIFT) & 0xf;
            self.dma.sync_for_cpu(self.ctrl, data_off, 16);
            let data_cc = (self.dma.read32(self.ctrl, data_off) >> TD_CC_SHIFT) & 0xf;
            if setup_cc != TD_CC_NOT_ACCESSED && setup_cc != TD_CC_NOERROR {
                cc = setup_cc;
                done = true;
                break;
            }
            if data_len > 0 && data_cc != TD_CC_NOT_ACCESSED && data_cc != TD_CC_NOERROR {
                cc = data_cc;
                done = true;
                break;
            }
            (self.delay_us)(1000);
        }

        self.ctrl_dummy = next_idx;
        self.clear_done();

        if !done {
            port::println!(
                "ohci: control timeout addr={address} mps={max_packet} low={low_speed} setup={setup:02x?} len={data_len} status={cc:#x} done={:#x} ctl={:#x} cmd={:#x} ed={:#x} head={:#x} tail={:#x}",
                self.regs.read32(HcDoneHead),
                self.regs.read32(HcControl),
                self.regs.read32(HcCommandStatus),
                self.control_ed_info(),
                self.dma.read32(self.ctrl, CTRL_ED + 8),
                self.dma.read32(self.ctrl, CTRL_ED + 4),
            );
            self.reset_control_ed(td_next as u32);
            return Err("ohci: control transfer timeout");
        }
        if cc != TD_CC_NOERROR {
            let setup_cc = (self.dma.read32(self.ctrl, setup_off) >> TD_CC_SHIFT) & 0xf;
            let data_cc = (self.dma.read32(self.ctrl, data_off) >> TD_CC_SHIFT) & 0xf;
            let status_cc = (self.dma.read32(self.ctrl, status_off) >> TD_CC_SHIFT) & 0xf;
            port::println!(
                "ohci: control fail addr={address} mps={max_packet} low={low_speed} setup={setup:02x?} len={data_len} cc={cc:#x} setup_cc={setup_cc:#x} data_cc={data_cc:#x} status_cc={status_cc:#x} done={:#x} ctl={:#x} cmd={:#x} ed={:#x} head={:#x} tail={:#x}",
                self.regs.read32(HcDoneHead),
                self.regs.read32(HcControl),
                self.regs.read32(HcCommandStatus),
                self.control_ed_info(),
                self.dma.read32(self.ctrl, CTRL_ED + 8),
                self.dma.read32(self.ctrl, CTRL_ED + 4),
            );
            self.reset_control_ed(td_next as u32);
            return Err(match cc {
                4 => "ohci: control transfer stalled",
                5 => "ohci: device not responding",
                _ => "ohci: control transfer failed",
            });
        }
        // Let the controller finish advancing the ED head to the new dummy
        // before the next transfer overwrites it.
        let mut idle = false;
        for _ in 0..100 {
            self.dma.sync_for_cpu(self.ctrl, CTRL_ED, 16);
            let head = self.dma.read32(self.ctrl, CTRL_ED + 8);
            if (head & ED_PTR_MASK) == td_next as u32 {
                idle = true;
                break;
            }
            (self.delay_us)(10);
        }
        if !idle {
            self.reset_control_ed(td_next as u32);
        }
        let mut actual = 0usize;
        let mut cbp = 0u32;
        if data_len > 0 && data_in.is_some() {
            self.dma.sync_for_cpu(self.ctrl, data_off, 16);
            cbp = self.dma.read32(self.ctrl, data_off + 4);
            let data_phys = self.dma.phys(self.ctrl) as u32 + CTRL_DATA as u32;
            actual = if cbp == 0 {
                data_len
            } else {
                (cbp.saturating_sub(data_phys) as usize).min(data_len)
            };
            if let Some(out) = data_in {
                self.dma.sync_for_cpu(self.ctrl, CTRL_DATA, actual);
                self.dma.read_bytes(self.ctrl, CTRL_DATA, &mut out[..actual]);
            }
        }
        self.dma.sync_for_cpu(self.ctrl, setup_off, 16);
        self.dma.sync_for_cpu(self.ctrl, data_off, 16);
        self.dma.sync_for_cpu(self.ctrl, status_off, 16);
        let setup_cc = (self.dma.read32(self.ctrl, setup_off) >> TD_CC_SHIFT) & 0xf;
        let data_cc = (self.dma.read32(self.ctrl, data_off) >> TD_CC_SHIFT) & 0xf;
        let status_cc = (self.dma.read32(self.ctrl, status_off) >> TD_CC_SHIFT) & 0xf;
        port::println!(
            "ohci: ctrl ok addr={address} mps={max_packet} low={low_speed} setup={setup:02x?} len={data_len} cc={setup_cc:#x}/{data_cc:#x}/{status_cc:#x} cbp={cbp:#x} actual={actual}"
        );
        Ok(actual)
    }

    fn get_descriptor(
        &mut self,
        address: u8,
        mps: u16,
        low: bool,
        desc_type: u8,
        desc_index: u8,
        lang_or_iface: u16,
        length: u16,
        buf: &mut [u8],
    ) -> Result<usize> {
        let setup = [
            0x80,
            6,
            desc_index,
            desc_type,
            (lang_or_iface & 0xff) as u8,
            (lang_or_iface >> 8) as u8,
            (length & 0xff) as u8,
            (length >> 8) as u8,
        ];
        self.control_transfer(address, mps, low, setup, None, Some(buf))
    }

    fn set_address(&mut self, address: u8, low: bool) -> Result<()> {
        let setup = [0x00, 5, address, 0, 0, 0, 0, 0];
        self.control_transfer(0, 8, low, setup, None, None)?;
        Ok(())
    }

    fn set_configuration(&mut self, address: u8, mps: u16, low: bool, value: u8) -> Result<()> {
        let setup = [0x00, 9, value, 0, 0, 0, 0, 0];
        self.control_transfer(address, mps, low, setup, None, None)?;
        Ok(())
    }

    fn set_protocol(&mut self, address: u8, mps: u16, low: bool, interface: u8, protocol: u8) -> Result<()> {
        let setup = [0x21, 0x0b, protocol, 0, interface, 0, 0, 0];
        self.control_transfer(address, mps, low, setup, None, None)?;
        Ok(())
    }

    fn get_hid_report(
        &mut self,
        address: u8,
        mps: u16,
        low: bool,
        interface: u8,
        buf: &mut [u8],
    ) -> Result<usize> {
        let setup = [0x81, 6, 0x00, 0x22, interface, 0, (buf.len() & 0xff) as u8, (buf.len() >> 8) as u8];
        self.control_transfer(address, mps, low, setup, None, Some(buf))
    }

    // -- Enumeration -------------------------------------------------------

    /// Reset and enumerate every connected root port.
    pub fn enumerate_hid_devices(&mut self) -> usize {
        let mut total = 0usize;
        self.enum_error = None;
        for port in 1..=self.ports {
            match self.enumerate_port(port) {
                Ok(n) => total += n,
                Err(e) => {
                    self.enum_error = Some(e);
                }
            }
        }
        total
    }

    fn alloc_address(&mut self) -> u8 {
        let address = self.next_address;
        self.next_address = if self.next_address >= 127 { 1 } else { self.next_address + 1 };
        if address == 0 { 1 } else { address }
    }

    fn enumerate_port(&mut self, port: u8) -> Result<usize> {
        let status = self.reset_port(port)?;
        let low = status & RH_PS_LSDA != 0;
        let address = self.alloc_address();
        self.enumerate_device(low, address, true)
    }

    fn enumerate_device(&mut self, low: bool, address: u8, allow_hub: bool) -> Result<usize> {
        self.set_control_device(0, 8, low);
        // Device descriptor, first 8 bytes with the default pipe so EP0's
        // real max packet size is known before the full descriptor read.
        let mut dev8 = [0u8; 8];
        let n = self.get_descriptor(0, 8, low, 1, 0, 0, 8, &mut dev8)?;
        if n < 8 {
            return Err("ohci: short device descriptor");
        }
        let mps = u16::from(dev8[7].max(8));
        self.set_address(address, low)?;
        let mut dev = [0u8; 18];
        let _ = self.get_descriptor(address, mps, low, 1, 0, 0, 18, &mut dev)?;
        self.last_vid = u16::from_le_bytes([dev[8], dev[9]]);
        self.last_pid = u16::from_le_bytes([dev[10], dev[11]]);
        self.last_class = dev[4];

        // Configuration descriptor: read up to 64 bytes in one transfer so a
        // short packet carries the whole descriptor for small devices.
        let mut cfg_buf = [0u8; 1024];
        let mut n = self.get_descriptor(address, mps, low, 2, 0, 0, 64, &mut cfg_buf[..64])?;
        port::println!(
            "ohci: cfg first addr={address} mps={mps} low={low} n={n} head={:02x?}",
            &cfg_buf[..n.min(16)]
        );
        if n < 9 {
            n = self.get_descriptor(address, mps, low, 2, 0, 0, 9, &mut cfg_buf[..9])?;
            port::println!(
                "ohci: cfg retry addr={address} mps={mps} low={low} n={n} head={:02x?}",
                &cfg_buf[..n.min(16)]
            );
        }
        if n < 9 {
            return Err("ohci: short configuration descriptor");
        }
        let total = usize::from(u16::from_le_bytes([cfg_buf[2], cfg_buf[3]]));
        if !(9..=1024).contains(&total) {
            return Err("ohci: bad configuration length");
        }
        if total > n {
            n = self
                .get_descriptor(address, mps, low, 2, 0, 0, total as u16, &mut cfg_buf[..total])?;
        }
        if n < 9 {
            return Err("ohci: short configuration descriptor");
        }
        let Some(cfg) = parse_config(&cfg_buf[..n]) else {
            return Err("ohci: malformed configuration descriptor");
        };
        self.set_configuration(address, mps, low, cfg.value)?;
        self.last_ifaces = cfg.interfaces.len() as u8;

        // A hub: power its downstream ports and enumerate one level of
        // children (the wired mouse on the white ports sits behind one).
        if dev[4] == 9 && allow_hub {
            return self.enumerate_hub(address, mps, low);
        }

        let mut added = 0usize;
        for iface in cfg.interfaces {
            if iface.class != 3 {
                continue;
            }
            let Some(ep) = iface.endpoint else { continue };
            let kind = if iface.protocol == 1 {
                HidKind::Keyboard
            } else if iface.protocol == 2 {
                HidKind::Mouse
            } else {
                HidKind::Mouse
            };
            let mut layout = None;
            if iface.report_len > 0 && iface.report_len <= 512 {
                let mut report = [0u8; 512];
                let len = usize::from(iface.report_len);
                if self.get_hid_report(address, mps, low, iface.number, &mut report[..len]).is_ok() {
                    layout = parse_mouse_report_descriptor(&report[..len]);
                }
            }
            let report_protocol = if kind == HidKind::Keyboard {
                let _ = self.set_protocol(address, mps, low, iface.number, 0);
                false
            } else if iface.protocol == 2 {
                if self.set_protocol(address, mps, low, iface.number, 0).is_ok() {
                    false
                } else {
                    let _ = self.set_protocol(address, mps, low, iface.number, 1);
                    true
                }
            } else {
                let _ = self.set_protocol(address, mps, low, iface.number, 1);
                true
            };
            let data_len = usize::from(ep.max_packet).clamp(3, 64);
            if self.add_endpoint(address, mps, low, ep, kind, report_protocol, layout, data_len).is_ok() {
                added += 1;
            }
        }
        Ok(added)
    }

    fn hub_set_feature(&mut self, address: u8, mps: u16, low: bool, feature: u8, port: u8) -> Result<()> {
        let setup = [0x23, 3, feature, 0, port, 0, 0, 0];
        self.control_transfer(address, mps, low, setup, None, None)?;
        Ok(())
    }

    fn hub_clear_feature(&mut self, address: u8, mps: u16, low: bool, feature: u8, port: u8) -> Result<()> {
        let setup = [0x23, 1, feature, 0, port, 0, 0, 0];
        self.control_transfer(address, mps, low, setup, None, None)?;
        Ok(())
    }

    fn hub_port_status(&mut self, address: u8, mps: u16, low: bool, port: u8) -> Result<(u16, u16)> {
        let setup = [0xA3, 0, 0, 0, port, 0, 4, 0];
        let mut buf = [0u8; 4];
        self.control_transfer(address, mps, low, setup, None, Some(&mut buf))?;
        Ok((u16::from_le_bytes([buf[0], buf[1]]), u16::from_le_bytes([buf[2], buf[3]])))
    }

    fn hub_clear_changes(&mut self, address: u8, mps: u16, low: bool, port: u8) {
        for feature in [16u8, 17, 18, 19, 20] {
            let _ = self.hub_clear_feature(address, mps, low, feature, port);
        }
    }

    fn enumerate_hub(&mut self, address: u8, mps: u16, low: bool) -> Result<usize> {
        // GET_DESCRIPTOR(Hub): wValue = descriptor type 0x29 in the high byte.
        // bNbrPorts is at byte 2, bPwrOn2PwrGood at byte 5.
        let setup = [0xA0, 6, 0x00, 0x29, 0, 0, 9, 0];
        let mut desc = [0u8; 9];
        let n = self.control_transfer(address, mps, low, setup, None, Some(&mut desc))?;
        if n < 7 {
            return Err("ohci: short hub descriptor");
        }
        let nports = desc[2].min(8);
        let pwr_good = desc[5];
        self.hub_addr = address;
        self.hub_mps = mps;
        self.hub_low = low;
        port::println!("ohci: hub addr={address} nports={nports} pwr_good={pwr_good}");
        for port in 1..=nports {
            let _ = self.hub_set_feature(address, mps, low, 8, port); // PORT_POWER
        }
        (self.delay_us)(u32::from(pwr_good) * 2_000 + 20_000);

        let mut added = 0usize;
        for port in 1..=nports {
            let (status, _) = self.hub_port_status(address, mps, low, port).unwrap_or((0, 0));
            port::println!("ohci: hub port {port} status={status:04x}");
            self.hub_clear_changes(address, mps, low, port);
            if status & 1 == 0 {
                continue;
            }
            // Reset the downstream port and wait for it to become enabled.
            let _ = self.hub_set_feature(address, mps, low, 4, port); // PORT_RESET
            (self.delay_us)(50_000);
            let mut st = status;
            for _ in 0..20 {
                if let Ok((s, _)) = self.hub_port_status(address, mps, low, port) {
                    st = s;
                    if s & 2 != 0 {
                        break;
                    }
                }
                (self.delay_us)(5_000);
            }
            self.hub_clear_changes(address, mps, low, port);
            if st & 2 == 0 {
                continue;
            }
            let child_low = st & (1 << 9) != 0;
            self.hub_port = port;
            let child_addr = self.alloc_address();
            match self.enumerate_device(child_low, child_addr, false) {
                Ok(n) => added += n,
                Err(e) => self.enum_error = Some(e),
            }
        }
        Ok(added)
    }

    #[allow(clippy::too_many_arguments)]
    fn add_endpoint(
        &mut self,
        address: u8,
        _mps: u16,
        low: bool,
        ep: EndpointDesc,
        kind: HidKind,
        report_protocol: bool,
        mouse_layout: Option<MouseReportLayout>,
        data_len: usize,
    ) -> Result<()> {
        let page = self.dma.alloc(PAGE_SIZE)?;
        for off in (0..PAGE_SIZE).step_by(4) {
            self.dma.write32(page, off, 0);
        }
        let base = self.dma.phys(page);
        let ed_phys = base + PAGE_ED as u64;
        let td_phys = [base + PAGE_TD0 as u64, base + PAGE_TD1 as u64];
        let data_phys = base + PAGE_DATA as u64;

        let ep_num = ep.address & 0x7f;
        let mut info = u32::from(address) & 0x7f;
        info |= u32::from(ep_num) << 7;
        info |= ED_IN;
        if low {
            info |= ED_LOWSPEED;
        }
        info |= (u32::from(ep.max_packet) & 0x7ff) << 16;
        self.dma.write32(page, PAGE_ED + 0, info);
        self.dma.write32(page, PAGE_ED + 4, td_phys[0] as u32);
        self.dma.write32(page, PAGE_ED + 8, td_phys[0] as u32);
        self.dma.write32(page, PAGE_ED + 12, 0);
        self.dma.write32(page, PAGE_TD0 + 0, TD_CC);
        self.dma.write32(page, PAGE_TD0 + 8, td_phys[0] as u32);
        self.dma.sync_for_device(page, 0, PAGE_SIZE);

        let ep_index = self.endpoints.len();
        self.endpoints.push(OhciEndpoint {
            page,
            ed_phys,
            td_phys,
            data_phys,
            data_len,
            dummy: 0,
            pending: 0,
            kind,
            report_protocol,
            mouse_layout,
            last_keys: [0; 6],
            last_mods: 0,
        });

        // Link into every periodic slot so the endpoint is polled every frame.
        if ep_index == 0 {
            for slot in 0..32 {
                self.dma.write32(self.hcca, slot * 4, ed_phys as u32);
            }
            self.dma.sync_for_device(self.hcca, 0, 32 * 4);
            let ctl = self.regs.read32(HcControl);
            if ctl & OHCI_CTRL_PLE == 0 {
                self.regs.write32(HcControl, ctl | OHCI_CTRL_PLE | OHCI_CTRL_IE);
            }
        } else {
            let prev = &self.endpoints[ep_index - 1];
            let prev_page = prev.page;
            self.dma.write32(prev_page, PAGE_ED + 12, ed_phys as u32);
            self.dma.sync_for_device(prev_page, PAGE_ED, 16);
        }
        self.arm_endpoint(ep_index);
        Ok(())
    }

    fn arm_endpoint(&mut self, idx: usize) {
        let page = self.endpoints[idx].page;
        let dummy = self.endpoints[idx].dummy;
        let d_off = self.endpoints[idx].dummy_off();
        let next = 1 - dummy;
        let next_phys = self.endpoints[idx].td_phys[next];
        let active_phys = self.endpoints[idx].td_phys[dummy];
        let data_phys = self.endpoints[idx].data_phys;
        let data_len = self.endpoints[idx].data_len;
        let info = TD_T_TOGGLE | TD_CC | TD_DP_IN | TD_R;
        let toggle = self.dma.read32(page, PAGE_ED + 8) & ED_C;
        self.dma.write32(page, d_off + 0, info);
        self.dma.write32(page, d_off + 4, data_phys as u32);
        self.dma.write32(page, d_off + 8, next_phys as u32);
        self.dma.write32(page, d_off + 12, data_phys as u32 + data_len as u32 - 1);
        // Point HeadP at the freshly armed TD as well as advancing TailP, so
        // a stale HeadP can never leave HeadP == TailP (an empty list).
        self.dma.write32(page, PAGE_ED + 4, next_phys as u32);
        self.dma.write32(page, PAGE_ED + 8, (active_phys as u32 & ED_PTR_MASK) | toggle);
        self.dma.sync_for_device(page, 0, PAGE_DATA + 64);
        let td = &mut self.endpoints[idx];
        td.pending = td.dummy;
        td.dummy = next;
    }

    fn clear_endpoint_halt(&mut self, idx: usize) {
        let page = self.endpoints[idx].page;
        let dummy_phys = self.endpoints[idx].td_phys[self.endpoints[idx].dummy] as u32;
        self.dma.write32(page, PAGE_ED + 4, dummy_phys);
        self.dma.write32(page, PAGE_ED + 8, dummy_phys);
        self.dma.sync_for_device(page, PAGE_ED, 16);
    }

    pub fn poll(&mut self, mouse_out: &mut Vec<MouseSample>) {
        self.clear_done();
        let mut mouse_reports = 0u64;
        let mut kbd_reports = 0u64;
        let mut errors = 0u64;
        let mut last_cc = self.last_intr_cc;
        for idx in 0..self.endpoints.len() {
            let page = self.endpoints[idx].page;
            let p_off = self.endpoints[idx].pending_off();
            self.dma.sync_for_cpu(page, p_off, 16);
            let info = self.dma.read32(page, p_off + 0);
            let cc = (info >> TD_CC_SHIFT) & 0xf;
            let ed_head = self.dma.read32(page, PAGE_ED + 8);
            if cc == TD_CC_NOT_ACCESSED {
                if ed_head & ED_H != 0 {
                    errors = errors.saturating_add(1);
                    self.clear_endpoint_halt(idx);
                    self.arm_endpoint(idx);
                }
                continue;
            }
            let cbp = self.dma.read32(page, p_off + 4);
            let data_phys = self.endpoints[idx].data_phys as u32;
            let data_len = self.endpoints[idx].data_len;
            let actual = if cbp == 0 {
                data_len
            } else {
                (cbp.saturating_sub(data_phys) as usize).min(data_len)
            };
            if cc == TD_CC_NOERROR && actual > 0 {
                let mut raw = [0u8; 64];
                self.dma.sync_for_cpu(page, PAGE_DATA, actual);
                self.dma.read_bytes(page, PAGE_DATA, &mut raw[..actual]);
                match self.endpoints[idx].kind {
                    HidKind::Keyboard => {
                        kbd_reports = kbd_reports.saturating_add(1);
                        self.decode_keyboard(idx, &raw[..actual]);
                    }
                    HidKind::Mouse => {
                        mouse_reports = mouse_reports.saturating_add(1);
                        let n = actual.min(self.last_raw.len());
                        self.last_raw[..n].copy_from_slice(&raw[..n]);
                        self.last_len = n as u8;
                        self.decode_mouse(idx, &raw[..actual], mouse_out);
                    }
                }
            }
            if cc != TD_CC_NOERROR {
                errors = errors.saturating_add(1);
                last_cc = cc as u8;
                self.clear_endpoint_halt(idx);
            }
            self.arm_endpoint(idx);
        }
        self.mouse_reports = self.mouse_reports.saturating_add(mouse_reports);
        self.kbd_reports = self.kbd_reports.saturating_add(kbd_reports);
        self.intr_errors = self.intr_errors.saturating_add(errors);
        self.last_intr_cc = last_cc;
    }

    fn decode_keyboard(&mut self, idx: usize, raw: &[u8]) {
        if raw.len() < 8 {
            return;
        }
        let mods = raw[0];
        let keys = &raw[2..8];
        let prev = self.endpoints[idx].last_keys;
        for &usage in keys {
            if usage == 0 || prev.contains(&usage) {
                continue;
            }
            if let Some(ch) = hid_usage_to_char(usage, mods) {
                let mut enc = [0u8; 4];
                let s = ch.encode_utf8(&mut enc);
                for &b in s.as_bytes() {
                    self.kbd_bytes.push_back(b);
                }
            }
        }
        self.endpoints[idx].last_keys.copy_from_slice(keys);
        self.endpoints[idx].last_mods = mods;
    }

    fn decode_mouse(&mut self, idx: usize, raw: &[u8], mouse_out: &mut Vec<MouseSample>) {
        let report_protocol = self.endpoints[idx].report_protocol;
        let layout = self.endpoints[idx].mouse_layout;
        let decoded = match layout {
            Some(layout) => decode_mouse_report(raw, &layout),
            None => decode_pointer_report(raw, report_protocol),
        };
        if let Ok(HidPointerEvent::Pointer(p)) = decoded {
            self.cursor.apply(p, mouse_out);
        }
    }
}

const fn FSMP(fi: u32) -> u32 {
    (0x7fff & ((6 * (fi - 210)) / 7))
}
