mod common;

use std::io::Cursor;
use std::sync::Arc;

use r9_infer::model::{CpuBackend, GenerationConfig, LlamaConfig, ModelWeights, Sampler};
use r9_infer::pipeline::{
    ACTIVATION_HEADER, ACTIVATION_TAG, ActivationFrame, FrameChannel, MemoryChannel, Pipeline,
    StageRange, StreamChannel,
};

fn tiny_config() -> LlamaConfig {
    LlamaConfig {
        n_layers: 2,
        n_heads: 2,
        n_kv_heads: 1,
        hidden: 8,
        ffn: 16,
        vocab: 32,
        max_seq: 16,
        norm_eps: 1e-5,
        rope_theta: 10_000.0,
    }
}

#[test]
fn stage_ranges_tile_every_layer() {
    assert_eq!(
        StageRange::split(2, 2).unwrap(),
        vec![StageRange { start: 0, end: 1, total: 2 }, StageRange { start: 1, end: 2, total: 2 },]
    );
    assert_eq!(
        StageRange::split(5, 2).unwrap(),
        vec![StageRange { start: 0, end: 3, total: 5 }, StageRange { start: 3, end: 5, total: 5 },]
    );
    assert_eq!(
        StageRange::split(5, 3).unwrap(),
        vec![
            StageRange { start: 0, end: 2, total: 5 },
            StageRange { start: 2, end: 4, total: 5 },
            StageRange { start: 4, end: 5, total: 5 },
        ]
    );
    for stages in 1..=8 {
        let ranges = StageRange::split(8, stages).unwrap();
        assert_eq!(ranges.first().unwrap().start, 0);
        assert_eq!(ranges.last().unwrap().end, 8);
        assert!(ranges.windows(2).all(|pair| pair[0].end == pair[1].start));
        assert!(ranges.iter().all(|range| !range.is_empty()));
    }
    assert!(StageRange::split(0, 1).is_err());
    assert!(StageRange::split(2, 0).is_err());
    assert!(StageRange::split(2, 3).is_err());
}

#[test]
fn activation_frames_are_deterministic_and_tagged() {
    let frame = ActivationFrame::new(7, vec![1.0, -2.5, 0.25, -0.0]).unwrap();
    let bytes = frame.encode().unwrap();
    assert_eq!(&bytes[..4], &0x5239_4131u32.to_le_bytes());
    assert_eq!(bytes.len(), ACTIVATION_HEADER + 16 + ACTIVATION_TAG);
    let decoded = ActivationFrame::decode(&bytes).unwrap();
    assert_eq!(decoded, frame);
    assert_eq!(decoded.digest().unwrap(), frame.digest().unwrap());
    assert_eq!(frame.encode().unwrap(), bytes);

    let mut tampered = bytes.clone();
    tampered[ACTIVATION_HEADER + 1] ^= 0x01;
    let error = ActivationFrame::decode(&tampered).unwrap_err().to_string();
    assert!(error.contains("BLAKE3"), "{error}");

    let mut magic = bytes.clone();
    magic[0] ^= 0x01;
    assert!(ActivationFrame::decode(&magic).is_err());

    let mut short = bytes.clone();
    short.truncate(ACTIVATION_HEADER + ACTIVATION_TAG - 1);
    assert!(ActivationFrame::decode(&short).is_err());

    let mut extra = bytes.clone();
    extra.push(0);
    assert!(ActivationFrame::decode(&extra).is_err());

    assert!(ActivationFrame::new(0, Vec::new()).is_err());
}

#[test]
fn memory_and_stream_channels_carry_identical_frames() {
    let frame = ActivationFrame::new(3, vec![0.5, 1.5, -4.0]).unwrap();
    let mut memory = MemoryChannel::new();
    assert!(memory.is_empty());
    memory.send(&frame).unwrap();
    assert_eq!(memory.len(), 1);
    assert_eq!(memory.recv().unwrap(), Some(frame.clone()));
    assert_eq!(memory.recv().unwrap(), None);

    let mut outbound = StreamChannel::new(Vec::new(), Cursor::new(Vec::new()));
    outbound.send(&frame).unwrap();
    let (wire, _) = outbound.into_parts();
    let mut inbound = StreamChannel::new(Vec::new(), Cursor::new(wire));
    assert_eq!(inbound.recv().unwrap(), Some(frame));
    assert_eq!(inbound.recv().unwrap(), None);
}

