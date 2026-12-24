//! Layer assignment and activation framing for pipeline parallelism.
//!
//! [`StageRange::split`] cuts layers `0..L` into non-empty contiguous
//! stages, first stages one layer wider when the division is uneven.  A
//! boundary activation is an [`ActivationFrame`]: `seq_pos`, `dim`, the
//! hidden vector's little-endian `f32` bits, and a BLAKE3 tag over all of
//! it.  [`FrameChannel`] carries frames between stages in process
//! ([`MemoryChannel`]) or over a byte stream ([`StreamChannel`]), so the
//! same coordinator drives local and remote stages.

use std::collections::VecDeque;
use std::fmt;
use std::io::{Read, Write};
use std::sync::Arc;

use crypto::mac::blake3_hash;

use crate::model::{
    ComputeBackend, CpuBackend, GenerationConfig, InferError, KvCache, LlamaConfig, ModelWeights,
    NeonBackend, RvvImeBackend, Sampler, StageOutput, native_backend,
};

/// The activation frame's magic: `R9A1`.
pub const ACTIVATION_MAGIC: u32 = 0x5239_4131;
/// The frame's fixed header: magic, sequence position, width.
pub const ACTIVATION_HEADER: usize = 12;
/// The BLAKE3 tag's length.
pub const ACTIVATION_TAG: usize = 32;
/// The largest frame a receiver will allocate for.
pub const MAX_ACTIVATION_BYTES: usize = 64 * 1024 * 1024;

/// A contiguous layer range in a `n_layers`-deep model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageRange {
    /// The first layer.
    pub start: usize,
    /// One past the last layer.
    pub end: usize,
    /// The model's layer count.
    pub total: usize,
}

impl StageRange {
    /// The whole model as one stage.
    pub fn whole(n_layers: usize) -> StageRange {
        StageRange { start: 0, end: n_layers, total: n_layers }
    }

    /// How many layers the stage runs.
    pub fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// Whether the stage holds no layer.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether the stage starts at layer zero.
    pub fn is_first(&self) -> bool {
        self.start == 0
    }

    /// Whether the stage ends at the model's last layer.
    pub fn is_last(&self) -> bool {
        self.end == self.total
    }

    /// Refuse a range that does not lie in `0..n_layers`.
    pub fn validate(&self, n_layers: usize) -> Result<(), InferError> {
        if self.total != n_layers
            || self.start > self.end
            || self.end > n_layers
            || self.start == self.end
        {
            return Err(InferError::Pipeline(format!(
                "stage {}..{} of {} is not a range in a {n_layers}-layer model",
                self.start, self.end, self.total
            )));
        }
        Ok(())
    }

    /// Cut `0..n_layers` into `stages` contiguous, non-empty ranges.
    pub fn split(n_layers: usize, stages: usize) -> Result<Vec<StageRange>, InferError> {
        if n_layers == 0 {
            return Err(InferError::Pipeline("a model needs at least one layer".into()));
        }
        if stages == 0 || stages > n_layers {
            return Err(InferError::Pipeline(format!(
                "{stages} stages cannot cover {n_layers} layers without an empty stage"
            )));
        }
        let base = n_layers / stages;
        let remainder = n_layers % stages;
        let mut ranges = Vec::with_capacity(stages);
        let mut start = 0usize;
        for index in 0..stages {
            let width = base + usize::from(index < remainder);
            ranges.push(StageRange { start, end: start + width, total: n_layers });
            start += width;
        }
        Ok(ranges)
    }

