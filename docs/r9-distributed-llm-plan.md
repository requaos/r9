# Distributed Pure-Rust LLM Inference Architecture over `#G` in Plan r9
## Multi-Node Pipeline Parallelism, 9P2000.aead Tensor Streaming, and Venti Weight CAS Specification

---

### Executive Summary

This specification defines the engineering architecture for running distributed, pure-Rust Large Language Model (LLM) inference across multiple network-attached GPU devices in **Plan r9**. 

Rather than adopting traditional high-performance computing (HPC) software stacks—infamous for proprietary CUDA runtimes, gigabyte-scale C++ userland drivers, and complex MPI/NCCL clustering daemons—r9 achieves distributed tensor acceleration by adhering strictly to Bell Labs’ foundational principles:
1. **Hardware as Synthetic Files (`#G`):** GPU compute is exposed uniformly across nodes via the Plan 9 device tree (`/dev/gpu/<ctx>/{ctl, cmd, blob, fence}`).
2. **Dynamic Namespace Assembly:** Remote GPUs are imported cleanly into a process's private namespace using standard 9P mounts (`/n/node2/dev/gpu`) without specialized clustering middleware.
3. **Zero-Copy Cryptographic Transit (`9P2000.aead`):** Inter-node activations stream across nodes authenticated and encrypted at wire speed using ChaCha20-BLAKE3 envelopes and native `Tstream`/`Rstream` primitives.
4. **Content-Addressed Weight Distribution (Venti):** Model weights reside in Venti as immutable, deduplicated BLAKE3 Merkle trees (`QTIMMUTABLE`), allowing independent compute nodes to memory-map layer parameters with zero redundant copies.

```
========================================================================================
                 DISTRIBUTED PURE-RUST LLM INFERENCE TOPOLOGY
========================================================================================

  [Compute Node 2 (Remote Worker)]
  Physical GPU 2 (VirtIO-GPU Venus / Vulkan)
  └── r9 Kernel: #G Device Interface (/dev/gpu)
            │
            │ exportfs (9P2000.aead, K_transient)
            ▼
  ┌────────────────────────────────────────────────────────────────────────┐
  │                 100GbE / RoCE Fabric (VLAN 20: grid-net)               │
  └───────────────────────────────────┬────────────────────────────────────┘
                                      │
                                      ▼
  [Compute Node 1 (Orchestrator / Primary Worker)]
  Physical GPU 1 (VirtIO-GPU Venus / Vulkan)
  └── r9 Kernel: #G Device Interface (/dev/gpu)
  └── Local Dynamic Namespace (rfork(RFNAMEG)):
      ├── /dev/gpu          ──► Local GPU 1 (Layers 00 .. 15)
      └── /n/node2/dev/gpu  ──► Remote GPU 2 (Layers 16 .. 31 + LM Head)
            │
            ▼
  ┌────────────────────────────────────────────────────────────────────────┐
  │                   Pure Rust LLM Engine (`r9-infer`)                    │
  │                                                                        │
  │  • Pipeline Parallelism Engine: Stage 1 (Local) ──► Stage 2 (Remote)   │
  │  • Pure Vulkan / SPIR-V Shaders: GEMM, RMSNorm, RoPE, Softmax          │
  │  • Weight Ingestion: Venti CAS (QTIMMUTABLE) -> GPU Blob Staging       │
  │  • Activation Transit: 9P2000.aead Tstream (8KB hidden vectors/token)  │
  └────────────────────────────────────────────────────────────────────────┘
```

---

### 1. Architectural Strategy: Pipeline Parallelism (PP) vs. Tensor Parallelism (TP)

When executing distributed inference across networked nodes, the mathematical partitioning strategy dictates throughput.

#### 1.1 The Failure of Tensor Parallelism (TP) Across Network Fabrics
Tensor Parallelism splits individual weight matrices (such as attention $W_q, W_k, W_v$ projections and MLP up/down gates) horizontally or vertically across GPUs.
* **The Barrier Tax:** Every single transformer layer requires two `AllReduce` collective synchronization barriers.
* **Network Churn:** For a 32-layer transformer model, generating **one single token** requires 64 sequential network round-trips. Even over a sub-millisecond network link, cumulative protocol and serialization overhead throttles inference down to unusable speeds (<5 tokens/sec).

