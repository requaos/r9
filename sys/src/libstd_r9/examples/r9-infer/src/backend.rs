//! Compute backends and their architecture dispatch.
//!
//! [`NeonBackend`] targets the Orange Pi 5 Pro (ARMv8.2-A, `sdot`/NEON):
//! the `f32` matrix-vector multiply runs through NEON and the quantized
//! GEMV runs through `sdot` when the host reports the dot-product
//! extension.  [`RvvImeBackend`] targets the Orange Pi RV2 (SpacemiT K1,
//! RVV 1.0 plus the XsmtVdot IME subset): with the `rvv-ime` feature on
//! `riscv64` it drives `smt.vmadot` 4x8x4 integer tiles, and everywhere
//! else it runs the deterministic scalar reference with the same
//! arithmetic order.  Every other architecture, and every optional path
//! that the CPU does not advertise, falls back to scalar arithmetic.

use crate::gguf::{QuantizedActivation, QuantizedMatrix};
use crate::model::{ComputeBackend, CpuBackend, InferError, quantized_error};

/// Which arithmetic path a backend instance actually selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendKernel {
    /// Scalar arithmetic only.
    ScalarFallback,
    /// Scalar reference mirroring the IME integer-block order.
    RvvScalarReference,
    /// NEON `f32` GEMV with scalar quantized fallback.
    NeonF32,
    /// NEON `f32` GEMV plus ARMv8.2 `sdot` quantized GEMV.
    NeonSdot,
    /// RVV 1.0 loads plus SpacemiT IME `smt.vmadot` INT8 GEMV.
    RvvImeInt8,
    /// Compute-only NPU path backed by resident stage models and tensors.
    RknnRocket,
}

const fn vmadot_encoding(vd: u8, vs1: u8, vs2: u8, int4: bool) -> u32 {
    let wi = if int4 { 2u32 } else { 3u32 };
    ((0x41u32 | (wi << 4)) << 25)
        | ((vs2 as u32 & 0x1f) << 20)
        | ((vs1 as u32 & 0x1f) << 15)
        | ((vd as u32 & 0x1f) << 7)
        | (3u32 << 12)
        | 0x2b
}

/// The raw instruction word for `smt.vmadot vd, vs1, vs2, i8|i4`.
///
/// Exposed so the host tests can pin the SpacemiT encodings against the
/// published disassembly without a RISC-V toolchain.
pub const fn ime_vmadot_encoding(vd: u8, vs1: u8, vs2: u8, int4: bool) -> u32 {
    vmadot_encoding(vd, vs1, vs2, int4)
}

/// Pack four 32-element rows into four `vs1` tiles of 4x8 bytes.
pub fn ime_pack_weight_chunks(rows: &[[i8; 32]; 4]) -> [[i8; 32]; 4] {
    let mut packed = [[0i8; 32]; 4];
    for (chunk, tile) in packed.iter_mut().enumerate() {
        let base = chunk * 8;
        for (row, source) in rows.iter().enumerate() {
            tile[row * 8..row * 8 + 8].copy_from_slice(&source[base..base + 8]);
        }
    }
    packed
}

/// Replicate the eight-element activation chunk into all four `vs2` rows.
pub fn ime_pack_activation_chunks(x: &[i8; 32]) -> [[i8; 32]; 4] {
    let mut packed = [[0i8; 32]; 4];
    for (chunk, tile) in packed.iter_mut().enumerate() {
        let base = chunk * 8;
        for row in 0..4 {
            tile[row * 8..row * 8 + 8].copy_from_slice(&x[base..base + 8]);
        }
    }
    packed
}

/// Deterministic scalar reference for one `smt.vmadot` 4x8x4 INT8 tile:
/// `out[m] = sum_k rows[m][k] * x[k]` for `k in 0..32`.
pub fn ime_scalar_reference_i8(rows: &[[i8; 32]; 4], x: &[i8; 32]) -> [i32; 4] {
    let mut out = [0i32; 4];
    for (row, slot) in rows.iter().zip(out.iter_mut()) {
        let mut acc = 0i32;
        for index in 0..32 {
            acc += i32::from(row[index]) * i32::from(x[index]);
        }
        *slot = acc;
    }
    out
}

/// Deterministic scalar reference for the INT4 tile path.  The nibble
/// values are already sign-extended to `i8` by the caller; the hardware
/// `smt.vmadot ..., i4` instruction performs the same dot.
pub fn ime_scalar_reference_int4(rows: &[[i8; 32]; 4], x: &[i8; 32]) -> [i32; 4] {
    ime_scalar_reference_i8(rows, x)
}