    /// Cut `0..n_layers` proportionally to each board's compute weight.
    ///
    /// Every stage gets at least one layer, layer counts are allocated by
    /// the largest-remainder method (ties go to the earlier board), and
    /// the resulting ranges tile `0..n_layers` contiguously in board order.
    pub fn split_weighted(n_layers: usize, weights: &[u32]) -> Result<Vec<StageRange>, InferError> {
        if n_layers == 0 {
            return Err(InferError::Pipeline("a model needs at least one layer".into()));
        }
        if weights.is_empty() {
            return Err(InferError::Pipeline("a weighted split needs at least one board".into()));
        }
        if weights.len() > n_layers {
            return Err(InferError::Pipeline(format!(
                "{} boards cannot cover {n_layers} layers without an empty stage",
                weights.len()
            )));
        }
        if weights.contains(&0) {
            return Err(InferError::Pipeline("board weights must be positive".into()));
        }
        let total: u128 = weights.iter().map(|&weight| u128::from(weight)).sum();
        let stages = weights.len();
        let mut counts = vec![0usize; stages];
        let mut remainders = vec![0u128; stages];
        let mut assigned = 0usize;
        for index in 0..stages {
            let numerator = (n_layers as u128) * u128::from(weights[index]);
            counts[index] = (numerator / total) as usize;
            remainders[index] = numerator % total;
            assigned += counts[index];
        }
        let mut order: Vec<usize> = (0..stages).collect();
        order.sort_by(|&left, &right| {
            remainders[right].cmp(&remainders[left]).then_with(|| left.cmp(&right))
        });
        let leftover = n_layers - assigned;
        for index in order.into_iter().take(leftover) {
            counts[index] += 1;
        }
        for index in 0..stages {
            if counts[index] == 0 {
                let donor = (0..stages)
                    .filter(|&candidate| counts[candidate] > 1)
                    .max_by(|&left, &right| {
                        counts[left].cmp(&counts[right]).then_with(|| right.cmp(&left))
                    })
                    .ok_or_else(|| {
                        InferError::Pipeline(
                            "weighted split cannot give every board a layer".into(),
                        )
                    })?;
                counts[donor] -= 1;
                counts[index] = 1;
            }
        }
        let mut ranges = Vec::with_capacity(stages);
        let mut start = 0usize;
        for width in counts {
            ranges.push(StageRange { start, end: start + width, total: n_layers });
            start += width;
        }
        Ok(ranges)
    }
}

/// The architecture class of a cluster board.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClusterArch {
    /// ARMv8.2-A (`NeonBackend`).
    Aarch64,
    /// SpacemiT K1 RVV 1.0 plus IME (`RvvImeBackend`).
    Riscv64,
    /// An x86-64 host (scalar reference backend).
    X86_64,
    /// Any other scalar-only target.
    Scalar,
}

impl ClusterArch {
    /// Construct the compute backend selected for this architecture.
    pub fn backend(self) -> Box<dyn ComputeBackend> {
        match self {
            ClusterArch::Aarch64 => Box::new(NeonBackend::new()),
            ClusterArch::Riscv64 => Box::new(RvvImeBackend::new()),
            ClusterArch::X86_64 | ClusterArch::Scalar => Box::new(CpuBackend),
        }
    }

    /// The backend name this architecture selects.
    pub fn backend_name(self) -> &'static str {
        match self {
            ClusterArch::Aarch64 => "neon",
            ClusterArch::Riscv64 => "rvv-ime",
            ClusterArch::X86_64 | ClusterArch::Scalar => "cpu",
        }
    }
}

/// One board in a heterogeneous pipeline cluster.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClusterBoard {
    /// Stable board name for schedules and logs.
    pub name: String,
    /// The board's architecture class.
    pub arch: ClusterArch,
    /// Relative layer budget (positive).
    pub weight: u32,
}

impl ClusterBoard {
    /// Describe one board.
    pub fn new(name: impl Into<String>, arch: ClusterArch, weight: u32) -> ClusterBoard {
        ClusterBoard { name: name.into(), arch, weight }
    }

    /// The Orange Pi 5 Pro: 2.4 GHz Cortex-A76 cluster, ARMv8.2 dotprod.
    pub fn orangepi5pro() -> ClusterBoard {
        ClusterBoard::new("orangepi5pro", ClusterArch::Aarch64, 2)
    }

    /// A named Orange Pi RV2: 1.6 GHz SpacemiT X60 cores with RVV/IME.
    pub fn orangepi_rv2(name: impl Into<String>) -> ClusterBoard {
        ClusterBoard::new(name, ClusterArch::Riscv64, 1)
    }

    /// The canonical three-board sprint cluster: one aarch64 Orange Pi 5
    /// Pro (weight 2) and two riscv64 Orange Pi RV2 boards (weight 1 each).
    pub fn three_board_cluster() -> Vec<ClusterBoard> {
        vec![
            ClusterBoard::orangepi5pro(),
            ClusterBoard::orangepi_rv2("orangepi-rv2-0"),
            ClusterBoard::orangepi_rv2("orangepi-rv2-1"),
        ]
    }
}

/// A board's assigned contiguous layer range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageAssignment {
    /// The board's name.
    pub board: String,
    /// The board's architecture.
    pub arch: ClusterArch,
    /// The board's compute weight.
    pub weight: u32,
    /// The layers the board owns.
    pub range: StageRange,
}

