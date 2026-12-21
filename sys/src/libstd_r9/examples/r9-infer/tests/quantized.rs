mod common;

use std::sync::Arc;

use common::*;
use r9_infer::backend::{
    ime_pack_activation_chunks, ime_pack_weight_chunks, ime_scalar_reference_i8,
    ime_scalar_reference_int4, ime_vmadot_encoding,
};
use r9_infer::gguf::{
    GgufFile, QuantizedActivation, QuantizedMatrix, TensorKind, dequantize, dot, dot_q4_0,
    dot_q4_k, dot_q8_0, matvec_quantized_scalar,
};
use r9_infer::model::{ComputeBackend, CpuBackend, ModelWeights, NeonBackend, RvvImeBackend};
use r9_infer::pipeline::{ClusterBoard, Pipeline, StageRange};

fn assert_close(left: &[f32], right: &[f32], tolerance: f32) {
    assert_eq!(left.len(), right.len());
    for (index, (a, b)) in left.iter().zip(right).enumerate() {
        let diff = (a - b).abs();
        let scale = a.abs().max(b.abs()).max(1.0);
        assert!(
            diff <= tolerance * scale,
            "value {index} differs: {a} vs {b} (diff {diff}, tolerance {tolerance})"
        );
    }
}

#[test]
fn q4_k_dequantizes_to_the_block_definition() {
    assert_eq!(TensorKind::Q4_K.type_id(), 12);
    assert_eq!(TensorKind::from_type_id(12), Some(TensorKind::Q4_K));
    assert_eq!(TensorKind::Q4_K.block_elements(), 256);
    assert_eq!(TensorKind::Q4_K.block_bytes(), 144);

    let scales: [u8; 8] = [3, 7, 11, 17, 23, 31, 41, 63];
    let mins: [u8; 8] = [1, 2, 4, 8, 16, 24, 40, 60];
    let mut values = [0u8; 256];
    for (index, value) in values.iter_mut().enumerate() {
        *value = (index % 16) as u8;
    }
    let d = 0.5f32;
    let dmin = 0.25f32;
    let raw = q4_k_block(d, dmin, &scales, &mins, &values);
    assert_eq!(raw.len(), 144);
    let out = dequantize(TensorKind::Q4_K, &raw, 256).unwrap();
    assert_eq!(out.len(), 256);
    for index in 0..256 {
        let sub = index / 32;
        let expected =
            (d * f32::from(scales[sub])) * f32::from(values[index]) - dmin * f32::from(mins[sub]);
        assert_eq!(out[index].to_bits(), expected.to_bits(), "element {index}");
    }

    assert!(dequantize(TensorKind::Q4_K, &raw[..143], 256).is_err());
    assert!(dequantize(TensorKind::Q4_K, &raw, 255).is_err());
    assert!(dequantize(TensorKind::Q4_K, &raw, 257).is_err());
}

