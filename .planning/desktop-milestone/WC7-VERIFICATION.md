# WC-7 — integrated wire verification, 2026-12-17

## Scope and CI

The production baseline is `d8d4c180` (WC-5/6 at `5c41eff2`, Node A pacing at `d8d4c180`). The [host probe](../../tools/mig-verify/examples/wire_bulk_peers.rs) checked 2,040 full sealed packets and cross-opens; the raw probe checked 68. The integrated `ds`, `port` and `crypto` suites passed 1,539 tests (7 ignored). The optional modes still require explicit selection at **both** endpoints.

[Hosted gates run 50130457645](https://github.com/requaos/r9/actions/runs/50130457645) exercised the default kernel. The ARM64 TCG [mount](https://github.com/requaos/r9/actions/runs/50130457645/job/154576066447), [rekey](https://github.com/requaos/r9/actions/runs/50130457645/job/154576066041) and [revoked client](https://github.com/requaos/r9/actions/runs/50130457645/job/154576065958) jobs passed on the first attempt. A announced in 32.607, 32.407 and 35.558 s respectively. This is evidence for the pacing change; the previous intermittent failures did not preserve enough information to prove their cause. The [x64 two-node](https://github.com/requaos/r9/actions/runs/50130457645/job/154576065867), [auth](https://github.com/requaos/r9/actions/runs/50130457645/job/154576065255) and [SMP](https://github.com/requaos/r9/actions/runs/50130457645/job/154576066217) jobs passed.

## Live opt-in measurements

The [test-only instrumentation](WC7-PROBE-kernel.diff) was applied to a separate checkout of `d8d4c180`. SHA-256 `e8d9ea6449c69d2609c78a981219ef56dc63f112bbd978bd60996d0e5cdfeef9`. It is **not a production kernel patch**. It adds gate-only mode selection, a synthetic in-memory file, measurement counters and a probe before the guest binds its mount. Use only on the dedicated two-node test link, one principal, public data. The normal kernel does not recognize these `wc7=` arguments.

Three serial ARM64 HVF two-guest runs used the same bootfs (`cfe4280514fbd6afccbc4c13c5c08b1c055659aec3064a2ce14834b5b0f6c8eb`), real Factotum Noise, 8,192-byte `msize`, a rekey threshold of eight and the same workloads. Each run repeated after a fresh authenticated transport, explicit reselection and root-fid reclaim. Both peers reported rekey on both links. Remote exec and the live ring test followed. The [capture checker](../../gates/mesh/wc7-check.py) passed all six samples under `target/gates/wc7-3/` and rejected the earlier incomplete reconnect run.

| Workload, per link | Raw wire B | Sparse wire B | Sparse + LZ4 wire B |
|---|---:|---:|---:|
| 12,295-byte mixed write, short commit/resume and readback, 26 frames | 33,281 | 16,961 | 12,907 |
| 213,808-byte `/arm64/bin/rhello`, 112 frames | 225,232 | 225,232 | 126,537 |

These are measured Tstream + Rstream bytes, including OPEN, EOF probes where applicable, FIN, retries of the uncommitted suffix, TLVs and both MACs. Excludes raw comparisons, control/rekey, bootstrap, IP and Ethernet. The mixed fixture forced a first write of 2,049 bytes, reopened at that cursor and replayed the input. It checked two zero pages, a repeated page and a seven-byte tail. Four frames carried explicit zero markers; one also used the compression-enabled path for a nonzero block. The executable (`c8a4ab43c49808a550c8bb195149a9ae924ef3dc9812138c59cef46bc63f1e4c`) had no all-zero pages. Each stream reply was compared against an ordinary read at the same offset. LZ4 compressed 52 frames, saving **98,695 bytes (43.82%)** on each link. Both workloads had identical wire sizes before and after reconnect.

| Executable mode / link | Read ms | MiB/s | 16-byte p95 / max µs | Server service ms | Server allocs / bytes requested | Client allocs / bytes requested |
|---|---:|---:|---:|---:|---:|---:|
| Raw / first | 72.58 | 2.81 | 1489 / 2783 | 3.57 | 889 / 2,841,093 | 2,790 / 2,256,740 |
| Raw / rebound | 97.93 | 2.08 | 5 / 239 | 3.55 | 889 / 2,841,093 | 2,793 / 2,258,384 |
| Sparse / first | 54.86 | 3.72 | 1239 / 2537 | 3.38 | 889 / 2,841,093 | 2,787 / 2,252,220 |
| Sparse / rebound | 271.44 | 0.75 | 3 / 1667 | 3.25 | 889 / 2,841,093 | 2,784 / 2,250,598 |
| LZ4 / first | 40.52 | 5.03 | 893 / 4525 | 3.12 | 941 / 2,856,695 | 2,684 / 2,451,735 |
| LZ4 / rebound | 93.81 | 2.17 | 12 / 2212 | 3.24 | 941 / 2,856,695 | 2,684 / 2,453,195 |

The guest counter ran at 24 MHz. Read time sums stream read calls including EOF. Small reads were interleaved, not parallel; cache state changes on reconnect. Service time sums elapsed server packet handling, excluding transport writes; it is not CPU utilization. The allocation counters include both CPUs' allocation and reallocation requests in those windows, not peak live memory. See [host codec CPU and memory](WC6-LZ4.md) for isolated costs. Two samples per mode do not establish a speed ranking. Keep raw as default; workload and disclosure policy matter more than this single ELF result.

## Regression found during measurement

An earlier test tried to reopen `factotum/rpc` after binding over `/mnt` and reported `mesh: net path not found`. The mount command failed, yet the old client driver accepted a prompt and ran the remote executable via the existing binding. The client now consumes setup prompts and requires an explicit `MOUNT-OK` conditional on the ctl write succeeding. The accepted reconnect probe swaps transport **before** covering the RPC path. It tests the codec and reclaim, not post-bind Factotum path availability. Keep that namespace issue separate from Node A's pre-client startup deadline.

Replaying that failing instrumented kernel against the updated client stopped at `B: mount failed` before exec. The new driver also passed the standard TCG revoked-client and rekey gates with the default kernel (`target/gates/wc7-default/`).

## Reproduce

From the repository root with the dev shell, use an empty disposable checkout for the instrumentation. The `target` paths below must be fresh. Run the two-guest gates serially. The regular gate assembles bootfs; the recorded comparison reused an already assembled identical bootfs for all modes.

```sh
git clone --local --no-checkout . target/wc7-lab
git -C target/wc7-lab checkout --detach d8d4c180
git -C target/wc7-lab apply "$PWD/.planning/desktop-milestone/WC7-PROBE-kernel.diff"
pkg=$(nix build --no-link --print-out-paths ./target/wc7-lab#kernel-virt)
for mode in raw sparse lz4; do
    R9_KERNEL_PKG="$pkg" R9_ACCEL=hvf R9_GATE_OUT="$PWD/target/gates/wc7-live/$mode" \
        R9_APPEND_A="wc7=$mode" R9_APPEND_B="wc7=$mode mesh_rekey_after=8" \
        bash nix/gates/mesh-two-vm-l2-a64.sh || exit 1
done
python3 gates/mesh/wc7-check.py target/gates/wc7-live
```
