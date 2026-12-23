use core::sync::atomic::Ordering;
use std::cell::RefCell;
use std::rc::Rc;

use crate::nvme::*;

const ADMIN_SQ_PHYS: u64 = 0x1000_0000;
const ADMIN_CQ_PHYS: u64 = 0x1001_0000;
const IO_SQ_PHYS: u64 = 0x1002_0000;
const IO_CQ_PHYS: u64 = 0x1003_0000;
const IDENTIFY_PHYS: u64 = 0x1004_0000;
const PRP_LIST_PHYS: u64 = 0x1005_0000;
const DATA_PHYS: u64 = 0x1006_0000;
const MAX_LOG: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    RegRead32(usize),
    RegWrite32(usize, u32),
    RegRead64(usize),
    RegWrite64(usize, u64),
    DmaRead(&'static str, usize, usize),
    DmaWrite(&'static str, usize, usize),
    SyncDevice(u64, usize),
    SyncCpu(u64, usize),
    Fence(Ordering),
}

#[derive(Clone)]
struct MockRegs {
    sh: Rc<RefCell<MockShared>>,
}

#[derive(Clone)]
struct MockDma {
    sh: Rc<RefCell<MockShared>>,
}

struct MockShared {
    ops: Vec<Op>,
    cap: u64,
    vs: u32,
    cc: u32,
    stuck_csts: Option<u32>,
    aqa: u32,
    asq: u64,
    acq: u64,
    admin_sq: Vec<u8>,
    admin_cq: Vec<u8>,
    io_sq: Vec<u8>,
    io_cq: Vec<u8>,
    identify: Vec<u8>,
    prp_list: Vec<u8>,
    data: Vec<u8>,
    identify_ctrl: Vec<u8>,
    identify_ns: Vec<u8>,
    admin_sq_head: u16,
    admin_cq_tail: u16,
    admin_cq_phase: bool,
    io_sq_head: u16,
    io_cq_tail: u16,
    io_cq_phase: bool,
    fail_status: Option<u16>,
    suppress_io_cq: bool,
}

impl MockShared {
    fn new(dstrd: u8) -> MockShared {
        let cap = 0xffffu64
            | (1 << 16)
            | (u64::from(dstrd) << CAP_DSTRD_SHIFT)
            | CAP_CSS_NVM_BIT
            | (4 << CAP_MPSMAX_SHIFT);
        let mut sh = MockShared {
            ops: Vec::new(),
            cap,
            vs: 0x0001_0400,
            cc: 0,
            stuck_csts: None,
            aqa: 0,
            asq: 0,
            acq: 0,
            admin_sq: vec![0u8; ADMIN_SQ_BYTES],
            admin_cq: vec![0u8; ADMIN_CQ_BYTES],
            io_sq: vec![0u8; IO_SQ_BYTES],
            io_cq: vec![0u8; IO_CQ_BYTES],
            identify: vec![0u8; IDENTIFY_BYTES],
            prp_list: vec![0u8; PRP_LIST_BYTES],
            data: vec![0u8; DATA_BUFFER_SIZE],
            identify_ctrl: Vec::new(),
            identify_ns: Vec::new(),
            admin_sq_head: 0,
            admin_cq_tail: 0,
            admin_cq_phase: true,
            io_sq_head: 0,
            io_cq_tail: 0,
            io_cq_phase: true,
            fail_status: None,
            suppress_io_cq: false,
        };
        set_identify_controller(
            &mut sh,
            "Orange Pi NVMe Controller",
            "SN-MOCK-0001",
            0,
            ONCS_DSM,
        );
        set_identify_namespace(&mut sh, 0x1000, 0, &[(0, 9)]);
        sh
    }

    fn record(&mut self, op: Op) {
        if self.ops.len() < MAX_LOG {
            self.ops.push(op);
        }
    }

    fn reset_queues(&mut self) {
        self.admin_sq_head = 0;
        self.admin_cq_tail = 0;
        self.admin_cq_phase = true;
        self.io_sq_head = 0;
        self.io_cq_tail = 0;
        self.io_cq_phase = true;
    }

    fn process_admin_sq(&mut self, tail: u32) {
        let tail = tail as u16;
        for _ in 0..ADMIN_QUEUE_DEPTH {
            if self.admin_sq_head == tail {
                break;
            }
            let idx = self.admin_sq_head as usize;
            let off = idx * SQE_SIZE;
            let mut bytes = [0u8; SQE_SIZE];
            bytes.copy_from_slice(&self.admin_sq[off..off + SQE_SIZE]);
            let sqe = Sqe::from_bytes(&bytes);
            self.admin_sq_head += 1;
            if self.admin_sq_head == ADMIN_QUEUE_DEPTH {
                self.admin_sq_head = 0;
            }
            self.complete_admin(&sqe);
        }
    }

    fn complete_admin(&mut self, sqe: &Sqe) {
        let mut status_code = self.fail_status.unwrap_or(0);
        let mut result = 0u32;
        match sqe.opcode() {
            ADMIN_OP_IDENTIFY => {
                let cns = sqe.cdw10 & 0xff;
                if cns == CNS_CONTROLLER {
                    self.identify.copy_from_slice(&self.identify_ctrl);
                } else if cns == CNS_NAMESPACE && sqe.nsid == 1 {
                    self.identify.copy_from_slice(&self.identify_ns);
                } else {
                    status_code = 0x02;
                }
            }
            ADMIN_OP_SET_FEATURES => {
                if sqe.cdw10 & 0xff == u32::from(FEATURE_NUM_QUEUES) {
                    result = sqe.cdw11;
                } else {
                    status_code = 0x02;
                }
            }
            ADMIN_OP_CREATE_CQ | ADMIN_OP_CREATE_SQ => {}
            _ => status_code = 0x01,
        }
        let status = (status_code << 1) | u16::from(self.admin_cq_phase);
        let cqe = Cqe {
            result,
            sq_head: self.admin_sq_head,
            sq_id: ADMIN_QUEUE_ID,
            cid: sqe.cid(),
            status,
        };
        let off = self.admin_cq_tail as usize * CQE_SIZE;
        let bytes = cqe.to_bytes();
        self.admin_cq[off..off + CQE_SIZE].copy_from_slice(&bytes);
        self.admin_cq_tail += 1;
        if self.admin_cq_tail == ADMIN_QUEUE_DEPTH {
            self.admin_cq_tail = 0;
            self.admin_cq_phase = !self.admin_cq_phase;
        }
    }

    fn process_io_sq(&mut self, tail: u32) {
        let tail = tail as u16;
        for _ in 0..IO_QUEUE_DEPTH {
            if self.io_sq_head == tail {
                break;
            }
            let idx = self.io_sq_head as usize;
            let off = idx * SQE_SIZE;
            let mut bytes = [0u8; SQE_SIZE];
            bytes.copy_from_slice(&self.io_sq[off..off + SQE_SIZE]);
            let sqe = Sqe::from_bytes(&bytes);
            self.io_sq_head += 1;
            if self.io_sq_head == IO_QUEUE_DEPTH {
                self.io_sq_head = 0;
            }
            if !self.suppress_io_cq {
                self.complete_io(&sqe);
            }
        }
    }

    fn complete_io(&mut self, sqe: &Sqe) {
        let mut status_code = self.fail_status.unwrap_or(0);
        match sqe.opcode() {
            NVM_OP_FLUSH | NVM_OP_WRITE | NVM_OP_READ | NVM_OP_DSM => {}
            _ => status_code = 0x01,
        }
        let status = (status_code << 1) | u16::from(self.io_cq_phase);
        let cqe = Cqe {
            result: 0,
            sq_head: self.io_sq_head,
            sq_id: IO_QUEUE_ID,
            cid: sqe.cid(),
            status,
        };
        let off = self.io_cq_tail as usize * CQE_SIZE;
        let bytes = cqe.to_bytes();
        self.io_cq[off..off + CQE_SIZE].copy_from_slice(&bytes);
        self.io_cq_tail += 1;
        if self.io_cq_tail == IO_QUEUE_DEPTH {
            self.io_cq_tail = 0;
            self.io_cq_phase = !self.io_cq_phase;
        }
    }

    fn peek_bytes(&self, phys: u64, off: usize, len: usize) -> Vec<u8> {
        let addr = phys + off as u64;
        let regions: [(u64, &[u8]); 7] = [
            (ADMIN_SQ_PHYS, &self.admin_sq),
            (ADMIN_CQ_PHYS, &self.admin_cq),
            (IO_SQ_PHYS, &self.io_sq),
            (IO_CQ_PHYS, &self.io_cq),
            (IDENTIFY_PHYS, &self.identify),
            (PRP_LIST_PHYS, &self.prp_list),
            (DATA_PHYS, &self.data),
        ];
        for (base, buf) in regions {
            let end = base + buf.len() as u64;
            if addr >= base && addr < end && (addr - base) as usize + len <= buf.len() {
                let start = (addr - base) as usize;
                return buf[start..start + len].to_vec();
            }
        }
        panic!("unmapped DMA read at {addr:#x}");
    }

    fn peek_u32(&self, phys: u64, off: usize) -> u32 {
        u32::from_le_bytes(self.peek_bytes(phys, off, 4).try_into().expect("4"))
    }

    fn peek_u64(&self, phys: u64, off: usize) -> u64 {
        u64::from_le_bytes(self.peek_bytes(phys, off, 8).try_into().expect("8"))
    }

    fn sqe_at(&self, base: u64, index: usize) -> Sqe {
        let bytes = self.peek_bytes(base, index * SQE_SIZE, SQE_SIZE);
        let mut arr = [0u8; SQE_SIZE];
        arr.copy_from_slice(&bytes);
        Sqe::from_bytes(&arr)
    }
}

fn locate_mut(sh: &mut MockShared, addr: u64) -> (&'static str, usize, &mut Vec<u8>) {
    if addr >= ADMIN_SQ_PHYS && addr < ADMIN_SQ_PHYS + sh.admin_sq.len() as u64 {
        return ("admin_sq", (addr - ADMIN_SQ_PHYS) as usize, &mut sh.admin_sq);
    }
    if addr >= ADMIN_CQ_PHYS && addr < ADMIN_CQ_PHYS + sh.admin_cq.len() as u64 {
        return ("admin_cq", (addr - ADMIN_CQ_PHYS) as usize, &mut sh.admin_cq);
    }
    if addr >= IO_SQ_PHYS && addr < IO_SQ_PHYS + sh.io_sq.len() as u64 {
        return ("io_sq", (addr - IO_SQ_PHYS) as usize, &mut sh.io_sq);
    }
    if addr >= IO_CQ_PHYS && addr < IO_CQ_PHYS + sh.io_cq.len() as u64 {
        return ("io_cq", (addr - IO_CQ_PHYS) as usize, &mut sh.io_cq);
    }
    if addr >= IDENTIFY_PHYS && addr < IDENTIFY_PHYS + sh.identify.len() as u64 {
        return ("identify", (addr - IDENTIFY_PHYS) as usize, &mut sh.identify);
    }
    if addr >= PRP_LIST_PHYS && addr < PRP_LIST_PHYS + sh.prp_list.len() as u64 {
        return ("prp_list", (addr - PRP_LIST_PHYS) as usize, &mut sh.prp_list);
    }
    if addr >= DATA_PHYS && addr < DATA_PHYS + sh.data.len() as u64 {
        return ("data", (addr - DATA_PHYS) as usize, &mut sh.data);
    }
    panic!("unmapped DMA address {addr:#x}");
}

impl MockDma {
    fn read_n<const N: usize>(&self, phys: u64, off: usize) -> [u8; N] {
        let addr = phys + off as u64;
        let mut sh = self.sh.borrow_mut();
        let (name, reg_off, value) = {
            let (name, reg_off, buf) = locate_mut(&mut sh, addr);
            let mut arr = [0u8; N];
            arr.copy_from_slice(&buf[reg_off..reg_off + N]);
            (name, reg_off, arr)
        };
        sh.record(Op::DmaRead(name, reg_off, N));
        value
    }

    fn write_n<const N: usize>(&self, phys: u64, off: usize, bytes: [u8; N]) {
        let addr = phys + off as u64;
        let mut sh = self.sh.borrow_mut();
        let (name, reg_off) = {
            let (name, reg_off, buf) = locate_mut(&mut sh, addr);
            buf[reg_off..reg_off + N].copy_from_slice(&bytes);
            (name, reg_off)
        };
        sh.record(Op::DmaWrite(name, reg_off, N));
    }

    fn read_slice(&self, phys: u64, off: usize, out: &mut [u8]) {
        let addr = phys + off as u64;
        let mut sh = self.sh.borrow_mut();
        let (name, reg_off) = {
            let (name, reg_off, buf) = locate_mut(&mut sh, addr);
            let len = out.len();
            out.copy_from_slice(&buf[reg_off..reg_off + len]);
            (name, reg_off)
        };
        sh.record(Op::DmaRead(name, reg_off, out.len()));
    }

    fn write_slice(&self, phys: u64, off: usize, data: &[u8]) {
        let addr = phys + off as u64;
        let mut sh = self.sh.borrow_mut();
        let (name, reg_off) = {
            let (name, reg_off, buf) = locate_mut(&mut sh, addr);
            buf[reg_off..reg_off + data.len()].copy_from_slice(data);
            (name, reg_off)
        };
        sh.record(Op::DmaWrite(name, reg_off, data.len()));
    }
}

impl NvmeRegs for MockRegs {
    fn read32(&self, off: usize) -> u32 {
        let mut sh = self.sh.borrow_mut();
        sh.record(Op::RegRead32(off));
        match off {
            REG_VS => sh.vs,
            REG_CC => sh.cc,
            REG_CSTS => {
                if let Some(v) = sh.stuck_csts {
                    v
                } else if sh.cc & CC_EN != 0 {
                    CSTS_RDY
                } else {
                    0
                }
            }
            REG_AQA => sh.aqa,
            _ => 0,
        }
    }

    fn write32(&self, off: usize, val: u32) {
        let mut sh = self.sh.borrow_mut();
        sh.record(Op::RegWrite32(off, val));
        if off == REG_CC {
            sh.cc = val;
            if val & CC_EN == 0 {
                sh.reset_queues();
            }
            return;
        }
        if off == REG_AQA {
            sh.aqa = val;
            return;
        }
        let stride = 4usize << ((sh.cap >> CAP_DSTRD_SHIFT) & 0xf) as usize;
        let base = REG_DOORBELL_BASE;
        if off == base {
            sh.process_admin_sq(val);
        } else if off == base + 2 * stride {
            sh.process_io_sq(val);
        }
    }

    fn read64(&self, off: usize) -> u64 {
        let mut sh = self.sh.borrow_mut();
        sh.record(Op::RegRead64(off));
        match off {
            REG_CAP => sh.cap,
            REG_ASQ => sh.asq,
            REG_ACQ => sh.acq,
            _ => 0,
        }
    }

    fn write64(&self, off: usize, val: u64) {
        let mut sh = self.sh.borrow_mut();
        sh.record(Op::RegWrite64(off, val));
        match off {
            REG_ASQ => sh.asq = val,
            REG_ACQ => sh.acq = val,
            _ => {}
        }
    }
}

impl NvmeDma for MockDma {
    fn admin_sq_phys(&self) -> u64 {
        ADMIN_SQ_PHYS
    }
    fn admin_cq_phys(&self) -> u64 {
        ADMIN_CQ_PHYS
    }
    fn io_sq_phys(&self) -> u64 {
        IO_SQ_PHYS
    }
    fn io_cq_phys(&self) -> u64 {
        IO_CQ_PHYS
    }
    fn identify_phys(&self) -> u64 {
        IDENTIFY_PHYS
    }
    fn prp_list_phys(&self) -> u64 {
        PRP_LIST_PHYS
    }
    fn data_phys(&self) -> u64 {
        DATA_PHYS
    }

    fn read_u8(&self, phys: u64, off: usize) -> u8 {
        self.read_n::<1>(phys, off)[0]
    }

    fn write_u8(&self, phys: u64, off: usize, val: u8) {
        self.write_n::<1>(phys, off, [val]);
    }

    fn read_u16(&self, phys: u64, off: usize) -> u16 {
        u16::from_le_bytes(self.read_n::<2>(phys, off))
    }

    fn write_u16(&self, phys: u64, off: usize, val: u16) {
        self.write_n::<2>(phys, off, val.to_le_bytes());
    }

    fn read_u32(&self, phys: u64, off: usize) -> u32 {
        u32::from_le_bytes(self.read_n::<4>(phys, off))
    }

    fn write_u32(&self, phys: u64, off: usize, val: u32) {
        self.write_n::<4>(phys, off, val.to_le_bytes());
    }

    fn read_u64(&self, phys: u64, off: usize) -> u64 {
        u64::from_le_bytes(self.read_n::<8>(phys, off))
    }

    fn write_u64(&self, phys: u64, off: usize, val: u64) {
        self.write_n::<8>(phys, off, val.to_le_bytes());
    }

    fn read_bytes(&self, phys: u64, off: usize, out: &mut [u8]) {
        self.read_slice(phys, off, out);
    }

    fn write_bytes(&self, phys: u64, off: usize, data: &[u8]) {
        self.write_slice(phys, off, data);
    }

    fn sync_for_device(&self, phys: u64, len: usize) {
        self.sh.borrow_mut().record(Op::SyncDevice(phys, len));
    }

    fn sync_for_cpu(&self, phys: u64, len: usize) {
        self.sh.borrow_mut().record(Op::SyncCpu(phys, len));
    }

    fn fence(&self, ordering: Ordering) {
        self.sh.borrow_mut().record(Op::Fence(ordering));
    }
}

fn make_mock(dstrd: u8) -> (MockRegs, MockDma, Rc<RefCell<MockShared>>) {
    let sh = Rc::new(RefCell::new(MockShared::new(dstrd)));
    (MockRegs { sh: sh.clone() }, MockDma { sh: sh.clone() }, sh)
}

fn write_padded(dst: &mut [u8], src: &[u8]) {
    dst.fill(b' ');
    let n = src.len().min(dst.len());
    dst[..n].copy_from_slice(&src[..n]);
}

fn set_identify_controller(
    sh: &mut MockShared,
    model: &str,
    serial: &str,
    mdts: u8,
    oncs: u16,
) {
    let mut id = vec![0u8; IDENTIFY_BYTES];
    write_padded(&mut id[4..24], serial.as_bytes());
    write_padded(&mut id[24..64], model.as_bytes());
    write_padded(&mut id[64..72], b"FW1.0");
    id[77] = mdts;
    id[520..522].copy_from_slice(&oncs.to_le_bytes());
    sh.identify_ctrl = id;
}

fn set_identify_namespace(
    sh: &mut MockShared,
    nsze: u64,
    flbas: u8,
    formats: &[(usize, u8)],
) {
    let mut id = vec![0u8; IDENTIFY_BYTES];
    id[0..8].copy_from_slice(&nsze.to_le_bytes());
    id[26] = flbas;
    for &(idx, lbads) in formats {
        let off = 128 + idx * 4;
        id[off + 2] = lbads;
    }
    sh.identify_ns = id;
}

fn boot_with(
    dstrd: u8,
    setup: impl FnOnce(&mut MockShared),
) -> (NvmeController<MockRegs, MockDma>, Rc<RefCell<MockShared>>) {
    let (regs, dma, sh) = make_mock(dstrd);
    setup(&mut sh.borrow_mut());
    let mut ctrl = NvmeController::new(regs, dma).expect("new");
    ctrl.init().expect("init");
    (ctrl, sh)
}

fn boot() -> (NvmeController<MockRegs, MockDma>, Rc<RefCell<MockShared>>) {
    boot_with(0, |_| {})
}

fn index_of(log: &[Op], want: &Op) -> usize {
    log.iter()
        .position(|op| op == want)
        .unwrap_or_else(|| panic!("missing op {want:?}"))
}

fn assert_before(log: &[Op], first: &Op, second: &Op) {
    let a = index_of(log, first);
    let b = index_of(log, second);
    assert!(a < b, "{first:?} at {a} must precede {second:?} at {b}");
}

#[test]
fn reset_and_enable_sequence() {
    let (regs, dma, sh) = make_mock(0);
    sh.borrow_mut().cc = CC_EN;
    let mut ctrl = NvmeController::new(regs, dma).expect("new");
    ctrl.reset_and_enable().expect("reset");
    let log = sh.borrow().ops.clone();
    let disable = index_of(&log, &Op::RegWrite32(REG_CC, 0));
    let first_csts = index_of(&log, &Op::RegRead32(REG_CSTS));
    let aqa = index_of(
        &log,
        &Op::RegWrite32(
            REG_AQA,
            (u32::from(ADMIN_QUEUE_DEPTH - 1) << 16) | u32::from(ADMIN_QUEUE_DEPTH - 1),
        ),
    );
    let asq = index_of(&log, &Op::RegWrite64(REG_ASQ, ADMIN_SQ_PHYS));
    let acq = index_of(&log, &Op::RegWrite64(REG_ACQ, ADMIN_CQ_PHYS));
    let enable_val = CC_EN | CC_IOSQES | CC_IOCQES;
    let enable = index_of(&log, &Op::RegWrite32(REG_CC, enable_val));
    let last_csts = log
        .iter()
        .rposition(|op| *op == Op::RegRead32(REG_CSTS))
        .expect("csts read");
    assert!(disable < first_csts);
    assert!(first_csts < aqa);
    assert!(aqa < asq);
    assert!(asq < acq);
    assert!(acq < enable);
    assert!(enable < last_csts);
    assert!(log.contains(&Op::SyncDevice(ADMIN_SQ_PHYS, ADMIN_SQ_BYTES)));
    assert!(log.contains(&Op::SyncDevice(ADMIN_CQ_PHYS, ADMIN_CQ_BYTES)));
    assert_before(
        &log,
        &Op::SyncDevice(ADMIN_SQ_PHYS, ADMIN_SQ_BYTES),
        &Op::RegWrite32(REG_CC, enable_val),
    );
    let sh = sh.borrow();
    assert_eq!(sh.aqa, (63 << 16) | 63);
    assert_eq!(sh.asq, ADMIN_SQ_PHYS);
    assert_eq!(sh.acq, ADMIN_CQ_PHYS);
    assert_eq!(sh.cc, enable_val);
}

#[test]
fn doorbell_stride_math() {
    let (regs, dma, _sh) = make_mock(0);
    let ctrl = NvmeController::new(regs, dma).expect("new");
    assert_eq!(ctrl.doorbell_stride(), 4);

    let (regs, dma, sh) = make_mock(2);
    let mut ctrl = NvmeController::new(regs, dma).expect("new");
    assert_eq!(ctrl.doorbell_stride(), 16);
    ctrl.init().expect("init");
    let init_log = sh.borrow().ops.clone();
    assert!(init_log.contains(&Op::RegWrite32(REG_DOORBELL_BASE, 1)));
    assert!(init_log.contains(&Op::RegWrite32(REG_DOORBELL_BASE + 16, 1)));
    sh.borrow_mut().ops.clear();
    ctrl.flush(1).expect("flush");
    let log = sh.borrow().ops.clone();
    assert!(log.contains(&Op::RegWrite32(REG_DOORBELL_BASE + 2 * 16, 1)));
    assert!(log.contains(&Op::RegWrite32(REG_DOORBELL_BASE + 3 * 16, 1)));
}

#[test]
fn identify_controller_parses_fields() {
    let (regs, dma, sh) = make_mock(0);
    set_identify_controller(
        &mut sh.borrow_mut(),
        "Orange Pi NVMe",
        "SN-TEST-42",
        5,
        ONCS_DSM,
    );
    let mut ctrl = NvmeController::new(regs, dma).expect("new");
    ctrl.reset_and_enable().expect("reset");
    let id = ctrl.identify_controller().expect("identify controller");
    assert_eq!(id.model, "Orange Pi NVMe");
    assert_eq!(id.serial, "SN-TEST-42");
    assert_eq!(id.mdts, 5);
    assert_eq!(id.oncs, ONCS_DSM);
    assert!(id.dsm);
    assert_eq!(id.firmware, "FW1.0");
    assert_eq!(id.max_transfer_bytes(4096), Some(32 * 4096));
    assert!(ctrl.controller_info().is_some());
    let s = sh.borrow();
    let sqe = s.sqe_at(ADMIN_SQ_PHYS, 0);
    assert_eq!(sqe.opcode(), ADMIN_OP_IDENTIFY);
    assert_eq!(sqe.nsid, 0);
    assert_eq!(sqe.prp1, IDENTIFY_PHYS);
    assert_eq!(sqe.prp2, 0);
    assert_eq!(sqe.cdw10, CNS_CONTROLLER);
    assert!(s.ops.contains(&Op::SyncCpu(IDENTIFY_PHYS, IDENTIFY_BYTES)));
    assert!(s.ops.contains(&Op::DmaRead("identify", 0, IDENTIFY_BYTES)));
    assert_before(
        &s.ops,
        &Op::SyncCpu(IDENTIFY_PHYS, IDENTIFY_BYTES),
        &Op::DmaRead("identify", 0, IDENTIFY_BYTES),
    );
}

#[test]
fn identify_namespace_512() {
    let (regs, dma, sh) = make_mock(0);
    set_identify_namespace(&mut sh.borrow_mut(), 0x2000, 0, &[(0, 9)]);
    let mut ctrl = NvmeController::new(regs, dma).expect("new");
    ctrl.reset_and_enable().expect("reset");
    let ns = ctrl.identify_namespace(1).expect("identify namespace");
    assert_eq!(ns.nsze, 0x2000);
    assert_eq!(ns.flbas, 0);
    assert_eq!(ns.lbaf_index, 0);
    assert_eq!(ns.lbads, 9);
    assert_eq!(ns.block_size, 512);
    assert_eq!(ns.sectors_512, 0x2000);
    assert_eq!(ctrl.block_size(), 512);
    assert!(ctrl.namespace_info().is_some());
    let s = sh.borrow();
    let sqe = s.sqe_at(ADMIN_SQ_PHYS, 0);
    assert_eq!(sqe.opcode(), ADMIN_OP_IDENTIFY);
    assert_eq!(sqe.nsid, 1);
    assert_eq!(sqe.cdw10, CNS_NAMESPACE);
    assert_eq!(sqe.prp1, IDENTIFY_PHYS);
}

#[test]
fn identify_namespace_4k() {
    let (regs, dma, sh) = make_mock(0);
    set_identify_namespace(&mut sh.borrow_mut(), 0x400, 1, &[(0, 9), (1, 12)]);
    let mut ctrl = NvmeController::new(regs, dma).expect("new");
    ctrl.reset_and_enable().expect("reset");
    let ns = ctrl.identify_namespace(1).expect("identify namespace");
    assert_eq!(ns.nsze, 0x400);
    assert_eq!(ns.flbas, 1);
    assert_eq!(ns.lbaf_index, 1);
    assert_eq!(ns.lbads, 12);
    assert_eq!(ns.block_size, 4096);
    assert_eq!(ns.sectors_512, 0x400 * 8);
    assert_eq!(ctrl.block_size(), 4096);
}

#[test]
fn admin_init_sqe_encoding() {
    let (_ctrl, sh) = boot();
    let s = sh.borrow();
    let identify_ns = s.sqe_at(ADMIN_SQ_PHYS, 1);
    assert_eq!(identify_ns.opcode(), ADMIN_OP_IDENTIFY);
    assert_eq!(identify_ns.nsid, 1);
    assert_eq!(identify_ns.cdw10, CNS_NAMESPACE);
    assert_eq!(identify_ns.prp1, IDENTIFY_PHYS);

    let set_features = s.sqe_at(ADMIN_SQ_PHYS, 2);
    assert_eq!(set_features.opcode(), ADMIN_OP_SET_FEATURES);
    assert_eq!(set_features.cdw10, u32::from(FEATURE_NUM_QUEUES));
    assert_eq!(set_features.cdw11, 0);

    let create_cq = s.sqe_at(ADMIN_SQ_PHYS, 3);
    assert_eq!(create_cq.opcode(), ADMIN_OP_CREATE_CQ);
    assert_eq!(create_cq.prp1, IO_CQ_PHYS);
    assert_eq!(
        create_cq.cdw10,
        (u32::from(IO_QUEUE_ID) << 16) | u32::from(IO_QUEUE_DEPTH - 1)
    );
    assert_eq!(create_cq.cdw11, 1);

    let create_sq = s.sqe_at(ADMIN_SQ_PHYS, 4);
    assert_eq!(create_sq.opcode(), ADMIN_OP_CREATE_SQ);
    assert_eq!(create_sq.prp1, IO_SQ_PHYS);
    assert_eq!(
        create_sq.cdw10,
        (u32::from(IO_QUEUE_ID) << 16) | u32::from(IO_QUEUE_DEPTH - 1)
    );
    assert_eq!(create_sq.cdw11, 1 | (u32::from(IO_QUEUE_ID) << 16));
}

#[test]
fn read_write_sqe_encoding() {
    let (mut ctrl, sh) = boot();
    sh.borrow_mut().ops.clear();
    let payload: Vec<u8> = (0..1024).map(|i| (i & 0xff) as u8).collect();
    ctrl.write(1, 0x1122_3344_5566_7788, 2, &payload).expect("write");
    {
        let s = sh.borrow();
        let sqe = s.sqe_at(IO_SQ_PHYS, 0);
        assert_eq!(sqe.opcode(), 0x01);
        assert_eq!(sqe.nsid, 1);
        assert_eq!(sqe.prp1, DATA_PHYS);
        assert_eq!(sqe.prp2, 0);
        assert_eq!(sqe.cdw10, 0x5566_7788);
        assert_eq!(sqe.cdw11, 0x1122_3344);
        assert_eq!(sqe.cdw12, 1);
        assert_eq!(sqe.cdw13, 0);
        assert_ne!(sqe.cid(), 0);
        assert_eq!(s.peek_bytes(DATA_PHYS, 0, 1024), payload);
        assert_eq!(s.peek_u32(IO_SQ_PHYS, 0), sqe.cdw0);
        assert_eq!(s.peek_u32(IO_SQ_PHYS, 4), 1);
        assert_eq!(s.peek_u64(IO_SQ_PHYS, 24), DATA_PHYS);
        assert_eq!(s.peek_u64(IO_SQ_PHYS, 32), 0);
        assert_eq!(s.peek_u32(IO_SQ_PHYS, 40), 0x5566_7788);
        assert_eq!(s.peek_u32(IO_SQ_PHYS, 48), 1);
    }
    ctrl.read(1, 0x1122_3344_5566_7788, 2).expect("read");
    {
        let s = sh.borrow();
        let sqe = s.sqe_at(IO_SQ_PHYS, 1);
        assert_eq!(sqe.opcode(), 0x02);
        assert_eq!(sqe.nsid, 1);
        assert_eq!(sqe.prp1, DATA_PHYS);
        assert_eq!(sqe.prp2, 0);
        assert_eq!(sqe.cdw10, 0x5566_7788);
        assert_eq!(sqe.cdw11, 0x1122_3344);
        assert_eq!(sqe.cdw12, 1);
    }
}

#[test]
fn read_only_probe_submits_only_a_read() {
    let (mut ctrl, sh) = boot();
    sh.borrow_mut().ops.clear();
    ctrl.probe_read_lba0(1).expect("read-only probe");
    let s = sh.borrow();
    let sqe = s.sqe_at(IO_SQ_PHYS, 0);
    assert_eq!(sqe.opcode(), NVM_OP_READ);
    assert_eq!(sqe.nsid, 1);
    assert_eq!(sqe.cdw10, 0, "probe must read LBA 0");
    assert_eq!(sqe.cdw11, 0);
    assert_eq!(sqe.cdw12, 0, "probe must read one block");
    let doorbells = s
        .ops
        .iter()
        .filter(|op| matches!(op, Op::RegWrite32(off, _) if *off == REG_DOORBELL_BASE + 8))
        .count();
    assert_eq!(doorbells, 1, "probe must submit exactly one I/O command");
}

#[test]
fn rw_control_and_dsmgmt_fields() {
    let prp = PrpPair { prp1: 0xaaaa_0000, prp2: 0xbbbb_0000 };
    let sqe = build_rw_sqe(
        NVM_OP_WRITE,
        7,
        3,
        0x1122_3344_5566_7788,
        3,
        prp,
        RwOptions { control: RW_FUA | RW_LR, dsmgmt: 0x00ff_0001 },
    )
    .expect("rw sqe");
    assert_eq!(sqe.opcode(), NVM_OP_WRITE);
    assert_eq!(sqe.cid(), 7);
    assert_eq!(sqe.nsid, 3);
    assert_eq!(sqe.prp1, 0xaaaa_0000);
    assert_eq!(sqe.prp2, 0xbbbb_0000);
    assert_eq!(sqe.cdw10, 0x5566_7788);
    assert_eq!(sqe.cdw11, 0x1122_3344);
    assert_eq!(sqe.cdw12, (u32::from(RW_FUA | RW_LR) << 16) | 2);
    assert_eq!(sqe.cdw13, 0x00ff_0001);
    assert_eq!(sqe.flags(), 0);
    assert_eq!(sqe.with_flags(0x40).flags(), 0x40);
    assert!(build_rw_sqe(NVM_OP_FLUSH, 1, 1, 0, 1, prp, RwOptions::default()).is_err());
    assert!(build_rw_sqe(NVM_OP_READ, 1, 1, 0, 0, prp, RwOptions::default()).is_err());
    assert!(
        build_rw_sqe(NVM_OP_READ, 1, 1, 0, MAX_NLB + 1, prp, RwOptions::default()).is_err()
    );
}

#[test]
fn flush_sqe_encoding() {
    let (mut ctrl, sh) = boot();
    sh.borrow_mut().ops.clear();
    ctrl.flush(2).expect("flush");
    let s = sh.borrow();
    let sqe = s.sqe_at(IO_SQ_PHYS, 0);
    assert_eq!(sqe.opcode(), NVM_OP_FLUSH);
    assert_eq!(sqe.nsid, 2);
    assert_eq!(sqe.prp1, 0);
    assert_eq!(sqe.prp2, 0);
    assert_eq!(sqe.cdw10, 0);
    assert_eq!(sqe.cdw11, 0);
    assert_eq!(sqe.cdw12, 0);
    assert_eq!(sqe.cdw13, 0);
    assert_eq!(sqe.cdw14, 0);
    assert_eq!(sqe.cdw15, 0);
    assert!(!s.ops.iter().any(|op| matches!(op, Op::SyncDevice(DATA_PHYS, _))));
}

#[test]
fn dsm_trim_sqe_and_range_encoding() {
    let (mut ctrl, sh) = boot();
    sh.borrow_mut().ops.clear();
    let ranges = [
        DsmRange { cattr: 0x0000_0001, nlb: 4, slba: 0x1000 },
        DsmRange { cattr: 0, nlb: 2, slba: 0x2000 },
    ];
    ctrl.trim(1, &ranges).expect("trim");
    let s = sh.borrow();
    let sqe = s.sqe_at(IO_SQ_PHYS, 0);
    assert_eq!(sqe.opcode(), NVM_OP_DSM);
    assert_eq!(sqe.nsid, 1);
    assert_eq!(sqe.prp1, DATA_PHYS);
    assert_eq!(sqe.prp2, 0);
    assert_eq!(sqe.cdw10, 1);
    assert_eq!(sqe.cdw11, DSM_ATTR_DEALLOCATE);
    let raw = s.peek_bytes(DATA_PHYS, 0, 32);
    assert_eq!(&raw[0..4], &0x0000_0001u32.to_le_bytes());
    assert_eq!(&raw[4..8], &4u32.to_le_bytes());
    assert_eq!(&raw[8..16], &0x1000u64.to_le_bytes());
    assert_eq!(&raw[16..20], &0u32.to_le_bytes());
    assert_eq!(&raw[20..24], &2u32.to_le_bytes());
    assert_eq!(&raw[24..32], &0x2000u64.to_le_bytes());
    assert_before(
        &s.ops,
        &Op::SyncDevice(DATA_PHYS, 32),
        &Op::RegWrite32(REG_DOORBELL_BASE + 8, 1),
    );
    assert!(dsm_sqe(1, 1, 0, DSM_ATTR_DEALLOCATE, DATA_PHYS).is_err());
    assert!(dsm_sqe(1, 1, 257, DSM_ATTR_DEALLOCATE, DATA_PHYS).is_err());
    let custom = dsm_sqe(9, 1, 2, DSM_ATTR_IDR | DSM_ATTR_IDW, DATA_PHYS).expect("dsm sqe");
    assert_eq!(custom.cid(), 9);
    assert_eq!(custom.cdw10, 1);
    assert_eq!(custom.cdw11, DSM_ATTR_IDR | DSM_ATTR_IDW);
}

#[test]
fn prp_single_and_two_page() {
    let (_regs, dma, sh) = make_mock(0);
    let one = build_prp(&dma, DATA_PHYS, PAGE_SIZE, PAGE_SIZE).expect("one page");
    assert_eq!(one, PrpPair { prp1: DATA_PHYS, prp2: 0 });
    let two = build_prp(&dma, DATA_PHYS, PAGE_SIZE + 1, PAGE_SIZE).expect("two pages");
    assert_eq!(two, PrpPair { prp1: DATA_PHYS, prp2: DATA_PHYS + PAGE_SIZE as u64 });
    assert!(!sh.borrow().ops.iter().any(|op| matches!(op, Op::SyncDevice(PRP_LIST_PHYS, _))));
    assert!(build_prp(&dma, DATA_PHYS, 0, PAGE_SIZE).is_err());
    assert!(build_prp(&dma, DATA_PHYS + 1, PAGE_SIZE, PAGE_SIZE).is_err());
    assert!(build_prp(&dma, DATA_PHYS, PAGE_SIZE, 1000).is_err());
}

#[test]
fn prp_multi_page_list() {
    let (_regs, dma, sh) = make_mock(0);
    let prp = build_prp(&dma, DATA_PHYS, 4 * PAGE_SIZE, PAGE_SIZE).expect("multi page");
    assert_eq!(prp, PrpPair { prp1: DATA_PHYS, prp2: PRP_LIST_PHYS });
    let s = sh.borrow();
    for i in 1..4u64 {
        assert_eq!(s.peek_u64(PRP_LIST_PHYS, (i as usize - 1) * 8), DATA_PHYS + i * PAGE_SIZE as u64);
    }
    assert_eq!(s.peek_u64(PRP_LIST_PHYS, 24), 0);
    assert!(s.ops.contains(&Op::SyncDevice(PRP_LIST_PHYS, PRP_LIST_BYTES)));
}

#[test]
fn prp_honors_page_size_and_capacity() {
    let (_regs, dma, sh) = make_mock(0);
    let big = 8192usize;
    let prp = build_prp(&dma, DATA_PHYS, 3 * big, big).expect("multi page 8k");
    assert_eq!(prp, PrpPair { prp1: DATA_PHYS, prp2: PRP_LIST_PHYS });
    {
        let s = sh.borrow();
        assert_eq!(s.peek_u64(PRP_LIST_PHYS, 0), DATA_PHYS + big as u64);
        assert_eq!(s.peek_u64(PRP_LIST_PHYS, 8), DATA_PHYS + 2 * big as u64);
        assert_eq!(s.peek_u64(PRP_LIST_PHYS, 16), 0);
    }
    let max_len = MAX_PRP_PAGES * PAGE_SIZE;
    let full = build_prp(&dma, DATA_PHYS, max_len, PAGE_SIZE).expect("max prp");
    assert_eq!(full, PrpPair { prp1: DATA_PHYS, prp2: PRP_LIST_PHYS });
    assert_eq!(
        sh.borrow().peek_u64(PRP_LIST_PHYS, (PRP_LIST_ENTRIES - 1) * 8),
        DATA_PHYS + PRP_LIST_ENTRIES as u64 * PAGE_SIZE as u64
    );
    assert!(build_prp(&dma, DATA_PHYS, max_len + PAGE_SIZE, PAGE_SIZE).is_err());
}

#[test]
fn cqe_phase_wraparound() {
    let (mut ctrl, sh) = boot();
    sh.borrow_mut().ops.clear();
    for i in 0..=usize::from(IO_QUEUE_DEPTH) {
        ctrl.flush(1).unwrap_or_else(|e| panic!("flush {i}: {e}"));
    }
    let s = sh.borrow();
    let sq_doorbell = REG_DOORBELL_BASE + 2 * 4;
    let cq_doorbell = REG_DOORBELL_BASE + 3 * 4;
    let sq_vals: Vec<u32> = s
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::RegWrite32(off, val) if *off == sq_doorbell => Some(*val),
            _ => None,
        })
        .collect();
    let cq_vals: Vec<u32> = s
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::RegWrite32(off, val) if *off == cq_doorbell => Some(*val),
            _ => None,
        })
        .collect();
    assert_eq!(sq_vals.len(), usize::from(IO_QUEUE_DEPTH) + 1);
    assert_eq!(cq_vals.len(), usize::from(IO_QUEUE_DEPTH) + 1);
    assert_eq!(sq_vals[0], 1);
    assert_eq!(sq_vals[usize::from(IO_QUEUE_DEPTH) - 1], 0);
    assert_eq!(sq_vals[usize::from(IO_QUEUE_DEPTH)], 1);
    assert_eq!(cq_vals[usize::from(IO_QUEUE_DEPTH) - 1], 0);
    assert_eq!(cq_vals[usize::from(IO_QUEUE_DEPTH)], 1);
    assert_eq!(s.io_cq_tail, 1);
    assert!(!s.io_cq_phase);

    let mut cqe = Cqe { result: 0x1234, sq_head: 7, sq_id: 1, cid: 9, status: (2 << 1) | 1 };
    assert!(cqe.phase());
    assert_eq!(cqe.status_code(), 2);
    assert!(!cqe.status_ok());
    let bytes = cqe.to_bytes();
    assert_eq!(&bytes[0..4], &0x1234u32.to_le_bytes());
    assert_eq!(&bytes[12..14], &9u16.to_le_bytes());
    cqe.status = CQE_PHASE;
    assert!(cqe.phase());
    assert_eq!(cqe.status_code(), 0);
    assert!(cqe.status_ok());
}

