# Virtualization and distributed inference

> **Status:** Partial — substantial host-tested virtualization, Wayland, and inference cores; live guest, GPU, multi-node, and physical evidence remains limited.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** `#V`/`r9sl`, the standalone `r9-waybridge` proxy, and `r9-infer`. Older architecture specifications are design references, not proof of completed Linux boot, seamless production graphics, or multi-board deployment.

## r9SL: kernel device plus userspace VMM

r9SL does not translate Linux system calls in the r9 kernel. It combines the synthetic `#V` device with a Rust userspace virtual machine monitor. The architecture crates own hardware virtualization; `r9sl` loads an unmodified Linux kernel image, constructs guest memory and VirtIO-MMIO devices, and services exits.

```mermaid
flowchart LR
    L[Linux bzImage or aarch64 Image + optional initrd] --> VMM[r9sl userspace VMM]
    VMM --> BUS[VirtIO-MMIO bus and queue state]
    VMM --> V[/dev/vm/clone/]
    V --> K[#V kernel core]
    K --> A[x86_64 or aarch64 hypervisor backend]
    A --> G[Guest vCPU and guest RAM]
    G -->|MMIO / PIO / halt exits| VMM
    BUS --> C[console + input]
    BUS --> B[virtio-blk, if --disk]
    BUS --> P[virtio-9p, if --share]
    BUS --> N[GPU forwarder seam]
    VMM --> MIG[Optional dirty pre-copy + R9VMSNP1 coordinator]
```

**Current boundaries:** the CLI constructs console, input, a GPU forwarder, and optional block/9p devices. The GPU is currently `NullForwarder`, so this command path is not evidence of a working Venus display. VirtIO-Net and migration modules exist, but the CLI does not expose a network-device option. No current verification ledger in this baseline demonstrates a complete unmodified Linux userspace boot or seamless graphical session.

Sources: [`r9sl/src/cli.rs`](../../sys/src/libstd_r9/examples/r9sl/src/cli.rs), [`r9sl/src/vm_dev.rs`](../../sys/src/libstd_r9/examples/r9sl/src/vm_dev.rs), and [`port/src/devvm.rs`](../../port/src/devvm.rs).

### `#V` synthetic tree

The current tree is `/dev/vm/{clone,<id>/{ctl,mem,regs,wait,irq,dirty,snap}}`.

| Node | Current role |
|---|---|
| `clone` | Allocate a VM context. |
| `ctl` | `vcpu create`, `vcpu run`, `vcpu pause`, `pause`, `memmap`, and `dirtylog on|off`. |
| `mem` | Guest physical memory backing, exposed through the VM shared-segment seam. |
| `regs` | Architecture-tagged vCPU register records; x86 and ARM64 encodings are distinct. |
| `wait` | Fixed 64-byte VM-exit records for MMIO, PIO, halt, and shutdown handling. |
| `irq` | Interrupt injection. |
| `dirty` | `R9DIRTY1` guest-physical dirty pages for pre-copy. |
| `snap` | `R9VMSNP1` vCPU/IRQ-chip snapshot state for quiesced cutover. |

The migration coordinator validates dirty maps and snapshots, performs iterative pre-copy, quiesces vCPUs, and restores RAM, registers, and VirtIO queue indices. This is **host-tested coordinator behavior**, not evidence of a live Linux guest moving between machines.

### Current CLI

```text
r9sl --kernel <bzImage|Image> [--initrd <path>] [--cmdline <text>]
     [--mem-mib <n>] [--disk <path>]... [--share <tag=path>]...
     [--arch auto|x86-64|aarch64] [--dry-run]
```

`--dry-run` loads and validates the image and device plan without starting a vCPU. Without it, `r9sl` opens `#V`, maps guest memory, creates vCPU 0, installs boot registers, and services exits until halt or shutdown. The default guest RAM is 256 MiB and the default command line is `console=hvc0 root=/dev/ram0 rw init=/init`.

## Wayland integration

`tools/r9-waybridge` is a standalone, pure-Rust Wayland proxy compositor. It implements Wayland framing without `libwayland`, maps `xdg_toplevel` objects to rio windows, translates input and snarf events, and supports both software shared-memory buffers and registered Venus DMA-BUF buffers.

