//! `RknnBackend`: the compute-only NPU backend behind [`ComputeBackend`].
//!
//! Stage weights are uploaded into resident device tensors once during
//! `prepare_stage`; model descriptors are loaded once per operation shape and
//! kept for the life of the stage.  Each compute operation then submits one
//! bounded job covering the whole tensor (all matrix rows, not one job per
//! row), waits for its fence, and reads the result tensor back.  When the NPU
//! is absent, a weight is not resident, a shape is unsupported, or a device
//! job fails, the operation runs on the local fallback backend and the
//! fallback is counted.

use std::collections::HashMap;

use crate::backend::BackendKernel;
use crate::gguf::{QuantizedMatrix, TensorKind};
#[cfg(not(target_arch = "aarch64"))]
use crate::model::CpuBackend;
#[cfg(target_arch = "aarch64")]
use crate::model::NeonBackend;
use crate::model::{ComputeBackend, InferError, StageWeights};
#[cfg(target_os = "r9")]
use crate::npu::{FsNpuTransport, StdNpuFs};
use crate::npu::{
    MAX_NPU_MODEL_BYTES, MAX_NPU_MODELS_PER_CTX, MAX_NPU_SUBMIT_TENSORS, MAX_NPU_TENSOR_BYTES,
    MAX_NPU_TENSOR_LOAD_BYTES, MAX_NPU_TENSORS_PER_CTX, NpuClient, NpuError, NpuInfo, NpuModelDesc,
    NpuOp, NpuTransport,
};

/// The local fallback used when a compute operation is not offloaded.
#[cfg(target_arch = "aarch64")]
pub type RknnFallback = NeonBackend;
/// The local fallback used when a compute operation is not offloaded.
#[cfg(not(target_arch = "aarch64"))]
pub type RknnFallback = CpuBackend;

const SCRATCH_INPUT: usize = 0;
const SCRATCH_AUX: usize = 1;
const SCRATCH_OUTPUT: usize = 2;
const SCRATCH_PARAMS: usize = 3;
const SCRATCH_SLOTS: usize = 4;
const PARAMS_BYTES: usize = 16;

/// Counters and residency facts for one `RknnBackend`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RknnStats {
    /// Jobs that completed on the NPU.
    pub dispatches: u64,
    /// Compute operations served by the fallback backend.
    pub fallbacks: u64,
    /// Bytes written to NPU tensors, including one-time weight uploads.
    pub staged_bytes: u64,
    /// Model descriptors created and loaded on the NPU.
    pub models_loaded: u64,
    /// Descriptor bytes uploaded for those models.
    pub model_bytes: u64,
    /// Tensors currently allocated in the NPU context.
    pub tensors_resident: u64,
    /// Stage weight tensors currently resident.
    pub resident_weights: u64,
    /// Bytes of resident stage weights.
    pub resident_weight_bytes: u64,
    /// Transport or device failures seen while staging or dispatching.
    pub npu_errors: u64,
    /// Whether a stage has been prepared.
    pub stage_prepared: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct WeightKey {
    addr: usize,
    len: usize,
    tag: u32,
}

#[derive(Clone, Copy, Debug)]
struct ResidentWeight {
    tensor_id: u32,
    bytes: usize,
    quantized: bool,
}

#[derive(Clone, Copy, Debug)]
struct ScratchSlot {
    id: u32,
    bytes: usize,
}

/// The compute-only NPU backend.
pub struct RknnBackend<T: NpuTransport, E: ComputeBackend = RknnFallback> {
    npu: NpuClient<T>,
    fallback: E,
    models: HashMap<NpuModelDesc, u32>,
    next_model_id: u32,
    weights: HashMap<WeightKey, ResidentWeight>,
    scratch: [Option<ScratchSlot>; SCRATCH_SLOTS],
    next_tensor_id: u32,
    tensor_count: usize,
    stats: RknnStats,
}

impl<T: NpuTransport> RknnBackend<T, RknnFallback> {
    /// Construct with the native fallback over an injected transport.
    pub fn new(transport: T) -> Result<RknnBackend<T, RknnFallback>, NpuError> {
        RknnBackend::with_fallback(transport, RknnFallback::default())
    }
}

