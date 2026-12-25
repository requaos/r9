//! The Llama transformer core: RMSNorm, RoPE, grouped-query attention with
//! a KV cache, SwiGLU, and greedy or top-p sampling.
//!
//! Every arithmetic operation goes through [`ComputeBackend`].  The
//! [`CpuBackend`] is the exact `f32` reference; [`VenusBackend`] stages the
//! same dispatch into an `r9_venus::VenusCmdBuf` and `GpuBlob` over a
//! [`GpuTransport`] before asking its executor for the result.

use std::fmt;
use std::sync::Arc;

use r9_venus::{BlobUsage, GpuBlob, GpuContext, GpuTransport, VenusCmdBuf, VenusError};

pub use crate::backend::{
    BackendKernel, NativeBackend, NeonBackend, RvvImeBackend, native_backend,
};
use crate::gguf::{
    GgufError, GgufFile, QuantizedActivation, QuantizedMatrix, matvec_quantized_scalar,
};
use crate::npu::NpuError;
use crate::pipeline::StageRange;
pub use crate::rknn::{RknnBackend, RknnFallback, RknnStats};

/// Every refusal the inference engine reports.
#[derive(Clone, Debug, PartialEq)]
pub enum InferError {
    /// The GGUF reader refused the file.
    Gguf(GgufError),
    /// A model's hyperparameters or tensors are inconsistent.
    Config(String),
    /// A backend refused an operation.
    Backend(String),
    /// The Venus transport refused a dispatch.
    Venus(VenusError),
    /// The compute-only NPU transport refused an operation.
    Npu(NpuError),
    /// A pipeline stage or activation frame is inconsistent.
    Pipeline(String),
    /// The token stream ended in a place the engine cannot continue from.
    Sequence(String),
    /// An underlying stream failed.
    Io(String),
}

impl fmt::Display for InferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InferError::Gguf(error) => write!(f, "infer: {error}"),
            InferError::Config(why) => write!(f, "infer: config: {why}"),
            InferError::Backend(why) => write!(f, "infer: backend: {why}"),
            InferError::Venus(error) => write!(f, "infer: venus: {error}"),
            InferError::Npu(error) => write!(f, "infer: {error}"),
            InferError::Pipeline(why) => write!(f, "infer: pipeline: {why}"),
            InferError::Sequence(why) => write!(f, "infer: sequence: {why}"),
            InferError::Io(why) => write!(f, "infer: io: {why}"),
        }
    }
}

impl std::error::Error for InferError {}

impl From<GgufError> for InferError {
    fn from(error: GgufError) -> InferError {
        InferError::Gguf(error)
    }
}

impl From<VenusError> for InferError {
    fn from(error: VenusError) -> InferError {
        InferError::Venus(error)
    }
}

impl From<NpuError> for InferError {
    fn from(error: NpuError) -> InferError {
        InferError::Npu(error)
    }
}

impl From<std::io::Error> for InferError {
    fn from(error: std::io::Error) -> InferError {
        InferError::Io(error.to_string())
    }
}

/// The Llama hyperparameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LlamaConfig {
    /// Transformer layers.
    pub n_layers: usize,
    /// Query heads.
    pub n_heads: usize,
    /// Key and value heads (grouped-query attention).
    pub n_kv_heads: usize,
    /// The model width.
    pub hidden: usize,
    /// The SwiGLU inner width.
    pub ffn: usize,
    /// The vocabulary size.
    pub vocab: usize,
    /// The attention window the KV cache holds.
    pub max_seq: usize,
    /// RMSNorm's epsilon.
    pub norm_eps: f32,
    /// RoPE's frequency base.
    pub rope_theta: f32,
}

impl LlamaConfig {
    /// The per-head width.
    pub fn head_dim(&self) -> usize {
        self.hidden / self.n_heads.max(1)
    }

    /// The key and value width.
    pub fn kv_dim(&self) -> usize {
        self.n_kv_heads * self.head_dim()
    }

    /// Refuse a configuration the forward pass cannot run.
    pub fn validate(&self) -> Result<(), InferError> {
        if self.n_layers == 0 || self.n_heads == 0 || self.n_kv_heads == 0 {
            return Err(InferError::Config("layer and head counts must be positive".into()));
        }
        if self.hidden == 0 || self.ffn == 0 || self.vocab == 0 || self.max_seq == 0 {
            return Err(InferError::Config("widths and vocabulary must be positive".into()));
        }
        if !self.hidden.is_multiple_of(self.n_heads) {
            return Err(InferError::Config(
                "hidden width is not a multiple of the head count".into(),
            ));
        }
        if !self.n_heads.is_multiple_of(self.n_kv_heads) {
            return Err(InferError::Config("query heads do not group evenly over KV heads".into()));
        }
        if !self.head_dim().is_multiple_of(2) {
            return Err(InferError::Config("head width must be even for RoPE".into()));
        }
        if !(self.norm_eps.is_finite() && self.norm_eps > 0.0) {
            return Err(InferError::Config("RMSNorm epsilon must be positive".into()));
        }
        if !(self.rope_theta.is_finite() && self.rope_theta > 1.0) {
            return Err(InferError::Config("RoPE base must be greater than one".into()));
        }
        Ok(())
    }
}

/// One transformer layer's weights, row-major.
pub struct LayerWeights {
    /// The attention RMSNorm gain.
    pub attn_norm: Vec<f32>,
    /// The query projection, `hidden x hidden`.
    pub attn_q: Vec<f32>,
    /// The key projection, `kv_dim x hidden`.
    pub attn_k: Vec<f32>,
    /// The value projection, `kv_dim x hidden`.
    pub attn_v: Vec<f32>,
    /// The output projection, `hidden x hidden`.
    pub attn_out: Vec<f32>,
    /// The FFN RMSNorm gain.
    pub ffn_norm: Vec<f32>,
    /// The SwiGLU gate, `ffn x hidden`.
    pub ffn_gate: Vec<f32>,
    /// The SwiGLU up projection, `ffn x hidden`.
    pub ffn_up: Vec<f32>,
    /// The SwiGLU down projection, `hidden x ffn`.
    pub ffn_down: Vec<f32>,
}