#### 1.2 The Efficiency of Pipeline Parallelism (PP) in r9
Pipeline Parallelism partitions the transformer model sequentially by depth:
* **Stage 1 (Node 1 / GPU 1):** Embedding Table + Transformer Layers $0 \dots 15$.
* **Stage 2 (Node 2 / GPU 2):** Transformer Layers $16 \dots 31$ + Final RMSNorm + Language Model (LM) Head.

**The Invariant:** All intra-layer matrix multiplications, multi-head self-attention mechanisms, and residual connections occur entirely within local GPU VRAM. Network communication is restricted strictly to the **stage boundary**:

$$\text{Transfer Size per Token} = \text{Hidden Dimension} \times \text{Batch Size} \times \text{Element Size}$$

For a standard 8B parameter model ($d_{\text{model}} = 4096$, batch size = 1, `f16` precision):
$$\text{Payload} = 4096 \times 1 \times 2\text{ bytes} = 8{,}192\text{ bytes (8 KB)}$$

Streaming an 8 KB buffer over `9P2000.aead` consumes less than **20 microseconds** on modern network hardware, completely saturating the compute capacity of both GPUs.

---

### 2. Device Tree Abstraction: Multi-Device `#G` Virtualization

In r9, hardware 3D graphics and compute acceleration are unified under the synthetic kernel device `#G` (`/dev/gpu`), implementing the **VirtIO-GPU Venus protocol (Capability Set 4)**.

#### 2.1 The Namespace Layout on Node 1
Node 1 executes an isolated userland process via `rfork(RFPROC | RFMEM | RFNAMEG)`. It mounts Node 2's exported device tree:

```rc
# Mount remote GPU service over authenticated 9P2000.aead
mount -c /net/tcp!node2!564 /n/node2

# Verify device presence in local namespace
ls -l /dev/gpu/clone /n/node2/dev/gpu/clone
```

Within the application, each device instance is opened independently:

```rust
// Device binding in r9-infer
pub struct GpuNode {
    pub ctl_fd: FileDescriptor,
    pub cmd_fd: FileDescriptor,
    pub blob_fd: FileDescriptor,
    pub fence_fd: FileDescriptor,
}

impl GpuNode {
    pub fn open(prefix: &str) -> Result<Self, InferError> {
        // Opening clone allocates a new isolated Venus context (e.g. context "0")
        let clone_path = format!("{}/clone", prefix);
        let ctl_fd = vfs::open(&clone_path, O_RDWR)?;
        let ctx_id = read_ctx_id(&ctl_fd)?;

        let cmd_fd = vfs::open(&format!("{}/{}/cmd", prefix, ctx_id), O_WRONLY)?;
        let blob_fd = vfs::open(&format!("{}/{}/blob", prefix, ctx_id), O_RDWR)?;
        let fence_fd = vfs::open(&format!("{}/{}/fence", prefix, ctx_id), O_RDONLY)?;

        Ok(Self { ctl_fd, cmd_fd, blob_fd, fence_fd })
    }
}
```

#### 2.2 Venus Vulkan Command Dispatch (`cmd`)
The application requires no native LLVM or C++ Mesa stack in user space. The inference engine generates serialized Vulkan command buffers using raw SPIR-V compute kernels:
1. **Context Initialization:** Application writes `rescreate-blob` commands to `ctl` to allocate staging buffers and persistent KV-cache textures.
2. **Compute Dispatch:** Serialized `vkCmdDispatch` tokens (binding input activation buffers, weight descriptors, and output buffers) are streamed as raw binary bytes directly into `/cmd`.
3. **Asynchronous Synchronization:** Reading an 8-byte sequence from `/fence` blocks the worker thread using r9's native Rendezvous sleep primitive until the host GPU signals execution completion.

---

### 3. Content-Addressed Weight Distribution via Venti

Traditional distributed inference platforms suffer from slow startup times due to copying 15GB–70GB model weight files across nodes. In r9, model weights are distributed via **Venti Content-Addressed Storage**.