#[test]
fn two_stage_pipeline_matches_single_node_bit_for_bit() {
    let model = Arc::new(ModelWeights::synthetic(tiny_config(), 0x1234).unwrap());
    let mut single = Pipeline::single(Arc::clone(&model), Box::new(CpuBackend)).unwrap();
    let mut split = Pipeline::split_cpu(Arc::clone(&model), 2).unwrap();
    assert_eq!(single.stages().len(), 1);
    assert_eq!(split.stages().len(), 2);
    assert_eq!(split.stages()[0].range(), StageRange { start: 0, end: 1, total: 2 });
    assert_eq!(split.stages()[1].range(), StageRange { start: 1, end: 2, total: 2 });

    let prompt = vec![1u32, 5, 9, 3];
    let single_logits = single.logits_for(&prompt).unwrap();
    let split_logits = split.logits_for(&prompt).unwrap();
    assert_eq!(single_logits.len(), 32);
    assert_eq!(single_logits.len(), split_logits.len());
    for (index, (left, right)) in single_logits.iter().zip(&split_logits).enumerate() {
        assert_eq!(left.to_bits(), right.to_bits(), "logit {index} differs");
    }
    assert_eq!(single.position(), prompt.len());
    assert_eq!(split.position(), prompt.len());

    let mut first = GenerationConfig { max_tokens: 6, sampler: Sampler::default() };
    let mut second = GenerationConfig { max_tokens: 6, sampler: Sampler::default() };
    let single_tokens = single.generate(&prompt, &mut first, None).unwrap();
    let split_tokens = split.generate(&prompt, &mut second, None).unwrap();
    assert_eq!(single_tokens, split_tokens);
    assert_eq!(single_tokens.len(), 6);
    assert!(single_tokens.iter().all(|token| *token < 32));

    // A second run on the same pipelines is deterministic too.
    let again = single.logits_for(&prompt).unwrap();
    for (left, right) in single_logits.iter().zip(&again) {
        assert_eq!(left.to_bits(), right.to_bits());
    }
}

#[test]
fn split_pipeline_matches_single_node_and_sampling() {
    let model = Arc::new(ModelWeights::synthetic(tiny_config(), 0xfeed).unwrap());
    let mut single = Pipeline::single(Arc::clone(&model), Box::new(CpuBackend)).unwrap();
    let mut split = Pipeline::split_cpu(Arc::clone(&model), 2).unwrap();
    let prompt = vec![3u32, 1, 4, 1, 5];
    let a = single.logits_for(&prompt).unwrap();
    let b = split.logits_for(&prompt).unwrap();
    for (left, right) in a.iter().zip(&b) {
        assert_eq!(left.to_bits(), right.to_bits());
    }

    let mut config = GenerationConfig {
        max_tokens: 5,
        sampler: Sampler { temperature: 0.8, top_p: 0.9, seed: 99 },
    };
    let mut other = GenerationConfig {
        max_tokens: 5,
        sampler: Sampler { temperature: 0.8, top_p: 0.9, seed: 99 },
    };
    let left = single.generate(&prompt, &mut config, None).unwrap();
    let right = split.generate(&prompt, &mut other, None).unwrap();
    assert_eq!(left, right);
    assert!(left.iter().all(|token| *token < 32));
}

#[test]
fn non_tiling_pipelines_are_refused() {
    let model = Arc::new(ModelWeights::synthetic(tiny_config(), 7).unwrap());
    let ranges = vec![StageRange { start: 0, end: 1, total: 2 }];
    let error = Pipeline::new(Arc::clone(&model), ranges, vec![Box::new(CpuBackend)], Vec::new())
        .unwrap_err();
    assert!(error.to_string().contains("do not reach"));

    let ranges =
        vec![StageRange { start: 0, end: 1, total: 2 }, StageRange { start: 1, end: 2, total: 2 }];
    let error = Pipeline::new(
        Arc::clone(&model),
        ranges,
        vec![Box::new(CpuBackend), Box::new(CpuBackend)],
        Vec::new(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("one channel"));
}