#[test]
fn block_dot_products_match_dequantized_ordering() {
    let q8_values: [i8; 32] = std::array::from_fn(|index| (index as i8) * 3 - 40);
    let q8_raw = q8_block(-0.25, &q8_values);
    let q8_x: Vec<f32> = (0..32).map(|index| (index as f32 - 15.0) * 0.125).collect();
    let q8_deq = dequantize(TensorKind::Q8_0, &q8_raw, 32).unwrap();
    let q8_ref: f32 = q8_deq.iter().zip(&q8_x).map(|(w, x)| w * x).sum();
    assert_eq!(dot_q8_0(&q8_raw, &q8_x).unwrap().to_bits(), q8_ref.to_bits());
    assert_eq!(dot(TensorKind::Q8_0, &q8_raw, &q8_x).unwrap().to_bits(), q8_ref.to_bits());

    let q4_values: [i8; 32] = std::array::from_fn(|index| (index as i8 % 16) - 8);
    let q4_raw = q4_block(0.125, &q4_values);
    let q4_deq = dequantize(TensorKind::Q4_0, &q4_raw, 32).unwrap();
    let q4_ref: f32 = q4_deq.iter().zip(&q8_x).map(|(w, x)| w * x).sum();
    assert_eq!(dot_q4_0(&q4_raw, &q8_x).unwrap().to_bits(), q4_ref.to_bits());

    let scales: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
    let mins: [u8; 8] = [8, 7, 6, 5, 4, 3, 2, 1];
    let values: [u8; 256] = std::array::from_fn(|index| (index % 16) as u8);
    let mut q4_k_raw = q4_k_block(0.5, 0.25, &scales, &mins, &values);
    q4_k_raw.extend_from_slice(&q4_k_block(0.25, 0.5, &mins, &scales, &values));
    let q4_k_x: Vec<f32> = (0..512).map(|index| ((index % 17) as f32 - 8.0) * 0.0625).collect();
    let q4_k_deq = dequantize(TensorKind::Q4_K, &q4_k_raw, 512).unwrap();
    let mut q4_k_ref = 0.0f32;
    for (weight, x) in q4_k_deq.iter().zip(&q4_k_x) {
        q4_k_ref += weight * x;
    }
    assert_eq!(dot_q4_k(&q4_k_raw, &q4_k_x).unwrap().to_bits(), q4_k_ref.to_bits());
    assert_eq!(dot(TensorKind::Q4_K, &q4_k_raw, &q4_k_x).unwrap().to_bits(), q4_k_ref.to_bits());

    assert!(dot_q8_0(&q8_raw, &q8_x[..31]).is_err());
    assert!(dot_q4_k(&q4_k_raw, &q4_k_x[..256]).is_err());
}

#[test]
fn quantized_matrix_gemv_and_activation_reference() {
    let values: Vec<f32> =
        (0..8 * 64).map(|index| ((index * 37 % 101) as f32 - 50.0) * 0.01).collect();
    let data = quantize_q8_0(&values);
    let matrix = QuantizedMatrix::new(TensorKind::Q8_0, 8, 64, data).unwrap();
    assert_eq!(matrix.kind(), TensorKind::Q8_0);
    assert_eq!(matrix.rows(), 8);
    assert_eq!(matrix.cols(), 64);
    assert_eq!(matrix.blocks_per_row(), 2);
    let dequantized = matrix.dequantize().unwrap();
    assert_eq!(dequantized.len(), 8 * 64);

    let x: Vec<f32> = (0..64).map(|index| ((index * 13 % 23) as f32 - 11.0) * 0.05).collect();
    let f32_reference = matrix.matvec_f32_reference(&x).unwrap();
    let int8_reference = matrix.matvec_int8_reference(&x).unwrap();
    let scalar = matvec_quantized_scalar(&matrix, &x).unwrap();
    assert_eq!(int8_reference, scalar);
    assert_close(&int8_reference, &f32_reference, 0.02);
    assert_eq!(matrix.dot_row(2, &x).unwrap().to_bits(), f32_reference[2].to_bits());

    let act = QuantizedActivation::quantize(&x).unwrap();
    assert_eq!(act.len(), 64);
    assert_eq!(act.scales().len(), 2);
    assert_eq!(act.quants().len(), 64);
    assert_eq!(act, QuantizedActivation::quantize(&x).unwrap());
    for (row, reference) in int8_reference.iter().enumerate() {
        let expected = matrix.dot_row_activation(row, &act).unwrap();
        assert_eq!(reference.to_bits(), expected.to_bits());
    }

    let q4_values: Vec<f32> =
        (0..4 * 32).map(|index| ((index * 19 % 29) as f32 - 14.0) * 0.02).collect();
    let q4 = QuantizedMatrix::new(TensorKind::Q4_0, 4, 32, quantize_q4_0(&q4_values)).unwrap();
    let x32 = &x[..32];
    let q4_ref = q4.matvec_f32_reference(x32).unwrap();
    let q4_int = q4.matvec_int8_reference(x32).unwrap();
    assert_close(&q4_int, &q4_ref, 0.15);

    assert!(QuantizedMatrix::new(TensorKind::F32, 1, 32, vec![0u8; 128]).is_err());
    assert!(QuantizedMatrix::new(TensorKind::Q8_0, 1, 33, vec![0u8; 34]).is_err());
    assert!(QuantizedMatrix::new(TensorKind::Q8_0, 1, 32, vec![0u8; 33]).is_err());
    assert!(matrix.row_bytes(8).is_err());
    assert!(matrix.dot_row(0, &x[..32]).is_err());
    assert!(QuantizedActivation::quantize(&x[..31]).is_err());
    let mut bad = x.clone();
    bad[0] = f32::NAN;
    assert!(QuantizedActivation::quantize(&bad).is_err());
}