#[test]
fn dma_sync_ordering_write_and_completion() {
    let (mut ctrl, sh) = boot();
    sh.borrow_mut().ops.clear();
    let data = vec![0x5au8; 1024];
    ctrl.write(1, 0x10, 2, &data).expect("write");
    let log = sh.borrow().ops.clone();
    let data_write = Op::DmaWrite("data", 0, 1024);
    let data_dev_sync = Op::SyncDevice(DATA_PHYS, 1024);
    let sqe_write = Op::DmaWrite("io_sq", 0, SQE_SIZE);
    let sqe_dev_sync = Op::SyncDevice(IO_SQ_PHYS, SQE_SIZE);
    let release = Op::Fence(Ordering::Release);
    let sq_doorbell = Op::RegWrite32(REG_DOORBELL_BASE + 8, 1);
    let cqe_cpu_sync = Op::SyncCpu(IO_CQ_PHYS, CQE_SIZE);
    let phase_read = Op::DmaRead("io_cq", 14, 2);
    let acquire = Op::Fence(Ordering::Acquire);
    let cid_read = Op::DmaRead("io_cq", 12, 2);
    assert_before(&log, &data_write, &data_dev_sync);
    assert_before(&log, &sqe_write, &sqe_dev_sync);
    assert_before(&log, &data_dev_sync, &release);
    assert_before(&log, &sqe_dev_sync, &release);
    assert_before(&log, &release, &sq_doorbell);
    assert_before(&log, &sq_doorbell, &cqe_cpu_sync);
    assert_before(&log, &cqe_cpu_sync, &phase_read);
    assert_before(&log, &phase_read, &acquire);
    assert_before(&log, &acquire, &cid_read);
    assert!(log.contains(&Op::RegWrite32(REG_DOORBELL_BASE + 12, 1)));
}