impl<T: NpuTransport, E: ComputeBackend> RknnBackend<T, E> {
    /// Construct from a transport and an explicit fallback backend.
    pub fn with_fallback(transport: T, fallback: E) -> Result<RknnBackend<T, E>, NpuError> {
        let npu = NpuClient::open(transport)?;
        Ok(RknnBackend {
            npu,
            fallback,
            models: HashMap::new(),
            next_model_id: 1,
            weights: HashMap::new(),
            scratch: [None; SCRATCH_SLOTS],
            next_tensor_id: 1,
            tensor_count: 0,
            stats: RknnStats::default(),
        })
    }

    pub fn info(&self) -> NpuInfo {
        self.npu.info()
    }

    pub fn ctx_id(&self) -> u32 {
        self.npu.ctx_id()
    }

    pub fn kernel(&self) -> BackendKernel {
        BackendKernel::RknnRocket
    }

    pub fn stats(&self) -> RknnStats {
        self.stats
    }

    pub fn dispatches(&self) -> u64 {
        self.stats.dispatches
    }

    pub fn fallbacks(&self) -> u64 {
        self.stats.fallbacks
    }

    pub fn staged_bytes(&self) -> u64 {
        self.stats.staged_bytes
    }

    pub fn npu_errors(&self) -> u64 {
        self.stats.npu_errors
    }

    pub fn models_loaded(&self) -> u64 {
        self.stats.models_loaded
    }

    pub fn resident_weights(&self) -> u64 {
        self.stats.resident_weights
    }

    pub fn resident_weight_bytes(&self) -> u64 {
        self.stats.resident_weight_bytes
    }

    /// Stage resident weights, model descriptors, and scratch tensors.
    pub fn prepare_stage(&mut self, stage: &StageWeights<'_>) -> Result<(), InferError> {
        self.clear_stage();
        self.stage_prepare(stage);
        Ok(())
    }

    fn stage_prepare(&mut self, stage: &StageWeights<'_>) {
        let config = stage.config;
        let layers = stage.layer_slices();
        let qlayers = stage.quantized_layer_slices();
        let kv_dim = config.kv_dim();
        let mut descs = Vec::new();
        if !layers.is_empty() {
            for op in [NpuOp::RmsNorm, NpuOp::Rope, NpuOp::Softmax, NpuOp::SiluMul] {
                if let Ok(desc) = NpuModelDesc::f32(op, 0, 0) {
                    descs.push(desc);
                }
            }
        }
        for (local, layer) in layers.iter().enumerate() {
            let qlayer = qlayers.and_then(|layers| layers.get(local));
            self.stage_dense(&layer.attn_norm);
            self.stage_dense(&layer.ffn_norm);
            let projections: [(&[f32], Option<&QuantizedMatrix>, usize, usize); 7] = [
                (
                    &layer.attn_q,
                    qlayer.and_then(|layer| layer.attn_q.as_ref()),
                    config.hidden,
                    config.hidden,
                ),
                (
                    &layer.attn_k,
                    qlayer.and_then(|layer| layer.attn_k.as_ref()),
                    kv_dim,
                    config.hidden,
                ),
                (
                    &layer.attn_v,
                    qlayer.and_then(|layer| layer.attn_v.as_ref()),
                    kv_dim,
                    config.hidden,
                ),
                (
                    &layer.attn_out,
                    qlayer.and_then(|layer| layer.attn_out.as_ref()),
                    config.hidden,
                    config.hidden,
                ),
                (
                    &layer.ffn_gate,
                    qlayer.and_then(|layer| layer.ffn_gate.as_ref()),
                    config.ffn,
                    config.hidden,
                ),
                (
                    &layer.ffn_up,
                    qlayer.and_then(|layer| layer.ffn_up.as_ref()),
                    config.ffn,
                    config.hidden,
                ),
                (
                    &layer.ffn_down,
                    qlayer.and_then(|layer| layer.ffn_down.as_ref()),
                    config.hidden,
                    config.ffn,
                ),
            ];
            for (dense, quant, rows, cols) in projections {
                self.stage_projection(dense, quant);
                self.push_projection_desc(&mut descs, dense, quant, rows, cols);
            }
        }
        if let Some(norm) = stage.output_norm_slice() {
            self.stage_dense(norm);
        }
        if let Some(quant) = stage.quantized_output_matrix() {
            self.stage_quantized(quant);
            self.push_quant_desc(&mut descs, quant);
        } else if let Some(output) = stage.output_slice() {
            self.stage_dense(output);
            if self.weights.contains_key(&Self::weight_key_dense(output))
                && let Ok(desc) = Self::dense_desc(NpuOp::MatVec, config.vocab, config.hidden)
            {
                descs.push(desc);
            }
        }
        for desc in descs {
            if let Err(error) = self.ensure_model(desc) {
                self.note_error(&error);
            }
        }
        let input_len =
            [config.hidden, config.ffn, kv_dim, config.max_seq].into_iter().max().unwrap_or(0);
        let aux_len = [config.hidden, config.ffn, kv_dim].into_iter().max().unwrap_or(0);
        let output_len =
            [config.hidden, config.ffn, kv_dim, config.vocab].into_iter().max().unwrap_or(0);
        for (role, bytes) in [
            (SCRATCH_INPUT, input_len.checked_mul(4)),
            (SCRATCH_AUX, aux_len.checked_mul(4)),
            (SCRATCH_OUTPUT, output_len.checked_mul(4)),
            (SCRATCH_PARAMS, Some(PARAMS_BYTES)),
        ] {
            let Some(bytes) = bytes else { continue };
            if let Err(error) = self.ensure_scratch(role, bytes) {
                self.note_error(&error);
            }
        }
        self.stats.stage_prepared = true;
    }

