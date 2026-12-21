//! SpacemiT K1 (`riscv64` + `rvv-ime`) IME kernel path.
//!
//! The K1 X60 cores implement the XsmtVdot subset: the `smt.vmadot`
//! 4x8x4 INT8 tile instruction operating on the RVV 1.0 vector register
//! file.  Q4_0/Q4_K nibbles are widened to signed INT8 tiles and use the
//! same instruction; the raw `smt.vmadot ..., i4` encoding is reserved
//! behind `rvv-ime-int4` for the A100/K3 profile.

use crate::backend::{
    ime_pack_activation_chunks, ime_pack_weight_chunks, ime_vmadot_encoding, unpack_q4_0_row,
    unpack_q4_k_nibbles,
};
use crate::gguf::{QuantizedActivation, QuantizedMatrix, TensorKind, f16_to_f32, scale_min_k4};
use crate::model::{InferError, quantized_error};

const VMADOT_I8_V16_V0_V1: u32 = ime_vmadot_encoding(16, 0, 1, false);

/// Emit four `smt.vmadot` tiles (K = 8 each) into the v16/v17 accumulator
/// group and return the 16 int32 results.  VLEN is 256 bits on K1, so
/// `vsetvli` with AVL zero configures 32 e8 lanes and 16 e32 lanes.
///
/// # Safety
///
/// `weights` and `activations` must each point to 128 readable bytes and
/// `out` to 64 writable, 4-byte-aligned bytes.
unsafe fn vmadot_i8_tile(
    weights: &[[i8; 32]; 4],
    activations: &[[i8; 32]; 4],
    out: &mut [i32; 16],
) {
    // SAFETY: the caller supplies 128-byte packed buffers and a 64-byte
    // aligned output; the assembly uses only RVV 1.0 loads/stores and the
    // fixed v0/v1/v16/v17 registers named in the clobbers.  The target is
    // K1, which implements RVV 1.0 and the XsmtVdot `smt.vmadot` subset.
    unsafe {
        core::arch::asm!(
            ".option push",
            ".option arch, +v",
            "vsetvli t0, zero, e8, m1, ta, ma",
            "vxor.vv v16, v16, v16",
            "vxor.vv v17, v17, v17",
            "mv t1, {w}",
            "mv t2, {x}",
            "vle8.v v0, (t1)",
            "vle8.v v1, (t2)",
            ".word {insn}",
            "addi t1, t1, 32",
            "addi t2, t2, 32",
            "vle8.v v0, (t1)",
            "vle8.v v1, (t2)",
            ".word {insn}",
            "addi t1, t1, 32",
            "addi t2, t2, 32",
            "vle8.v v0, (t1)",
            "vle8.v v1, (t2)",
            ".word {insn}",
            "addi t1, t1, 32",
            "addi t2, t2, 32",
            "vle8.v v0, (t1)",
            "vle8.v v1, (t2)",
            ".word {insn}",
            "vsetvli t0, zero, e32, m2, ta, ma",
            "vse32.v v16, ({o})",
            ".option pop",
            w = in(reg) weights.as_ptr(),
            x = in(reg) activations.as_ptr(),
            o = in(reg) out.as_mut_ptr(),
            insn = const VMADOT_I8_V16_V0_V1,
            out("t0") _,
            out("t1") _,
            out("t2") _,
            lateout("v0") _,
            lateout("v1") _,
            lateout("v16") _,
            lateout("v17") _,
            options(nostack),
        );
    }
}

fn ime_dot4(rows: &[[i8; 32]; 4], x: &[i8; 32]) -> [i32; 4] {
    let weights = ime_pack_weight_chunks(rows);
    let activations = ime_pack_activation_chunks(x);
    let mut raw = [0i32; 16];
    // SAFETY: the packed arrays are 128 bytes each and `raw` is 64 bytes;
    // `vmadot_i8_tile` writes exactly those 64 bytes.
    unsafe {
        vmadot_i8_tile(&weights, &activations, &mut raw);
    }
    [raw[0], raw[4], raw[8], raw[12]]
}

fn activation_block(act: &QuantizedActivation, index: usize) -> [i8; 32] {
    let mut block = [0i8; 32];
    block.copy_from_slice(&act.quants()[index * 32..(index + 1) * 32]);
    block
}

fn row_slices<'a>(
    weight: &'a QuantizedMatrix,
    first: usize,
    rows: usize,
) -> Result<Vec<&'a [u8]>, InferError> {
    let mut slices = Vec::with_capacity(rows);
    for offset in 0..rows {
        slices.push(weight.row_bytes(first + offset).map_err(quantized_error)?);
    }
    Ok(slices)
}

fn matvec_q8_0(
    weight: &QuantizedMatrix,
    act: &QuantizedActivation,
) -> Result<Vec<f32>, InferError> {
    let blocks = weight.blocks_per_row();
    let mut out = vec![0.0f32; weight.rows()];
    let mut row = 0usize;
    while row + 4 <= weight.rows() {
        let slices = row_slices(weight, row, 4)?;
        let mut acc = [0.0f32; 4];
        for block_index in 0..blocks {
            let mut rows = [[0i8; 32]; 4];
            let mut scales = [0.0f32; 4];
            for (slot, slice) in slices.iter().enumerate() {
                let block = &slice[block_index * 34..(block_index + 1) * 34];
                scales[slot] = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
                for index in 0..32 {
                    rows[slot][index] = block[2 + index] as i8;
                }
            }
            let x = activation_block(act, block_index);
            let dots = ime_dot4(&rows, &x);
            for slot in 0..4 {
                acc[slot] += (dots[slot] as f32) * (scales[slot] * act.scales()[block_index]);
            }
        }
        out[row..row + 4].copy_from_slice(&acc);
        row += 4;
    }
    for tail in row..weight.rows() {
        out[tail] = weight.dot_row_activation(tail, act).map_err(quantized_error)?;
    }
    Ok(out)
}