#[test]
fn dma_sync_ordering_read() {
    let (mut ctrl, sh) = boot();
    ctrl.write(1, 0x10, 2, &vec![0u8; 1024]).expect("first write");
    sh.borrow_mut().ops.clear();
    ctrl.read(1, 0x10, 2).expect("read");
    let log = sh.borrow().ops.clone();
    let data_dev_sync = Op::SyncDevice(DATA_PHYS, 1024);
    let sqe_dev_sync = Op::SyncDevice(IO_SQ_PHYS + SQE_SIZE as u64, SQE_SIZE);
    let release = Op::Fence(Ordering::Release);
    let sq_doorbell = Op::RegWrite32(REG_DOORBELL_BASE + 8, 2);
    let cqe_phys_off = CQE_SIZE;
    let cqe_cpu_sync = Op::SyncCpu(IO_CQ_PHYS + cqe_phys_off as u64, CQE_SIZE);
    let phase_read = Op::DmaRead("io_cq", cqe_phys_off + 14, 2);
    let acquire = Op::Fence(Ordering::Acquire);
    let data_cpu_sync = Op::SyncCpu(DATA_PHYS, 1024);
    assert_before(&log, &data_dev_sync, &release);
    assert_before(&log, &sqe_dev_sync, &release);
    assert_before(&log, &release, &sq_doorbell);
    assert_before(&log, &sq_doorbell, &cqe_cpu_sync);
    assert_before(&log, &cqe_cpu_sync, &phase_read);
    assert_before(&log, &phase_read, &acquire);
    assert_before(&log, &acquire, &data_cpu_sync);
    assert!(log.contains(&Op::RegWrite32(REG_DOORBELL_BASE + 12, 2)));
}