```mermaid
sequenceDiagram
    autonumber
    participant App as Linux Wayland client
    participant WB as r9-waybridge proxy
    participant Rio as rio / wsys / draw
    participant GPU as Optional registered Venus buffer

    App->>WB: Connect to Wayland socket, create xdg_toplevel
    WB->>Rio: label + resize (outer rectangle includes rio chrome)
    alt Software wl_shm buffer
        App->>WB: Commit ARGB/XRGB pixels
        WB->>Rio: b allocate, y load, d draw, v flush
    else Registered Venus DMA-BUF
        App->>WB: Commit GPU-backed buffer
        WB->>GPU: Resolve registered resource id
        WB->>Rio: bind-gpu resource width height
    end
    Rio-->>WB: resize, focus, close, mouse, key, snarf
    WB-->>App: configure, pointer/keyboard, close, data offer/selection
    App->>WB: Destroy top-level or attach empty buffer
    WB->>Rio: delete, or hide followed by unhide on later commit
```

**Evidence status:** the proxy, wire codecs, host-event translations, mock rio host, and Unix-socket daemon are **current implementation and host evidence**. The `bind-gpu` path requires a buffer registered through `Waybridge::register_gpu_buffer`; its existence does not prove end-to-end guest Venus allocation, physical GPU presentation, or migration continuity. The current `r9sl` CLI and the standalone proxy do not by themselves establish the full guest-to-host integration described in older plans.

Run the proxy inside a suitably prepared guest/host filesystem view:

```sh
WAYLAND_DISPLAY=wayland-0 XDG_RUNTIME_DIR=/run/user/1000 \
  r9-waybridge --wsys-root /n/r9/dev
```

The socket is created mode `0600`; `--socket` overrides the default and `--once` serves one client. See [`tools/r9-waybridge/README.md`](../../tools/r9-waybridge/README.md).

## Distributed inference architecture

`r9-infer` implements contiguous pipeline stages, weighted heterogeneous schedules, activation framing, multiple compute backends, Venti weight deduplication, and a capability-scoped `/mnt/llm` service. The current core uses **pipeline parallelism**, keeping each transformer layer local to one stage and communicating only hidden states at stage boundaries.

```mermaid
flowchart LR
    M[GGUF model + tokenizer] --> S1[Stage 1: contiguous layers]
    M --> S2[Stage 2: contiguous layers]
    M --> S3[Optional stage 3]
    S1 -->|R9A1 activation frame| S2
    S2 -->|R9A1 activation frame| S3
    S1 --> B1[CPU / NEON / RVV-IME / RKNN / Venus backend]
    S2 --> B2[Backend selected per board]
    S3 --> B3[Backend selected per board]
    W[Venti content-addressed weight blocks] --> S1
    W --> S2
    W --> S3
    S3 --> OUT[Sampled tokens]
```

### Scheduling and activation wire format

`StageRange::split_weighted` allocates non-empty contiguous ranges by positive board weights using largest remainders, then ensures every board has at least one layer. `ClusterBoard::three_board_cluster` describes one Orange Pi 5 Pro at weight 2 and two Orange Pi RV2 boards at weight 1 each; this is a **schedule fixture**, not evidence that those boards ran together.

An `ActivationFrame` contains:

- magic `R9A1` (`0x5239_4131`);
- `seq_pos: u32` and `dim: u32`, little-endian;
- `dim` `f32` values as little-endian bits;
- a 32-byte BLAKE3 tag over the header and values.

`StreamChannel` adds a four-byte little-endian length prefix and rejects zero, oversized, truncated, or malformed frames. `MemoryChannel` uses the same encoding in process. This is not the `9P2000.aead` `Tstream` envelope and does not provide transport authentication or encryption by itself. The current CLI's `--stages <n>` uses `Pipeline::split_cpu`; it does not expose a multi-node remote-stage endpoint.

Sources: [`r9-infer/src/pipeline.rs`](../../sys/src/libstd_r9/examples/r9-infer/src/pipeline.rs) and [`r9-infer/src/main.rs`](../../sys/src/libstd_r9/examples/r9-infer/src/main.rs).

### Compute backends and weights