/// One layer's block-quantized projections.  Norms stay `f32`.
pub struct QuantizedLayerWeights {
    /// The query projection, when stored as a quantized block format.
    pub attn_q: Option<QuantizedMatrix>,
    /// The key projection, when stored as a quantized block format.
    pub attn_k: Option<QuantizedMatrix>,
    /// The value projection, when stored as a quantized block format.
    pub attn_v: Option<QuantizedMatrix>,
    /// The output projection, when stored as a quantized block format.
    pub attn_out: Option<QuantizedMatrix>,
    /// The SwiGLU gate, when stored as a quantized block format.
    pub ffn_gate: Option<QuantizedMatrix>,
    /// The SwiGLU up projection, when stored as a quantized block format.
    pub ffn_up: Option<QuantizedMatrix>,
    /// The SwiGLU down projection, when stored as a quantized block format.
    pub ffn_down: Option<QuantizedMatrix>,
}

/// A model's block-quantized tensors, keeping the stored bytes the SIMD
/// backends consume instead of only their `f32` dequantization.
pub struct QuantizedWeights {
    /// The token embedding table, when stored quantized.
    pub token_embd: Option<QuantizedMatrix>,
    /// The layers' quantized projections.
    pub layers: Vec<QuantizedLayerWeights>,
    /// The LM head, when stored quantized.
    pub output: Option<QuantizedMatrix>,
}

/// A whole model's weights.
pub struct ModelWeights {
    /// The hyperparameters.
    pub config: LlamaConfig,
    /// The token embedding table, `hidden x vocab`.
    pub token_embd: Vec<f32>,
    /// The layers.
    pub layers: Vec<LayerWeights>,
    /// The final RMSNorm gain.
    pub output_norm: Vec<f32>,
    /// The LM head, `vocab x hidden`.
    pub output: Vec<f32>,
    /// The stored quantized projections, when the GGUF carries any.
    pub quantized: Option<QuantizedWeights>,
}

impl ModelWeights {
    /// Load every tensor from a GGUF file.
    pub fn from_gguf(file: &GgufFile) -> Result<ModelWeights, InferError> {
        let architecture = match file.get("general.architecture") {
            Some(value) => value
                .as_str()
                .ok_or_else(|| InferError::Config("general.architecture is not a string".into()))?,
            None => "llama",
        };
        let key = |suffix: &str| format!("{architecture}.{suffix}");
        let n_layers = metadata_usize(file, &key("block_count"), 0)?;
        let n_heads = metadata_usize(file, &key("attention.head_count"), 0)?;
        let n_kv_heads = metadata_usize(file, &key("attention.head_count_kv"), n_heads)?;
        let hidden = metadata_usize(file, &key("embedding_length"), 0)?;
        let ffn = metadata_usize(file, &key("feed_forward_length"), 0)?;
        let max_seq = metadata_usize(file, &key("context_length"), 2048)?;
        let norm_eps = metadata_f32(file, &key("attention.layer_norm_rms_epsilon"), 1e-5)?;
        let rope_theta = metadata_f32(file, &key("rope.freq_base"), 10_000.0)?;
        if n_layers == 0 || n_heads == 0 || hidden == 0 || ffn == 0 {
            return Err(InferError::Config("GGUF metadata lacks the Llama shape".into()));
        }
        let required_tensors = n_layers
            .checked_mul(9)
            .and_then(|count| count.checked_add(2))
            .ok_or_else(|| InferError::Config("block_count is too large".into()))?;
        if required_tensors > file.tensors().len() {
            return Err(InferError::Config(format!(
                "block_count {n_layers} needs at least {required_tensors} tensors, file has {}",
                file.tensors().len()
            )));
        }

        let token_info = file
            .tensor("token_embd.weight")
            .ok_or(InferError::Config("token_embd.weight is missing".into()))?;
        if token_info.dims.len() != 2
            || token_info.dims[0] != hidden as u64
            || token_info.dims[1] == 0
        {
            return Err(InferError::Config("token_embd.weight has the wrong shape".into()));
        }
        let vocab = usize::try_from(token_info.dims[1])
            .map_err(|_| InferError::Config("vocab too large".into()))?;
        let config = LlamaConfig {
            n_layers,
            n_heads,
            n_kv_heads,
            hidden,
            ffn,
            vocab,
            max_seq,
            norm_eps,
            rope_theta,
        };
        config.validate()?;
        let kv_dim = config.kv_dim();
        let hidden64 = hidden as u64;
        let vocab64 = vocab as u64;
        let kv64 = kv_dim as u64;
        let ffn64 = ffn as u64;

        let token_embd = load(file, "token_embd.weight", &[hidden64, vocab64])?;
        let quantized_token_embd = load_quantized(file, "token_embd.weight", vocab, hidden)?;
        let mut layers = Vec::with_capacity(n_layers);
        let mut quantized_layers = Vec::with_capacity(n_layers);
        let mut any_quantized = quantized_token_embd.is_some();
        for layer in 0..n_layers {
            let prefix = format!("blk.{layer}.");
            let attn_q_name = format!("{prefix}attn_q.weight");
            let attn_k_name = format!("{prefix}attn_k.weight");
            let attn_v_name = format!("{prefix}attn_v.weight");
            let attn_out_name = format!("{prefix}attn_output.weight");
            let ffn_gate_name = format!("{prefix}ffn_gate.weight");
            let ffn_up_name = format!("{prefix}ffn_up.weight");
            let ffn_down_name = format!("{prefix}ffn_down.weight");
            let attn_q = load(file, &attn_q_name, &[hidden64, hidden64])?;
            let attn_k = load(file, &attn_k_name, &[hidden64, kv64])?;
            let attn_v = load(file, &attn_v_name, &[hidden64, kv64])?;
            let attn_out = load(file, &attn_out_name, &[hidden64, hidden64])?;
            let ffn_gate = load(file, &ffn_gate_name, &[hidden64, ffn64])?;
            let ffn_up = load(file, &ffn_up_name, &[hidden64, ffn64])?;
            let ffn_down = load(file, &ffn_down_name, &[ffn64, hidden64])?;
            let q = QuantizedLayerWeights {
                attn_q: load_quantized(file, &attn_q_name, hidden, hidden)?,
                attn_k: load_quantized(file, &attn_k_name, kv_dim, hidden)?,
                attn_v: load_quantized(file, &attn_v_name, kv_dim, hidden)?,
                attn_out: load_quantized(file, &attn_out_name, hidden, hidden)?,
                ffn_gate: load_quantized(file, &ffn_gate_name, ffn, hidden)?,
                ffn_up: load_quantized(file, &ffn_up_name, ffn, hidden)?,
                ffn_down: load_quantized(file, &ffn_down_name, hidden, ffn)?,
            };
            any_quantized |= q.attn_q.is_some()
                || q.attn_k.is_some()
                || q.attn_v.is_some()
                || q.attn_out.is_some()
                || q.ffn_gate.is_some()
                || q.ffn_up.is_some()
                || q.ffn_down.is_some();
            layers.push(LayerWeights {
                attn_norm: load(file, &format!("{prefix}attn_norm.weight"), &[hidden64])?,
                attn_q,
                attn_k,
                attn_v,
                attn_out,
                ffn_norm: load(file, &format!("{prefix}ffn_norm.weight"), &[hidden64])?,
                ffn_gate,
                ffn_up,
                ffn_down,
            });
            quantized_layers.push(q);
        }
        let output_norm = load(file, "output_norm.weight", &[hidden64])?;
        let output = match file.tensor("output.weight") {
            Some(_) => load(file, "output.weight", &[hidden64, vocab64])?,
            None => token_embd.clone(),
        };
        let quantized_output = match file.tensor("output.weight") {
            Some(_) => load_quantized(file, "output.weight", vocab, hidden)?,
            None => quantized_token_embd.clone(),
        };
        any_quantized |= quantized_output.is_some();
        let quantized = any_quantized.then_some(QuantizedWeights {
            token_embd: quantized_token_embd,
            layers: quantized_layers,
            output: quantized_output,
        });
        Ok(ModelWeights { config, token_embd, layers, output_norm, output, quantized })
    }