```
                           Venti CAS Model Ingestion
                                      │
                   Read GGUF Header & Tensor Dictionary
                                      │
              ┌───────────────────────┴───────────────────────┐
              ▼                                               ▼
    [Node 1: Layers 0..15]                         [Node 2: Layers 16..31]
    • Read BLAKE3 Scores for Stage 1               • Read BLAKE3 Scores for Stage 2
    • Cached in local DRAM (QTIMMUTABLE)           • Cached in local DRAM (QTIMMUTABLE)
    • Streamed directly to /dev/gpu/blob           • Streamed directly to /n/node2/dev/gpu/blob
```

1. **Immutable Ingestion (`QTIMMUTABLE`):**
   * Model weights are split into 4KB–64KB blocks, hashed via BLAKE3, and stored in Venti.
   * Because weights are tagged `QTIMMUTABLE`, compute nodes cache them in local DRAM and NVMe without ever issuing revalidation `Tstat` round-trips.
2. **Selective Layer Staging:**
   * Node 1 only reads the Venti scores corresponding to Layers $0 \dots 15$.
   * Node 2 only reads the Venti scores corresponding to Layers $16 \dots 31$ and the LM head.
   * Data streams from Venti directly into the `#G` blob ring buffer (`/dev/gpu/<ctx>/blob`), achieving zero-copy DMA transfer straight into GPU VRAM.

---

### 4. Pure-Rust Compute Engine & Kernel Architecture

The inference engine, **`r9-infer`**, is structured as a `#![no_std]` compatible userland binary linked as native static ELF64 and loaded directly by the r9 kernel.

#### 4.1 Subsystem Layout (`cmd/infer/`)
```text
sys/src/cmd/infer/
├── Cargo.toml               # Pure Rust, zero POSIX dependencies
├── src/
│   ├── main.rs              # CLI entry point, namespace binding, REPL
│   ├── config.rs            # Transformer hyperparameters (hidden_dim, layers, heads)
│   ├── model.rs             # Pipeline stage definitions & weight mapping
│   ├── tokenizer.rs         # BPE / SentencePiece pure-Rust tokenizer
│   ├── transport.rs         # 9P2000.aead Tstream activation ring client
│   └── vk/
│       ├── mod.rs           # Venus protocol serializer & resource allocator
│       ├── gemm.rs          # Matrix multiplication compute pipeline
│       ├── attention.rs     # FlashAttention-style tiled KV-cache traversal
│       └── shaders/         # Pre-compiled SPIR-V binaries (embedded as &[u8])
│           ├── gemm.spv
│           ├── rms_norm.spv
│           ├── rope.spv
│           └── silu.spv
```

#### 4.2 SPIR-V Compute Kernels
The compute engine bypasses shader compilation at runtime. Core linear algebra operations are pre-compiled to SPIR-V:
* **`gemm.spv`:** Tiled matrix multiplication optimized for FP16 and quantized INT4/INT8 formats.
* **`rms_norm.spv`:** Root Mean Square layer normalization.
* **`rope.spv`:** Rotary positional embeddings applied directly to Query/Key heads.
* **`silu.spv`:** SwiGLU activation functions used in modern LLaMA-style architectures.

---

### 5. Inter-Node Activation Protocol (`9P2000.aead`)

The activation exchange between Stage 1 and Stage 2 runs across the upgraded **`9P2000.aead`** fabric.

#### 5.1 Streaming Envelope Format
Activations are encapsulated using the `Tstream`/`Rstream` message pair:

$$\text{Packet} = \underbrace{\text{Size (4B)} \parallel \text{Type (Tstream)} \parallel \text{Tag (2B)} \parallel \text{FidHandle (8B)} \parallel \text{SeqNonce (8B)} \parallel \text{ExtMask (2B)}}_{\text{AAD (Authenticated Associated Data)}} \parallel \underbrace{\text{Hidden Vector (8KB)}}_\text{ChaCha20 Ciphertext} \parallel \underbrace{\text{MAC (32B)}}_\text{BLAKE3}$$

* **`ExtMask` Configuration:** Sets `EXT_STREAM_PRIO = P0_CONTROL` to ensure activation packets preempt background Venti storage traffic and console I/O on the network wire.
* **Anti-Splicing:** Every activation packet binds a 64-bit strictly monotonic sequence nonce and channel `FidHandle`, mathematically preventing packet injection, token reordering, or cross-tenant snooping.

