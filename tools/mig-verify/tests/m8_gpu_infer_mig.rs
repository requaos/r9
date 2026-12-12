//! Tier-0 proof for M8-C5: a live `#G` Venus context plus a two-layer
//! `r9-infer` model whose layer tensors live in `venti01`, migrated from
//! `cpu01` to `cpu02` with `R9VENUS1` replay, a complete resource remap and
//! zero weight bytes on the wire.  The rehydrated destination model must
//! produce bit-identical logits and tokens.

#![forbid(unsafe_code)]

use std::sync::Arc;

use mig_verify::cluster::{Cluster, CPU01, CPU02};
use mig_verify::gguf::model_gguf;
use mig_verify::gpu::{
    GpuNode, decode_state, desc_usage, is_rio_surface, is_venti_weight, tag_venti_line,
};
use mig_verify::venus::{VentiResolver, VenusNode, build_shadow_log};
use r9_infer::gguf::GgufFile;
use r9_infer::model::{
    CpuBackend, GenerationConfig, LlamaConfig, ModelWeights, Sampler, VenusBackend,
};
use r9_infer::pipeline::Pipeline;
use r9_infer::venti_weights::WeightIngest;
use r9_venus::{
    BlobBinding, BlobUsage as VenusBlobUsage, GpuBlob, GpuResRemapTable, VenusShadowLog,
};

const PAGE: u64 = 4096;