/// Unpack one 32-byte Q4_0 block (low nibbles then high nibbles) into
/// 32 signed `i8` values, matching `gguf::dequantize`'s order.
#[cfg(any(target_arch = "aarch64", all(target_arch = "riscv64", feature = "rvv-ime")))]
pub(crate) fn unpack_q4_0_row(block: &[u8]) -> [i8; 32] {
    let mut values = [0i8; 32];
    for index in 0..16 {
        values[index] = (block[2 + index] & 0x0f) as i8 - 8;
        values[index + 16] = (block[2 + index] >> 4) as i8 - 8;
    }
    values
}

/// Unpack one 32-byte Q4_K group's low or high nibbles (0..15) into
/// unsigned magnitudes stored in `i8`, matching the Q4_K block layout.
#[cfg(any(target_arch = "aarch64", all(target_arch = "riscv64", feature = "rvv-ime")))]
pub(crate) fn unpack_q4_k_nibbles(packed: &[u8], high: bool) -> [i8; 32] {
    let mut values = [0i8; 32];
    for index in 0..32 {
        values[index] = if high { packed[index] >> 4 } else { packed[index] & 0x0f } as i8;
    }
    values
}

/// A quantized row dot using the shared integer-block reference.
fn scalar_quantized_row(
    weight: &QuantizedMatrix,
    row: usize,
    act: &QuantizedActivation,
) -> Result<f32, InferError> {
    weight.dot_row_activation(row, act).map_err(quantized_error)
}

/// The ARMv8.2 NEON/sdot backend for the Orange Pi 5 Pro (and scalar
/// fallback on every other target).
#[derive(Clone, Copy, Debug)]
pub struct NeonBackend {
    #[cfg(target_arch = "aarch64")]
    dotprod: bool,
}

impl NeonBackend {
    /// Construct a backend, probing runtime CPU features on `aarch64`.
    pub fn new() -> NeonBackend {
        #[cfg(target_arch = "aarch64")]
        {
            NeonBackend { dotprod: std::arch::is_aarch64_feature_detected!("dotprod") }
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            NeonBackend {}
        }
    }

    /// Whether this target compiled and the CPU reported `sdot`.
    pub fn sdot_enabled(&self) -> bool {
        #[cfg(target_arch = "aarch64")]
        {
            self.dotprod
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            false
        }
    }

    /// The selected kernel path.
    pub fn kernel(&self) -> BackendKernel {
        #[cfg(target_arch = "aarch64")]
        {
            if self.dotprod { BackendKernel::NeonSdot } else { BackendKernel::NeonF32 }
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            BackendKernel::ScalarFallback
        }
    }

    fn quantized_row(
        &self,
        weight: &QuantizedMatrix,
        row: usize,
        act: &QuantizedActivation,
    ) -> Result<f32, InferError> {
        #[cfg(target_arch = "aarch64")]
        {
            if self.dotprod {
                neon_quantized_row(weight, row, act)
            } else {
                scalar_quantized_row(weight, row, act)
            }
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            scalar_quantized_row(weight, row, act)
        }
    }
}

impl Default for NeonBackend {
    fn default() -> NeonBackend {
        NeonBackend::new()
    }
}