    fn clear_stage(&mut self) {
        let tensor_ids: Vec<u32> = self
            .weights
            .values()
            .map(|weight| weight.tensor_id)
            .chain(self.scratch.iter().flatten().map(|slot| slot.id))
            .collect();
        for id in tensor_ids {
            let _ = self.npu.free_tensor(id);
        }
        let model_ids: Vec<u32> = self.models.values().copied().collect();
        for id in model_ids {
            let _ = self.npu.unload_model(id);
        }
        self.weights.clear();
        self.models.clear();
        self.scratch = [None; SCRATCH_SLOTS];
        self.next_tensor_id = 1;
        self.next_model_id = 1;
        self.tensor_count = 0;
        self.stats.tensors_resident = 0;
        self.stats.resident_weights = 0;
        self.stats.resident_weight_bytes = 0;
        self.stats.stage_prepared = false;
    }

    fn weight_key_dense(weight: &[f32]) -> WeightKey {
        WeightKey { addr: weight.as_ptr() as usize, len: weight.len(), tag: 0 }
    }

    fn weight_key_quantized(weight: &QuantizedMatrix) -> WeightKey {
        WeightKey {
            addr: weight.data().as_ptr() as usize,
            len: weight.data().len(),
            tag: weight.kind().type_id(),
        }
    }

    fn stage_projection(&mut self, dense: &[f32], quant: Option<&QuantizedMatrix>) {
        match quant {
            Some(weight) => self.stage_quantized(weight),
            None => self.stage_dense(dense),
        }
    }

    fn stage_dense(&mut self, weight: &[f32]) {
        let key = Self::weight_key_dense(weight);
        if self.weights.contains_key(&key) {
            return;
        }
        let Some(bytes) = weight.len().checked_mul(4) else { return };
        if bytes == 0 {
            return;
        }
        let id = match self.allocate_weight_tensor(bytes) {
            Ok(id) => id,
            Err(error) => {
                self.note_error(&error);
                return;
            }
        };
        let data = Self::f32_bytes(weight);
        match self.write_bytes(id, &data) {
            Ok(()) => {
                self.weights.insert(key, ResidentWeight { tensor_id: id, bytes, quantized: false });
                self.update_resident_stats();
            }
            Err(error) => {
                self.note_error(&error);
                self.free_tensor_id(id);
            }
        }
    }