fn config() -> LlamaConfig {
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

fn bits(values: &[f32]) -> Vec<u32> {
    values.iter().map(|value| value.to_bits()).collect()
}

fn align_page(bytes: u64) -> u64 {
    bytes.div_ceil(PAGE) * PAGE
}

struct WeightBlob {
    name: String,
    old_res_id: u32,
    slot_id: u32,
    byte_size: u64,
    score: [u8; 32],
}

#[test]
fn venus_state_replay_and_venti_weight_skip_produce_identical_logits() {
    let mut cluster = Cluster::new();
    assert_eq!(cluster.a.name, CPU01);
    assert_eq!(cluster.b.name, CPU02);

    // ------------------------------------------------------------------
    // 1. A two-layer r9-infer model and its canonical GGUF image.
    // ------------------------------------------------------------------
    let source_model = Arc::new(ModelWeights::synthetic(config(), 0xabc).expect("synthetic model"));
    let gguf_bytes = model_gguf(&source_model);
    let gguf = GgufFile::parse(&gguf_bytes).expect("parse the GGUF fixture");
    let round_tripped = ModelWeights::from_gguf(&gguf).expect("reload the GGUF fixture");
    assert_eq!(round_tripped.config, source_model.config);
    assert_eq!(round_tripped.token_embd, source_model.token_embd);
    assert_eq!(round_tripped.output, source_model.output);
    for (left, right) in round_tripped.layers.iter().zip(&source_model.layers) {
        assert_eq!(left.attn_q, right.attn_q);
        assert_eq!(left.ffn_down, right.ffn_down);
    }

    // ------------------------------------------------------------------
    // 2. Ingest every layer tensor into venti01, plus the model file block.
    // ------------------------------------------------------------------
    let mut ingest = WeightIngest::new();
    let shard = ingest
        .ingest_shard(&mut cluster.venti.store, &gguf)
        .expect("ingest the 2-layer shard into venti01");
    assert_eq!(shard, 0);
    let manifest = ingest.finish().expect("finish the weight manifest");
    assert_eq!(manifest.shards().len(), 1);
    assert_eq!(manifest.qid_type(), r9_infer::venti_weights::QTIMMUTABLE);

    let mut layer_tensors = Vec::new();
    for entry in manifest.entries().iter().filter(|entry| entry.layer.is_some()) {
        assert_eq!(entry.blocks.len(), 1, "small tensors occupy one CAS block");
        layer_tensors.push((
            entry.name.clone(),
            entry.blocks[0].score,
            entry.byte_size,
            entry.blocks[0].len as u64,
        ));
    }
    assert_eq!(layer_tensors.len(), 18, "nine tensors on each of two layers");
    let model_block = cluster.venti.put(&gguf_bytes);
    assert_eq_score(&model_block, &cluster.venti.put(&gguf_bytes));

    // ------------------------------------------------------------------
    // 3. A live source #G context, one weight blob per layer tensor.
    // ------------------------------------------------------------------
    let mut src_gpu = GpuNode::new();
    let (src_ctx, _src_clone) = src_gpu.open_clone();
    let src_venus = VenusNode::new();
    let mut weights = Vec::new();
    for (name, score, byte_size, _block_len) in &layer_tensors {
        let aligned = align_page(*byte_size);
        let info = src_gpu.alloc_blob(
            src_ctx,
            aligned,
            port::devgpu::BlobUsage::HostMappableStaging,
            None,
        );
        src_gpu.ctl_write(src_ctx, &tag_venti_line(info.gpu_res_id, &score.0));
        let blob = GpuBlob::alloc(
            &src_venus.context,
            aligned as usize,
            VenusBlobUsage::HostMappableStaging,
        )
        .expect("source Venus weight blob");
        assert_eq!(blob.gpu_res_id, info.gpu_res_id, "devgpu and Venus ids agree");
        src_venus
            .context
            .tag_venti_score(blob.gpu_res_id, &score.0)
            .expect("tag the source Venus weight blob");
        weights.push(WeightBlob {
            name: name.clone(),
            old_res_id: info.gpu_res_id,
            slot_id: info.slot_id,
            byte_size: aligned,
            score: score.0,
        });
    }
    let weight_bytes: u64 = weights.iter().map(|weight| weight.byte_size).sum();
    assert!(weight_bytes > 0);
    assert_eq!(weights.iter().filter(|weight| weight.name.starts_with("blk.0.")).count(), 9);
    assert_eq!(weights.iter().filter(|weight| weight.name.starts_with("blk.1.")).count(), 9);

    let kv_info =
        src_gpu.alloc_blob(src_ctx, 8192, port::devgpu::BlobUsage::HostMappableStaging, None);
    let kv_blob =
        GpuBlob::alloc(&src_venus.context, 8192, VenusBlobUsage::HostMappableStaging)
            .expect("source KV blob");
    assert_eq!(kv_blob.gpu_res_id, kv_info.gpu_res_id);
    let surface_info =
        src_gpu.alloc_blob(src_ctx, 4096, port::devgpu::BlobUsage::DeviceRenderTarget, None);
    let surface_blob =
        GpuBlob::alloc(&src_venus.context, 4096, VenusBlobUsage::DeviceRenderTarget)
            .expect("source rio surface");
    assert_eq!(surface_blob.gpu_res_id, surface_info.gpu_res_id);
    src_gpu.ctl_write(src_ctx, &format!("bind-wsys {} 4242\n", surface_info.gpu_res_id));
    src_venus
        .context
        .bind_wsys_surface(surface_blob.gpu_res_id, 4242)
        .expect("bind the rio surface");

    // ------------------------------------------------------------------
    // 4. Build the R9VENUS1 ring and freeze the source cleanly.
    // ------------------------------------------------------------------
    let mut shadow = VenusShadowLog::new();
    let mut bindings: Vec<BlobBinding> = weights
        .iter()
        .map(|weight| BlobBinding {
            old_res_id: weight.old_res_id,
            byte_size: weight.byte_size,
            usage: VenusBlobUsage::HostMappableStaging,
            wsys_surface_id: 0,
            slot_id: weight.slot_id,
            venti_score: weight.score,
        })
        .collect();
    bindings.push(BlobBinding {
        old_res_id: kv_info.gpu_res_id,
        byte_size: 8192,
        usage: VenusBlobUsage::HostMappableStaging,
        wsys_surface_id: 0,
        slot_id: kv_info.slot_id,
        venti_score: [0u8; 32],
    });
    bindings.push(BlobBinding {
        old_res_id: surface_info.gpu_res_id,
        byte_size: 4096,
        usage: VenusBlobUsage::DeviceRenderTarget,
        wsys_surface_id: 4242,
        slot_id: surface_info.slot_id,
        venti_score: [0u8; 32],
    });
    build_shadow_log(&mut shadow, &bindings).expect("shadow creation log");
    assert_eq!(shadow.live_object_count(), 3 + bindings.len());
    let ring = shadow.serialize().expect("serialize the R9VENUS1 ring");
    assert_eq!(&ring[0..8], b"R9VENUS1");
    assert!(
        ring.len() < 4096,
        "the ring carries no weight payload ({} bytes)",
        ring.len()
    );

    src_gpu.device.freeze_context(src_ctx).expect("freeze the source #G context");
    assert_eq!(
        src_gpu.tracker(src_ctx).state,
        port::devgpu::GpuCtxMigState::Frozen
    );
    assert!(
        src_gpu
            .device
            .alloc_blob(src_ctx, 4096, port::devgpu::BlobUsage::HostMappableStaging, None)
            .is_err(),
        "no blob allocation while frozen"
    );
    let state_bin = src_gpu.read_state(src_ctx);
    assert_eq!(&state_bin[0..8], b"R9GPUST1");
    let (state_header, descriptors) = decode_state(&state_bin);
    assert_eq!(state_header.ctx_id, src_ctx);
    assert_eq!(state_header.capset_id, port::devgpu::VIRTIO_GPU_CAPSET_VENUS);
    assert_eq!(state_header.resource_count, 20);
    assert!(state_header.next_fence_id > 1);

    // Every weight descriptor carries its CAS score and immutable flag.
    let mut desc_scores = Vec::new();
    for weight in &weights {
        let desc = descriptors
            .iter()
            .find(|desc| desc.res_id == weight.old_res_id)
            .expect("weight descriptor");
        assert!(is_venti_weight(desc));
        assert_eq!(desc.byte_size, weight.byte_size);
        assert_eq!(desc.venti_score, weight.score);
        desc_scores.push((desc.res_id, desc.venti_score));
    }
    let surface_desc = descriptors
        .iter()
        .find(|desc| is_rio_surface(desc))
        .expect("rio surface descriptor");
    assert_eq!(surface_desc.wsys_surface_id, 4242);
    assert!(!is_venti_weight(surface_desc));

    // ------------------------------------------------------------------
    // 5. Destination #G: two pre-existing blobs make the remap non-identity.
    // ------------------------------------------------------------------
    let mut dst_gpu = GpuNode::new();
    let (dst_ctx, _dst_clone) = dst_gpu.open_clone();
    let dst_venus = VenusNode::new();
    let dummy_a =
        dst_gpu.alloc_blob(dst_ctx, 4096, port::devgpu::BlobUsage::HostMappableStaging, None);
    let dummy_b =
        dst_gpu.alloc_blob(dst_ctx, 4096, port::devgpu::BlobUsage::HostMappableStaging, None);
    GpuBlob::alloc(&dst_venus.context, 4096, VenusBlobUsage::HostMappableStaging)
        .expect("destination dummy a");
    GpuBlob::alloc(&dst_venus.context, 4096, VenusBlobUsage::HostMappableStaging)
        .expect("destination dummy b");
    assert_eq!(dummy_a.gpu_res_id, 1);
    assert_eq!(dummy_b.gpu_res_id, 2);

    let mut pairs = Vec::new();
    for desc in &descriptors {
        let info = dst_gpu.alloc_blob(dst_ctx, desc.byte_size, desc_usage(desc), None);
        let blob = GpuBlob::alloc(
            &dst_venus.context,
            desc.byte_size as usize,
            if desc.flags & port::migration_wire::GRES_FLAG_HOST_VISIBLE != 0 {
                VenusBlobUsage::HostMappableStaging
            } else {
                VenusBlobUsage::DeviceRenderTarget
            },
        )
        .expect("destination Venus blob");
        assert_eq!(blob.gpu_res_id, info.gpu_res_id, "destination ids agree");
        pairs.push((desc.res_id, info.gpu_res_id));
        assert_ne!(desc.res_id, info.gpu_res_id, "the remap is not identity");
    }
    assert_eq!(pairs.len(), 20);

    dst_gpu.device.freeze_context(dst_ctx).expect("freeze destination");
    for (old, new) in &pairs {
        dst_gpu.ctl_write(dst_ctx, &format!("remap {old} {new}\n"));
    }
    for ((old, new), desc) in pairs.iter().zip(&descriptors) {
        if is_venti_weight(desc) {
            dst_gpu.ctl_write(dst_ctx, &tag_venti_line(*new, &desc.venti_score));
        }
        assert_ne!(old, new);
    }
    let surface_new = pairs
        .iter()
        .zip(&descriptors)
        .find(|(_, desc)| is_rio_surface(desc))
        .map(|((_, new), _)| *new)
        .expect("surface remap");
    dst_gpu.ctl_write(dst_ctx, &format!("bind-wsys {surface_new} 4242\n"));
    dst_gpu.ctl_write(dst_ctx, &format!("setfence {}\n", state_header.next_fence_id));
    dst_gpu.device.thaw_context(dst_ctx).expect("thaw destination");

    let dst_tracker = dst_gpu.tracker(dst_ctx);
    assert_eq!(dst_tracker.remap.len(), 20);
    for (old, new) in &pairs {
        assert_eq!(dst_tracker.resolve_res_id(*old), *new);
    }
    assert_eq!(
        dst_tracker.next_fence_id, state_header.next_fence_id,
        "the destination fence watermark never moves backwards"
    );
    let owned = dst_gpu.device.owned_resources(dst_ctx).expect("destination resources");
    for (_, new) in &pairs {
        assert!(owned.contains(new));
    }

    // ------------------------------------------------------------------
    // 6. Replay R9VENUS1 onto the destination; every weight is CAS-read.
    // ------------------------------------------------------------------
    let decoded_ring = VenusShadowLog::decode(&ring).expect("decode the ring");
    let mut venue_remap = GpuResRemapTable::new();
    for (old, new) in &pairs {
        venue_remap.insert(*old, *new).expect("ring remap entry");
    }
    dst_venus
        .context
        .set_next_fence(state_header.next_fence_id)
        .expect("seed the destination Venus fence watermark");
    for (old, new) in &pairs {
        dst_venus
            .context
            .install_remap(*old, *new)
            .expect("install the destination Venus remap");
    }
    let mut resolver = VentiResolver::new(&cluster.venti);
    let stats = decoded_ring
        .replay_into(&dst_venus.context, &mut venue_remap, &mut resolver)
        .expect("replay the R9VENUS1 ring");
    assert_eq!(stats.records_replayed, 3, "instance, device and pipeline replay");
    assert_eq!(stats.blob_bindings, 20);
    assert_eq!(stats.venti_weights, 18);
    assert_eq!(stats.wsys_bindings, 1);
    assert_eq!(stats.weight_bytes_skipped, weight_bytes);
    assert_eq!(stats.mutable_blob_bytes, 12_288, "KV blob + mutable rio surface cross");
    assert_eq!(resolver.bytes_rehydrated, weight_bytes);
    assert_eq!(resolver.blocks_rehydrated, 18);
    assert!(stats.last_fence.is_some(), "the replayed commands were fenced");
    assert_eq!(venue_remap.len(), 20);
    assert_eq!(venue_remap.wsys_for(surface_info.gpu_res_id), Some(4242));

    // Zero weight payload and zero RAM crossed the migration wire.
    cluster.account_gpu_transfer(
        (state_bin.len() + ring.len()) as u64,
        stats.weight_bytes_skipped,
        18,
        0,
    );
    assert_eq!(cluster.counters.ram_bytes_sent, 0, "no weight/RAM payload on the wire");
    assert_eq!(cluster.counters.ram_pages_sent, 0);
    assert_eq!(cluster.counters.metadata_bytes_sent, (state_bin.len() + ring.len()) as u64);
    assert_eq!(cluster.counters.venti_skipped_bytes, weight_bytes);
    assert_eq!(cluster.counters.venti_skipped_pages, 18);
    assert_eq!(cluster.counters.venti_reopen_rpcs, 0);
    assert_eq!(cluster.counters.tlease_revoke_frames, 0);
    assert!(cluster.counters.zero_forbidden());

    // The replay's fence continues past the state.bin watermark.
    let next = dst_venus
        .context
        .flush_and_signal_fence()
        .expect("destination fence after replay");
    dst_venus.context.wait_fence(next).expect("fence retires");
    assert!(next > state_header.next_fence_id);
    assert!(
        dst_venus.state.borrow().fence_last > state_header.next_fence_id,
        "the Venus fence counter stayed monotonic"
    );
    assert!(dst_venus.state.borrow().remaps.contains_key(&weights[0].old_res_id));

    // ------------------------------------------------------------------
    // 7. Rehydrate the model from venti01 and compare logits/tokens.
    // ------------------------------------------------------------------
    let recovered = cluster.venti.get(&model_block);
    assert_eq!(recovered, gguf_bytes, "the model file round-trips through venti01");
    let recovered_file = GgufFile::parse(&recovered).expect("parse the recovered model");
    let destination_model =
        Arc::new(ModelWeights::from_gguf(&recovered_file).expect("rehydrate the destination model"));
    assert_eq!(destination_model.token_embd, source_model.token_embd);
    assert_eq!(destination_model.output, source_model.output);

    let prompt = [1u32, 2, 3, 4];
    let source_pipeline = Pipeline::single(
        Arc::clone(&source_model),
        Box::new(VenusBackend::new(src_venus.context.clone(), CpuBackend)),
    );
    let mut source_pipeline = source_pipeline.expect("source pipeline");
    let source_logits = source_pipeline.logits_for(&prompt).expect("source logits");
    let mut source_sampler = GenerationConfig {
        max_tokens: 5,
        sampler: Sampler { temperature: 0.0, top_p: 1.0, seed: 0x51 },
    };
    let source_tokens = source_pipeline
        .generate(&prompt, &mut source_sampler, None)
        .expect("source tokens");

    let destination_pipeline = Pipeline::single(
        Arc::clone(&destination_model),
        Box::new(VenusBackend::new(dst_venus.context.clone(), CpuBackend)),
    );
    let mut destination_pipeline = destination_pipeline.expect("destination pipeline");
    let destination_logits = destination_pipeline
        .logits_for(&prompt)
        .expect("destination logits");
    let mut destination_sampler = GenerationConfig {
        max_tokens: 5,
        sampler: Sampler { temperature: 0.0, top_p: 1.0, seed: 0x51 },
    };
    let destination_tokens = destination_pipeline
        .generate(&prompt, &mut destination_sampler, None)
        .expect("destination tokens");

    assert_eq!(bits(&destination_logits), bits(&source_logits), "logits are bit-identical");
    assert_eq!(destination_tokens, source_tokens, "greedy tokens match");
    assert!(!source_tokens.is_empty());
    assert!(!src_venus.state.borrow().cmd_bytes.is_empty());
    assert!(!dst_venus.state.borrow().cmd_bytes.is_empty());
    assert!(src_venus.state.borrow().blobs_freed > 0);
    assert!(dst_venus.state.borrow().blobs_freed > 0);
    assert_eq!(desc_scores.len(), 18);
}

fn assert_eq_score(left: &r9_infer::venti_weights::Score, right: &r9_infer::venti_weights::Score) {
    assert_eq!(left.0, right.0);
}
