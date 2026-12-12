//! GGUF fixtures shared by the host tests.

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

/// A syntactically whole tiny Llama GGUF: two layers, width eight.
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
