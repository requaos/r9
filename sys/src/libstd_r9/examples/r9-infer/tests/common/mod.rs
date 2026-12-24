//! Shared synthetic GGUF fixtures for the r9-infer host tests.
//!
//! Everything here is generated in memory from a tiny deterministic
//! [`TinyLcg`] seed (the default [`TinyLlama`] is two layers, width eight,
//! vocabulary 32).  These are host-only CPU-oracle fixtures for unit and
//! integration tests such as the `RknnBackend`/`NpuClient` mock tests in
//! `tests/npu.rs`: they are not real model weights and prove nothing about
//! physical NPU or board behavior.  Nothing in this module downloads a model,
//! reads a file, or emits a large artifact; each fixture is a few kilobytes.
//!
//! No test should replace these fixtures with a downloaded GGUF on the host.
//! Full-model validation uses only the canonical board GGUF on the Orange Pi.

#![allow(dead_code)]

use r9_infer::gguf::{MetaArray, MetaValue, TensorKind};

pub struct TensorSpec {
    pub name: String,
    pub dims: Vec<u64>,
    pub kind: TensorKind,
    pub data: Vec<u8>,
}

impl TensorSpec {
    pub fn f32(name: &str, dims: &[u64], values: &[f32]) -> TensorSpec {
        let mut data = Vec::with_capacity(values.len() * 4);
        for value in values {
            data.extend_from_slice(&value.to_le_bytes());
        }
        TensorSpec { name: name.to_owned(), dims: dims.to_vec(), kind: TensorKind::F32, data }
    }

    pub fn raw(name: &str, dims: &[u64], kind: TensorKind, data: Vec<u8>) -> TensorSpec {
        TensorSpec { name: name.to_owned(), dims: dims.to_vec(), kind, data }
    }
}

/// Small in-memory GGUF encoder used to build synthetic host fixtures.
pub struct GgufBuilder {
    pub version: u32,
    pub alignment: u64,
    pub metadata: Vec<(String, MetaValue)>,
    pub tensors: Vec<TensorSpec>,
}

impl Default for GgufBuilder {
    fn default() -> GgufBuilder {
        GgufBuilder { version: 3, alignment: 32, metadata: Vec::new(), tensors: Vec::new() }
    }
}

impl GgufBuilder {
    pub fn meta(mut self, key: &str, value: MetaValue) -> GgufBuilder {
        self.metadata.push((key.to_owned(), value));
        self
    }

    pub fn tensor(mut self, tensor: TensorSpec) -> GgufBuilder {
        self.tensors.push(tensor);
        self
    }

    pub fn build(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"GGUF");
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&(self.tensors.len() as u64).to_le_bytes());
        out.extend_from_slice(&(self.metadata.len() as u64).to_le_bytes());
        for (key, value) in &self.metadata {
            put_string(&mut out, key);
            encode_value(&mut out, value);
        }

        let mut offsets = Vec::with_capacity(self.tensors.len());
        let mut at = 0u64;
        for tensor in &self.tensors {
            let aligned = align_up(at, self.alignment);
            offsets.push(aligned);
            at = aligned + tensor.data.len() as u64;
        }

        for (tensor, offset) in self.tensors.iter().zip(&offsets) {
            put_string(&mut out, &tensor.name);
            out.extend_from_slice(&(tensor.dims.len() as u32).to_le_bytes());
            for dim in &tensor.dims {
                out.extend_from_slice(&dim.to_le_bytes());
            }
            out.extend_from_slice(&tensor.kind.type_id().to_le_bytes());
            out.extend_from_slice(&offset.to_le_bytes());
        }

        let data_start = align_up(out.len() as u64, self.alignment) as usize;
        out.resize(data_start, 0);
        for (tensor, offset) in self.tensors.iter().zip(&offsets) {
            let start = data_start + *offset as usize;
            if out.len() < start {
                out.resize(start, 0);
            }
            out.extend_from_slice(&tensor.data);
        }
        out
    }
}

pub fn align_up(value: u64, alignment: u64) -> u64 {
    (value + alignment - 1) & !(alignment - 1)
}

pub fn put_string(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(&(text.len() as u64).to_le_bytes());
    out.extend_from_slice(text.as_bytes());
}

