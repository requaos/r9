//! V3D 4.2 QPU instruction encoder and pre-assembled shader programs.
//!
//! The bit layout follows Mesa's `qpu_pack.c` for V3D 4.2. Instructions are
//! 64-bit words encoded in the order the QPU executes them.

use alloc::vec::Vec;

pub const MUX_R0: u8 = 0;
pub const MUX_R1: u8 = 1;
pub const MUX_R2: u8 = 2;
pub const MUX_R3: u8 = 3;
pub const MUX_R4: u8 = 4;
pub const MUX_R5: u8 = 5;
pub const MUX_A: u8 = 6;
pub const MUX_B: u8 = 7;

pub const WADDR_R0: u8 = 0;
pub const WADDR_R5: u8 = 5;
pub const WADDR_NOP: u8 = 6;
pub const WADDR_TLB: u8 = 7;
pub const WADDR_TLBU: u8 = 8;
pub const WADDR_TMUL: u8 = 10;
pub const WADDR_TMUD: u8 = 11;
pub const WADDR_TMUA: u8 = 12;
pub const WADDR_TMUAU: u8 = 13;
pub const WADDR_VPM: u8 = 14;
pub const WADDR_VPMU: u8 = 15;
pub const WADDR_TMUC: u8 = 32;
pub const WADDR_TMUS: u8 = 33;
pub const WADDR_TMUT: u8 = 34;
pub const WADDR_TMUR: u8 = 35;
pub const WADDR_TMUI: u8 = 36;
pub const WADDR_TMUB: u8 = 37;
pub const WADDR_TMUDREF: u8 = 38;
pub const WADDR_TMUOFF: u8 = 39;
pub const WADDR_TMUSF: u8 = 42;

pub const UNPACK_ABS: u8 = 0;
pub const UNPACK_NONE: u8 = 1;
pub const UNPACK_L: u8 = 2;
pub const UNPACK_H: u8 = 3;

pub const PACK_NONE: u8 = 0;
pub const PACK_L: u8 = 1;
pub const PACK_H: u8 = 2;

pub const COND_NONE: u8 = 0;
pub const COND_IFA: u8 = 1;
pub const COND_IFB: u8 = 2;
pub const COND_IFNA: u8 = 3;
pub const COND_IFNB: u8 = 4;

pub const PF_NONE: u8 = 0;
pub const PF_PUSHZ: u8 = 1;
pub const PF_PUSHN: u8 = 2;
pub const PF_PUSHC: u8 = 3;