#[test]
fn all_compute_backends_match_the_quantized_scalar_reference() {
    let q8_values: Vec<f32> =
        (0..8 * 64).map(|index| ((index * 53 % 127) as f32 - 63.0) * 0.01).collect();
    let q8 = QuantizedMatrix::new(TensorKind::Q8_0, 8, 64, quantize_q8_0(&q8_values)).unwrap();
    let q4_values: Vec<f32> =
        (0..8 * 64).map(|index| ((index * 29 % 97) as f32 - 48.0) * 0.02).collect();
    let q4 = QuantizedMatrix::new(TensorKind::Q4_0, 8, 64, quantize_q4_0(&q4_values)).unwrap();
    let mut q4k_data = Vec::new();
    let scales: [u8; 8] = [3, 5, 7, 11, 13, 17, 19, 23];
    let mins: [u8; 8] = [2, 4, 6, 8, 10, 12, 14, 16];
    for row in 0..4 {
        let mut values = [0u8; 256];
        for (index, value) in values.iter_mut().enumerate() {
            *value = ((index + row * 7) % 16) as u8;
        }
        q4k_data.extend_from_slice(&q4_k_block(0.03, 0.01, &scales, &mins, &values));
    }
    let q4k = QuantizedMatrix::new(TensorKind::Q4_K, 4, 256, q4k_data).unwrap();
    let x64: Vec<f32> = (0..64).map(|index| ((index * 11 % 31) as f32 - 15.0) * 0.04).collect();
    let x256: Vec<f32> = (0..256).map(|index| ((index * 17 % 43) as f32 - 21.0) * 0.03).collect();

    let cases: [(&QuantizedMatrix, &[f32]); 3] = [(&q8, &x64), (&q4, &x64), (&q4k, &x256)];
    for (weight, x) in cases {
        let expected = weight.matvec_int8_reference(x).unwrap();
        let mut backends: Vec<Box<dyn ComputeBackend>> = vec![
            Box::new(CpuBackend),
            Box::new(NeonBackend::new()),
            Box::new(RvvImeBackend::new()),
        ];
        for backend in &mut backends {
            let result = backend.matvec_quantized(weight, x).unwrap();
            assert_eq!(result.len(), expected.len());
            for (index, (left, right)) in result.iter().zip(&expected).enumerate() {
                assert_eq!(
                    left.to_bits(),
                    right.to_bits(),
                    "{} row {index} for {:?}",
                    backend.name(),
                    weight.kind()
                );
            }
            let row = weight.rows() - 1;
            let dot = backend.quantized_dot(weight, row, x).unwrap();
            assert_eq!(dot.to_bits(), expected[row].to_bits(), "{} dot", backend.name());
        }
    }
}