/// Compute the heterogeneous layer schedule for a cluster.
pub fn plan_cluster(
    n_layers: usize,
    boards: &[ClusterBoard],
) -> Result<Vec<StageAssignment>, InferError> {
    let weights: Vec<u32> = boards.iter().map(|board| board.weight).collect();
    let ranges = StageRange::split_weighted(n_layers, &weights)?;
    Ok(boards
        .iter()
        .zip(ranges)
        .map(|(board, range)| StageAssignment {
            board: board.name.clone(),
            arch: board.arch,
            weight: board.weight,
            range,
        })
        .collect())
}

/// A hidden state crossing a stage boundary.
#[derive(Clone, Debug, PartialEq)]
pub struct ActivationFrame {
    /// The position in the sequence the hidden state is for.
    pub seq_pos: u32,
    /// The hidden width.
    pub dim: u32,
    /// The hidden values.
    pub data: Vec<f32>,
}

impl ActivationFrame {
    /// Build a frame, refusing an empty or oversized vector.
    pub fn new(seq_pos: u32, data: Vec<f32>) -> Result<ActivationFrame, InferError> {
        let dim = u32::try_from(data.len())
            .map_err(|_| InferError::Pipeline("activation is too wide".into()))?;
        if dim == 0 {
            return Err(InferError::Pipeline("activation is empty".into()));
        }
        Ok(ActivationFrame { seq_pos, dim, data })
    }