    /// A deterministic small model for host tests and the demo CLI.
    pub fn synthetic(config: LlamaConfig, seed: u64) -> Result<ModelWeights, InferError> {
        config.validate()?;
        let mut rng = Lcg(seed);
        let hidden = config.hidden;
        let kv_dim = config.kv_dim();
        let ffn = config.ffn;
        let mut layers = Vec::with_capacity(config.n_layers);
        for _ in 0..config.n_layers {
            layers.push(LayerWeights {
                attn_norm: rng.ones(hidden),
                attn_q: rng.fill(hidden * hidden, 0.05),
                attn_k: rng.fill(kv_dim * hidden, 0.05),
                attn_v: rng.fill(kv_dim * hidden, 0.05),
                attn_out: rng.fill(hidden * hidden, 0.05),
                ffn_norm: rng.ones(hidden),
                ffn_gate: rng.fill(ffn * hidden, 0.05),
                ffn_up: rng.fill(ffn * hidden, 0.05),
                ffn_down: rng.fill(hidden * ffn, 0.05),
            });
        }
        Ok(ModelWeights {
            token_embd: rng.fill(hidden * config.vocab, 0.05),
            output: rng.fill(config.vocab * hidden, 0.05),
            output_norm: rng.ones(hidden),
            layers,
            config,
            quantized: None,
        })
    }

    /// A view of just the tensors one pipeline stage owns.
    pub fn stage_view(&self, range: StageRange) -> Result<StageWeights<'_>, InferError> {
        range.validate(self.config.n_layers)?;
        Ok(StageWeights {
            config: self.config,
            range,
            token_embd: if range.is_first() { Some(&self.token_embd) } else { None },
            layers: &self.layers[range.start..range.end],
            output_norm: if range.is_last() { Some(&self.output_norm) } else { None },
            output: if range.is_last() { Some(&self.output) } else { None },
            quantized_token_embd: self
                .quantized
                .as_ref()
                .and_then(|q| if range.is_first() { q.token_embd.as_ref() } else { None }),
            quantized_layers: self.quantized.as_ref().map(|q| &q.layers[range.start..range.end]),
            quantized_output: self
                .quantized
                .as_ref()
                .and_then(|q| if range.is_last() { q.output.as_ref() } else { None }),
        })
    }
}

fn metadata_usize(file: &GgufFile, key: &str, default: usize) -> Result<usize, InferError> {
    match file.get(key) {
        Some(value) => value
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .ok_or(InferError::Config(format!("{key} is not a non-negative integer"))),
        None if default > 0 => Ok(default),
        None => Err(InferError::Config(format!("{key} is missing"))),
    }
}

fn metadata_f32(file: &GgufFile, key: &str, default: f32) -> Result<f32, InferError> {
    match file.get(key) {
        Some(value) => value
            .as_f64()
            .map(|value| value as f32)
            .ok_or_else(|| InferError::Config(format!("{key} is not a number"))),
        None => Ok(default),
    }
}