#### 5.2 The Inference Execution State Loop

```rust
// Pipeline execution step across Node 1 and Node 2
pub fn generate_token(
    prompt_tokens: &mut Vec<u32>,
    stage1: &mut PipelineStage1, // Node 1 (Local GPU)
    stage2_stream: &mut StreamChannel, // Node 2 (Remote 9P2000.aead)
) -> Result<u32, InferError> {
    // 1. Stage 1 Forward Pass (Embedding + Layers 0..15)
    // Runs on Local GPU via /dev/gpu/0/cmd
    let hidden_state = stage1.forward_step(prompt_tokens)?;
    
    // 2. Submit execution fence & wait for Stage 1 completion
    stage1.gpu.wait_fence()?;
    
    // 3. Extract 8KB activation vector from Stage 1 output buffer
    let activation_bytes = stage1.read_activation_slice(hidden_state)?;
    
    // 4. Stream activation vector to Node 2 via 9P2000.aead
    stage2_stream.write_stream_chunk(activation_bytes)?;
    
    // 5. Node 2 processes Layers 16..31, evaluates LM head, and samples
    // Read back 4-byte sampled Token ID from Node 2
    let next_token = stage2_stream.read_u32()?;
    
    prompt_tokens.push(next_token);
    Ok(next_token)
}
```

---

### 6. Phased Implementation Roadmap

| Phase | Milestone Deliverable | Dependencies | Verification Gate |
| :--- | :--- | :--- | :--- |
| **Phase 1** | **Vulkan SPIR-V Compute Pipeline (`vk/`):** Implement pure-Rust Venus command buffer serializer; verify GEMM and RMSNorm execution on local `#G`. | Phase 7 (`#G` Venus) | Local matrix multiplication yields identical bits to host CPU reference. |
| **Phase 2** | **Single-GPU Inference Engine (`r9-infer`):** Implement BPE tokenizer, KV-cache manager, and single-GPU forward pass for a small model (e.g. LLaMA-3.2-1B). | Phase 1, Phase 8 (Toolchain) | Single-node token generation running at >30 tok/s inside a `rio` window. |
| **Phase 3** | **Venti Weight Ingestion:** Implement direct Venti Merkle tree reader streaming weights into `#G` blob buffers. | Phase 2, Venti CAS | Model weights load from Venti archive without intermediate disk copies. |
| **Phase 4** | **Distributed Activation Stream:** Implement `Tstream` activation exchange between two compute nodes using `9P2000.aead`. | Phase 2, Phase 2 (`9P2000.aead`) | Zero-copy DMA activation transmission completes in <25µs over 100GbE. |
| **Phase 5** | **Multi-Node Cluster Inference:** Deploy 2-node pipeline parallelism across `minimega` virtual topology; benchmark multi-GPU scaling. | Phases 3, 4 | Multi-node generation benchmarked with linear KV-cache scaling. |

---

### 7. Performance Expectations & Bottleneck Analysis

| Component | Operation Target | Latency / Bandwidth Bound | Mitigation Strategy in r9 |
| :--- | :--- | :--- | :--- |
| **Stage 1 Compute** | Layers $0 \dots 15$ Forward | ~10–18 ms (dependent on GPU) | Pipelined asynchronous execution; flash-attention tiling. |
| **Network Transit** | 8 KB Activation Transfer | **< 20 µs** over 100GbE | `9P2000.aead` zero-copy DMA; `P0_CONTROL` priority preemption. |
| **Stage 2 Compute** | Layers $16 \dots 31$ + LM Head | ~12–20 ms | Double-buffered KV-cache; fused RMSNorm + GEMV kernel. |
| **Sampling & Feedback** | 4-byte Token ID return | < 5 µs | Piggybacked on immediate `Rstream` response frame. |
| **Weight Loading** | Cold startup ingestion | NVMe / Bus saturated (>5 GB/s) | Content-addressed `QTIMMUTABLE` streaming from local/remote Venti. |

---

*Specification authored for Plan r9 Architecture Series. Target environment: requaos/r9 on amd64 / VirtIO-GPU Venus.*