#[test]
fn neon_and_ime_backends_report_their_kernel_and_ime_tile_parity() {
    let neon = NeonBackend::new();
    assert_eq!(neon.name(), "neon");
    #[cfg(target_arch = "aarch64")]
    {
        assert_eq!(neon.kernel(), r9_infer::backend::BackendKernel::NeonSdot);
        assert!(neon.sdot_enabled());
    }
    #[cfg(not(target_arch = "aarch64"))]
    assert_eq!(neon.kernel(), r9_infer::backend::BackendKernel::ScalarFallback);

    let rvv = RvvImeBackend::new();
    assert_eq!(rvv.name(), "rvv-ime");
    #[cfg(all(target_arch = "riscv64", feature = "rvv-ime"))]
    assert_eq!(rvv.kernel(), r9_infer::backend::BackendKernel::RvvImeInt8);
    #[cfg(not(all(target_arch = "riscv64", feature = "rvv-ime")))]
    assert!(!rvv.ime_enabled());
    #[cfg(not(target_arch = "riscv64"))]
    assert_eq!(rvv.kernel(), r9_infer::backend::BackendKernel::RvvScalarReference);

    assert_eq!(ime_vmadot_encoding(2, 3, 4, false), 0xe241_b12b);
    assert_eq!(ime_vmadot_encoding(2, 3, 4, true), 0xc241_b12b);
    assert_eq!(ime_vmadot_encoding(16, 0, 1, false), 0xe210_382b);

    let rows: [[i8; 32]; 4] =
        std::array::from_fn(|row| std::array::from_fn(|index| ((row * 32 + index) % 17) as i8 - 8));
    let x: [i8; 32] = std::array::from_fn(|index| ((index * 5) % 15) as i8 - 7);
    let expected = ime_scalar_reference_i8(&rows, &x);
    let expected_int4 = ime_scalar_reference_int4(&rows, &x);
    assert_eq!(expected, expected_int4);
    for row in 0..4 {
        let reference: i32 =
            rows[row].iter().zip(&x).map(|(w, x)| i32::from(*w) * i32::from(*x)).sum();
        assert_eq!(expected[row], reference);
    }
    let weight_chunks = ime_pack_weight_chunks(&rows);
    let act_chunks = ime_pack_activation_chunks(&x);
    for chunk in 0..4 {
        for row in 0..4 {
            assert_eq!(
                &weight_chunks[chunk][row * 8..row * 8 + 8],
                &rows[row][chunk * 8..chunk * 8 + 8]
            );
            assert_eq!(&act_chunks[chunk][row * 8..row * 8 + 8], &x[chunk * 8..chunk * 8 + 8]);
        }
    }
}

#[test]
fn quantized_gguf_models_load_and_run_through_the_pipeline() {
    for kind in [TensorKind::Q8_0, TensorKind::Q4_0] {
        let config = TinyLlama {
            layers: 2,
            heads: 2,
            kv_heads: 1,
            hidden: 32,
            ffn: 64,
            vocab: 8,
            max_seq: 8,
        };
        let bytes = quantized_llama(config, 0x51ee, kind).build();
        let file = GgufFile::parse(&bytes).unwrap();
        let weights = ModelWeights::from_gguf(&file).unwrap();
        assert_eq!(weights.config.hidden, 32);
        let quantized = weights.quantized.as_ref().expect("quantized sidecar");
        assert_eq!(quantized.layers.len(), 2);
        assert_eq!(quantized.layers[0].attn_q.as_ref().unwrap().kind(), kind);
        assert_eq!(quantized.layers[0].ffn_gate.as_ref().unwrap().cols(), 32);
        assert_eq!(quantized.output.as_ref().unwrap().rows(), 8);
        let model = Arc::new(weights);
        assert!(model.stage_view(StageRange::whole(2)).unwrap().has_quantized());
        let split = model.stage_view(StageRange { start: 0, end: 1, total: 2 }).unwrap();
        assert!(split.has_quantized());
        let mut pipeline = Pipeline::single(model, Box::new(CpuBackend)).unwrap();
        let logits = pipeline.logits_for(&[1, 2]).unwrap();
        assert_eq!(logits.len(), 8);
        assert!(logits.iter().all(|value| value.is_finite()));
    }
}