impl ComputeBackend for NeonBackend {
    fn name(&self) -> &'static str {
        "neon"
    }

    fn rms_norm(&mut self, x: &[f32], weight: &[f32], eps: f32) -> Result<Vec<f32>, InferError> {
        CpuBackend.rms_norm(x, weight, eps)
    }

    fn matvec(
        &mut self,
        weight: &[f32],
        rows: usize,
        cols: usize,
        x: &[f32],
    ) -> Result<Vec<f32>, InferError> {
        let expected = rows
            .checked_mul(cols)
            .ok_or_else(|| InferError::Backend("matvec shape overflows".into()))?;
        if weight.len() != expected || x.len() != cols {
            return Err(InferError::Backend(format!(
                "matvec expects {rows}x{cols} weights and {cols} inputs, got {} and {}",
                weight.len(),
                x.len()
            )));
        }
        #[cfg(target_arch = "aarch64")]
        {
            let mut out = vec![0.0f32; rows];
            for (row, slot) in out.iter_mut().enumerate() {
                let base = row * cols;
                // SAFETY: `neon::dot_f32` requires the aarch64 NEON baseline
                // and equal-length slices, both satisfied by this loop.
                *slot = unsafe { neon::dot_f32(&weight[base..base + cols], x) };
            }
            Ok(out)
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            CpuBackend.matvec(weight, rows, cols, x)
        }
    }

    fn rope(
        &mut self,
        x: &mut [f32],
        n_heads: usize,
        pos: usize,
        theta: f32,
    ) -> Result<(), InferError> {
        CpuBackend.rope(x, n_heads, pos, theta)
    }

    fn softmax(&mut self, x: &mut [f32]) -> Result<(), InferError> {
        CpuBackend.softmax(x)
    }

    fn silu_mul(&mut self, gate: &[f32], up: &[f32]) -> Result<Vec<f32>, InferError> {
        CpuBackend.silu_mul(gate, up)
    }

    fn quantized_dot(
        &mut self,
        weight: &QuantizedMatrix,
        row: usize,
        x: &[f32],
    ) -> Result<f32, InferError> {
        if x.len() != weight.cols() {
            return Err(InferError::Backend(format!(
                "quantized dot expects {} inputs, got {}",
                weight.cols(),
                x.len()
            )));
        }
        let act = QuantizedActivation::quantize(x).map_err(quantized_error)?;
        self.quantized_row(weight, row, &act)
    }

    fn matvec_quantized(
        &mut self,
        weight: &QuantizedMatrix,
        x: &[f32],
    ) -> Result<Vec<f32>, InferError> {
        if x.len() != weight.cols() {
            return Err(InferError::Backend(format!(
                "quantized matvec expects {} inputs, got {}",
                weight.cols(),
                x.len()
            )));
        }
        let act = QuantizedActivation::quantize(x).map_err(quantized_error)?;
        let mut out = Vec::with_capacity(weight.rows());
        for row in 0..weight.rows() {
            out.push(self.quantized_row(weight, row, &act)?);
        }
        Ok(out)
    }
}

/// The SpacemiT K1 RVV 1.0 / IME backend for the Orange Pi RV2.
///
/// Without the `rvv-ime` feature (or on a non-RISC-V host) every
/// operation runs the scalar reference, which keeps the host tests
/// deterministic and bit-identical to the hardware integer order.
#[derive(Clone, Copy, Debug, Default)]
pub struct RvvImeBackend;

impl RvvImeBackend {
    /// Construct the backend.
    pub fn new() -> RvvImeBackend {
        RvvImeBackend
    }

    /// Whether the compiled target runs the `smt.vmadot` IME kernel.
    pub fn ime_enabled(&self) -> bool {
        cfg!(all(target_arch = "riscv64", feature = "rvv-ime"))
    }

    /// The selected kernel path.
    pub fn kernel(&self) -> BackendKernel {
        if self.ime_enabled() {
            BackendKernel::RvvImeInt8
        } else if cfg!(target_arch = "riscv64") {
            BackendKernel::ScalarFallback
        } else {
            BackendKernel::RvvScalarReference
        }
    }

    fn quantized_matvec(
        &self,
        weight: &QuantizedMatrix,
        act: &QuantizedActivation,
    ) -> Result<Vec<f32>, InferError> {
        #[cfg(all(target_arch = "riscv64", feature = "rvv-ime"))]
        {
            rvv_ime_hw::matvec_quantized(weight, act)
        }
        #[cfg(not(all(target_arch = "riscv64", feature = "rvv-ime")))]
        {
            if act.len() != weight.cols() {
                return Err(InferError::Backend(
                    "activation width disagrees with the matrix".into(),
                ));
            }
            let mut out = Vec::with_capacity(weight.rows());
            for row in 0..weight.rows() {
                out.push(scalar_quantized_row(weight, row, act)?);
            }
            Ok(out)
        }
    }

    fn quantized_row(
        &self,
        weight: &QuantizedMatrix,
        row: usize,
        act: &QuantizedActivation,
    ) -> Result<f32, InferError> {
        #[cfg(all(target_arch = "riscv64", feature = "rvv-ime"))]
        {
            let values = rvv_ime_hw::matvec_quantized(weight, act)?;
            values
                .get(row)
                .copied()
                .ok_or_else(|| InferError::Backend("quantized row index is out of bounds".into()))
        }
        #[cfg(not(all(target_arch = "riscv64", feature = "rvv-ime")))]
        {
            scalar_quantized_row(weight, row, act)
        }
    }
}