fn load(file: &GgufFile, name: &str, expected_dims: &[u64]) -> Result<Vec<f32>, InferError> {
    let tensor =
        file.tensor(name).ok_or_else(|| InferError::Config(format!("{name} is missing")))?;
    if tensor.dims != expected_dims {
        return Err(InferError::Config(format!(
            "{name} has shape {:?} where {expected_dims:?} is expected",
            tensor.dims
        )));
    }
    Ok(file.tensor_f32(tensor)?)
}

fn load_quantized(
    file: &GgufFile,
    name: &str,
    rows: usize,
    cols: usize,
) -> Result<Option<QuantizedMatrix>, InferError> {
    let Some(tensor) = file.tensor(name) else {
        return Ok(None);
    };
    if !tensor.kind.is_quantized() {
        return Ok(None);
    }
    if tensor.dims.len() != 2 || tensor.dims[0] != cols as u64 || tensor.dims[1] != rows as u64 {
        return Err(InferError::Config(format!(
            "{name} does not have the expected {rows}x{cols} quantized shape"
        )));
    }
    Ok(Some(QuantizedMatrix::from_tensor(file, tensor)?))
}

/// One stage's borrow of the tensors its layers own.
pub struct StageWeights<'a> {
    /// The whole model's hyperparameters.
    pub config: LlamaConfig,
    /// The layers this stage runs.
    pub range: StageRange,
    token_embd: Option<&'a [f32]>,
    layers: &'a [LayerWeights],
    output_norm: Option<&'a [f32]>,
    output: Option<&'a [f32]>,
    quantized_token_embd: Option<&'a QuantizedMatrix>,
    quantized_layers: Option<&'a [QuantizedLayerWeights]>,
    quantized_output: Option<&'a QuantizedMatrix>,
}

impl StageWeights<'_> {
    pub(crate) fn layer_slices(&self) -> &[LayerWeights] {
        self.layers
    }

    pub(crate) fn quantized_layer_slices(&self) -> Option<&[QuantizedLayerWeights]> {
        self.quantized_layers
    }

    pub(crate) fn output_norm_slice(&self) -> Option<&[f32]> {
        self.output_norm
    }

    pub(crate) fn output_slice(&self) -> Option<&[f32]> {
        self.output
    }

    pub(crate) fn quantized_output_matrix(&self) -> Option<&QuantizedMatrix> {
        self.quantized_output
    }

    /// Whether this stage holds any quantized projection.
    pub fn has_quantized(&self) -> bool {
        self.quantized_token_embd.is_some()
            || self.quantized_output.is_some()
            || self.quantized_layers.is_some_and(|layers| {
                layers.iter().any(|layer| {
                    layer.attn_q.is_some()
                        || layer.attn_k.is_some()
                        || layer.attn_v.is_some()
                        || layer.attn_out.is_some()
                        || layer.ffn_gate.is_some()
                        || layer.ffn_up.is_some()
                        || layer.ffn_down.is_some()
                })
            })
    }
}

fn projection(
    backend: &mut dyn ComputeBackend,
    dense: &[f32],
    quantized: Option<&QuantizedMatrix>,
    rows: usize,
    cols: usize,
    x: &[f32],
) -> Result<Vec<f32>, InferError> {
    match quantized {
        Some(weight) => backend.matvec_quantized(weight, x),
        None => backend.matvec(dense, rows, cols, x),
    }
}