pub fn encode_value(out: &mut Vec<u8>, value: &MetaValue) {
    match value {
        MetaValue::U8(v) => {
            out.extend_from_slice(&0u32.to_le_bytes());
            out.push(*v);
        }
        MetaValue::I8(v) => {
            out.extend_from_slice(&1u32.to_le_bytes());
            out.push(*v as u8);
        }
        MetaValue::U16(v) => {
            out.extend_from_slice(&2u32.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        MetaValue::I16(v) => {
            out.extend_from_slice(&3u32.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        MetaValue::U32(v) => {
            out.extend_from_slice(&4u32.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        MetaValue::I32(v) => {
            out.extend_from_slice(&5u32.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        MetaValue::F32(v) => {
            out.extend_from_slice(&6u32.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        MetaValue::Bool(v) => {
            out.extend_from_slice(&7u32.to_le_bytes());
            out.push(u8::from(*v));
        }
        MetaValue::String(v) => {
            out.extend_from_slice(&8u32.to_le_bytes());
            put_string(out, v);
        }
        MetaValue::Array(array) => {
            out.extend_from_slice(&9u32.to_le_bytes());
            out.extend_from_slice(&array.elem_type.to_le_bytes());
            out.extend_from_slice(&(array.values.len() as u64).to_le_bytes());
            for item in &array.values {
                encode_array_item(out, item);
            }
        }
        MetaValue::U64(v) => {
            out.extend_from_slice(&10u32.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        MetaValue::I64(v) => {
            out.extend_from_slice(&11u32.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        MetaValue::F64(v) => {
            out.extend_from_slice(&12u32.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
}

fn encode_array_item(out: &mut Vec<u8>, value: &MetaValue) {
    match value {
        MetaValue::U8(v) => out.push(*v),
        MetaValue::I8(v) => out.push(*v as u8),
        MetaValue::U16(v) => out.extend_from_slice(&v.to_le_bytes()),
        MetaValue::I16(v) => out.extend_from_slice(&v.to_le_bytes()),
        MetaValue::U32(v) => out.extend_from_slice(&v.to_le_bytes()),
        MetaValue::I32(v) => out.extend_from_slice(&v.to_le_bytes()),
        MetaValue::F32(v) => out.extend_from_slice(&v.to_le_bytes()),
        MetaValue::Bool(v) => out.push(u8::from(*v)),
        MetaValue::String(v) => put_string(out, v),
        MetaValue::Array(_) => panic!("fixtures do not nest arrays"),
        MetaValue::U64(v) => out.extend_from_slice(&v.to_le_bytes()),
        MetaValue::I64(v) => out.extend_from_slice(&v.to_le_bytes()),
        MetaValue::F64(v) => out.extend_from_slice(&v.to_le_bytes()),
    }
}

pub fn array_of_strings(values: &[&str]) -> MetaValue {
    MetaValue::Array(MetaArray {
        elem_type: 8,
        values: values.iter().map(|value| MetaValue::String((*value).to_owned())).collect(),
    })
}

pub fn array_of_i32(values: &[i32]) -> MetaValue {
    MetaValue::Array(MetaArray {
        elem_type: 5,
        values: values.iter().map(|value| MetaValue::I32(*value)).collect(),
    })
}

pub fn array_of_f32(values: &[f32]) -> MetaValue {
    MetaValue::Array(MetaArray {
        elem_type: 6,
        values: values.iter().map(|value| MetaValue::F32(*value)).collect(),
    })
}

/// An exact binary16 encoding for the values the fixtures use.
pub fn f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32;
    let mantissa = ((bits >> 13) & 0x03ff) as u16;
    if exponent == 0xff {
        return sign | 0x7c00 | mantissa;
    }
    let biased = exponent - 127 + 15;
    if biased <= 0 {
        return sign;
    }
    if biased >= 0x1f {
        return sign | 0x7c00;
    }
    sign | ((biased as u16) << 10) | mantissa
}

pub fn q8_block(scale: f32, values: &[i8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(34);
    out.extend_from_slice(&f16_bits(scale).to_le_bytes());
    for value in values {
        out.push(*value as u8);
    }
    out
}

pub fn q4_block(scale: f32, values: &[i8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(18);
    out.extend_from_slice(&f16_bits(scale).to_le_bytes());
    for index in 0..16 {
        let low = (values[index] + 8) as u8;
        let high = (values[index + 16] + 8) as u8;
        out.push(low | (high << 4));
    }
    out
}

/// Build one Q4_K super-block from explicit 6-bit scales/mins and 256
/// nibble values in element order.
pub fn q4_k_block(
    d: f32,
    dmin: f32,
    scales: &[u8; 8],
    mins: &[u8; 8],
    values: &[u8; 256],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(144);
    out.extend_from_slice(&f16_bits(d).to_le_bytes());
    out.extend_from_slice(&f16_bits(dmin).to_le_bytes());
    let mut packed_scales = [0u8; 12];
    for index in 0..4 {
        packed_scales[index] = scales[index] & 0x3f;
        packed_scales[4 + index] = mins[index] & 0x3f;
        packed_scales[index] |= ((scales[4 + index] >> 4) & 0x03) << 6;
        packed_scales[4 + index] |= ((mins[4 + index] >> 4) & 0x03) << 6;
        packed_scales[8 + index] = (scales[4 + index] & 0x0f) | ((mins[4 + index] & 0x0f) << 4);
    }
    out.extend_from_slice(&packed_scales);
    for group in 0..4 {
        for index in 0..32 {
            let low = values[group * 64 + index] & 0x0f;
            let high = values[group * 64 + 32 + index] & 0x0f;
            out.push(low | (high << 4));
        }
    }
    out
}

pub fn quantize_q8_0(values: &[f32]) -> Vec<u8> {
    assert!(values.len().is_multiple_of(32));
    let mut out = Vec::with_capacity(values.len() / 32 * 34);
    for chunk in values.chunks_exact(32) {
        let max = chunk.iter().fold(0.0f32, |acc, value| acc.max(value.abs()));
        let raw_scale = if max == 0.0 { 0.0 } else { max / 127.0 };
        let bits = f16_bits(raw_scale);
        out.extend_from_slice(&bits.to_le_bytes());
        let scale = r9_infer::gguf::f16_to_f32(bits);
        for value in chunk {
            let quant =
                if scale == 0.0 { 0i8 } else { (value / scale).round().clamp(-127.0, 127.0) as i8 };
            out.push(quant as u8);
        }
    }
    out
}

pub fn quantize_q4_0(values: &[f32]) -> Vec<u8> {
    assert!(values.len().is_multiple_of(32));
    let mut out = Vec::with_capacity(values.len() / 32 * 18);
    for chunk in values.chunks_exact(32) {
        let max = chunk.iter().fold(0.0f32, |acc, value| acc.max(value.abs()));
        let raw_scale = if max == 0.0 { 0.0 } else { max / 7.0 };
        let bits = f16_bits(raw_scale);
        out.extend_from_slice(&bits.to_le_bytes());
        let scale = r9_infer::gguf::f16_to_f32(bits);
        let mut quants = [0i8; 32];
        for (index, value) in chunk.iter().enumerate() {
            quants[index] =
                if scale == 0.0 { 0 } else { (value / scale).round().clamp(-8.0, 7.0) as i8 };
        }
        for index in 0..16 {
            let low = (quants[index] + 8) as u8;
            let high = (quants[index + 16] + 8) as u8;
            out.push(low | (high << 4));
        }
    }
    out
}

/// Synthetic tiny Llama GGUF whose 2-D weights use `kind` (for example Q8_0
/// or Q4_K).  Host-only CPU-oracle fixture for the NPU mock integration
/// tests; generated entirely in memory with no model downloads.
pub fn quantized_llama(config: TinyLlama, seed: u64, kind: TensorKind) -> GgufBuilder {
    llama_builder(config, seed, Some(kind))
}

/// Synthetic tiny Llama GGUF from `config` and `seed`, stored as `kind` when
/// given or F32 otherwise.  Host-only CPU-oracle fixture shared with the NPU
/// mock tests; it is deterministic, tiny, and performs no file or network I/O.
pub fn llama_builder(config: TinyLlama, seed: u64, kind: Option<TensorKind>) -> GgufBuilder {
    let mut builder = GgufBuilder::default()
        .meta("general.architecture", MetaValue::String("llama".into()))
        .meta("llama.block_count", MetaValue::U32(config.layers as u32))
        .meta("llama.attention.head_count", MetaValue::U32(config.heads as u32))
        .meta("llama.attention.head_count_kv", MetaValue::U32(config.kv_heads as u32))
        .meta("llama.embedding_length", MetaValue::U32(config.hidden as u32))
        .meta("llama.feed_forward_length", MetaValue::U32(config.ffn as u32))
        .meta("llama.context_length", MetaValue::U32(config.max_seq as u32))
        .meta("llama.attention.layer_norm_rms_epsilon", MetaValue::F32(1e-5))
        .meta("llama.rope.freq_base", MetaValue::F32(10_000.0));
    let mut rng = TinyLcg(seed);
    let hidden = config.hidden;
    let kv = config.kv_heads * (hidden / config.heads);
    let quantize = |kind: TensorKind, values: &[f32]| -> Vec<u8> {
        match kind {
            TensorKind::Q8_0 => quantize_q8_0(values),
            TensorKind::Q4_0 => quantize_q4_0(values),
            TensorKind::Q4_K => {
                assert!(values.len().is_multiple_of(256));
                let mut out = Vec::new();
                for (block_index, block) in values.chunks_exact(256).enumerate() {
                    let mut nibbles = [0u8; 256];
                    for (index, value) in block.iter().enumerate() {
                        nibbles[index] = ((value * 60.0 + 128.0).round().clamp(0.0, 15.0)) as u8;
                    }
                    let scales =
                        std::array::from_fn(|index| 1u8 + ((block_index + index) % 7) as u8);
                    let mins =
                        std::array::from_fn(|index| 10u8 + ((block_index + index) % 5) as u8);
                    out.extend_from_slice(&q4_k_block(0.02, 0.01, &scales, &mins, &nibbles));
                }
                out
            }
            TensorKind::F32 | TensorKind::F16 => panic!("fixture needs a quantized kind"),
        }
    };
    let tensor = |name: &str, dims: &[u64], values: Vec<f32>| -> TensorSpec {
        match kind {
            Some(quantized) => TensorSpec::raw(name, dims, quantized, quantize(quantized, &values)),
            None => TensorSpec::f32(name, dims, &values),
        }
    };
    builder = builder.tensor(tensor(
        "token_embd.weight",
        &[hidden as u64, config.vocab as u64],
        rng.fill(hidden * config.vocab, 0.05),
    ));
    builder =
        builder.tensor(TensorSpec::f32("output_norm.weight", &[hidden as u64], &vec![1.0; hidden]));
    builder = builder.tensor(tensor(
        "output.weight",
        &[hidden as u64, config.vocab as u64],
        rng.fill(config.vocab * hidden, 0.05),
    ));
    for layer in 0..config.layers {
        let prefix = format!("blk.{layer}.");
        builder = builder.tensor(TensorSpec::f32(
            &format!("{prefix}attn_norm.weight"),
            &[hidden as u64],
            &vec![1.0; hidden],
        ));
        builder = builder.tensor(tensor(
            &format!("{prefix}attn_q.weight"),
            &[hidden as u64, hidden as u64],
            rng.fill(hidden * hidden, 0.05),
        ));
        builder = builder.tensor(tensor(
            &format!("{prefix}attn_k.weight"),
            &[hidden as u64, kv as u64],
            rng.fill(kv * hidden, 0.05),
        ));
        builder = builder.tensor(tensor(
            &format!("{prefix}attn_v.weight"),
            &[hidden as u64, kv as u64],
            rng.fill(kv * hidden, 0.05),
        ));
        builder = builder.tensor(tensor(
            &format!("{prefix}attn_output.weight"),
            &[hidden as u64, hidden as u64],
            rng.fill(hidden * hidden, 0.05),
        ));
        builder = builder.tensor(TensorSpec::f32(
            &format!("{prefix}ffn_norm.weight"),
            &[hidden as u64],
            &vec![1.0; hidden],
        ));
        builder = builder.tensor(tensor(
            &format!("{prefix}ffn_gate.weight"),
            &[hidden as u64, config.ffn as u64],
            rng.fill(config.ffn * hidden, 0.05),
        ));
        builder = builder.tensor(tensor(
            &format!("{prefix}ffn_up.weight"),
            &[hidden as u64, config.ffn as u64],
            rng.fill(config.ffn * hidden, 0.05),
        ));
        builder = builder.tensor(tensor(
            &format!("{prefix}ffn_down.weight"),
            &[config.ffn as u64, hidden as u64],
            rng.fill(hidden * config.ffn, 0.05),
        ));
    }
    builder
}

/// A syntactically whole synthetic tiny Llama GGUF: two layers, width eight.
/// Host-only CPU-oracle fixture generated in memory; no model download.
pub fn simple_llama() -> GgufBuilder {
    let config = TinyLlama::default();
    let mut builder = GgufBuilder::default()
        .meta("general.architecture", MetaValue::String("llama".into()))
        .meta("llama.block_count", MetaValue::U32(config.layers as u32))
        .meta("llama.attention.head_count", MetaValue::U32(config.heads as u32))
        .meta("llama.attention.head_count_kv", MetaValue::U32(config.kv_heads as u32))
        .meta("llama.embedding_length", MetaValue::U32(config.hidden as u32))
        .meta("llama.feed_forward_length", MetaValue::U32(config.ffn as u32))
        .meta("llama.context_length", MetaValue::U32(config.max_seq as u32))
        .meta("llama.attention.layer_norm_rms_epsilon", MetaValue::F32(1e-5))
        .meta("llama.rope.freq_base", MetaValue::F32(10_000.0));
    let mut rng = TinyLcg(7);
    builder = builder.tensor(TensorSpec::f32(
        "token_embd.weight",
        &[config.hidden as u64, config.vocab as u64],
        &rng.fill(config.hidden * config.vocab, 0.05),
    ));
    builder = builder.tensor(TensorSpec::f32(
        "output_norm.weight",
        &[config.hidden as u64],
        &vec![1.0; config.hidden],
    ));
    builder = builder.tensor(TensorSpec::f32(
        "output.weight",
        &[config.hidden as u64, config.vocab as u64],
        &rng.fill(config.vocab * config.hidden, 0.05),
    ));
    let hidden = config.hidden;
    let kv = config.kv_heads * (hidden / config.heads);
    for layer in 0..config.layers {
        let prefix = format!("blk.{layer}.");
        builder = builder.tensor(TensorSpec::f32(
            &format!("{prefix}attn_norm.weight"),
            &[hidden as u64],
            &vec![1.0; hidden],
        ));
        builder = builder.tensor(TensorSpec::f32(
            &format!("{prefix}attn_q.weight"),
            &[hidden as u64, hidden as u64],
            &rng.fill(hidden * hidden, 0.05),
        ));
        builder = builder.tensor(TensorSpec::f32(
            &format!("{prefix}attn_k.weight"),
            &[hidden as u64, kv as u64],
            &rng.fill(kv * hidden, 0.05),
        ));
        builder = builder.tensor(TensorSpec::f32(
            &format!("{prefix}attn_v.weight"),
            &[hidden as u64, kv as u64],
            &rng.fill(kv * hidden, 0.05),
        ));
        builder = builder.tensor(TensorSpec::f32(
            &format!("{prefix}attn_output.weight"),
            &[hidden as u64, hidden as u64],
            &rng.fill(hidden * hidden, 0.05),
        ));
        builder = builder.tensor(TensorSpec::f32(
            &format!("{prefix}ffn_norm.weight"),
            &[hidden as u64],
            &vec![1.0; hidden],
        ));
        builder = builder.tensor(TensorSpec::f32(
            &format!("{prefix}ffn_gate.weight"),
            &[hidden as u64, config.ffn as u64],
            &rng.fill(config.ffn * hidden, 0.05),
        ));
        builder = builder.tensor(TensorSpec::f32(
            &format!("{prefix}ffn_up.weight"),
            &[hidden as u64, config.ffn as u64],
            &rng.fill(config.ffn * hidden, 0.05),
        ));
        builder = builder.tensor(TensorSpec::f32(
            &format!("{prefix}ffn_down.weight"),
            &[config.ffn as u64, hidden as u64],
            &rng.fill(hidden * config.ffn, 0.05),
        ));
    }
    builder
}

/// Dimensions of the host-only synthetic tiny Llama fixture.  Default: two
/// layers, two query heads, one KV head, width eight, FFN width 16,
/// vocabulary 32, and a 16-token context.
#[derive(Clone, Copy)]
pub struct TinyLlama {
    pub layers: usize,
    pub heads: usize,
    pub kv_heads: usize,
    pub hidden: usize,
    pub ffn: usize,
    pub vocab: usize,
    pub max_seq: usize,
}

impl Default for TinyLlama {
    fn default() -> TinyLlama {
        TinyLlama { layers: 2, heads: 2, kv_heads: 1, hidden: 8, ffn: 16, vocab: 32, max_seq: 16 }
    }
}

pub struct TinyLcg(pub u64);

impl TinyLcg {
    pub fn next(&mut self) -> u32 {
        self.0 =
            self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as u32
    }

    pub fn fill(&mut self, len: usize, scale: f32) -> Vec<f32> {
        (0..len).map(|_| (self.next() as f32 / u32::MAX as f32 * 2.0 - 1.0) * scale).collect()
    }
}