    fn stage_quantized(&mut self, weight: &QuantizedMatrix) {
        let key = Self::weight_key_quantized(weight);
        if self.weights.contains_key(&key) {
            return;
        }
        let bytes = weight.data().len();
        if bytes == 0 {
            return;
        }
        let id = match self.allocate_weight_tensor(bytes) {
            Ok(id) => id,
            Err(error) => {
                self.note_error(&error);
                return;
            }
        };
        let data = weight.data();
        match self.write_bytes(id, data) {
            Ok(()) => {
                self.weights.insert(key, ResidentWeight { tensor_id: id, bytes, quantized: true });
                self.update_resident_stats();
            }
            Err(error) => {
                self.note_error(&error);
                self.free_tensor_id(id);
            }
        }
    }

    fn update_resident_stats(&mut self) {
        self.stats.resident_weights = self.weights.len() as u64;
        self.stats.resident_weight_bytes =
            self.weights.values().map(|weight| weight.bytes as u64).sum();
    }

    fn allocate_weight_tensor(&mut self, bytes: usize) -> Result<u32, NpuError> {
        if self.tensor_count + SCRATCH_SLOTS >= MAX_NPU_TENSORS_PER_CTX {
            return Err(NpuError::Bounds("tensor budget is reserved for scratch".into()));
        }
        self.allocate_tensor(bytes)
    }

    fn allocate_tensor(&mut self, bytes: usize) -> Result<u32, NpuError> {
        if bytes == 0 {
            return Err(NpuError::Bounds("zero-sized tensor".into()));
        }
        let limit = self.npu.info().max_tensor_bytes.min(MAX_NPU_TENSOR_BYTES);
        if bytes as u64 > limit {
            return Err(NpuError::Bounds("tensor exceeds NPU limit".into()));
        }
        if self.tensor_count >= MAX_NPU_TENSORS_PER_CTX {
            return Err(NpuError::Bounds("too many NPU tensors".into()));
        }
        let id = self.next_tensor_id;
        let next = id
            .checked_add(1)
            .ok_or_else(|| NpuError::Bounds("tensor id space exhausted".into()))?;
        self.npu.alloc_tensor(id, bytes as u64)?;
        if let Err(error) = self.npu.map_tensor(id) {
            let _ = self.npu.free_tensor(id);
            return Err(error);
        }
        self.next_tensor_id = next;
        self.tensor_count += 1;
        self.stats.tensors_resident = self.tensor_count as u64;
        Ok(id)
    }

    fn free_tensor_id(&mut self, id: u32) {
        let _ = self.npu.free_tensor(id);
        self.tensor_count = self.tensor_count.saturating_sub(1);
        self.stats.tensors_resident = self.tensor_count as u64;
    }

    fn ensure_scratch(&mut self, role: usize, bytes: usize) -> Result<u32, NpuError> {
        if bytes == 0 {
            return Err(NpuError::Bounds("zero-sized scratch request".into()));
        }
        if let Some(slot) = self.scratch[role]
            && slot.bytes >= bytes
        {
            return Ok(slot.id);
        }
        if let Some(old) = self.scratch[role].take() {
            self.free_tensor_id(old.id);
        }
        let id = self.allocate_tensor(bytes)?;
        self.scratch[role] = Some(ScratchSlot { id, bytes });
        Ok(id)
    }

    fn ensure_model(&mut self, desc: NpuModelDesc) -> Result<u32, NpuError> {
        if let Some(&id) = self.models.get(&desc) {
            return Ok(id);
        }
        if self.models.len() >= MAX_NPU_MODELS_PER_CTX {
            return Err(NpuError::Bounds("model limit reached".into()));
        }
        let bytes = desc.encode();
        let limit = self.npu.info().max_model_bytes.min(MAX_NPU_MODEL_BYTES);
        if bytes.len() as u64 > limit {
            return Err(NpuError::Bounds("model descriptor exceeds NPU limit".into()));
        }
        let id = self.next_model_id;
        let next =
            id.checked_add(1).ok_or_else(|| NpuError::Bounds("model id space exhausted".into()))?;
        self.npu.create_model(id, bytes.len() as u64)?;
        if let Err(error) = self.npu.load_model(id, &bytes) {
            let _ = self.npu.unload_model(id);
            return Err(error);
        }
        self.next_model_id = next;
        self.models.insert(desc, id);
        self.stats.models_loaded += 1;
        self.stats.model_bytes += bytes.len() as u64;
        Ok(id)
    }