impl StageWeights<'_> {
    /// Run this stage on a freshly embedded token.
    pub fn forward(
        &self,
        kv: &mut KvCache,
        backend: &mut dyn ComputeBackend,
        token: u32,
        pos: usize,
    ) -> Result<StageOutput, InferError> {
        let token_embd = self
            .token_embd
            .ok_or_else(|| InferError::Pipeline("stage does not hold the embedding".into()))?;
        let vocab = self.config.vocab;
        let hidden = self.config.hidden;
        let token = token as usize;
        if token >= vocab {
            return Err(InferError::Sequence(format!("token {token} is outside the vocabulary")));
        }
        let row = &token_embd[token * hidden..(token + 1) * hidden];
        self.run(kv, backend, row.to_vec(), pos)
    }

    /// Run this stage on a hidden state received from the previous stage.
    pub fn forward_hidden(
        &self,
        kv: &mut KvCache,
        backend: &mut dyn ComputeBackend,
        hidden_state: Vec<f32>,
        pos: usize,
    ) -> Result<StageOutput, InferError> {
        if self.range.is_first() {
            return Err(InferError::Pipeline("the first stage takes a token, not a frame".into()));
        }
        if hidden_state.len() != self.config.hidden {
            return Err(InferError::Pipeline(format!(
                "hidden state is {} wide where {} is expected",
                hidden_state.len(),
                self.config.hidden
            )));
        }
        self.run(kv, backend, hidden_state, pos)
    }

    fn run(
        &self,
        kv: &mut KvCache,
        backend: &mut dyn ComputeBackend,
        mut hidden: Vec<f32>,
        pos: usize,
    ) -> Result<StageOutput, InferError> {
        let config = self.config;
        if pos >= config.max_seq {
            return Err(InferError::Sequence("the KV cache window is full".into()));
        }
        if kv.len() != pos {
            return Err(InferError::Pipeline(format!(
                "KV cache holds {} positions where {pos} are expected",
                kv.len()
            )));
        }
        kv.advance(pos)?;
        let hd = config.head_dim();
        let kv_dim = config.kv_dim();
        let group = config.n_heads / config.n_kv_heads;
        let scale = 1.0f32 / (hd as f32).sqrt();

        for (local, layer) in self.layers.iter().enumerate() {
            let qlayer = self.quantized_layers.and_then(|layers| layers.get(local));
            let normed = backend.rms_norm(&hidden, &layer.attn_norm, config.norm_eps)?;
            let mut q = projection(
                backend,
                &layer.attn_q,
                qlayer.and_then(|layer| layer.attn_q.as_ref()),
                config.hidden,
                config.hidden,
                &normed,
            )?;
            let mut k = projection(
                backend,
                &layer.attn_k,
                qlayer.and_then(|layer| layer.attn_k.as_ref()),
                kv_dim,
                config.hidden,
                &normed,
            )?;
            let v = projection(
                backend,
                &layer.attn_v,
                qlayer.and_then(|layer| layer.attn_v.as_ref()),
                kv_dim,
                config.hidden,
                &normed,
            )?;

            backend.rope(&mut q, config.n_heads, pos, config.rope_theta)?;
            backend.rope(&mut k, config.n_kv_heads, pos, config.rope_theta)?;
            kv.push(local, pos, &k, &v)?;

            let mut attended = vec![0.0f32; config.hidden];
            for head in 0..config.n_heads {
                let kv_head = head / group;
                let query = &q[head * hd..(head + 1) * hd];
                let mut scores = Vec::with_capacity(pos + 1);
                for at in 0..=pos {
                    let key = kv.key(local, at, kv_head)?;
                    let mut dot = 0.0f32;
                    for index in 0..hd {
                        dot += query[index] * key[index];
                    }
                    scores.push(dot * scale);
                }
                backend.softmax(&mut scores)?;
                for (at, weight) in scores.iter().enumerate() {
                    let value = kv.value(local, at, kv_head)?;
                    for index in 0..hd {
                        attended[head * hd + index] += weight * value[index];
                    }
                }
            }
            let projected = projection(
                backend,
                &layer.attn_out,
                qlayer.and_then(|layer| layer.attn_out.as_ref()),
                config.hidden,
                config.hidden,
                &attended,
            )?;
            for index in 0..config.hidden {
                hidden[index] += projected[index];
            }

            let normed = backend.rms_norm(&hidden, &layer.ffn_norm, config.norm_eps)?;
            let gate = projection(
                backend,
                &layer.ffn_gate,
                qlayer.and_then(|layer| layer.ffn_gate.as_ref()),
                config.ffn,
                config.hidden,
                &normed,
            )?;
            let up = projection(
                backend,
                &layer.ffn_up,
                qlayer.and_then(|layer| layer.ffn_up.as_ref()),
                config.ffn,
                config.hidden,
                &normed,
            )?;
            let activated = backend.silu_mul(&gate, &up)?;
            let down = projection(
                backend,
                &layer.ffn_down,
                qlayer.and_then(|layer| layer.ffn_down.as_ref()),
                config.hidden,
                config.ffn,
                &activated,
            )?;
            for index in 0..config.hidden {
                hidden[index] += down[index];
            }
        }

        if !self.range.is_last() {
            return Ok(StageOutput { hidden, logits: None });
        }
        let output_norm = self
            .output_norm
            .ok_or_else(|| InferError::Pipeline("last stage lacks the final norm".into()))?;
        let output = self
            .output
            .ok_or_else(|| InferError::Pipeline("last stage lacks the LM head".into()))?;
        let normed = backend.rms_norm(&hidden, output_norm, config.norm_eps)?;
        let logits = projection(
            backend,
            output,
            self.quantized_output,
            config.vocab,
            config.hidden,
            &normed,
        )?;
        Ok(StageOutput { hidden, logits: Some(logits) })
    }
}

/// What one stage produced: the hidden state it hands on and, on the last
/// stage, the logits.
pub struct StageOutput {
    /// The stage's final residual stream.
    pub hidden: Vec<f32>,
    /// The LM head's logits, present only on the last stage.
    pub logits: Option<Vec<f32>>,
}

/// A per-stage KV cache, indexed by local layer.
pub struct KvCache {
    n_layers: usize,
    n_kv_heads: usize,
    head_dim: usize,
    max_seq: usize,
    keys: Vec<f32>,
    values: Vec<f32>,
    len: usize,
}

impl KvCache {
    /// Allocate a cache for `n_layers` local layers.
    pub fn new(config: LlamaConfig, n_layers: usize) -> Result<KvCache, InferError> {
        config.validate()?;
        let cells = n_layers
            .checked_mul(config.max_seq)
            .and_then(|value| value.checked_mul(config.kv_dim()))
            .ok_or_else(|| InferError::Config("KV cache is too large".into()))?;
        Ok(KvCache {
            n_layers,
            n_kv_heads: config.n_kv_heads,
            head_dim: config.head_dim(),
            max_seq: config.max_seq,
            keys: vec![0.0; cells],
            values: vec![0.0; cells],
            len: 0,
        })
    }

    /// How many positions are cached.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether no position is cached.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Forget every position.
    pub fn reset(&mut self) {
        self.keys.fill(0.0);
        self.values.fill(0.0);
        self.len = 0;
    }

    fn stride(&self) -> usize {
        self.n_kv_heads * self.head_dim
    }

    fn offset(&self, layer: usize, pos: usize, head: usize) -> usize {
        (layer * self.max_seq + pos) * self.stride() + head * self.head_dim
    }

    fn push(
        &mut self,
        layer: usize,
        pos: usize,
        key: &[f32],
        value: &[f32],
    ) -> Result<(), InferError> {
        if layer >= self.n_layers {
            return Err(InferError::Pipeline(format!("layer {layer} is outside this stage")));
        }
        if key.len() != self.stride() || value.len() != self.stride() {
            return Err(InferError::Pipeline("projected key or value has the wrong width".into()));
        }
        if pos >= self.max_seq || pos + 1 != self.len {
            return Err(InferError::Pipeline("KV cache position is out of order".into()));
        }
        let at = self.offset(layer, pos, 0);
        let stride = self.stride();
        self.keys[at..at + stride].copy_from_slice(key);
        self.values[at..at + stride].copy_from_slice(value);
        Ok(())
    }