    /// The frame's deterministic bytes: header, values, BLAKE3 tag.
    pub fn encode(&self) -> Result<Vec<u8>, InferError> {
        if self.data.len() != self.dim as usize {
            return Err(InferError::Pipeline("activation width disagrees with its dim".into()));
        }
        let body_len = ACTIVATION_HEADER
            .checked_add(self.data.len() * 4)
            .ok_or_else(|| InferError::Pipeline("activation length overflows".into()))?;
        if body_len + ACTIVATION_TAG > MAX_ACTIVATION_BYTES {
            return Err(InferError::Pipeline("activation is too large to frame".into()));
        }
        let mut out = Vec::with_capacity(body_len + ACTIVATION_TAG);
        out.extend_from_slice(&ACTIVATION_MAGIC.to_le_bytes());
        out.extend_from_slice(&self.seq_pos.to_le_bytes());
        out.extend_from_slice(&self.dim.to_le_bytes());
        for value in &self.data {
            out.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        let tag = blake3_hash(&out);
        out.extend_from_slice(&tag);
        Ok(out)
    }

    /// Parse and verify a frame.
    pub fn decode(bytes: &[u8]) -> Result<ActivationFrame, InferError> {
        if bytes.len() < ACTIVATION_HEADER + ACTIVATION_TAG {
            return Err(InferError::Pipeline("activation frame is truncated".into()));
        }
        if bytes.len() > MAX_ACTIVATION_BYTES {
            return Err(InferError::Pipeline("activation frame is too large".into()));
        }
        let magic = read_u32(bytes, 0)?;
        if magic != ACTIVATION_MAGIC {
            return Err(InferError::Pipeline("activation frame has the wrong magic".into()));
        }
        let seq_pos = read_u32(bytes, 4)?;
        let dim = read_u32(bytes, 8)?;
        let values_len = (dim as usize)
            .checked_mul(4)
            .ok_or_else(|| InferError::Pipeline("activation width overflows".into()))?;
        let body_len = ACTIVATION_HEADER
            .checked_add(values_len)
            .ok_or_else(|| InferError::Pipeline("activation length overflows".into()))?;
        let expected = body_len + ACTIVATION_TAG;
        if bytes.len() != expected {
            return Err(InferError::Pipeline(
                "activation frame length disagrees with its dim".into(),
            ));
        }
        let tag = blake3_hash(&bytes[..body_len]);
        if tag != bytes[body_len..] {
            return Err(InferError::Pipeline("activation frame fails its BLAKE3 tag".into()));
        }
        let mut data = Vec::with_capacity(dim as usize);
        for index in 0..dim as usize {
            let at = ACTIVATION_HEADER + index * 4;
            data.push(f32::from_bits(read_u32(bytes, at)?));
        }
        Ok(ActivationFrame { seq_pos, dim, data })
    }

    /// The tag this frame's bytes carry.
    pub fn digest(&self) -> Result<[u8; 32], InferError> {
        let bytes = self.encode()?;
        let at = bytes.len() - ACTIVATION_TAG;
        let mut tag = [0u8; 32];
        tag.copy_from_slice(&bytes[at..]);
        Ok(tag)
    }
}

fn read_u32(bytes: &[u8], at: usize) -> Result<u32, InferError> {
    let end = at + 4;
    let slice =
        bytes.get(at..end).ok_or_else(|| InferError::Pipeline("frame is truncated".into()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// A stage boundary: frames in one direction.
pub trait FrameChannel {
    /// Send one frame.
    fn send(&mut self, frame: &ActivationFrame) -> Result<(), InferError>;
    /// Receive the next frame, or `None` at end of stream.
    fn recv(&mut self) -> Result<Option<ActivationFrame>, InferError>;
}

/// An in-process channel that frames are encoded through, as a network
/// channel would.
#[derive(Default)]
pub struct MemoryChannel {
    queue: VecDeque<Vec<u8>>,
}

impl MemoryChannel {
    /// An empty channel.
    pub fn new() -> MemoryChannel {
        MemoryChannel { queue: VecDeque::new() }
    }

    /// How many frames are queued.
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// Whether no frame is queued.
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

impl FrameChannel for MemoryChannel {
    fn send(&mut self, frame: &ActivationFrame) -> Result<(), InferError> {
        self.queue.push_back(frame.encode()?);
        Ok(())
    }

    fn recv(&mut self) -> Result<Option<ActivationFrame>, InferError> {
        match self.queue.pop_front() {
            Some(bytes) => Ok(Some(ActivationFrame::decode(&bytes)?)),
            None => Ok(None),
        }
    }
}

/// A frame channel over any byte stream pair: a 4-byte length and the
/// frame's own verified bytes.
pub struct StreamChannel<W: Write, R: Read> {
    writer: W,
    reader: R,
}

impl<W: Write, R: Read> StreamChannel<W, R> {
    /// Wrap the two directions.
    pub fn new(writer: W, reader: R) -> StreamChannel<W, R> {
        StreamChannel { writer, reader }
    }

    /// Take the two directions back.
    pub fn into_parts(self) -> (W, R) {
        (self.writer, self.reader)
    }
}

impl<W: Write, R: Read> FrameChannel for StreamChannel<W, R> {
    fn send(&mut self, frame: &ActivationFrame) -> Result<(), InferError> {
        let bytes = frame.encode()?;
        let len = u32::try_from(bytes.len()).map_err(|_| {
            InferError::Pipeline("activation frame is too long for the stream".into())
        })?;
        self.writer.write_all(&len.to_le_bytes())?;
        self.writer.write_all(&bytes)?;
        self.writer.flush()?;
        Ok(())
    }

    fn recv(&mut self) -> Result<Option<ActivationFrame>, InferError> {
        let mut head = [0u8; 4];
        match self.reader.read_exact(&mut head) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let len = u32::from_le_bytes(head) as usize;
        if len == 0 || len > MAX_ACTIVATION_BYTES {
            return Err(InferError::Pipeline("activation stream names a bad length".into()));
        }
        let mut bytes = vec![0u8; len];
        self.reader.read_exact(&mut bytes)?;
        Ok(Some(ActivationFrame::decode(&bytes)?))
    }
}

/// One pipeline stage: its layers, its KV cache and its backend.
pub struct PipelineStage {
    model: Arc<ModelWeights>,
    range: StageRange,
    backend: Box<dyn ComputeBackend>,
    kv: KvCache,
}

impl PipelineStage {
    /// Build a stage from a model view.
    pub fn new(
        model: Arc<ModelWeights>,
        range: StageRange,
        backend: Box<dyn ComputeBackend>,
    ) -> Result<PipelineStage, InferError> {
        range.validate(model.config.n_layers)?;
        let kv = KvCache::new(model.config, range.len())?;
        let mut backend = backend;
        let view = model.stage_view(range)?;
        backend.prepare_stage(&view)?;
        Ok(PipelineStage { model, range, backend, kv })
    }

    /// The layers this stage owns.
    pub fn range(&self) -> StageRange {
        self.range
    }

    /// The compute backend's name.
    pub fn backend_name(&self) -> &'static str {
        self.backend.name()
    }

    fn reset(&mut self) {
        self.kv.reset();
    }

    fn forward_token(&mut self, token: u32, pos: usize) -> Result<StageOutput, InferError> {
        let view = self.model.stage_view(self.range)?;
        view.forward(&mut self.kv, self.backend.as_mut(), token, pos)
    }

    fn forward_frame(
        &mut self,
        frame: ActivationFrame,
        pos: usize,
    ) -> Result<StageOutput, InferError> {
        if frame.seq_pos as usize != pos {
            return Err(InferError::Pipeline(format!(
                "frame is for position {} where {pos} was expected",
                frame.seq_pos
            )));
        }
        if frame.dim as usize != self.model.config.hidden {
            return Err(InferError::Pipeline("frame width disagrees with the model".into()));
        }
        let view = self.model.stage_view(self.range)?;
        view.forward_hidden(&mut self.kv, self.backend.as_mut(), frame.data, pos)
    }
}

/// The coordinator: stages plus the channel between each pair.
pub struct Pipeline {
    stages: Vec<PipelineStage>,
    channels: Vec<Box<dyn FrameChannel>>,
    config: LlamaConfig,
    pos: usize,
}

impl Pipeline {
    /// Assemble a pipeline.  The ranges must tile `0..L` in order.
    pub fn new(
        model: Arc<ModelWeights>,
        ranges: Vec<StageRange>,
        backends: Vec<Box<dyn ComputeBackend>>,
        channels: Vec<Box<dyn FrameChannel>>,
    ) -> Result<Pipeline, InferError> {
        let config = model.config;
        if ranges.is_empty() {
            return Err(InferError::Pipeline("a pipeline needs a stage".into()));
        }
        if ranges.len() != backends.len() {
            return Err(InferError::Pipeline("every stage needs one backend".into()));
        }
        if channels.len() + 1 != ranges.len() {
            return Err(InferError::Pipeline("a pipeline needs one channel per boundary".into()));
        }
        let mut expected = 0usize;
        let mut stages = Vec::with_capacity(ranges.len());
        for (range, backend) in ranges.into_iter().zip(backends) {
            if range.start != expected || range.total != config.n_layers {
                return Err(InferError::Pipeline("stage ranges do not tile the model".into()));
            }
            expected = range.end;
            stages.push(PipelineStage::new(Arc::clone(&model), range, backend)?);
        }
        if expected != config.n_layers {
            return Err(InferError::Pipeline("stage ranges do not reach the LM head".into()));
        }
        Ok(Pipeline { stages, channels, config, pos: 0 })
    }

    /// The single-stage form: the reference path a split must reproduce.
    pub fn single(
        model: Arc<ModelWeights>,
        backend: Box<dyn ComputeBackend>,
    ) -> Result<Pipeline, InferError> {
        let total = model.config.n_layers;
        Pipeline::new(model, vec![StageRange::whole(total)], vec![backend], Vec::new())
    }

    /// Split the model over `stages` CPU backends with in-process channels.
    pub fn split_cpu(model: Arc<ModelWeights>, stages: usize) -> Result<Pipeline, InferError> {
        let ranges = StageRange::split(model.config.n_layers, stages)?;
        let backends: Vec<Box<dyn ComputeBackend>> =
            (0..stages).map(|_| Box::new(CpuBackend) as Box<dyn ComputeBackend>).collect();
        let channels: Vec<Box<dyn FrameChannel>> =
            (1..stages).map(|_| Box::new(MemoryChannel::new()) as Box<dyn FrameChannel>).collect();
        Pipeline::new(model, ranges, backends, channels)
    }

    /// Split the model over `stages` native backends with in-process
    /// channels.  Each stage selects its architecture's backend through
    /// the compile-time `target_arch` dispatch, with scalar fallback.
    pub fn split_native(model: Arc<ModelWeights>, stages: usize) -> Result<Pipeline, InferError> {
        let ranges = StageRange::split(model.config.n_layers, stages)?;
        let backends: Vec<Box<dyn ComputeBackend>> =
            (0..stages).map(|_| native_backend()).collect();
        let channels: Vec<Box<dyn FrameChannel>> =
            (1..stages).map(|_| Box::new(MemoryChannel::new()) as Box<dyn FrameChannel>).collect();
        Pipeline::new(model, ranges, backends, channels)
    }

    /// Split the model by explicit board weights over CPU backends.
    pub fn split_weighted_cpu(
        model: Arc<ModelWeights>,
        weights: &[u32],
    ) -> Result<Pipeline, InferError> {
        let ranges = StageRange::split_weighted(model.config.n_layers, weights)?;
        let backends: Vec<Box<dyn ComputeBackend>> =
            (0..ranges.len()).map(|_| Box::new(CpuBackend) as Box<dyn ComputeBackend>).collect();
        let channels: Vec<Box<dyn FrameChannel>> = (1..ranges.len())
            .map(|_| Box::new(MemoryChannel::new()) as Box<dyn FrameChannel>)
            .collect();
        Pipeline::new(model, ranges, backends, channels)
    }

    /// Plan and assemble a heterogeneous cluster pipeline.
    ///
    /// The layers are partitioned proportionally to each board's weight
    /// (largest-remainder, contiguous in board order) and each stage gets
    /// the backend its architecture selects (`NeonBackend` for aarch64,
    /// `RvvImeBackend` for riscv64, scalar otherwise) over in-process
    /// channels.
    pub fn split_cluster(
        model: Arc<ModelWeights>,
        boards: &[ClusterBoard],
    ) -> Result<Pipeline, InferError> {
        let assignments = plan_cluster(model.config.n_layers, boards)?;
        let ranges: Vec<StageRange> = assignments.iter().map(|item| item.range).collect();
        let backends: Vec<Box<dyn ComputeBackend>> =
            assignments.iter().map(|item| item.arch.backend()).collect();
        let channels: Vec<Box<dyn FrameChannel>> = (1..assignments.len())
            .map(|_| Box::new(MemoryChannel::new()) as Box<dyn FrameChannel>)
            .collect();
        Pipeline::new(model, ranges, backends, channels)
    }

    /// The model's hyperparameters.
    pub fn config(&self) -> LlamaConfig {
        self.config
    }

    /// The stages, outermost first.
    pub fn stages(&self) -> &[PipelineStage] {
        &self.stages
    }

    /// The position the next call will run.
    pub fn position(&self) -> usize {
        self.pos
    }

    /// Forget every cached position.
    pub fn reset(&mut self) {
        for stage in &mut self.stages {
            stage.reset();
        }
        self.pos = 0;
    }

    /// Run one token through every stage and return the last stage's
    /// logits.  The activation at each boundary is encoded and checked,
    /// exactly as a remote stage would receive it.
    pub fn forward(&mut self, token: u32) -> Result<Vec<f32>, InferError> {
        if self.pos >= self.config.max_seq {
            return Err(InferError::Sequence("the pipeline's KV window is full".into()));
        }
        let pos = self.pos;
        let mut output = self.stages[0].forward_token(token, pos)?;
        for index in 1..self.stages.len() {
            if output.logits.is_some() {
                return Err(InferError::Pipeline("a non-final stage produced logits".into()));
            }
            let frame = ActivationFrame::new(pos as u32, output.hidden)?;
            let channel = &mut self.channels[index - 1];
            channel.send(&frame)?;
            let received = channel
                .recv()?
                .ok_or_else(|| InferError::Pipeline("stage channel closed early".into()))?;
            output = self.stages[index].forward_frame(received, pos)?;
        }
        self.pos += 1;
        output
            .logits
            .ok_or_else(|| InferError::Pipeline("the last stage produced no logits".into()))
    }

    /// The logits after a whole prompt.
    pub fn logits_for(&mut self, prompt: &[u32]) -> Result<Vec<f32>, InferError> {
        if prompt.is_empty() {
            return Err(InferError::Sequence("the prompt is empty".into()));
        }
        self.reset();
        let mut logits = Vec::new();
        for token in prompt {
            logits = self.forward(*token)?;
        }
        Ok(logits)
    }

    /// Greedy or nucleus generation from a prompt, stopping at EOS.
    pub fn generate(
        &mut self,
        prompt: &[u32],
        config: &mut GenerationConfig,
        eos: Option<u32>,
    ) -> Result<Vec<u32>, InferError> {
        if prompt.is_empty() {
            return Err(InferError::Sequence("the prompt is empty".into()));
        }
        let mut logits = self.logits_for(prompt)?;
        let mut generated = Vec::new();
        let mut sampler: Sampler = config.sampler;
        while generated.len() < config.max_tokens {
            let next = sampler.sample(&logits)?;
            generated.push(next);
            if Some(next) == eos {
                break;
            }
            if generated.len() >= config.max_tokens {
                break;
            }
            logits = self.forward(next)?;
        }
        Ok(generated)
    }
}

impl fmt::Debug for PipelineStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PipelineStage")
            .field("range", &self.range)
            .field("backend", &self.backend.name())
            .field("cached", &self.kv.len())
            .finish()
    }
}

impl fmt::Debug for Pipeline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pipeline")
            .field("stages", &self.stages)
            .field("boundaries", &self.channels.len())
            .field("position", &self.pos)
            .finish()
    }
}