    fn write_bytes(&mut self, tensor_id: u32, data: &[u8]) -> Result<(), NpuError> {
        if data.is_empty() {
            return Ok(());
        }
        self.npu.write_tensor(tensor_id, 0, data)?;
        self.stats.staged_bytes += data.len() as u64;
        Ok(())
    }

    fn read_bytes(&mut self, tensor_id: u32, len: usize) -> Result<Vec<u8>, NpuError> {
        let mut out = Vec::with_capacity(len);
        let mut offset = 0usize;
        while offset < len {
            let chunk = (len - offset).min(MAX_NPU_TENSOR_LOAD_BYTES);
            let bytes = self.npu.read_tensor(tensor_id, offset as u64, chunk as u64)?;
            if bytes.len() != chunk {
                return Err(NpuError::Protocol("short tensor read".into()));
            }
            out.extend_from_slice(&bytes);
            offset += chunk;
        }
        Ok(out)
    }

    fn dispatch(
        &mut self,
        desc: NpuModelDesc,
        tensors: &[u32],
        output: u32,
        output_len: usize,
    ) -> Result<Vec<u8>, NpuError> {
        if tensors.len() > MAX_NPU_SUBMIT_TENSORS {
            return Err(NpuError::Bounds("job names too many tensors".into()));
        }
        let model_id = self.ensure_model(desc)?;
        let fence = self.npu.submit(model_id, tensors)?;
        self.npu.wait_fence(fence)?;
        let bytes = self.read_bytes(output, output_len)?;
        self.stats.dispatches += 1;
        Ok(bytes)
    }

    fn note_error(&mut self, error: &NpuError) {
        if matches!(
            error,
            NpuError::Unavailable
                | NpuError::Io(_)
                | NpuError::Protocol(_)
                | NpuError::Device(_)
                | NpuError::Ownership(_)
        ) {
            self.stats.npu_errors += 1;
        }
    }

    fn resident_weight(&self, key: WeightKey, quantized: bool) -> Result<ResidentWeight, NpuError> {
        match self.weights.get(&key) {
            Some(weight) if weight.quantized == quantized => Ok(*weight),
            _ => Err(NpuError::Unsupported("weight is not resident".into())),
        }
    }

    fn dense_desc(op: NpuOp, rows: usize, cols: usize) -> Result<NpuModelDesc, NpuError> {
        let rows = u32::try_from(rows)
            .map_err(|_| NpuError::Unsupported("row count is too large".into()))?;
        let cols = u32::try_from(cols)
            .map_err(|_| NpuError::Unsupported("column count is too large".into()))?;
        NpuModelDesc::f32(op, rows, cols)
    }

    fn quantized_desc(
        op: NpuOp,
        kind: TensorKind,
        rows: usize,
        cols: usize,
    ) -> Result<NpuModelDesc, NpuError> {
        let rows = u32::try_from(rows)
            .map_err(|_| NpuError::Unsupported("row count is too large".into()))?;
        let cols = u32::try_from(cols)
            .map_err(|_| NpuError::Unsupported("column count is too large".into()))?;
        NpuModelDesc::quantized(op, kind, rows, cols)
    }

    fn push_quant_desc(&self, descs: &mut Vec<NpuModelDesc>, weight: &QuantizedMatrix) {
        if !self.weights.contains_key(&Self::weight_key_quantized(weight)) {
            return;
        }
        if let Ok(desc) = Self::quantized_desc(
            NpuOp::MatVecQuantized,
            weight.kind(),
            weight.rows(),
            weight.cols(),
        ) {
            descs.push(desc);
        }
    }

    fn push_projection_desc(
        &self,
        descs: &mut Vec<NpuModelDesc>,
        dense: &[f32],
        quant: Option<&QuantizedMatrix>,
        rows: usize,
        cols: usize,
    ) {
        match quant {
            Some(weight) => self.push_quant_desc(descs, weight),
            None => {
                if self.weights.contains_key(&Self::weight_key_dense(dense))
                    && let Ok(desc) = Self::dense_desc(NpuOp::MatVec, rows, cols)
                {
                    descs.push(desc);
                }
            }
        }
    }