#[test]
fn error_status_returns_err() {
    let (mut ctrl, sh) = boot();
    sh.borrow_mut().ops.clear();
    sh.borrow_mut().fail_status = Some(0x02);
    let err = ctrl.flush(1).unwrap_err();
    assert_eq!(err, "nvme: invalid field");
    assert!(sh.borrow().ops.contains(&Op::RegWrite32(REG_DOORBELL_BASE + 12, 1)));
    sh.borrow_mut().fail_status = Some(0x04);
    let err = ctrl.flush(1).unwrap_err();
    assert_eq!(err, "nvme: data transfer error");
    assert!(sh.borrow().ops.contains(&Op::RegWrite32(REG_DOORBELL_BASE + 12, 2)));
    sh.borrow_mut().fail_status = None;
    ctrl.flush(1).expect("flush after error");
    assert!(sh.borrow().ops.contains(&Op::RegWrite32(REG_DOORBELL_BASE + 12, 3)));

    let (regs, dma, sh) = make_mock(0);
    sh.borrow_mut().fail_status = Some(0x01);
    let mut ctrl = NvmeController::new(regs, dma).expect("new");
    ctrl.reset_and_enable().expect("reset");
    let err = ctrl.identify_controller().unwrap_err();
    assert_eq!(err, "nvme: invalid opcode");
}