    fn advance(&mut self, pos: usize) -> Result<(), InferError> {
        if pos >= self.max_seq {
            return Err(InferError::Sequence("the KV cache window is full".into()));
        }
        self.len = pos + 1;
        Ok(())
    }

    fn key(&self, layer: usize, pos: usize, head: usize) -> Result<&[f32], InferError> {
        self.slice(&self.keys, layer, pos, head)
    }

    fn value(&self, layer: usize, pos: usize, head: usize) -> Result<&[f32], InferError> {
        self.slice(&self.values, layer, pos, head)
    }

    fn slice<'a>(
        &self,
        cells: &'a [f32],
        layer: usize,
        pos: usize,
        head: usize,
    ) -> Result<&'a [f32], InferError> {
        if layer >= self.n_layers || pos >= self.len || head >= self.n_kv_heads {
            return Err(InferError::Pipeline("KV cache index is out of bounds".into()));
        }
        let at = self.offset(layer, pos, head);
        Ok(&cells[at..at + self.head_dim])
    }
}

/// The arithmetic a forward pass needs, so the reference CPU form and the
/// Venus-dispatched form are interchangeable.
pub trait ComputeBackend {
    /// A backend's name.
    fn name(&self) -> &'static str;

    /// Stage model weights and descriptors for residency.  Backends without
    /// persistent residency keep the default no-op.
    fn prepare_stage(&mut self, _stage: &StageWeights<'_>) -> Result<(), InferError> {
        Ok(())
    }

    /// `out = x * rsqrt(mean(x^2) + eps) * weight`.
    fn rms_norm(&mut self, x: &[f32], weight: &[f32], eps: f32) -> Result<Vec<f32>, InferError>;

    /// Row-major `weight[rows, cols] * x[cols]`.
    fn matvec(
        &mut self,
        weight: &[f32],
        rows: usize,
        cols: usize,
        x: &[f32],
    ) -> Result<Vec<f32>, InferError>;

    /// Rotary position embedding over `n_heads` heads.
    fn rope(
        &mut self,
        x: &mut [f32],
        n_heads: usize,
        pos: usize,
        theta: f32,
    ) -> Result<(), InferError>;

    /// In-place softmax.
    fn softmax(&mut self, x: &mut [f32]) -> Result<(), InferError>;

    /// `silu(gate) * up`, elementwise.
    fn silu_mul(&mut self, gate: &[f32], up: &[f32]) -> Result<Vec<f32>, InferError>;

    /// Dot of one block-quantized row against `x`.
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
        weight.dot_row_activation(row, &act).map_err(quantized_error)
    }

    /// Quantized matrix-vector multiply.  The default is the deterministic
    /// integer-block scalar reference every SIMD backend must match.
    fn matvec_quantized(
        &mut self,
        weight: &QuantizedMatrix,
        x: &[f32],
    ) -> Result<Vec<f32>, InferError> {
        matvec_quantized_scalar(weight, x).map_err(quantized_error)
    }
}

pub(crate) fn quantized_error(error: GgufError) -> InferError {
    InferError::Backend(format!("quantized kernel: {error}"))
}

/// The exact `f32` reference backend.
#[derive(Clone, Copy, Debug, Default)]
pub struct CpuBackend;

impl ComputeBackend for CpuBackend {
    fn name(&self) -> &'static str {
        "cpu"
    }

    fn rms_norm(&mut self, x: &[f32], weight: &[f32], eps: f32) -> Result<Vec<f32>, InferError> {
        if x.len() != weight.len() || x.is_empty() {
            return Err(InferError::Backend("rms_norm width mismatch".into()));
        }
        let mut sum = 0.0f32;
        for value in x {
            sum += value * value;
        }
        let scale = 1.0f32 / (sum / x.len() as f32 + eps).sqrt();
        Ok(x.iter().zip(weight).map(|(value, gain)| value * scale * gain).collect())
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
        let mut out = vec![0.0f32; rows];
        for (row, slot) in out.iter_mut().enumerate() {
            let mut sum = 0.0f32;
            let base = row * cols;
            for column in 0..cols {
                sum += weight[base + column] * x[column];
            }
            *slot = sum;
        }
        Ok(out)
    }

    fn rope(
        &mut self,
        x: &mut [f32],
        n_heads: usize,
        pos: usize,
        theta: f32,
    ) -> Result<(), InferError> {
        if n_heads == 0 || !x.len().is_multiple_of(n_heads) {
            return Err(InferError::Backend("rope width mismatch".into()));
        }
        let head_dim = x.len() / n_heads;
        if !head_dim.is_multiple_of(2) {
            return Err(InferError::Backend("rope head width must be even".into()));
        }
        let half = head_dim / 2;
        for head in 0..n_heads {
            let base = head * head_dim;
            for index in 0..half {
                let frequency = 1.0f32 / theta.powf(2.0 * index as f32 / head_dim as f32);
                let angle = pos as f32 * frequency;
                let (sin, cos) = angle.sin_cos();
                let first = x[base + index];
                let second = x[base + index + half];
                x[base + index] = first * cos - second * sin;
                x[base + index + half] = first * sin + second * cos;
            }
        }
        Ok(())
    }

    fn softmax(&mut self, x: &mut [f32]) -> Result<(), InferError> {
        if x.is_empty() {
            return Err(InferError::Backend("softmax of nothing".into()));
        }
        let mut max = f32::NEG_INFINITY;
        for value in x.iter() {
            if *value > max {
                max = *value;
            }
        }
        if !max.is_finite() {
            return Err(InferError::Backend("softmax input is not finite".into()));
        }
        let mut sum = 0.0f32;
        for value in x.iter_mut() {
            let exp = (*value - max).exp();
            *value = exp;
            sum += exp;
        }
        if !(sum.is_finite() && sum > 0.0) {
            return Err(InferError::Backend("softmax normalizer is not finite".into()));
        }
        for value in x.iter_mut() {
            *value /= sum;
        }
        Ok(())
    }

    fn silu_mul(&mut self, gate: &[f32], up: &[f32]) -> Result<Vec<f32>, InferError> {
        if gate.len() != up.len() {
            return Err(InferError::Backend("silu_mul width mismatch".into()));
        }
        Ok(gate.iter().zip(up).map(|(gate, up)| (gate / (1.0 + (-gate).exp())) * up).collect())
    }

    fn matvec_quantized(
        &mut self,
        weight: &QuantizedMatrix,
        x: &[f32],
    ) -> Result<Vec<f32>, InferError> {
        matvec_quantized_scalar(weight, x).map_err(quantized_error)
    }
}