impl ComputeBackend for RvvImeBackend {
    fn name(&self) -> &'static str {
        "rvv-ime"
    }

    fn rms_norm(&mut self, x: &[f32], weight: &[f32], eps: f32) -> Result<Vec<f32>, InferError> {
        CpuBackend.rms_norm(x, weight, eps)
    }

    fn matvec(
        &mut self,
        weight: &[f32],
        rows: usize,
        cols: usize,
        x: &[f32],
    ) -> Result<Vec<f32>, InferError> {
        CpuBackend.matvec(weight, rows, cols, x)
    }

    fn rope(
        &mut self,
        x: &mut [f32],
        n_heads: usize,
        pos: usize,
        theta: f32,
    ) -> Result<(), InferError> {
        CpuBackend.rope(x, n_heads, pos, theta)
    }

    fn softmax(&mut self, x: &mut [f32]) -> Result<(), InferError> {
        CpuBackend.softmax(x)
    }

    fn silu_mul(&mut self, gate: &[f32], up: &[f32]) -> Result<Vec<f32>, InferError> {
        CpuBackend.silu_mul(gate, up)
    }

    fn quantized_dot(
        &mut self,
        weight: &QuantizedMatrix,
        row: usize,
        x: &[f32],
    ) -> Result<f32, InferError> {
        if x.len() != weight.cols() {
            return Err(InferError::Backend(format!(
                "quantized dot expects {} inputs, got {}",
                weight.cols(),
                x.len()
            )));
        }
        let act = QuantizedActivation::quantize(x).map_err(quantized_error)?;
        self.quantized_row(weight, row, &act)
    }

    fn matvec_quantized(
        &mut self,
        weight: &QuantizedMatrix,
        x: &[f32],
    ) -> Result<Vec<f32>, InferError> {
        if x.len() != weight.cols() {
            return Err(InferError::Backend(format!(
                "quantized matvec expects {} inputs, got {}",
                weight.cols(),
                x.len()
            )));
        }
        let act = QuantizedActivation::quantize(x).map_err(quantized_error)?;
        self.quantized_matvec(weight, &act)
    }
}

/// The native backend for the compiled architecture.
#[cfg(target_arch = "aarch64")]
pub type NativeBackend = NeonBackend;
/// The native backend for the compiled architecture.
#[cfg(target_arch = "riscv64")]
pub type NativeBackend = RvvImeBackend;
/// The native backend for the compiled architecture.
#[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64")))]
pub type NativeBackend = CpuBackend;