#[test]
fn controller_ready_timeouts() {
    let (regs, dma, sh) = make_mock(0);
    sh.borrow_mut().stuck_csts = Some(0);
    let mut ctrl = NvmeController::new(regs, dma).expect("new");
    let err = ctrl.reset_and_enable().unwrap_err();
    assert_eq!(err, "nvme: controller did not become ready");

    let (regs, dma, sh) = make_mock(0);
    sh.borrow_mut().stuck_csts = Some(CSTS_RDY);
    let mut ctrl = NvmeController::new(regs, dma).expect("new");
    let err = ctrl.reset_and_enable().unwrap_err();
    assert_eq!(err, "nvme: controller did not disable");
}

#[test]
fn completion_timeout() {
    let (mut ctrl, sh) = boot();
    sh.borrow_mut().suppress_io_cq = true;
    let err = ctrl.flush(1).unwrap_err();
    assert_eq!(err, "nvme: completion timeout");
}

#[test]
fn rejects_old_version_and_missing_nvm_css() {
    let (regs, dma, sh) = make_mock(0);
    sh.borrow_mut().vs = 0x0001_0300;
    assert_eq!(NvmeController::new(regs, dma).err(), Some("nvme: version below 1.4"));

    let (regs, dma, sh) = make_mock(0);
    sh.borrow_mut().cap &= !CAP_CSS_NVM_BIT;
    assert_eq!(
        NvmeController::new(regs, dma).err(),
        Some("nvme: NVM command set not supported")
    );
}