fn matvec_q4_0(
    weight: &QuantizedMatrix,
    act: &QuantizedActivation,
) -> Result<Vec<f32>, InferError> {
    let blocks = weight.blocks_per_row();
    let mut out = vec![0.0f32; weight.rows()];
    let mut row = 0usize;
    while row + 4 <= weight.rows() {
        let slices = row_slices(weight, row, 4)?;
        let mut acc = [0.0f32; 4];
        for block_index in 0..blocks {
            let mut rows = [[0i8; 32]; 4];
            let mut scales = [0.0f32; 4];
            for (slot, slice) in slices.iter().enumerate() {
                let block = &slice[block_index * 18..(block_index + 1) * 18];
                scales[slot] = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
                rows[slot] = unpack_q4_0_row(block);
            }
            let x = activation_block(act, block_index);
            let dots = ime_dot4(&rows, &x);
            for slot in 0..4 {
                acc[slot] += (dots[slot] as f32) * (scales[slot] * act.scales()[block_index]);
            }
        }
        out[row..row + 4].copy_from_slice(&acc);
        row += 4;
    }
    for tail in row..weight.rows() {
        out[tail] = weight.dot_row_activation(tail, act).map_err(quantized_error)?;
    }
    Ok(out)
}

fn matvec_q4_k(
    weight: &QuantizedMatrix,
    act: &QuantizedActivation,
) -> Result<Vec<f32>, InferError> {
    let blocks = weight.blocks_per_row();
    let mut out = vec![0.0f32; weight.rows()];
    let mut row = 0usize;
    while row + 4 <= weight.rows() {
        let slices = row_slices(weight, row, 4)?;
        let mut acc = [0.0f32; 4];
        let mut block_index = 0usize;
        for super_block in 0..blocks {
            let mut ds = [0.0f32; 4];
            let mut dmins = [0.0f32; 4];
            let mut scales_bytes: [&[u8]; 4] = [&[]; 4];
            let mut qs: [&[u8]; 4] = [&[]; 4];
            for slot in 0..4 {
                let block = &slices[slot][super_block * 144..(super_block + 1) * 144];
                ds[slot] = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
                dmins[slot] = f16_to_f32(u16::from_le_bytes([block[2], block[3]]));
                scales_bytes[slot] = &block[4..16];
                qs[slot] = &block[16..144];
            }
            for group in 0..4 {
                for half in 0..2 {
                    let mut rows = [[0i8; 32]; 4];
                    let mut weight_scales = [0.0f32; 4];
                    let mut weight_mins = [0.0f32; 4];
                    for slot in 0..4 {
                        let (sc, min) = scale_min_k4(scales_bytes[slot], group * 2 + half);
                        weight_scales[slot] = ds[slot] * f32::from(sc);
                        weight_mins[slot] = dmins[slot] * f32::from(min);
                        rows[slot] =
                            unpack_q4_k_nibbles(&qs[slot][group * 32..(group + 1) * 32], half == 1);
                    }
                    let x = activation_block(act, block_index);
                    let dots = ime_dot4(&rows, &x);
                    let sum_x = act.sums()[block_index];
                    let x_scale = act.scales()[block_index];
                    for slot in 0..4 {
                        acc[slot] += x_scale
                            * (weight_scales[slot] * dots[slot] as f32
                                - weight_mins[slot] * sum_x as f32);
                    }
                    block_index += 1;
                }
            }
        }
        out[row..row + 4].copy_from_slice(&acc);
        row += 4;
    }
    for tail in row..weight.rows() {
        out[tail] = weight.dot_row_activation(tail, act).map_err(quantized_error)?;
    }
    Ok(out)
}

pub(crate) fn matvec_quantized(
    weight: &QuantizedMatrix,
    act: &QuantizedActivation,
) -> Result<Vec<f32>, InferError> {
    if act.len() != weight.cols() {
        return Err(InferError::Backend("activation width disagrees with the matrix".into()));
    }
    match weight.kind() {
        TensorKind::Q8_0 => matvec_q8_0(weight, act),
        TensorKind::Q4_0 => matvec_q4_0(weight, act),
        TensorKind::Q4_K => matvec_q4_k(weight, act),
        TensorKind::F32 | TensorKind::F16 => {
            Err(InferError::Backend("IME GEMV requires a block-quantized weight".into()))
        }
    }
}

/// The A100/K3 `smt.vmadot ..., i4` encoding for v16/v0/v1, kept behind
/// `rvv-ime-int4` because K1 X60 only implements the INT8 path.
#[cfg(feature = "rvv-ime-int4")]
#[allow(dead_code)]
pub(crate) const VMADOT_I4_V16_V0_V1: u32 = ime_vmadot_encoding(16, 0, 1, true);