/// The Venus-dispatched backend: every operation stages its inputs in a
/// host-mappable [`GpuBlob`], encodes a compute dispatch into a
/// [`VenusCmdBuf`], submits it and waits on the context's fence.  The
/// backend's executor is the seam that returns the device's result; the
/// reference executor is [`CpuBackend`] until the SPIR-V kernels land.
pub struct VenusBackend<T: GpuTransport, E: ComputeBackend> {
    ctx: Arc<GpuContext<T>>,
    executor: E,
    dispatches: usize,
    staged_bytes: usize,
}

impl<T: GpuTransport, E: ComputeBackend> VenusBackend<T, E> {
    /// Wrap an open `#G` context and a result executor.
    pub fn new(ctx: Arc<GpuContext<T>>, executor: E) -> VenusBackend<T, E> {
        VenusBackend { ctx, executor, dispatches: 0, staged_bytes: 0 }
    }

    /// The context commands are submitted to.
    pub fn context(&self) -> &Arc<GpuContext<T>> {
        &self.ctx
    }

    /// How many dispatches have been submitted.
    pub fn dispatches(&self) -> usize {
        self.dispatches
    }

    /// How many input bytes have been staged in blobs.
    pub fn staged_bytes(&self) -> usize {
        self.staged_bytes
    }

    fn dispatch(&mut self, op: DispatchOp, payload: &[u8], dims: &[u32]) -> Result<(), InferError> {
        let size = payload.len().max(4);
        let blob = GpuBlob::alloc(&self.ctx, size, BlobUsage::HostMappableStaging)?;
        blob.write_at(0, payload)?;
        self.staged_bytes += size;

        let object = self.ctx.alloc_venus_object_id();
        let command_buffer = self.ctx.alloc_venus_object_id();
        let mut params = Vec::with_capacity(4 + dims.len() * 4);
        params.extend_from_slice(&(op as u32).to_le_bytes());
        params.extend_from_slice(&(dims.len() as u32).to_le_bytes());
        for dim in dims {
            params.extend_from_slice(&dim.to_le_bytes());
        }
        while !params.len().is_multiple_of(4) {
            params.push(0);
        }

        let mut cmds = VenusCmdBuf::new();
        cmds.begin_command_buffer(command_buffer)?;
        cmds.cmd_push_constants(command_buffer, object, 0x20, 0, &params)?;
        cmds.bind_blob(object, blob.gpu_res_id, 0, size as u64)?;
        cmds.cmd_pipeline_barrier(command_buffer, 0x10, 0x20, &[])?;
        cmds.end_command_buffer(command_buffer)?;
        cmds.queue_submit(0, 0)?;
        self.ctx.submit_bytes(cmds.as_bytes())?;
        let fence = self.ctx.flush_and_signal_fence()?;
        self.ctx.wait_fence(fence)?;
        self.dispatches += 1;
        drop(blob);
        Ok(())
    }

    fn payload_f32(values: &[f32]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(values.len() * 4);
        for value in values {
            bytes.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        bytes
    }

    fn payload_weight_input(weight: &[f32], x: &[f32]) -> Vec<u8> {
        let mut bytes = Self::payload_f32(weight);
        bytes.extend_from_slice(&Self::payload_f32(x));
        bytes
    }
}

/// The dispatch opcode written into the push-constant block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum DispatchOp {
    /// RMSNorm.
    RmsNorm = 1,
    /// Matrix-vector multiply.
    MatVec = 2,
    /// Rotary embedding.
    Rope = 3,
    /// Softmax.
    Softmax = 4,
    /// SwiGLU multiplication.
    SiluMul = 5,
    /// Quantized matrix-vector multiply.
    MatVecQuantized = 6,
}