#[test]
fn q4_k_model_loads_and_matches_the_three_board_cluster() {
    let config =
        TinyLlama { layers: 4, heads: 4, kv_heads: 2, hidden: 256, ffn: 256, vocab: 8, max_seq: 8 };
    let bytes = quantized_llama(config, 0x4b4b, TensorKind::Q4_K).build();
    let file = GgufFile::parse(&bytes).unwrap();
    let weights = Arc::new(ModelWeights::from_gguf(&file).unwrap());
    let quantized = weights.quantized.as_ref().expect("Q4_K sidecar");
    assert_eq!(quantized.layers.len(), 4);
    assert_eq!(quantized.layers[0].attn_q.as_ref().unwrap().kind(), TensorKind::Q4_K);

    let mut single = Pipeline::single(Arc::clone(&weights), Box::new(CpuBackend)).unwrap();
    let boards = ClusterBoard::three_board_cluster();
    let mut cluster = Pipeline::split_cluster(Arc::clone(&weights), &boards).unwrap();
    assert_eq!(cluster.stages().len(), 3);
    assert_eq!(cluster.stages()[0].range(), StageRange { start: 0, end: 2, total: 4 });
    assert_eq!(cluster.stages()[1].range(), StageRange { start: 2, end: 3, total: 4 });
    assert_eq!(cluster.stages()[2].range(), StageRange { start: 3, end: 4, total: 4 });
    let single_logits = single.logits_for(&[3]).unwrap();
    let cluster_logits = cluster.logits_for(&[3]).unwrap();
    assert_eq!(single_logits.len(), 8);
    for (index, (left, right)) in single_logits.iter().zip(&cluster_logits).enumerate() {
        assert_eq!(left.to_bits(), right.to_bits(), "Q4_K logit {index}");
    }
    assert!(single_logits.iter().all(|value| value.is_finite()));
}

#[test]
fn quantized_q8_model_matches_scalar_reference_through_cluster() {
    let config =
        TinyLlama { layers: 4, heads: 2, kv_heads: 1, hidden: 32, ffn: 64, vocab: 8, max_seq: 8 };
    let bytes = quantized_llama(config, 0x9e37, TensorKind::Q8_0).build();
    let file = GgufFile::parse(&bytes).unwrap();
    let weights = Arc::new(ModelWeights::from_gguf(&file).unwrap());
    let mut single = Pipeline::single(Arc::clone(&weights), Box::new(CpuBackend)).unwrap();
    let boards = ClusterBoard::three_board_cluster();
    let mut cluster = Pipeline::split_cluster(Arc::clone(&weights), &boards).unwrap();
    assert_eq!(cluster.stages()[0].range(), StageRange { start: 0, end: 2, total: 4 });
    assert_eq!(cluster.stages()[1].range(), StageRange { start: 2, end: 3, total: 4 });
    assert_eq!(cluster.stages()[2].range(), StageRange { start: 3, end: 4, total: 4 });
    let single_logits = single.logits_for(&[1, 4, 2]).unwrap();
    let cluster_logits = cluster.logits_for(&[1, 4, 2]).unwrap();
    for (index, (left, right)) in single_logits.iter().zip(&cluster_logits).enumerate() {
        assert_eq!(left.to_bits(), right.to_bits(), "Q8_0 logit {index}");
    }
}

#[test]
fn dequantized_f32_model_and_quantized_model_are_close() {
    let config =
        TinyLlama { layers: 2, heads: 2, kv_heads: 1, hidden: 32, ffn: 64, vocab: 8, max_seq: 8 };
    let f32_bytes = llama_builder(config, 0x7777, None).build();
    let q8_bytes = llama_builder(config, 0x7777, Some(TensorKind::Q8_0)).build();
    let f32_weights =
        Arc::new(ModelWeights::from_gguf(&GgufFile::parse(&f32_bytes).unwrap()).unwrap());
    let q8_weights =
        Arc::new(ModelWeights::from_gguf(&GgufFile::parse(&q8_bytes).unwrap()).unwrap());
    assert!(f32_weights.quantized.is_none());
    assert!(q8_weights.quantized.is_some());
    let mut f32_pipeline = Pipeline::single(f32_weights, Box::new(CpuBackend)).unwrap();
    let mut q8_pipeline = Pipeline::single(q8_weights, Box::new(CpuBackend)).unwrap();
    let a = f32_pipeline.logits_for(&[1, 3]).unwrap();
    let b = q8_pipeline.logits_for(&[1, 3]).unwrap();
    assert_close(&a, &b, 0.08);
}