    fn f32_bytes(values: &[f32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(values.len() * 4);
        for value in values {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out
    }

    fn bytes_to_f32(bytes: &[u8]) -> Result<Vec<f32>, NpuError> {
        if !bytes.len().is_multiple_of(4) {
            return Err(NpuError::Protocol("f32 tensor has a partial element".into()));
        }
        Ok(bytes
            .chunks_exact(4)
            .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            .collect())
    }

    fn try_rms_norm(&mut self, x: &[f32], weight: &[f32], eps: f32) -> Result<Vec<f32>, NpuError> {
        if x.is_empty() || x.len() != weight.len() {
            return Err(NpuError::Unsupported("rms_norm width mismatch".into()));
        }
        let resident = self.resident_weight(Self::weight_key_dense(weight), false)?;
        let in_bytes = Self::f32_bytes(x);
        let input = self.ensure_scratch(SCRATCH_INPUT, in_bytes.len())?;
        self.write_bytes(input, &in_bytes)?;
        let params = self.ensure_scratch(SCRATCH_PARAMS, 4)?;
        self.write_bytes(params, &eps.to_bits().to_le_bytes())?;
        let out_len = x.len() * 4;
        let output = self.ensure_scratch(SCRATCH_OUTPUT, out_len)?;
        let desc = NpuModelDesc::f32(NpuOp::RmsNorm, 0, 0)?;
        let bytes =
            self.dispatch(desc, &[input, resident.tensor_id, params, output], output, out_len)?;
        Self::bytes_to_f32(&bytes)
    }

    fn try_matvec(
        &mut self,
        weight: &[f32],
        rows: usize,
        cols: usize,
        x: &[f32],
    ) -> Result<Vec<f32>, NpuError> {
        let expected = rows
            .checked_mul(cols)
            .ok_or_else(|| NpuError::Unsupported("matvec shape overflows".into()))?;
        if weight.len() != expected || x.len() != cols || rows == 0 || cols == 0 {
            return Err(NpuError::Unsupported("matvec shape mismatch".into()));
        }
        let resident = self.resident_weight(Self::weight_key_dense(weight), false)?;
        let in_bytes = Self::f32_bytes(x);
        let input = self.ensure_scratch(SCRATCH_INPUT, in_bytes.len())?;
        self.write_bytes(input, &in_bytes)?;
        let out_len = rows * 4;
        let output = self.ensure_scratch(SCRATCH_OUTPUT, out_len)?;
        let desc = Self::dense_desc(NpuOp::MatVec, rows, cols)?;
        let bytes = self.dispatch(desc, &[resident.tensor_id, input, output], output, out_len)?;
        Self::bytes_to_f32(&bytes)
    }

    fn try_rope(
        &mut self,
        x: &[f32],
        n_heads: usize,
        pos: usize,
        theta: f32,
    ) -> Result<Vec<f32>, NpuError> {
        if n_heads == 0 || x.is_empty() || !x.len().is_multiple_of(n_heads) {
            return Err(NpuError::Unsupported("rope width mismatch".into()));
        }
        let head_dim = x.len() / n_heads;
        if !head_dim.is_multiple_of(2) {
            return Err(NpuError::Unsupported("rope head width must be even".into()));
        }
        let in_bytes = Self::f32_bytes(x);
        let input = self.ensure_scratch(SCRATCH_INPUT, in_bytes.len())?;
        self.write_bytes(input, &in_bytes)?;
        let mut params_bytes = Vec::with_capacity(12);
        let heads = u32::try_from(n_heads)
            .map_err(|_| NpuError::Unsupported("head count is too large".into()))?;
        let position = u32::try_from(pos)
            .map_err(|_| NpuError::Unsupported("position is too large".into()))?;
        params_bytes.extend_from_slice(&heads.to_le_bytes());
        params_bytes.extend_from_slice(&position.to_le_bytes());
        params_bytes.extend_from_slice(&theta.to_bits().to_le_bytes());
        let params = self.ensure_scratch(SCRATCH_PARAMS, params_bytes.len())?;
        self.write_bytes(params, &params_bytes)?;
        let desc = NpuModelDesc::f32(NpuOp::Rope, 0, 0)?;
        let bytes = self.dispatch(desc, &[input, params], input, in_bytes.len())?;
        Self::bytes_to_f32(&bytes)
    }

    fn try_softmax(&mut self, x: &[f32]) -> Result<Vec<f32>, NpuError> {
        if x.is_empty() {
            return Err(NpuError::Unsupported("softmax of nothing".into()));
        }
        let in_bytes = Self::f32_bytes(x);
        let input = self.ensure_scratch(SCRATCH_INPUT, in_bytes.len())?;
        self.write_bytes(input, &in_bytes)?;
        let desc = NpuModelDesc::f32(NpuOp::Softmax, 0, 0)?;
        let bytes = self.dispatch(desc, &[input], input, in_bytes.len())?;
        Self::bytes_to_f32(&bytes)
    }

    fn try_silu_mul(&mut self, gate: &[f32], up: &[f32]) -> Result<Vec<f32>, NpuError> {
        if gate.len() != up.len() || gate.is_empty() {
            return Err(NpuError::Unsupported("silu_mul width mismatch".into()));
        }
        let gate_bytes = Self::f32_bytes(gate);
        let up_bytes = Self::f32_bytes(up);
        let input = self.ensure_scratch(SCRATCH_INPUT, gate_bytes.len())?;
        self.write_bytes(input, &gate_bytes)?;
        let aux = self.ensure_scratch(SCRATCH_AUX, up_bytes.len())?;
        self.write_bytes(aux, &up_bytes)?;
        let out_len = gate.len() * 4;
        let output = self.ensure_scratch(SCRATCH_OUTPUT, out_len)?;
        let desc = NpuModelDesc::f32(NpuOp::SiluMul, 0, 0)?;
        let bytes = self.dispatch(desc, &[input, aux, output], output, out_len)?;
        Self::bytes_to_f32(&bytes)
    }

    fn try_quantized_dot(
        &mut self,
        weight: &QuantizedMatrix,
        row: usize,
        x: &[f32],
    ) -> Result<f32, NpuError> {
        if x.len() != weight.cols() || weight.rows() == 0 || row >= weight.rows() {
            return Err(NpuError::Unsupported("quantized dot shape mismatch".into()));
        }
        let resident = self.resident_weight(Self::weight_key_quantized(weight), true)?;
        let in_bytes = Self::f32_bytes(x);
        let input = self.ensure_scratch(SCRATCH_INPUT, in_bytes.len())?;
        self.write_bytes(input, &in_bytes)?;
        let row = u32::try_from(row)
            .map_err(|_| NpuError::Unsupported("row index is too large".into()))?;
        let params = self.ensure_scratch(SCRATCH_PARAMS, 4)?;
        self.write_bytes(params, &row.to_le_bytes())?;
        let output = self.ensure_scratch(SCRATCH_OUTPUT, 4)?;
        let desc =
            Self::quantized_desc(NpuOp::QuantizedDot, weight.kind(), weight.rows(), weight.cols())?;
        let bytes = self.dispatch(desc, &[resident.tensor_id, input, params, output], output, 4)?;
        let values = Self::bytes_to_f32(&bytes)?;
        values
            .first()
            .copied()
            .ok_or_else(|| NpuError::Protocol("quantized dot returned no value".into()))
    }

    fn try_matvec_quantized(
        &mut self,
        weight: &QuantizedMatrix,
        x: &[f32],
    ) -> Result<Vec<f32>, NpuError> {
        if x.len() != weight.cols() || weight.rows() == 0 || weight.cols() == 0 {
            return Err(NpuError::Unsupported("quantized matvec shape mismatch".into()));
        }
        let resident = self.resident_weight(Self::weight_key_quantized(weight), true)?;
        let in_bytes = Self::f32_bytes(x);
        let input = self.ensure_scratch(SCRATCH_INPUT, in_bytes.len())?;
        self.write_bytes(input, &in_bytes)?;
        let out_len = weight.rows() * 4;
        let output = self.ensure_scratch(SCRATCH_OUTPUT, out_len)?;
        let desc = Self::quantized_desc(
            NpuOp::MatVecQuantized,
            weight.kind(),
            weight.rows(),
            weight.cols(),
        )?;
        let bytes = self.dispatch(desc, &[resident.tensor_id, input, output], output, out_len)?;
        Self::bytes_to_f32(&bytes)
    }

    fn miss(&mut self, error: &NpuError) {
        self.note_error(error);
        self.stats.fallbacks += 1;
    }
}

impl<T: NpuTransport, E: ComputeBackend> ComputeBackend for RknnBackend<T, E> {
    fn name(&self) -> &'static str {
        "rknn"
    }

    fn prepare_stage(&mut self, stage: &StageWeights<'_>) -> Result<(), InferError> {
        RknnBackend::prepare_stage(self, stage)
    }

    fn rms_norm(&mut self, x: &[f32], weight: &[f32], eps: f32) -> Result<Vec<f32>, InferError> {
        match self.try_rms_norm(x, weight, eps) {
            Ok(out) => Ok(out),
            Err(error) => {
                self.miss(&error);
                self.fallback.rms_norm(x, weight, eps)
            }
        }
    }

    fn matvec(
        &mut self,
        weight: &[f32],
        rows: usize,
        cols: usize,
        x: &[f32],
    ) -> Result<Vec<f32>, InferError> {
        match self.try_matvec(weight, rows, cols, x) {
            Ok(out) => Ok(out),
            Err(error) => {
                self.miss(&error);
                self.fallback.matvec(weight, rows, cols, x)
            }
        }
    }

    fn rope(
        &mut self,
        x: &mut [f32],
        n_heads: usize,
        pos: usize,
        theta: f32,
    ) -> Result<(), InferError> {
        match self.try_rope(x, n_heads, pos, theta) {
            Ok(values) => {
                if values.len() != x.len() {
                    let error = NpuError::Protocol("rope result width mismatch".into());
                    self.miss(&error);
                    return self.fallback.rope(x, n_heads, pos, theta);
                }
                x.copy_from_slice(&values);
                Ok(())
            }
            Err(error) => {
                self.miss(&error);
                self.fallback.rope(x, n_heads, pos, theta)
            }
        }
    }

    fn softmax(&mut self, x: &mut [f32]) -> Result<(), InferError> {
        match self.try_softmax(x) {
            Ok(values) => {
                if values.len() != x.len() {
                    let error = NpuError::Protocol("softmax result width mismatch".into());
                    self.miss(&error);
                    return self.fallback.softmax(x);
                }
                x.copy_from_slice(&values);
                Ok(())
            }
            Err(error) => {
                self.miss(&error);
                self.fallback.softmax(x)
            }
        }
    }

    fn silu_mul(&mut self, gate: &[f32], up: &[f32]) -> Result<Vec<f32>, InferError> {
        match self.try_silu_mul(gate, up) {
            Ok(out) => Ok(out),
            Err(error) => {
                self.miss(&error);
                self.fallback.silu_mul(gate, up)
            }
        }
    }

    fn quantized_dot(
        &mut self,
        weight: &QuantizedMatrix,
        row: usize,
        x: &[f32],
    ) -> Result<f32, InferError> {
        match self.try_quantized_dot(weight, row, x) {
            Ok(value) => Ok(value),
            Err(error) => {
                self.miss(&error);
                self.fallback.quantized_dot(weight, row, x)
            }
        }
    }

    fn matvec_quantized(
        &mut self,
        weight: &QuantizedMatrix,
        x: &[f32],
    ) -> Result<Vec<f32>, InferError> {
        match self.try_matvec_quantized(weight, x) {
            Ok(out) => Ok(out),
            Err(error) => {
                self.miss(&error);
                self.fallback.matvec_quantized(weight, x)
            }
        }
    }
}

/// The live compute-only backend when a local NPU namespace is open.
pub fn live_backend() -> Option<Box<dyn ComputeBackend>> {
    #[cfg(target_os = "r9")]
    {
        for base in [&b"/dev/gpu/npu"[..], &b"/n/#G/npu"[..], &b"#G/npu"[..]] {
            let transport = FsNpuTransport::with_base(StdNpuFs::new(), base);
            if let Ok(backend) = RknnBackend::new(transport) {
                return Some(Box::new(backend));
            }
        }
        None
    }
    #[cfg(not(target_os = "r9"))]
    {
        None
    }
}