/// Construct the native backend.  A live compute-only NPU transport is
/// selected when present; every other host keeps the native CPU path.
pub fn native_backend() -> Box<dyn ComputeBackend> {
    if let Some(backend) = crate::rknn::live_backend() {
        return backend;
    }
    Box::new(NativeBackend::default())
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use std::arch::aarch64::*;

    use crate::gguf::{TensorKind, f16_to_f32, scale_min_k4};

    use super::{
        InferError, QuantizedActivation, QuantizedMatrix, quantized_error, unpack_q4_0_row,
        unpack_q4_k_nibbles,
    };

    // SAFETY: both slices have the same length and the target is aarch64,
    // where NEON is part of the architectural baseline; the unaligned
    // vector loads stay within each slice and the scalar tail is bounded.
    #[target_feature(enable = "neon")]
    pub(super) unsafe fn dot_f32(weight: &[f32], x: &[f32]) -> f32 {
        debug_assert_eq!(weight.len(), x.len());
        // SAFETY: NEON is baseline on aarch64, pointers come from slices of
        // `len` elements, and every 4-element load is bounds-checked by the
        // loop condition.  The scalar tail covers the remaining elements.
        unsafe {
            let len = weight.len();
            let wptr = weight.as_ptr();
            let xptr = x.as_ptr();
            let mut index = 0usize;
            let mut acc0 = vdupq_n_f32(0.0);
            let mut acc1 = vdupq_n_f32(0.0);
            while index + 8 <= len {
                let w0 = vld1q_f32(wptr.add(index));
                let x0 = vld1q_f32(xptr.add(index));
                acc0 = vfmaq_f32(acc0, w0, x0);
                let w1 = vld1q_f32(wptr.add(index + 4));
                let x1 = vld1q_f32(xptr.add(index + 4));
                acc1 = vfmaq_f32(acc1, w1, x1);
                index += 8;
            }
            if index + 4 <= len {
                let wv = vld1q_f32(wptr.add(index));
                let xv = vld1q_f32(xptr.add(index));
                acc0 = vfmaq_f32(acc0, wv, xv);
                index += 4;
            }
            let mut total = vaddvq_f32(vaddq_f32(acc0, acc1));
            while index < len {
                total += weight[index] * x[index];
                index += 1;
            }
            total
        }
    }

    // SAFETY: `a` and `b` each point to at least 32 readable bytes; the
    // target-feature enables the ARMv8.2 dot-product extension and the
    // caller checks `is_aarch64_feature_detected!("dotprod")`.
    #[target_feature(enable = "dotprod")]
    unsafe fn sdot_32(a: &[i8], b: &[i8]) -> i32 {
        debug_assert!(a.len() >= 32 && b.len() >= 32);
        // SAFETY: the two 16-byte loads per operand are within the 32-byte
        // slices, the inline assembly issues `sdot` only on a target whose
        // dotprod feature was detected, and the horizontal sum is exact
        // wrapping i32 arithmetic.
        unsafe {
            let mut acc = vdupq_n_s32(0);
            let a0 = vld1q_s8(a.as_ptr());
            let a1 = vld1q_s8(a[16..].as_ptr());
            let b0 = vld1q_s8(b.as_ptr());
            let b1 = vld1q_s8(b[16..].as_ptr());
            std::arch::asm!(
                "sdot {acc:v}.4s, {a:v}.16b, {b:v}.16b",
                "sdot {acc:v}.4s, {a2:v}.16b, {b2:v}.16b",
                acc = inout(vreg) acc,
                a = in(vreg) a0,
                b = in(vreg) b0,
                a2 = in(vreg) a1,
                b2 = in(vreg) b1,
                options(pure, nomem, nostack),
            );
            vaddvq_s32(acc)
        }
    }

    pub(super) fn quantized_row(
        weight: &QuantizedMatrix,
        row: usize,
        act: &QuantizedActivation,
    ) -> Result<f32, InferError> {
        if act.len() != weight.cols() {
            return Err(InferError::Backend("activation width disagrees with the matrix".into()));
        }
        let raw = weight.row_bytes(row).map_err(quantized_error)?;
        match weight.kind() {
            TensorKind::Q8_0 => {
                let mut total = 0.0f32;
                for (block_index, block) in raw.chunks_exact(34).enumerate() {
                    let weight_scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
                    let mut values = [0i8; 32];
                    for index in 0..32 {
                        values[index] = block[2 + index] as i8;
                    }
                    let quants = &act.quants()[block_index * 32..(block_index + 1) * 32];
                    // SAFETY: sdot_32 only reads 32 bytes from each slice and
                    // this branch is reached only when dotprod is present.
                    let dot = unsafe { sdot_32(&values, quants) };
                    total += (dot as f32) * (weight_scale * act.scales()[block_index]);
                }
                Ok(total)
            }
            TensorKind::Q4_0 => {
                let mut total = 0.0f32;
                for (block_index, block) in raw.chunks_exact(18).enumerate() {
                    let weight_scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
                    let values = unpack_q4_0_row(block);
                    let quants = &act.quants()[block_index * 32..(block_index + 1) * 32];
                    // SAFETY: sdot_32 only reads 32 bytes from each slice and
                    // this branch is reached only when dotprod is present.
                    let dot = unsafe { sdot_32(&values, quants) };
                    total += (dot as f32) * (weight_scale * act.scales()[block_index]);
                }
                Ok(total)
            }
            TensorKind::Q4_K => {
                let mut total = 0.0f32;
                let mut block_index = 0usize;
                for block in raw.chunks_exact(144) {
                    let d = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
                    let dmin = f16_to_f32(u16::from_le_bytes([block[2], block[3]]));
                    let scales = &block[4..16];
                    let qs = &block[16..144];
                    for group in 0..4 {
                        let packed = &qs[group * 32..(group + 1) * 32];
                        for half in 0..2 {
                            let (sc, min) = scale_min_k4(scales, group * 2 + half);
                            let weight_scale = d * f32::from(sc);
                            let weight_min = dmin * f32::from(min);
                            let values = unpack_q4_k_nibbles(packed, half == 1);
                            let quants = &act.quants()[block_index * 32..(block_index + 1) * 32];
                            // SAFETY: sdot_32 only reads 32 bytes from each
                            // slice and this branch runs only with dotprod.
                            let dot = unsafe { sdot_32(&values, quants) };
                            let sum_x = act.sums()[block_index];
                            total += act.scales()[block_index]
                                * (weight_scale * dot as f32 - weight_min * sum_x as f32);
                            block_index += 1;
                        }
                    }
                }
                Ok(total)
            }
            TensorKind::F32 | TensorKind::F16 => {
                Err(InferError::Backend("quantized GEMV requires a block-quantized weight".into()))
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
fn neon_quantized_row(
    weight: &QuantizedMatrix,
    row: usize,
    act: &QuantizedActivation,
) -> Result<f32, InferError> {
    neon::quantized_row(weight, row, act)
}

#[cfg(all(target_arch = "riscv64", feature = "rvv-ime"))]
mod rvv_ime_hw;