impl<T: GpuTransport, E: ComputeBackend> ComputeBackend for VenusBackend<T, E> {
    fn name(&self) -> &'static str {
        "venus"
    }

    fn rms_norm(&mut self, x: &[f32], weight: &[f32], eps: f32) -> Result<Vec<f32>, InferError> {
        let mut payload = Vec::with_capacity(4 + (x.len() + weight.len()) * 4);
        payload.extend_from_slice(&eps.to_bits().to_le_bytes());
        payload.extend_from_slice(&Self::payload_f32(x));
        payload.extend_from_slice(&Self::payload_f32(weight));
        self.dispatch(DispatchOp::RmsNorm, &payload, &[x.len() as u32, weight.len() as u32])?;
        self.executor.rms_norm(x, weight, eps)
    }

    fn matvec(
        &mut self,
        weight: &[f32],
        rows: usize,
        cols: usize,
        x: &[f32],
    ) -> Result<Vec<f32>, InferError> {
        let payload = Self::payload_weight_input(weight, x);
        self.dispatch(DispatchOp::MatVec, &payload, &[rows as u32, cols as u32])?;
        self.executor.matvec(weight, rows, cols, x)
    }

    fn rope(
        &mut self,
        x: &mut [f32],
        n_heads: usize,
        pos: usize,
        theta: f32,
    ) -> Result<(), InferError> {
        let payload = Self::payload_f32(x);
        self.dispatch(DispatchOp::Rope, &payload, &[n_heads as u32, pos as u32, theta.to_bits()])?;
        self.executor.rope(x, n_heads, pos, theta)
    }

    fn softmax(&mut self, x: &mut [f32]) -> Result<(), InferError> {
        let payload = Self::payload_f32(x);
        self.dispatch(DispatchOp::Softmax, &payload, &[x.len() as u32])?;
        self.executor.softmax(x)
    }

    fn silu_mul(&mut self, gate: &[f32], up: &[f32]) -> Result<Vec<f32>, InferError> {
        let mut payload = Self::payload_weight_input(gate, up);
        payload.shrink_to_fit();
        self.dispatch(DispatchOp::SiluMul, &payload, &[gate.len() as u32])?;
        self.executor.silu_mul(gate, up)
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
        let mut payload = Vec::with_capacity(12 + weight.data().len() + x.len() * 4);
        payload.extend_from_slice(&weight.kind().type_id().to_le_bytes());
        payload.extend_from_slice(&(weight.rows() as u32).to_le_bytes());
        payload.extend_from_slice(&(weight.cols() as u32).to_le_bytes());
        payload.extend_from_slice(weight.data());
        payload.extend_from_slice(&Self::payload_f32(x));
        self.dispatch(
            DispatchOp::MatVecQuantized,
            &payload,
            &[weight.kind().type_id(), weight.rows() as u32, weight.cols() as u32],
        )?;
        self.executor.matvec_quantized(weight, x)
    }
}

/// The controls one generation runs with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GenerationConfig {
    /// How many tokens to generate at most.
    pub max_tokens: usize,
    /// The sampler.
    pub sampler: Sampler,
}

impl Default for GenerationConfig {
    fn default() -> GenerationConfig {
        GenerationConfig { max_tokens: 16, sampler: Sampler::default() }
    }
}

/// Sampling controls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sampler {
    /// Softmax temperature; zero or less is greedy.
    pub temperature: f32,
    /// Nucleus probability; one keeps every candidate.
    pub top_p: f32,
    /// The deterministic stream's seed.
    pub seed: u64,
}

impl Default for Sampler {
    fn default() -> Sampler {
        Sampler { temperature: 0.0, top_p: 1.0, seed: 0x9e37_79b9_7f4a_7c15 }
    }
}

impl Sampler {
    /// The next token out of `logits`.
    pub fn sample(&mut self, logits: &[f32]) -> Result<u32, InferError> {
        if logits.is_empty() {
            return Err(InferError::Sequence("cannot sample from an empty distribution".into()));
        }
        if !(self.temperature.is_finite() && self.temperature > 0.0) {
            return Ok(greedy(logits));
        }
        let mut max = f32::NEG_INFINITY;
        for value in logits {
            if !value.is_finite() {
                return Err(InferError::Backend("logits are not finite".into()));
            }
            if *value > max {
                max = *value;
            }
        }
        let mut candidates: Vec<(f32, u32)> = Vec::with_capacity(logits.len());
        let mut total = 0.0f32;
        for (id, value) in logits.iter().enumerate() {
            let probability = ((value - max) / self.temperature).exp();
            total += probability;
            candidates.push((probability, id as u32));
        }
        if !(total.is_finite() && total > 0.0) {
            return Err(InferError::Backend("sampling normalizer is not finite".into()));
        }
        for candidate in &mut candidates {
            candidate.0 /= total;
        }
        candidates
            .sort_by(|left, right| right.0.total_cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
        let top_p = if self.top_p.is_finite() { self.top_p.clamp(0.0, 1.0) } else { 1.0 };
        let cutoff = if top_p >= 1.0 {
            candidates.len()
        } else {
            let mut cumulative = 0.0f32;
            let mut kept = 0usize;
            for candidate in &candidates {
                cumulative += candidate.0;
                kept += 1;
                if cumulative >= top_p {
                    break;
                }
            }
            kept.max(1)
        };
        let draw = unit_float(self.next_u64()) * cumulative(&candidates[..cutoff]);
        let mut cumulative = 0.0f32;
        for candidate in &candidates[..cutoff] {
            cumulative += candidate.0;
            if draw < cumulative {
                return Ok(candidate.1);
            }
        }
        Ok(candidates[cutoff - 1].1)
    }

    fn next_u64(&mut self) -> u64 {
        let mut state = self.seed;
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        self.seed = state;
        state.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
}

fn cumulative(candidates: &[(f32, u32)]) -> f32 {
    let mut total = 0.0f32;
    for candidate in candidates {
        total += candidate.0;
    }
    total
}

fn unit_float(bits: u64) -> f32 {
    ((bits >> 40) as f32) / 16_777_216.0
}

/// The highest-scoring token, earliest on a tie.
pub fn greedy(logits: &[f32]) -> u32 {
    let mut best = 0u32;
    let mut best_value = f32::NEG_INFINITY;
    for (id, value) in logits.iter().enumerate() {
        if *value > best_value {
            best_value = *value;
            best = id as u32;
        }
    }
    best
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 =
            self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as u32
    }

    fn unit(&mut self) -> f32 {
        self.next() as f32 / u32::MAX as f32
    }

    fn fill(&mut self, len: usize, scale: f32) -> Vec<f32> {
        (0..len).map(|_| (self.unit() * 2.0 - 1.0) * scale).collect()
    }

    fn ones(&mut self, len: usize) -> Vec<f32> {
        let _ = self.next();
        vec![1.0; len]
    }
}