pub const UF_NONE: u8 = 0;
pub const UF_ANDZ: u8 = 1;
pub const UF_ANDNZ: u8 = 2;
pub const UF_NORNZ: u8 = 3;
pub const UF_NORZ: u8 = 4;
pub const UF_ANDN: u8 = 5;
pub const UF_ANDNN: u8 = 6;
pub const UF_NORNN: u8 = 7;
pub const UF_NORN: u8 = 8;
pub const UF_ANDC: u8 = 9;
pub const UF_ANDNC: u8 = 10;
pub const UF_NORNC: u8 = 11;
pub const UF_NORC: u8 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddOp {
    Nop,
    Add,
    Sub,
    Fadd,
    Fsub,
    Fmin,
    Fmax,
    Fcmp,
    Ffloor,
    Ftoin,
    Ftouz,
    And,
    Or,
    Xor,
    Vfpack,
    LdVpmVIn,
    StVpmV,
    Vpmwt,
    TmuWt,
    Fxcd,
    Fycd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MulOp {
    Nop,
    Mov,
    Fmul,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AluOp {
    pub op: AddOp,
    pub a_mux: u8,
    pub b_mux: u8,
    pub waddr: u8,
    pub magic_write: bool,
    pub out_pack: u8,
    pub a_unpack: u8,
    pub b_unpack: u8,
}

impl Default for AluOp {
    fn default() -> Self {
        Self {
            op: AddOp::Nop,
            a_mux: MUX_R0,
            b_mux: MUX_R0,
            waddr: WADDR_NOP,
            magic_write: true,
            out_pack: PACK_NONE,
            a_unpack: UNPACK_NONE,
            b_unpack: UNPACK_NONE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MulAlu {
    pub op: MulOp,
    pub a_mux: u8,
    pub b_mux: u8,
    pub waddr: u8,
    pub magic_write: bool,
    pub out_pack: u8,
    pub a_unpack: u8,
    pub b_unpack: u8,
}

impl Default for MulAlu {
    fn default() -> Self {
        Self {
            op: MulOp::Nop,
            a_mux: MUX_R0,
            b_mux: MUX_R0,
            waddr: WADDR_NOP,
            magic_write: true,
            out_pack: PACK_NONE,
            a_unpack: UNPACK_NONE,
            b_unpack: UNPACK_NONE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flags {
    pub ac: u8,
    pub mc: u8,
    pub apf: u8,
    pub mpf: u8,
    pub auf: u8,
    pub muf: u8,
}

impl Flags {
    pub const NONE: Self = Self {
        ac: COND_NONE,
        mc: COND_NONE,
        apf: PF_NONE,
        mpf: PF_NONE,
        auf: UF_NONE,
        muf: UF_NONE,
    };

    pub fn pack(&self) -> u8 {
        let mut present = 0u8;
        if self.ac != COND_NONE {
            present |= 1 << 0;
        }
        if self.mc != COND_NONE {
            present |= 1 << 1;
        }
        if self.apf != PF_NONE {
            present |= 1 << 2;
        }
        if self.mpf != PF_NONE {
            present |= 1 << 3;
        }
        if self.auf != UF_NONE {
            present |= 1 << 4;
        }
        if self.muf != UF_NONE {
            present |= 1 << 5;
        }
        let base: u8 = match present {
            0 => 0,
            0x04 | 0x10 => 0,
            0x08 | 0x20 => 1 << 4,
            0x01 => 1 << 5,
            0x09 => 1 << 5,
            0x02 => (1 << 5) | (1 << 4),
            0x06 => (1 << 5) | (1 << 4),
            0x03 => 1 << 6,
            0x12 => 1 << 6,
            _ => 0,
        };
        let mut bits = base | self.apf | self.mpf;
        if present & 0x10 != 0 {
            bits |= self.auf.saturating_sub(UF_ANDZ).saturating_add(4) & 0xf;
        }
        if present & 0x20 != 0 {
            bits |= self.muf.saturating_sub(UF_ANDZ).saturating_add(4) & 0xf;
        }
        if present & 0x01 != 0 {
            let c = self.ac.saturating_sub(COND_IFA);
            if bits & (1 << 6) != 0 {
                bits |= c & 3;
            } else {
                bits |= (c & 3) << 2;
            }
        }
        if present & 0x02 != 0 {
            let c = self.mc.saturating_sub(COND_IFA);
            if bits & (1 << 6) != 0 {
                bits |= (c & 3) << 4;
            } else {
                bits |= (c & 3) << 2;
            }
        }
        bits
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sig {
    pub thrsw: bool,
    pub ldunif: bool,
    pub ldunifrf: bool,
    pub ldtmu: bool,
    pub ldvary: bool,
    pub ldtlb: bool,
    pub ldtlbu: bool,
    pub wrtmuc: bool,
    pub small_imm_b: bool,
}

impl Sig {
    pub const NONE: Self = Self {
        thrsw: false,
        ldunif: false,
        ldunifrf: false,
        ldtmu: false,
        ldvary: false,
        ldtlb: false,
        ldtlbu: false,
        wrtmuc: false,
        small_imm_b: false,
    };

    pub fn writes_address(&self) -> bool {
        self.ldunifrf || self.ldvary || self.ldtmu || self.ldtlb || self.ldtlbu
    }

    pub fn pack(&self) -> Option<u8> {
        let key = u16::from(self.thrsw)
            | (u16::from(self.ldunif) << 1)
            | (u16::from(self.ldtmu) << 2)
            | (u16::from(self.ldvary) << 3)
            | (u16::from(self.ldunifrf) << 4)
            | (u16::from(self.small_imm_b) << 5)
            | (u16::from(self.ldtlb) << 6)
            | (u16::from(self.ldtlbu) << 7)
            | (u16::from(self.wrtmuc) << 8);
        let idx = match key {
            0 => 0,
            1 => 1,
            0x02 => 2,
            0x03 => 3,
            0x04 => 4,
            0x05 => 5,
            0x06 => 6,
            0x07 => 7,
            0x08 => 8,
            0x09 => 9,
            0x0a => 10,
            0x0b => 11,
            0x10 => 12,
            0x11 => 13,
            0x28 => 14,
            0x20 => 15,
            0x40 => 16,
            0x80 => 17,
            0x100 => 18,
            0x101 => 19,
            0x108 => 20,
            0x109 => 21,
            0x24 => 31,
            _ => return None,
        };
        Some(idx)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Branch {
    pub cond: u8,
    pub msfign: u8,
    pub bdi: u8,
    pub bdu: u8,
    pub ub: bool,
    pub raddr_a: u8,
    pub offset: u32,
}

pub const BRANCH_COND_ALWAYS: u8 = 0;
pub const BRANCH_COND_A0: u8 = 1;
pub const BRANCH_COND_NA0: u8 = 2;
pub const BRANCH_COND_ALLA: u8 = 3;
pub const BRANCH_COND_ANYNA: u8 = 4;
pub const BRANCH_COND_ANYA: u8 = 5;
pub const BRANCH_COND_ALLNA: u8 = 6;

pub const BRANCH_DEST_ABS: u8 = 0;
pub const BRANCH_DEST_REL: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QpuInstr {
    pub add: AluOp,
    pub mul: MulAlu,
    pub sig: Sig,
    pub sig_addr: u8,
    pub sig_magic: bool,
    pub flags: Flags,
    pub raddr_a: u8,
    pub raddr_b: u8,
    pub branch: Option<Branch>,
}

impl Default for QpuInstr {
    fn default() -> Self {
        Self::nop()
    }
}

fn set_field(word: &mut u64, low: u32, high: u32, value: u64) {
    let width = high - low + 1;
    let mask = if width >= 64 { u64::MAX } else { ((1u64 << width) - 1) << low };
    *word = (*word & !mask) | ((value << low) & mask);
}

fn add_opcode(add: &AluOp) -> (u8, u8, u8) {
    let mut mux_a = add.a_mux;
    let mut mux_b = add.b_mux;
    match add.op {
        AddOp::Nop => (187, 0, 0),
        AddOp::Add => (56, mux_a, mux_b),
        AddOp::Sub => (60, mux_a, mux_b),
        AddOp::And => (181, mux_a, mux_b),
        AddOp::Or => (182, mux_a, mux_b),
        AddOp::Xor => (183, mux_a, mux_b),
        AddOp::Fadd | AddOp::Fsub | AddOp::Fmin | AddOp::Fmax | AddOp::Fcmp => {
            let base = match add.op {
                AddOp::Fadd => 0,
                AddOp::Fsub => 64,
                AddOp::Fmin | AddOp::Fmax => 128,
                AddOp::Fcmp => 192,
                _ => 0,
            };
            let out_pack = add.out_pack.min(PACK_H);
            let a_unpack = add.a_unpack;
            let b_unpack = add.b_unpack;
            let mut opcode = base | (out_pack << 4) | (a_unpack << 2) | b_unpack;
            let ordering =
                u32::from(a_unpack) * 8 + u32::from(mux_a) > u32::from(b_unpack) * 8 + u32::from(mux_b);
            let swap = match add.op {
                AddOp::Fadd | AddOp::Fmin => ordering,
                AddOp::Fmax => !ordering,
                _ => false,
            };
            if swap {
                core::mem::swap(&mut mux_a, &mut mux_b);
                opcode = base | (out_pack << 4) | (b_unpack << 2) | a_unpack;
            }
            (opcode, mux_a, mux_b)
        }
        AddOp::Vfpack => {
            let mut opcode = 53u8 & !0xc;
            opcode |= (add.a_unpack & 3) << 2;
            opcode &= !3;
            opcode |= add.b_unpack & 3;
            (opcode, mux_a, mux_b)
        }
        AddOp::Ffloor => {
            let opcode = (246u8 & !0xc) | ((add.a_unpack & 3) << 2);
            mux_b |= add.out_pack & 3;
            (opcode, mux_a, mux_b)
        }
        AddOp::Ftoin | AddOp::Ftouz => {
            mux_b = 3;
            let base = if add.op == AddOp::Ftoin { 245 } else { 246 };
            let opcode = base | ((add.a_unpack & 3) << 2);
            (opcode, mux_a, mux_b)
        }
        AddOp::LdVpmVIn => {
            mux_b = 0;
            (188, mux_a, mux_b)
        }
        AddOp::StVpmV => (248, mux_a, mux_b),
        AddOp::Vpmwt => {
            mux_a = 6;
            mux_b = 2;
            (187, mux_a, mux_b)
        }
        AddOp::TmuWt => {
            mux_a = 5;
            mux_b = 2;
            (187, mux_a, mux_b)
        }
        AddOp::Fxcd => {
            mux_a = 0;
            mux_b = 1;
            (187, mux_a, mux_b)
        }
        AddOp::Fycd => {
            mux_a = 4;
            mux_b = 1;
            (187, mux_a, mux_b)
        }
    }
}

fn mul_opcode(mul: &MulAlu) -> Result<(u8, u8, u8), ()> {
    let mux_a = mul.a_mux;
    let mux_b = mul.b_mux;
    match mul.op {
        MulOp::Nop => Ok((15, 0, 4)),
        MulOp::Mov => {
            if mul.out_pack != PACK_NONE || mul.a_unpack != UNPACK_NONE || mul.b_unpack != UNPACK_NONE {
                return Err(());
            }
            Ok((15, mux_a, 7))
        }
        MulOp::Fmul => {
            let mut opcode = 16u8 + ((mul.out_pack & 3) << 4);
            opcode |= (mul.a_unpack & 3) << 2;
            opcode |= mul.b_unpack & 3;
            Ok((opcode, mux_a, mux_b))
        }
    }
}

impl QpuInstr {
    pub fn nop() -> Self {
        Self {
            add: AluOp::default(),
            mul: MulAlu::default(),
            sig: Sig::NONE,
            sig_addr: 0,
            sig_magic: false,
            flags: Flags::NONE,
            raddr_a: 0,
            raddr_b: 0,
            branch: None,
        }
    }

    pub fn pack(&self) -> Option<u64> {
        let mut word = 0u64;
        let sig_idx = self.sig.pack()?;
        set_field(&mut word, 53, 57, u64::from(sig_idx));
        if let Some(branch) = self.branch {
            set_field(&mut word, 53, 57, 16);
            if branch.cond != BRANCH_COND_ALWAYS {
                set_field(&mut word, 32, 34, u64::from(2 + branch.cond.saturating_sub(BRANCH_COND_A0)));
            }
            set_field(&mut word, 21, 22, u64::from(branch.msfign));
            set_field(&mut word, 12, 13, u64::from(branch.bdi));
            if branch.ub {
                set_field(&mut word, 14, 14, 1);
                set_field(&mut word, 15, 17, u64::from(branch.bdu));
            }
            if branch.bdi == BRANCH_DEST_ABS || branch.bdi == BRANCH_DEST_REL {
                set_field(&mut word, 35, 55, u64::from((branch.offset & !0xff00_0000) >> 3));
                set_field(&mut word, 24, 31, u64::from(branch.offset >> 24));
            }
            if branch.bdi == 3 || branch.bdu == 3 {
                set_field(&mut word, 6, 11, u64::from(branch.raddr_a));
            }
            return Some(word);
        }

        set_field(&mut word, 6, 11, u64::from(self.raddr_a));
        set_field(&mut word, 0, 5, u64::from(self.raddr_b));

        let (add_op, add_a, add_b) = add_opcode(&self.add);
        let (add_waddr, add_magic) = if self.add.op == AddOp::StVpmV {
            (0, false)
        } else {
            (self.add.waddr, self.add.magic_write)
        };
        set_field(&mut word, 24, 31, u64::from(add_op));
        set_field(&mut word, 12, 14, u64::from(add_a));
        set_field(&mut word, 15, 17, u64::from(add_b));
        set_field(&mut word, 32, 37, u64::from(add_waddr));
        if add_magic {
            set_field(&mut word, 44, 44, 1);
        }

        let (mul_op, mul_a, mul_b) = mul_opcode(&self.mul).ok()?;
        set_field(&mut word, 58, 63, u64::from(mul_op));
        set_field(&mut word, 18, 20, u64::from(mul_a));
        set_field(&mut word, 21, 23, u64::from(mul_b));
        set_field(&mut word, 38, 43, u64::from(self.mul.waddr));
        if self.mul.magic_write {
            set_field(&mut word, 45, 45, 1);
        }

        let cond = if self.sig.writes_address() {
            u32::from(self.sig_addr & 0x3f) | (u32::from(self.sig_magic) << 6)
        } else {
            u32::from(self.flags.pack() & 0x7f)
        };
        set_field(&mut word, 46, 52, u64::from(cond));
        Some(word)
    }
}

pub fn rf_mux(reg: u8) -> u8 {
    let _ = reg;
    MUX_A
}

fn small_imm_index(value: i32) -> Option<u8> {
    match value {
        0..=15 => Some(value as u8),
        -16..=-1 => Some((value + 32) as u8),
        0x3b80_0000 => Some(32),
        0x3c00_0000 => Some(33),
        0x3c80_0000 => Some(34),
        0x3d00_0000 => Some(35),
        0x3d80_0000 => Some(36),
        0x3e00_0000 => Some(37),
        0x3e80_0000 => Some(38),
        0x3f00_0000 => Some(39),
        0x3f80_0000 => Some(40),
        0x4000_0000 => Some(41),
        0x4080_0000 => Some(42),
        0x4100_0000 => Some(43),
        0x4180_0000 => Some(44),
        0x4200_0000 => Some(45),
        0x4280_0000 => Some(46),
        0x4300_0000 => Some(47),
        _ => None,
    }
}

/// Builder for a single straight-line shader program.
#[derive(Clone, Debug, Default)]
pub struct QpuBuilder {
    code: Vec<u64>,
}

impl QpuBuilder {
    pub fn new() -> Self {
        Self { code: Vec::new() }
    }

    pub fn with_capacity(n: usize) -> Self {
        Self { code: Vec::with_capacity(n) }
    }

    pub fn len(&self) -> usize {
        self.code.len()
    }

    pub fn is_empty(&self) -> bool {
        self.code.is_empty()
    }

    pub fn emit(&mut self, instr: QpuInstr) {
        if let Some(word) = instr.pack() {
            self.code.push(word);
        }
    }

    pub fn instrs(&self) -> &[u64] {
        &self.code
    }

    pub fn into_vec(self) -> Vec<u64> {
        self.code
    }

    pub fn nop(&mut self) {
        self.emit(QpuInstr::nop());
    }

    pub fn sig_nop(&mut self, sig: Sig) {
        let mut i = QpuInstr::nop();
        i.sig = sig;
        self.emit(i);
    }

    pub fn thrsw(&mut self) {
        let mut i = QpuInstr::nop();
        i.sig.thrsw = true;
        self.emit(i);
    }

    pub fn wrtmuc(&mut self) {
        let mut i = QpuInstr::nop();
        i.sig.wrtmuc = true;
        self.emit(i);
    }

    pub fn ldunifrf(&mut self, dst: u8) {
        let mut i = QpuInstr::nop();
        i.sig.ldunifrf = true;
        i.sig_addr = dst;
        i.sig_magic = false;
        self.emit(i);
    }

    pub fn ldtmu(&mut self, dst: u8) {
        let mut i = QpuInstr::nop();
        i.sig.ldtmu = true;
        i.sig_addr = dst;
        i.sig_magic = false;
        self.emit(i);
    }

    pub fn ldvary(&mut self, dst: u8) {
        let mut i = QpuInstr::nop();
        i.sig.ldvary = true;
        i.sig_addr = dst;
        i.sig_magic = false;
        self.emit(i);
    }

    pub fn ldvpmv_in_imm(&mut self, dst: u8, slot: u8) {
        let mut i = QpuInstr::nop();
        i.add.op = AddOp::LdVpmVIn;
        i.add.waddr = dst;
        i.add.magic_write = false;
        i.add.a_mux = MUX_B;
        i.add.b_mux = 0;
        i.sig.small_imm_b = true;
        i.raddr_b = slot & 0x3f;
        self.emit(i);
    }

    pub fn stvpmv_imm(&mut self, slot: u8, value_rf: u8) {
        let mut i = QpuInstr::nop();
        i.add.op = AddOp::StVpmV;
        i.add.a_mux = MUX_B;
        i.add.b_mux = MUX_A;
        i.sig.small_imm_b = true;
        i.raddr_b = slot & 0x3f;
        i.raddr_a = value_rf;
        self.emit(i);
    }

    pub fn mov_rf(&mut self, dst_rf: u8, src_rf: u8) {
        let mut i = QpuInstr::nop();
        i.mul.op = MulOp::Mov;
        i.mul.waddr = dst_rf;
        i.mul.magic_write = false;
        i.mul.a_mux = MUX_A;
        i.mul.b_mux = MUX_B;
        i.raddr_a = src_rf;
        self.emit(i);
    }

    pub fn mov_magic_rf(&mut self, magic: u8, src_rf: u8) {
        let mut i = QpuInstr::nop();
        i.mul.op = MulOp::Mov;
        i.mul.waddr = magic;
        i.mul.magic_write = true;
        i.mul.a_mux = MUX_A;
        i.mul.b_mux = MUX_B;
        i.raddr_a = src_rf;
        self.emit(i);
    }

    pub fn vfpack_magic_rf(&mut self, magic: u8, a_rf: u8, b_rf: u8) {
        let mut i = QpuInstr::nop();
        i.add.op = AddOp::Vfpack;
        i.add.waddr = magic;
        i.add.magic_write = true;
        i.add.a_mux = MUX_A;
        i.add.b_mux = MUX_B;
        i.raddr_a = a_rf;
        i.raddr_b = b_rf;
        self.emit(i);
    }

    pub fn add_rf(&mut self, op: AddOp, dst_rf: u8, a_rf: u8, b_rf: u8) {
        let mut i = QpuInstr::nop();
        i.add.op = op;
        i.add.waddr = dst_rf;
        i.add.magic_write = false;
        i.add.a_mux = MUX_A;
        i.add.b_mux = MUX_B;
        i.raddr_a = a_rf;
        i.raddr_b = b_rf;
        self.emit(i);
    }

    pub fn add_rf_small(&mut self, op: AddOp, dst_rf: u8, a_rf: u8, imm: i32) -> bool {
        let Some(idx) = small_imm_index(imm) else { return false };
        let mut i = QpuInstr::nop();
        i.add.op = op;
        i.add.waddr = dst_rf;
        i.add.magic_write = false;
        i.add.a_mux = MUX_A;
        i.add.b_mux = MUX_B;
        i.sig.small_imm_b = true;
        i.raddr_a = a_rf;
        i.raddr_b = idx;
        self.emit(i);
        true
    }

    pub fn fmul_rf(&mut self, dst_rf: u8, a_rf: u8, b_rf: u8) {
        let mut i = QpuInstr::nop();
        i.mul.op = MulOp::Fmul;
        i.mul.waddr = dst_rf;
        i.mul.magic_write = false;
        i.mul.a_mux = MUX_A;
        i.mul.b_mux = MUX_B;
        i.raddr_a = a_rf;
        i.raddr_b = b_rf;
        self.emit(i);
    }

    pub fn fmul_rf_small(&mut self, dst_rf: u8, a_rf: u8, imm: i32) -> bool {
        let Some(idx) = small_imm_index(imm) else { return false };
        let mut i = QpuInstr::nop();
        i.mul.op = MulOp::Fmul;
        i.mul.waddr = dst_rf;
        i.mul.magic_write = false;
        i.mul.a_mux = MUX_A;
        i.mul.b_mux = MUX_B;
        i.sig.small_imm_b = true;
        i.raddr_a = a_rf;
        i.raddr_b = idx;
        self.emit(i);
        true
    }

    pub fn fxcd(&mut self, dst_rf: u8) {
        let mut i = QpuInstr::nop();
        i.add.op = AddOp::Fxcd;
        i.add.waddr = dst_rf;
        i.add.magic_write = false;
        self.emit(i);
    }

    pub fn fycd(&mut self, dst_rf: u8) {
        let mut i = QpuInstr::nop();
        i.add.op = AddOp::Fycd;
        i.add.waddr = dst_rf;
        i.add.magic_write = false;
        self.emit(i);
    }

    pub fn ffloor(&mut self, dst_rf: u8, src_rf: u8) {
        let mut i = QpuInstr::nop();
        i.add.op = AddOp::Ffloor;
        i.add.waddr = dst_rf;
        i.add.magic_write = false;
        i.add.a_mux = MUX_A;
        i.add.a_unpack = UNPACK_NONE;
        i.raddr_a = src_rf;
        self.emit(i);
    }

    pub fn ftoin(&mut self, dst_rf: u8, src_rf: u8) {
        let mut i = QpuInstr::nop();
        i.add.op = AddOp::Ftoin;
        i.add.waddr = dst_rf;
        i.add.magic_write = false;
        i.add.a_mux = MUX_A;
        i.add.a_unpack = UNPACK_NONE;
        i.raddr_a = src_rf;
        self.emit(i);
    }

    pub fn vpmwt(&mut self) {
        let mut i = QpuInstr::nop();
        i.add.op = AddOp::Vpmwt;
        i.add.waddr = WADDR_NOP;
        i.add.magic_write = true;
        self.emit(i);
    }

    pub fn tmuwt(&mut self) {
        let mut i = QpuInstr::nop();
        i.add.op = AddOp::TmuWt;
        i.add.waddr = WADDR_NOP;
        i.add.magic_write = true;
        self.emit(i);
    }

    pub fn tmu_magic_rf(&mut self, magic: u8, src_rf: u8) {
        self.mov_magic_rf(magic, src_rf);
    }
}


/// Number of words consumed from the fragment uniform stream by the solid
/// color shader (RGBA + TLBU config), plus the hardware prefetch slot.
pub const SOLID_FS_UNIFORM_WORDS: usize = 5;
/// Words consumed by a textured fragment shader (UV transform, tint,
/// TMU p0/p1/p2 and TLBU config).
pub const TEXTURED_FS_UNIFORM_WORDS: usize = 12;

/// Empty uniform block guard: the hardware prefetches one word past the
/// last uniform consumed.
pub const UNIFORM_PREFETCH_GUARD: usize = 1;

/// Fullscreen-triangle coordinate shader (binning pass). Reads six VPM
/// input components (clip x,y,z,w and precomputed viewport x,y fixed
/// coordinates) and writes the coordinate shader VPM output block.
pub fn assemble_coordinate_shader() -> Vec<u64> {
    let mut b = QpuBuilder::with_capacity(32);
    for rf in 0..6 {
        b.ldvpmv_in_imm(rf, rf);
    }
    b.nop();
    for slot in 0..6 {
        b.stvpmv_imm(slot, slot);
    }
    b.vpmwt();
    b.thrsw();
    b.nop();
    b.nop();
    b.into_vec()
}

/// Fullscreen-triangle vertex shader (render pass). Writes viewport x,y,
/// z and rcp_w to the vertex shader VPM output block.
pub fn assemble_vertex_shader() -> Vec<u64> {
    let mut b = QpuBuilder::with_capacity(32);
    for rf in 0..6 {
        b.ldvpmv_in_imm(rf, rf);
    }
    b.nop();
    b.stvpmv_imm(0, 4);
    b.stvpmv_imm(1, 5);
    b.stvpmv_imm(2, 2);
    b.stvpmv_imm(3, 3);
    b.vpmwt();
    b.thrsw();
    b.nop();
    b.nop();
    b.into_vec()
}

/// Fragment shader that writes one solid RGBA color. Uniform stream:
/// r, g, b, a, tlb_config.
pub fn assemble_solid_fragment_shader() -> Vec<u64> {
    let mut b = QpuBuilder::with_capacity(32);
    for rf in 0..4 {
        b.ldunifrf(rf);
        b.nop();
    }
    b.thrsw();
    b.thrsw();
    b.nop();
    b.vfpack_magic_rf(WADDR_TLBU, 0, 1);
    b.vfpack_magic_rf(WADDR_TLB, 2, 3);
    b.thrsw();
    b.nop();
    b.nop();
    b.into_vec()
}

/// Fragment shader for a textured sprite. Uniform stream: u_scale,
/// u_offset, v_scale, v_offset, tint r,g,b,a, TMU p0,p1,p2, tlb_config.
/// `monochrome` samples one R8 channel and multiplies it by the tint;
/// otherwise four RGBA8 channels are sampled and tinted.
pub fn assemble_textured_fragment_shader(monochrome: bool) -> Vec<u64> {
    let mut b = QpuBuilder::with_capacity(64);
    for rf in 0..8 {
        b.ldunifrf(rf);
        b.nop();
    }
    b.fxcd(8);
    b.nop();
    b.fycd(9);
    b.nop();
    b.fmul_rf(10, 8, 0);
    b.nop();
    b.add_rf(AddOp::Fadd, 10, 10, 1);
    b.nop();
    b.fmul_rf(11, 9, 2);
    b.nop();
    b.add_rf(AddOp::Fadd, 11, 11, 3);
    b.nop();
    b.mov_magic_rf(WADDR_TMUT, 11);
    b.nop();
    b.wrtmuc();
    b.nop();
    b.wrtmuc();
    b.nop();
    b.wrtmuc();
    b.nop();
    b.mov_magic_rf(WADDR_TMUS, 10);
    b.nop();
    b.thrsw();
    b.nop();
    b.nop();
    if monochrome {
        b.ldtmu(12);
        b.nop();
        b.fmul_rf(16, 12, 4);
        b.nop();
        b.fmul_rf(17, 12, 5);
        b.nop();
        b.fmul_rf(18, 12, 6);
        b.nop();
        b.fmul_rf(19, 12, 7);
        b.nop();
    } else {
        b.ldtmu(12);
        b.nop();
        b.ldtmu(13);
        b.nop();
        b.ldtmu(14);
        b.nop();
        b.ldtmu(15);
        b.nop();
        b.fmul_rf(16, 12, 4);
        b.nop();
        b.fmul_rf(17, 13, 5);
        b.nop();
        b.fmul_rf(18, 14, 6);
        b.nop();
        b.fmul_rf(19, 15, 7);
        b.nop();
    }
    b.thrsw();
    b.thrsw();
    b.nop();
    b.vfpack_magic_rf(WADDR_TLBU, 16, 17);
    b.vfpack_magic_rf(WADDR_TLB, 18, 19);
    b.thrsw();
    b.nop();
    b.nop();
    b.into_vec()
}
