//! A minimal canonical GGUF writer for the `r9-infer` fixtures.
//!
//! The GPU scenario ingests a two-layer Llama into `venti01` and later
//! rehydrates the exact file bytes on the destination.  Writing the GGUF from
//! the same [`ModelWeights`] the source runs makes the "bit-identical tokens"
//! assertion meaningful: the destination model is reconstructed from the CAS
//! bytes alone.

#![forbid(unsafe_code)]

use r9_infer::model::ModelWeights;

const ALIGNMENT: u64 = 32;
const GGUF_VERSION: u32 = 3;

/// A tiny little-endian GGUF writer.
#[derive(Default)]
pub struct GgufWriter {
    metadata: Vec<(String, MetaValue)>,
    tensors: Vec<TensorSpec>,
}

pub struct TensorSpec {
    pub name: String,
    pub dims: Vec<u64>,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug)]
pub enum MetaValue {
    U32(u32),
    F32(f32),
    String(String),
}

impl GgufWriter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn meta(mut self, key: &str, value: MetaValue) -> Self {
        self.metadata.push((key.to_owned(), value));
        self
    }

    pub fn tensor(mut self, name: &str, dims: &[u64], values: &[f32]) -> Self {
        let mut data = Vec::with_capacity(values.len() * 4);
        for value in values {
            data.extend_from_slice(&value.to_le_bytes());
        }
        self.tensors.push(TensorSpec { name: name.to_owned(), dims: dims.to_vec(), data });
        self
    }

    pub fn build(self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"GGUF");
        out.extend_from_slice(&GGUF_VERSION.to_le_bytes());
        out.extend_from_slice(&(self.tensors.len() as u64).to_le_bytes());
        out.extend_from_slice(&(self.metadata.len() as u64).to_le_bytes());
        for (key, value) in &self.metadata {
            put_string(&mut out, key);
            match value {
                MetaValue::U32(value) => {
                    out.extend_from_slice(&4u32.to_le_bytes());
                    out.extend_from_slice(&value.to_le_bytes());
                }
                MetaValue::F32(value) => {
                    out.extend_from_slice(&6u32.to_le_bytes());
                    out.extend_from_slice(&value.to_le_bytes());
                }
                MetaValue::String(value) => {
                    out.extend_from_slice(&8u32.to_le_bytes());
                    put_string(&mut out, value);
                }
            }
        }

        let mut offsets = Vec::with_capacity(self.tensors.len());
        let mut at = 0u64;
        for tensor in &self.tensors {
            let aligned = align_up(at);
            offsets.push(aligned);
            at = aligned + tensor.data.len() as u64;
        }
        for (tensor, offset) in self.tensors.iter().zip(&offsets) {
            put_string(&mut out, &tensor.name);
            out.extend_from_slice(&(tensor.dims.len() as u32).to_le_bytes());
            for dim in &tensor.dims {
                out.extend_from_slice(&dim.to_le_bytes());
            }
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&offset.to_le_bytes());
        }

        let data_start = align_up(out.len() as u64) as usize;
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

fn align_up(value: u64) -> u64 {
    (value + ALIGNMENT - 1) & !(ALIGNMENT - 1)
}

fn put_string(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(&(text.len() as u64).to_le_bytes());
    out.extend_from_slice(text.as_bytes());
}

/// Serialize a [`ModelWeights`] as a canonical GGUF v3 file.
pub fn model_gguf(model: &ModelWeights) -> Vec<u8> {
    let config = model.config;
    let hidden = config.hidden as u64;
    let output = model.output.len();
    let output_dims = if output == config.vocab * config.hidden {
        vec![hidden, config.vocab as u64]
    } else {
        vec![hidden, (output / config.hidden.max(1)) as u64]
    };
    let mut writer = GgufWriter::new()
        .meta("general.architecture", MetaValue::String("llama".into()))
        .meta("llama.block_count", MetaValue::U32(config.n_layers as u32))
        .meta("llama.attention.head_count", MetaValue::U32(config.n_heads as u32))
        .meta("llama.attention.head_count_kv", MetaValue::U32(config.n_kv_heads as u32))
        .meta("llama.embedding_length", MetaValue::U32(config.hidden as u32))
        .meta("llama.feed_forward_length", MetaValue::U32(config.ffn as u32))
        .meta("llama.context_length", MetaValue::U32(config.max_seq as u32))
        .meta("llama.attention.layer_norm_rms_epsilon", MetaValue::F32(config.norm_eps))
        .meta("llama.rope.freq_base", MetaValue::F32(config.rope_theta))
        .tensor(
            "token_embd.weight",
            &[hidden, config.vocab as u64],
            &model.token_embd,
        )
        .tensor("output_norm.weight", &[hidden], &model.output_norm)
        .tensor("output.weight", &output_dims, &model.output);

    let kv_dim = config.kv_dim() as u64;
    let ffn = config.ffn as u64;
    for (index, layer) in model.layers.iter().enumerate() {
        let prefix = format!("blk.{index}.");
        writer = writer
            .tensor(&format!("{prefix}attn_norm.weight"), &[hidden], &layer.attn_norm)
            .tensor(&format!("{prefix}attn_q.weight"), &[hidden, hidden], &layer.attn_q)
            .tensor(&format!("{prefix}attn_k.weight"), &[hidden, kv_dim], &layer.attn_k)
            .tensor(&format!("{prefix}attn_v.weight"), &[hidden, kv_dim], &layer.attn_v)
            .tensor(&format!("{prefix}attn_output.weight"), &[hidden, hidden], &layer.attn_out)
            .tensor(&format!("{prefix}ffn_norm.weight"), &[hidden], &layer.ffn_norm)
            .tensor(&format!("{prefix}ffn_gate.weight"), &[hidden, ffn], &layer.ffn_gate)
            .tensor(&format!("{prefix}ffn_up.weight"), &[hidden, ffn], &layer.ffn_up)
            .tensor(&format!("{prefix}ffn_down.weight"), &[ffn, hidden], &layer.ffn_down);
    }
    writer.build()
}