| Backend | Current implementation | Evidence boundary |
|---|---|---|
| Scalar CPU | Deterministic reference arithmetic | Host oracle for other backends |
| NEON / `sdot` | aarch64 runtime feature selection; scalar fallback elsewhere | Host parity tests; no Orange Pi physical timing claim |
| RVV-IME | SpacemiT `smt.vmadot` path behind `riscv64` + `rvv-ime`; scalar reference otherwise | Instruction/packing parity tests; no physical RV2 result |
| RKNN Rocket | Compute-only resident models/tensors, bounded jobs, fallback to native CPU | Host mock and cross-layer tests; physical NPU pending |
| Venus | Command-buffer compute backend | Host command/oracle tests; no physical GPU result |
| Venti weights | Immutable content-addressed blocks, deduplicated across tensors/stores | Host store and corruption tests; no fleet weight-transfer measurement |

The native backend first tries a live RKNN transport and otherwise selects NEON on aarch64, RVV-IME on riscv64, or scalar CPU elsewhere. No silent physical accelerator success should be inferred from a backend name or feature flag.

### Scoped inference service

`r9-infer --serve` exports `/mnt/llm` over standard streams. It requires both `--bridge-key` and `--capability`; the sealed bridge verifies the caller's capability before model/session operations. Guardrails isolate anonymous and foreign sessions, bound prompt/output/token/session state, enforce policy generations, and deny scopes such as `ExportedGpu` when not granted. An unauthenticated `uname` string is not an identity source.

```text
r9-infer --serve --demo \
  --bridge-key <64-hex> --capability <80-hex>
```

This service path is distinct from distributed pipeline execution: it proves a capability-scoped inference namespace, not multi-node pipeline parallelism.

## Evidence matrix

| Area | Implementation | Host evidence | QEMU / live evidence | Physical / fleet | Remaining work |
|---|---|---|---|---|---|
| `r9sl` loaders and VirtIO core | x86 bzImage and ARM64 Image/FDT, guest memory, MMIO, console/input/block/9p | **Current run:** 39 `r9sl` tests | `#V` clone smoke harness exists in [`gates/audio`](../../gates/audio/README.md); no full Linux guest transcript claimed | None | Boot an unmodified Linux guest and record architecture-specific results |
| `#V` migration coordinator | Dirty pre-copy, quiesce, `R9VMSNP1`, queue restoration | Included in current `r9sl` run | No live two-node guest migration claim | None | Integrate with live migration transport and verify guest clocks, files, and devices |
| `r9-waybridge` | Wayland proxy, rio mapping, input/snarf, software and registered-GPU buffers | **Current run:** 48 tests including daemon and host events | No seamless guest graphical run claimed | None | Wire complete guest buffer transport and physical Venus/rio evidence |
| Pipeline scheduler and frames | Contiguous/weighted stages, `R9A1` + BLAKE3, memory/stream channels | **Current run:** 70 `r9-infer` tests total | No multi-node pipeline run claimed | Three-board schedule is a fixture only | Authenticated remote-stage transport and deployment |
| Native accelerator backends | NEON, RVV-IME, RKNN, Venus with fallbacks | Included in current `r9-infer` run; 834 `drivers` tests also pass | Orange Pi host/compile evidence exists in program ledgers | Physical Orange Pi acceptance remains pending | Named board/device runs, numeric readback, memory and timing measurements |
| Scoped `/mnt/llm` | Capability-bound VFS and production `--serve` CLI | Included in current `r9-infer` run; live sealed transport evidence is tracked separately in [mesh telemetry](../mesh-telemetry/VERIFICATION.md) | Exported-GPU venue pending | None | Remote GPU/pipeline integration, not just namespace service |

For this documentation pass, these commands succeeded on the verified commit:

```sh
cargo test --manifest-path sys/src/libstd_r9/examples/r9sl/Cargo.toml
cargo test --manifest-path tools/r9-waybridge/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/r9-infer/Cargo.toml
cargo test -p drivers --lib
```

They establish host behavior only. External Orange Pi physical bring-up is ongoing outside this baseline and is not merged here; no new physical result is claimed.

## Related material

- [Live process migration](live-process-migration.md) — native process state, rollback, and evidence boundaries.
- [Hardware and composable drivers](hardware.md) — platform selection and board support.
- [Security architecture](security.md) — `RFNOLEGACY` treatment of legacy guest channels and capability boundaries.
- [Orange Pi GPU/NPU verification](../orangepi5pro-gpu-npu/VERIFICATION.md) and [native LLM verification](../orangepi5pro-native-llm/VERIFICATION.md) — existing host evidence and pending physical acceptance rows.
