# Phase 8 — the x86_64 review of 2026-12-12: `SMP-10` scale-out, the `06-08` x86_64 leg, WINDOWS `#25`

**Date:** 2026-12-12
**Branch:** `review-1212` (worktree `target/ap-debug/wt-0608`), on `main` at `b812b5a3`.
**Commits:** `b812b5a3` on `main` — the two x86_64 guests name the non-transitional NIC; `6802b16b` on this branch — the legacy 9P gate's hostfwd port and second serial; this record on top of them.
**Venue:** 12th Gen Intel(R) Core(TM) i7-1260P, 30 GiB of memory, 16 logical processors, QEMU 11.1.2 under KVM and under TCG; `/dev/kvm` open to this user; Linux 7.4.0-rc6.

---

## 1. What was asked, and the shape of the work

Three items were put to review: WINDOWS `#66` (live `#25`), the `06-08` / `DIST-15` x86_64 leg, and the `SMP-10` x86_64 scale-out.  Four decisions were the owner's:

1. The `#66` control is skipped.
2. The re-baseline is 25 runs each at `-smp 1`, `4` and `8` — and the committed shape, `-smp 2`, 50 times, the triage plan's own extension (`08-WINDOWS-TRIAGE.md` §4, step 1).
3. The perfbench is in.
4. The full set of x86_64 certified stream gates is in: positive, CRL and re-key.

In parallel, each in its own worktree: the two-VM mesh gate and the legacy 9P gate (lane M), the `SMP-10` evidence at the pin (lane S), the three stream gates' matrix (lane G), and CI's own runs read through the sign-in.  `#25` stays `waived` whatever the series says — the ledger is the owner's to change — and the series' close criterion is the plan's: 50 of 50 clean, or a root cause with a pin and 25 of 25.

### `main` moved under the review

While the lanes ran the owner had `main` pulled down ("a kernel fix that I want you to pull down"): `b812b5a3` to `b300bc56`, 7 commits.

| commit | subject |
|--------|---------|
| `b300bc56` | merge: land Phase 12 Wave 1 manifest swaps |
| `92095d91` | ventitest: record its r9-rbac dependency in the lock |
| `d27f6e38` | swap(wave1): init and boot |
| `efab1d57` | swap(wave1): ramfs and paqfs |
| `d758c404` | swap(wave1): nettools ipconfig |
| `f94b2007` | swap(wave1): coreutils ps, seq, sort and awk, and wc |
| `76606453` | arch: keep pinned user pages resident under the second-chance clock |

The swap commits change every gate image and the fix changes the kernel, so the host-alone work was re-pinned rather than run against the old tip.  `x/conductor2.sh`, in this order and nothing beside, after every lane had ended and a quiet minute: one run of the stress gate at `b300bc56`, alone — the series does not start on a tip whose committed shape is not clean; the perfbench, its after side `b300bc56` and its before side `2148463b` (the same tip without the per-CPU accounting, a temp commit that is never to land; the two differ by `c7379d2b`'s patch alone, by patch-id); then the `#25` series.  The first conductor, pinned at `b812b5a3`, was stopped by hand before its window opened and ran nothing.

---

## 2. WINDOWS `#25` (legacy `#66`) — the re-baseline series

The series runs alone on the host, in one pinned tree, each leg stopping at its own first run that is not a clean pass (`PASS` is the driver's `ALL STAGES PASS`; `FIRE` is the `#66` signature, the boot chain back on the serial after the prompt; `OTHER` quotes the line that ended it).

_Pending — no leg has run when this was generated._  The series runs at `b300bc56`, after one run of the stress gate there (`x/series-smoke`): not run yet.

---

## 3. `SMP-10` — the x86_64 scale-out at the pin

Lane S ran three drivers at the pin, in one tree, on smoke images composed there: the committed `boot-r9-smoke-x64` (the chain leg and the cpu-chain leg) at 4 and 8 CPUs, the committed `boot-r9-smp-stress-x64` at 4 and 8, and an evidence driver cut for this review (`sysstat-smp-x64.expect`: every AP online, the shootdown, a `#c/sysstat` line a processor, the write's reset, and every processor scheduled under load) at 4 and 8, twice under KVM and once under TCG.  It is not a committed gate.

| leg | rc | wall | the driver's verdict |
|-----|---:|-----:|---------------------|
| `sys4-kvm1` | 0 | 4m51 | PASS — 4 CPUs online, shootdown ok, 4 sysstat lines, reset 2811 -> 291 |
| `sys8-kvm1` | 0 | 4m44 | PASS — 8 CPUs online, shootdown ok, 8 sysstat lines, reset 2811 -> 291 |
| `stress4-kvm1` | 0 | 0m48 | ALL STAGES PASS — smp-stress |
| `stress8-kvm1` | 0 | 0m42 | ALL STAGES PASS — smp-stress |
| `smp4-kvm1` | 0 | 5m00 | ALL STAGES PASS — smoke |
| `smp8-kvm1` | 0 | 6m32 | ALL STAGES PASS — smoke |
| `sys4-kvm2` | 0 | 4m26 | PASS — 4 CPUs online, shootdown ok, 4 sysstat lines, reset 2811 -> 291 |
| `sys8-kvm2` | 0 | 3m52 | PASS — 8 CPUs online, shootdown ok, 8 sysstat lines, reset 2811 -> 291 |
| `sys4-tcg1` | 0 | 20m34 | PASS — 4 CPUs online, shootdown ok, 4 sysstat lines, reset 2811 -> 291 |
| `sys8-tcg1` | 0 | 3m53 | PASS — 8 CPUs online, shootdown ok, 8 sysstat lines, reset 2811 -> 291 |
| `smp4-tcg1` | 0 | 13m21 | ALL STAGES PASS — smoke |
| `smp8-tcg1` | 0 | 16m06 | ALL STAGES PASS — smoke |

Wall is the whole `nix run`, the image's assembly included.  A TCG leg takes one lock shared by every lane (`/tmp/r9-tcg.lock`), so its wall can be mostly waiting; from each leg's end time, its wall and the matrix's own start and end times:

- `sys4-tcg1`: 1234 s of wall, 941 of them before lane G released the lock (`boot-r9-mesh-two-vm-stream-x64 tcg1`).
- `sys8-tcg1`: 233 s of wall, 188 of them before lane G released the lock (`boot-r9-mesh-two-vm-stream-crl-x64 tcg1`).
- `smp4-tcg1`: 801 s of wall, 447 of them before lane G released the lock (`boot-r9-mesh-two-vm-stream-crl-x64 tcg1`, `boot-r9-mesh-two-vm-stream-rekey-x64 tcg1`).
- `smp8-tcg1`: 966 s of wall, 505 of them before lane G released the lock (`boot-r9-mesh-two-vm-stream-rekey-x64 tcg1`).

The venue, as the lane wrote it before its first guest:

```
date:        2026-12-12T13:51:29-05:00
commit:      b812b5a309ffa44ecb1b9396facb8618499c1f73 (fix(gates): the x86_64 two-guest and legacy gates name the NIC the ker)
kernel:      /nix/store/4lrnv93p8f1yfd350v94nzipy8qmlm9f-r9-kernel-x64-b812b5a
kernel sha:  e50dc646e5df4bd633fb38282b817789e5e713347d024e6bdacd0519b55ada41
drivers:     /home/req/code/r9/target/ap-debug/review-1212/s/sysstat-smp-x64.expect sha256=83be2d6b72a9b2712003e7f02e61ce011ac79942c87d8d2217291f3558af5daa
host:        Linux 7.4.0-rc6 qemu 11.1.2 nproc 16
load:         8.16, 13.39, 14.45
beside:      1 other guests were running when this lane started (KVM legs need no idle host; TCG legs take the flock)
```

### The readings

From each evidence leg's own capture, a reading at a time (`load` in milli-CPUs; `idle` and `irq` in percent; "the others" is every processor but cpu0):

| leg | reading | cpu0 idle / irq | the others' idle, least–most | the others' irq, most | the driver's counts |
|-----|---------|----------------|---------------------------|----------------------|--------------------|
| `sys4-kvm1` | since-boot | 76 / 4 | 46–99 | 0 | syscalls 2811 → 291 at the reset |
| `sys4-kvm1` | under-load | 12 / 8 | 7–17 | 0 | least 8653 syscalls in 6 s |
| `sys8-kvm1` | since-boot | 73 / 5 | 36–99 | 0 | syscalls 2811 → 291 at the reset |
| `sys8-kvm1` | under-load | 46 / 40 | 8–43 | 0 | least 1130 syscalls in 6 s |
| `sys4-kvm2` | since-boot | 19 / 0 | 77–99 | 0 | syscalls 2811 → 291 at the reset |
| `sys4-kvm2` | under-load | 3 / 1 | 6–9 | 0 | least 10215 syscalls in 6 s |
| `sys8-kvm2` | since-boot | 75 / 2 | 51–99 | 0 | syscalls 2811 → 291 at the reset |
| `sys8-kvm2` | under-load | 5 / 1 | 17–64 | 0 | least 2331 syscalls in 6 s |
| `sys4-tcg1` | since-boot | 62 / 15 | 30–93 | 1 | syscalls 2811 → 291 at the reset |
| `sys4-tcg1` | under-load | 21 / 9 | 3–17 | 0 | least 365 syscalls in 6 s |
| `sys8-tcg1` | since-boot | 28 / 11 | 77–94 | 1 | syscalls 2811 → 291 at the reset |
| `sys8-tcg1` | under-load | 17 / 7 | 5–18 | 0 | least 341 syscalls in 6 s |

---

## 4. `06-08` / `DIST-15` — the x86_64 leg

### The two-VM mesh gate, `boot-r9-mesh-two-vm-x64`

Red first — at `015cbfbd`, under KVM, with the committed wrapper — in the lane's words:

```
RED at 015cbfbd, KVM, committed wrapper: Node A died at its first stage — "pci: virtio-net 1af4:1000 at 00:02.0 rejected (transitional, modern-only)", "devether: no ether0"; the driver sat in its 300 s announce timeout (stopped by hand). Capture: RED-node-a-015cbfbd-nic.log
```

| run | rc | wall | verdict |
|-----|---:|-----:|---------|
| `kvm1` | 0 | 7m51 | PASS — `mesh-two-vm-x64 PASS` |
| `kvm2` | 0 | 5m34 | PASS — `mesh-two-vm-x64 PASS` |
| `tcg1` | 0 | 4m18 | PASS — `mesh-two-vm-x64 PASS` |

These three ran at `b812b5a3`, the fix for the red above (`fix(gates): … the non-transitional card`).

### The certified stream gates on x86_64

The three gates of the `06-08` leg, ported to x86_64 on the branch `plan-06-08-x64-certified` (its tip when every run below was made: `6b41a264`), each run under KVM twice and under TCG by `run-matrix.sh`; the matrix's own record:

| gate | KVM | TCG |
|------|-----|-----|
| `boot-r9-mesh-two-vm-stream-x64` | kvm1 PASS; kvm2 PASS | tcg1 RED rc=1; tcg2 RED rc=1 |
| `boot-r9-mesh-two-vm-stream-crl-x64` | kvm1 PASS; kvm2 PASS | tcg1 PASS |
| `boot-r9-mesh-two-vm-stream-rekey-x64` | kvm1 PASS; kvm2 PASS | tcg1 INTERRUPTED, no verdict; tcg2 RED rc=1 |

Lane G's agent stopped on its provider's usage limit at about 15:08 with the re-key gate's TCG driver in its fourth step; that leg has no verdict, and `g-finish.sh` ran the legs after it.  The agent wrote no report; everything here is the matrix's own record.

### What each Node B capture says of its mount

Counted from the captures: how many times `rc` answered `missing newline at end of line` (its parser's words for a line that ended inside a quote), and what followed the line that asked for the mount.

| run | rc's unterminated lines | after the mount was asked for |
|-----|------------------------:|------------------------------|
| `stream-crl-x64-kvm1` | 0 | the server closed before a message completed, on 3 of its dials |
| `stream-crl-x64-kvm2` | 0 | the server closed before a message completed, on 3 of its dials |
| `stream-crl-x64-tcg1` | 2 | Node B's own factotum refused `begin`, on 3 of its dials |
| `stream-rekey-x64-kvm1` | 0 | the program ran on Node A (after 12 re-keys) |
| `stream-rekey-x64-kvm2` | 0 | the program ran on Node A (after 11 re-keys) |
| `stream-rekey-x64-tcg1` | 2 | Node B's own factotum refused `begin`, on 3 of its dials |
| `stream-rekey-x64-tcg2` | 2 | Node B's own factotum refused `begin`, on 3 of its dials |
| `stream-x64-kvm1` | 0 | the program ran on Node A |
| `stream-x64-kvm2` | 0 | the program ran on Node A |
| `stream-x64-tcg1` | 2 | Node B's own factotum refused `begin`, on 3 of its dials |
| `stream-x64-tcg2` | 2 | Node B's own factotum refused `begin`, on 3 of its dials |

### The probe: are lines typed that way lost?

Two boots of the composed image at `b812b5a3` (lane S's tree; the evidence driver's boot to the prompt), and in each guest three phases of twelve typed lines, a line `echo X<tag>` and seventy letters — a command about as long as the feed loader's, and, like it, one `echo` run a line.  Each line a guest runs prints its tag at a line's start; the count is of those.  The driver is `records/probe/probe-feed.expect` (cut by `mkprobe.py` from the evidence driver); its counting lines were run first on a capture of known content (`calib.py`).

| accel | phase | answered, of 12 | typed echoes seen | rc: missing newline | rc: syntax error | typing took | quiet after |
|-------|-------|--------------:|------------------:|---------------------:|-----------------:|-------------:|------------:|
| tcg | F: a line every 120 ms, no wait — the feed loader's shape | 4, of 12 | 5 | 0 | 0 | 1444 ms | 6262 ms |
| tcg | W: the same, each line confirmed | 11, of 12 | 12 | 0 | 0 | 107500 ms | 3503 ms |
| tcg | S: a line every 600 ms, no wait | 12, of 12 | 12 | 0 | 0 | 7211 ms | 11781 ms |
| kvm | F: a line every 120 ms, no wait — the feed loader's shape | 12, of 12 | 12 | 0 | 0 | 1446 ms | 3501 ms |
| kvm | W: the same, each line confirmed | 12, of 12 | 12 | 0 | 0 | 2594 ms | 3502 ms |
| kvm | S: a line every 600 ms, no wait | 12, of 12 | 12 | 0 | 0 | 7211 ms | 3502 ms |

---

## 5. The legacy 9P gate (`06-07`) on x86_64

`boot-r9-legacy-9p-x64` had never run on an x86_64 host.  It is red at its host leg still, and the commit that fixed its mechanics says so in as many words (`6802b16b`).

The gate's every leg on this host, in order:

```
run	rc	secs	verdict
at the pin (b812b5a3, committed wrapper): legacy-kvm1, legacy-kvm2, legacy-tcg1 — see m/table.txt — all rc=1 at spawn: Could not set up host forwarding rule tcp::564-:564
with the port fix (review-1212, diff a51daad99771dd5e): fix-kvm1 — rc=1 secs=245 — at spawn: -serial stdio: cannot use stdio by multiple character devices (m/legacy-fix-2-serial-red)
with the port and serial fixes (review-1212 at b812b5a3 + diff ce728209cda87155): fix-kvm1 — rc=1 secs=323 — banner, services, prompt, rfno-legacy ok; host leg FAILED: mount: fsversion: fsrpc: muxrpc: unexpected eof (m/legacy-fix-3-no-listener)
with the port and serial fixes: fix-kvm2 — the same four stages ok, stopped before the host leg (m/legacy-fix-3-no-listener/fix-kvm2)
with a hand-started listener on tcp!*!564 (experiments, never to land): exp2, exp3 — host leg the same EOF; the guest TCP table unchanged after each dial; after the first dial one sweep hlisten killed by a refused note, pid 54 / pid 52 (m/legacy-exp)
committed 6802b16b on review-1212 (wt-0608): the runs diff plus three comment blocks; changed non-comment lines identical (m/recon); the final text passes the no-guest parse check (m/parsecheck-legacy); NOT pushed
VERDICT: the gate is RED at its host leg. The services image announces no tcp 564 listener and binds no NIC (its sweep is loopback-only by its own words); a venue decision for the owner
DONE
```

---

## 6. CI on the two tips

### The two tips, job by job

```
# CI's gate jobs on the two tips, as the API answered them (ci/check/*.json)
job                                    015cbfbd   b812b5a3
  boot-r9-tier1                         RED 8m06   RED 11m39
  boot-r9-net-smoke-iommu-x64           RED 20m15  RED 24m01
  boot-r9-net-smoke-heap-growth-x64     RED 23m23  RED 21m32
  boot-r9-mesh-two-vm-stream-a64        RED 12m43  RED 13m27
  boot-r9-net-smoke                     RED 16m42  RED 19m17
  boot-r9-net-smoke-high-frames-x64     RED 18m50  RED 18m35
  boot-r9-net-smoke-x64                 RED 23m36  RED 21m38
  boot-r9-std-suite-x64                 RED 16m06  RED 10m07
  boot-r9-net-smoke-high-bar-x64        RED 23m30  RED 18m28
  boot-r9-smp-stress-x64                RED 22m04  ok       
  boot-r9-mesh-three-vm-vde-a64         RED 10m46  RED 13m28
  boot-r9-sd                            RED 16m51  RED 17m01
  boot-r9-mesh-two-vm-x64               RED 19m52  ok       
  boot-r9-mesh-two-vm-stream-crl-a64    RED 12m39  RED 13m25
  boot-r9-mesh-two-vm-stream-rekey-a64  RED 14m03  RED 13m40
  boot-r9-std-suite-a64                 ok         RED 21m36
  boot-r9-std-x64                       RED 14m09  RED 14m35
  boot-r9-net-smoke-uefi-x64            RED 21m29  RED 22m20
  boot-r9-mesh-three-vm-vde-star-a64    RED 13m20  RED 11m03
015cbfbd: 17 of 35 jobs success (17 of 35 completed)
b812b5a3: 18 of 35 jobs success (18 of 35 completed)
# the reds at b812b5a3, with the failing step and its duration
   boot-r9-smoke-x64-avx2-tcg            ok       
   boot-r9-mem-pressure                  ok       
   boot-r9-smp-stress                    ok       
   b812b5a3 boot-r9-sd: failure at step 'composed aarch64 storage gate — `#S` over one pair of disks twice, through the shell' (16m45), job 17m01
   b812b5a3 boot-r9-tier1: failure at step 'aarch64 tier-1 sweep (explicit TCG)' (11m19), job 11m39
   boot-r9-large-memory-x64              ok       
   boot-r9-smoke-x64-smp1                ok       
   boot-r9-auth-x64                      ok       
   b812b5a3 boot-r9-mesh-two-vm-stream-crl-a64: failure at step 'aarch64 certified two-guest mesh — revoked MeshCert refused, no ELF64 (explicit TCG)' (13m07), job 13m25
   boot-r9-smoke                         ok       
   boot-r9-sd-x64                        ok       
   b812b5a3 boot-r9-net-smoke-x64: failure at step 'x64 composed net gate (explicit TCG)' (21m20), job 21m38
   boot-r9-cpu                           ok       
   quick-gate-tcg                        ok       
   boot-r9-mesh-two-vm-x64               ok       
   b812b5a3 boot-r9-std-suite-a64: failure at step "aarch64 -smp 2 suite gate — the std's suite and upstream's own tests, each to its pin (explicit TCG)" (21m15), job 21m36
   b812b5a3 boot-r9-net-smoke-uefi-x64: failure at step 'x64 net gate under OVMF (explicit TCG)' (22m04), job 22m20
   b812b5a3 boot-r9-mesh-three-vm-vde-star-a64: failure at step 'aarch64 concurrent mesh — vde_switch L2, B and C mount A together (explicit TCG)' (10m40), job 11m03
   b812b5a3 boot-r9-std-x64: failure at step 'x64 -smp 2 std gate — an r9-built std program in the chain image (explicit TCG)' (14m19), job 14m35
   b812b5a3 boot-r9-net-smoke: failure at step 'composed aarch64 net smoke' (19m02), job 19m17
   b812b5a3 boot-r9-mesh-three-vm-vde-a64: failure at step 'aarch64 three-host mesh — vde_switch L2, A exports, B and C mount/exec (explicit TCG)' (13m08), job 13m28
   b812b5a3 boot-r9-mesh-two-vm-stream-a64: failure at step 'aarch64 certified two-guest mesh — QEMU stream L2, factotum Noise, sealed mount, remote exec (explicit TCG)' (13m08), job 13m27
   boot-r9-sd-high-frames-x64            ok       
   boot-r9-smp-stress-x64                ok       
   boot-r9-smoke-x64-release             ok       
   boot-r9-mem-pressure-x64              ok       
   b812b5a3 boot-r9-net-smoke-iommu-x64: failure at step "x64 net gate behind qemu's Intel IOMMU (explicit TCG)" (23m46), job 24m01
   boot-r9-mesh-two-vm-a64               ok       
   boot-r9-std-a64                       ok       
   b812b5a3 boot-r9-net-smoke-heap-growth-x64: failure at step 'x64 net gate, the kernel heap growing (explicit TCG)' (21m16), job 21m32
   b812b5a3 boot-r9-mesh-two-vm-stream-rekey-a64: failure at step 'aarch64 certified two-guest mesh — live in-band re-key at threshold 8, mount/exec continues (explicit TCG)' (13m23), job 13m40
   boot-r9-smoke-release                 ok       
   b812b5a3 boot-r9-std-suite-x64: failure at step "x64 -smp 2 suite gate — the std's suite and upstream's own tests, each to its pin (explicit TCG)" (9m43), job 10m07
   b812b5a3 boot-r9-net-smoke-high-bar-x64: failure at step "x64 net gate, the NIC's BAR at 6 GiB (explicit TCG)" (18m04), job 18m28
   b812b5a3 boot-r9-net-smoke-high-frames-x64: failure at step 'x64 net gate, 8G guest, every frame above 4 GiB (explicit TCG)' (18m19), job 18m35
# xtask
job                       015cbfbd   b812b5a3
015cbfbd: 10 of 10 jobs success (10 of 10 completed)
b812b5a3: 10 of 10 jobs success (10 of 10 completed)
```

### Where the reds begin

Three pushes on `main`, every gate job classified by its log's own verdict line.  `d376dfbf` is the last push before Phase 11 landed; `f85de63e` is the landing's records commit, 105 commits later; `b812b5a3` is the pin.  Computed from the saved listings and each red job's own log:

| push | pushed (UTC) | green, of 35 | red, by class |
|------|--------------|-----------:|---------------|
| `d376dfbf` | 2026-12-12 15:14 | 30 | 1 the transitional NIC refused; 1 `FAIL (tree) — timed out`; 1 `TIMEOUT at stage: stdsuite`; 1 a note refused on the stack rule; 1 `TIMEOUT at stage: fs-dev` |
| `f85de63e` | 2026-12-12 15:49 | 18 | 5 `Node A never announced`; 1 the transitional NIC refused; 7 the `udp-echo` wedge; 1 `FAIL (tree) — timed out`; 1 a note refused on the stack rule; 1 `TIMEOUT at stage: fs-dev`; 1 `T1-FAIL units` |
| `b812b5a3` | 2026-12-12 18:40 | 18 | 5 `Node A never announced`; 7 the `udp-echo` wedge; 1 `FAIL (tree) — timed out`; 1 a binary not at its pin; 1 a note refused on the stack rule; 1 `TIMEOUT at stage: fs-dev`; 1 `T1-FAIL units` |

- Jobs red at `f85de63e` and not at `d376dfbf` — the ones that began with the landing: `boot-r9-mesh-three-vm-vde-a64`, `boot-r9-mesh-three-vm-vde-star-a64`, `boot-r9-mesh-two-vm-stream-a64`, `boot-r9-mesh-two-vm-stream-crl-a64`, `boot-r9-mesh-two-vm-stream-rekey-a64`, `boot-r9-net-smoke`, `boot-r9-net-smoke-heap-growth-x64`, `boot-r9-net-smoke-high-bar-x64`, `boot-r9-net-smoke-high-frames-x64`, `boot-r9-net-smoke-iommu-x64`, `boot-r9-net-smoke-uefi-x64`, `boot-r9-net-smoke-x64`, `boot-r9-tier1`.
- Red at `d376dfbf` and green at `f85de63e`: `boot-r9-std-suite-a64`.
- Red on the pin and green at `f85de63e`: `boot-r9-std-suite-a64`.
- Green on the pin and red at `f85de63e`: `boot-r9-mesh-two-vm-x64`.

### The reds on `b812b5a3`, by class

| jobs | the log's own words | the jobs |
|-----:|---------------------|--------|
| 5 | `Node A never announced` | `boot-r9-mesh-three-vm-vde-a64`, `boot-r9-mesh-three-vm-vde-star-a64`, `boot-r9-mesh-two-vm-stream-a64`, `boot-r9-mesh-two-vm-stream-crl-a64`, `boot-r9-mesh-two-vm-stream-rekey-a64` |
| 7 | the `udp-echo` wedge | `boot-r9-net-smoke`, `boot-r9-net-smoke-heap-growth-x64`, `boot-r9-net-smoke-high-bar-x64`, `boot-r9-net-smoke-high-frames-x64`, `boot-r9-net-smoke-iommu-x64`, `boot-r9-net-smoke-uefi-x64`, `boot-r9-net-smoke-x64` |
| 1 | `FAIL (tree) — timed out` | `boot-r9-sd` |
| 1 | a binary not at its pin | `boot-r9-std-suite-a64` |
| 1 | a note refused on the stack rule | `boot-r9-std-suite-x64` |
| 1 | `TIMEOUT at stage: fs-dev` | `boot-r9-std-x64` |
| 1 | `T1-FAIL units` | `boot-r9-tier1` |

`boot-r9-std-x64` passes `fstest: PASS 32 checks` first and then hangs at `fs-dev`; `boot-r9-std-suite-x64`'s refused note is pid 19 on the pin and pid 13 at `d376dfbf`.

### The timeline on `main`

| push | pushed (UTC) | `gates` |
|------|--------------|---------|
| `b812b5a3` | 2026-12-12 18:40 | in_progress |
| `87abebba` | 2026-12-12 18:17 | failure |
| `015cbfbd` | 2026-12-12 16:59 | failure |
| `f85de63e` | 2026-12-12 15:49 | failure |
| `d376dfbf` | 2026-12-12 15:14 | failure |
| `ac8551df` | 2026-12-12 13:41 | failure |
| `a486d7f4` | 2026-12-12 13:14 | failure |
| `810d0eb9` | 2026-12-12 09:37 | failure |
| `c892f127` | 2026-12-12 08:12 | failure |
| `8eba2464` | 2026-12-12 07:59 | failure |
| `457c43f5` | 2026-12-12 07:38 | failure |
| `9e5601b3` | 2026-12-12 06:22 | failure |
| `0e6ee56d` | 2026-12-12 01:15 | failure |
| `d4c38186` | 2026-12-12 00:52 | failure |
| `a194f26e` | 2026-12-11 22:39 | failure |
| `12bc766d` | 2026-12-11 21:47 | failure |
| `9ac68ea5` | 2026-12-11 19:13 | failure |
| `aca3a8b9` | 2026-12-11 17:23 | failure |
| `c39d476d` | 2026-12-11 16:38 | failure |
| `a4451713` | 2026-12-11 15:53 | failure |
| `be1cc60c` | 2026-12-11 15:51 | failure |
| `76b6de5d` | 2026-12-11 14:50 | failure |

(`main-runs.json` and its two later pages, as the API answered them on the day; the pin's run was still in flight in the first page and was read again at its end.)

### Each red's verdict line on `b812b5a3`

```
boot-r9-mesh-three-vm-vde-a64:
    aarch64 three-host mesh — vd | error: Node A never announced (capture: /home/runner/work/r9/r9/target/gates/mesh-three-vm-vde-a64/node-a.log)
boot-r9-mesh-three-vm-vde-star-a64:
    aarch64 concurrent mesh — vd | error: Node A never announced (capture: /home/runner/work/r9/r9/target/gates/mesh-three-vm-vde-star-a64/node-a.log)
boot-r9-mesh-two-vm-stream-a64:
    aarch64 certified two-guest  | error: Node A never announced (capture: /home/runner/work/r9/r9/target/gates/mesh-two-vm-stream-a64/node-a.log)
boot-r9-mesh-two-vm-stream-crl-a64:
    aarch64 certified two-guest  | error: Node A never announced (capture: /home/runner/work/r9/r9/target/gates/mesh-two-vm-stream-crl-a64/node-a.log)
boot-r9-mesh-two-vm-stream-rekey-a64:
    aarch64 certified two-guest  | error: Node A never announced (capture: /home/runner/work/r9/r9/target/gates/mesh-two-vm-stream-rekey-a64/node-a.log)
boot-r9-net-smoke:
    composed aarch64 net smoke | smoke-r9-net: TIMEOUT at stage: udp-echo
    composed aarch64 net smoke | error: composed net smoke FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/smoke-r9-net/smoke-r9-net.log)
boot-r9-net-smoke-heap-growth-x64:
    x64 net gate, the kernel hea | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    x64 net gate, the kernel hea | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/net-smoke-heap-growth-x64/smoke-
boot-r9-net-smoke-high-bar-x64:
    x64 net gate, the NIC's BAR  | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    x64 net gate, the NIC's BAR  | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/net-smoke-high-bar-x64/smoke-r9-
boot-r9-net-smoke-high-frames-x64:
    x64 net gate, 8G guest, ever | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    x64 net gate, 8G guest, ever | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/net-smoke-high-frames-x64/smoke-
boot-r9-net-smoke-iommu-x64:
    x64 net gate behind qemu's I | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    x64 net gate behind qemu's I | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/net-smoke-iommu-x64/smoke-r9-net
boot-r9-net-smoke-uefi-x64:
    x64 net gate under OVMF (exp | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    x64 net gate under OVMF (exp | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/net-smoke-uefi-x64/smoke-r9-net.
boot-r9-net-smoke-x64:
    x64 composed net gate (expli | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    x64 composed net gate (expli | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/smoke-r9-net-x64/smoke-r9-net.lo
boot-r9-sd:
    composed aarch64 storage gat | sd-r9: FAIL (tree) — timed out
    composed aarch64 storage gat | error: sd-r9 FAILED at boot 1 (capture: /home/runner/work/r9/r9/target/gates/sd-r9/sd-r9-boot1.log, run directory: /home/runner/work/r9/r9/target/gat
boot-r9-std-suite-a64:
    aarch64 -smp 2 suite gate —  | error: suite FAILED — a binary is not at its pin (the checker named each above; capture: /home/runner/work/r9/r9/target/gates/std-suite-a64/std-suite
boot-r9-std-suite-x64:
    x64 -smp 2 suite gate — the  | note: pid 19 refused: note: bad note stack (stack spoofing refused)
    x64 -smp 2 suite gate — the  | std-suite-x64: FAILED — FAILED at stage: stdsuite — rc wrote no status to /tmp/stdsuite.done (the capture has what `cat` answered)
    x64 -smp 2 suite gate — the  | error: suite FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/std-suite-x64/std-suite-x64.log)
boot-r9-std-x64:
    x64 -smp 2 std gate — an r9- | std-r9-x64: TIMEOUT at stage: fs-dev
    x64 -smp 2 std gate — an r9- | error: std FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/std-r9-x64/std-r9-x64.log)
boot-r9-tier1:
    aarch64 tier-1 sweep (explic | T1-FAIL writeprobe readback
    aarch64 tier-1 sweep (explic | tier1-r9: post-pass FAILED — missing T1-OK units
    aarch64 tier-1 sweep (explic | error: tier-1 r9 gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/tier1-r9/tier1-r9.log)
```

---

## 7. The perfbench, before against after

_Pending — the perfbench runs first in the host-alone window._

---

## 8. Findings put to the owner

### For the owner

1. **CI is red since `6b08a144` (pushed 2026-12-10 21:20 UTC); the last green `gates` run is `ac8d41bc` (pushed 2026-12-10 13:18 UTC).**  On `b812b5a3`, 18 of
   35 gate jobs pass.  The reds rose from 5 to 17 with the Phase 11 landing (`d376dfbf` to `f85de63e`, 105
   commits): 7 jobs now end at `TIMEOUT at stage: udp-echo` and 5 at `Node A never announced`, and none of
   those was red before the landing.  Neither class was reproduced on this host.

2. **The `udp-echo` wedge, as CI's own log shows it.**  In `boot-r9-net-smoke-x64` the kernel's idle dump
   names a `cat` (argv `/bin/cat`, a child of the fixture's `rc`) blocked on the console — `cons_wait=true` —
   beside a living `udpecho`.  The fixture's udp leg starts `ip/udpecho &` and closes a block with
   `} <>[4]/net/udp/clone || {` (the Harvey tree the flake pins, `build/x86_64/root-tree/lib/netip-loopback.rc`):
   a `cat` waiting on the console is a
   `cat` whose standard input is not the udp clone.  That the Rust `rc` does not apply `<>[4]` with `<[0=4]`
   as the C `rc` does is my reading, not a finding: no host-side pin of the Rust `rc` on that construct was
   run.  The jobs: `boot-r9-net-smoke`, `boot-r9-net-smoke-heap-growth-x64`, `boot-r9-net-smoke-high-bar-x64`, `boot-r9-net-smoke-high-frames-x64`, `boot-r9-net-smoke-iommu-x64`, `boot-r9-net-smoke-uefi-x64`, `boot-r9-net-smoke-x64`.

3. **The kernel's note rule kills what it refuses.**  `deliver_notes` delivers a pending note only into a
   handler in executable text with its whole stack window in one recognised stack; otherwise it prints
   `note: pid N refused: note: bad note stack (stack spoofing refused)` and the process dies with that text
   (PROC-04, the owner's design).  CI's `boot-r9-std-suite-x64` ends on it (pid 19 on the pin, pid 13 at
   `d376dfbf`).  On this host two boots of the services image each lost one of the sweep's `hlisten` listeners
   to it during the legacy gate's experiments (pid 54, pid 52), a moment after the host first dialled the
   guest.  Which note those processes were posted, and why that one, is not established.  Reported, not
   touched.

4. **The legacy 9P gate (`06-07`, `DIST-07`) cannot pass against the services image as either stands.**  Its
   three mechanics faults are fixed (`b812b5a3` on `main`, `6802b16b` here) and its four in-guest stages pass;
   its host leg then has nothing to dial.  The plan's venue is `hostfwd port 564` (`06-07-PLAN.md`: "dialing
   QEMU hostfwd port 564"), a port this host's unprivileged user cannot bind; and the image's sweep is
   loopback-only by its own words ("NO srv9, NO 9front tree, NO NIC: serial is the only egress"): it never
   binds the ether and its one listener announces `tcp9901` and `tcp9902`.  Which image is to serve 9P on
   564 to a NIC — the chain image the mesh gate boots, or a service added to the sweep — is the owner's call.

5. **Under TCG the three certified stream gates do not pass as the gates and the console stand, and the CRL
   gate's one TCG pass is hollow.**  Under KVM each passed twice.  Under TCG, in 5 of 5 Node B captures (the positive gate, 2 runs; the CRL gate, 1 run; the re-key gate, 2 runs (one interrupted)),
   `rc` answered
   `missing newline at end of line` twice — no KVM capture has it once — and Node B's own factotum then refused
   `begin` on every dial (`mesh: mount retry: aead: factotum begin refused`).  The feed loader types each key as
   lines of 91 characters, 120 ms apart, and confirms only the `cat … && echo B-n` that follows
   (`gates/mesh/two-vm-l2-x64-b.expect`, `load_feed`): whatever reached `/tmp/k` is loaded, so a line that lost
   bytes loads a broken key.  `rc`'s parser says those words for a line that ended inside a quote
   (`sys/src/libstd_r9/examples/rc/src/parse.rs`): a typed line lost its tail.  **So the CRL gate's TCG run
   passed for another reason than its KVM runs**: under KVM the server refuses the revoked client
   (`aeadloop: loopback eof before a message completed`), under TCG Node B's own factotum refused before a
   message left, and the driver accepts both.  **A probe shows the loss itself** (the table below the captures):
   to the same image at the pin, twelve lines typed 120 ms apart with no wait: under TCG 8 of 12 were not run
   (7 of them never echoed back), under KVM 0 of 12 were not run; typed 600 ms apart, under TCG 12 of 12 ran;
   each confirmed before the next, 11 of 12 ran.  Where a lost byte dies is still not pinned to a line of
   code: the kernel's console receive ring drops a byte when it is full (`x86_64/src/uart16550.rs`,
   `rx_ring_buffer`), the Rust `rc` reads its input a byte at a time (`startup.rs`, `interactive`), and a line
   typed while `rc` runs a foreground command is read only when `rc` returns to the console.  CI runs these
   gates' aarch64 twins under TCG; they die earlier, at `Node A never announced`.

6. **The triage plan's citations have drifted.**  `08-WINDOWS-TRIAGE.md` §4 puts the stress app at
   `flake.nix:1653-1664`; it is at `flake.nix:1676`.  Three of the fix hashes it credits are not ancestors of
   `main` — `194987d`, `12440e3`, `8ba6085` — the pre-landing hashes of commits that landed as `a66d8463`, `94bcfb3c`
   and `cc5ca4c9`.

7. **`#c/sysstat`'s `irq` is cpu0's alone, and `idle` and `irq` are not disjoint.**  In every evidence leg
   at the pin cpu0 carries `irq` under load (at most 40; 40 in `sys8-kvm1` under eight loops) while the
   secondaries read at most 0.  CPU 0's tick runs what the other ticks do not — the timeout sweep, the net-deadline sweep, the
   sealed-session poll, the console receive sweep and the cross-CPU watchdog check
   (`x86_64/src/platform/q35/timer.rs`, `tick`) — and all of it is inside its interrupt window.  The idle
   window spans `hlt`, so the interrupt that ends an idle wait lies in both windows and the two can sum
   above 100: one boot at `015cbfbd` read cpu0 `idle=85 irq=77` (`s/sys8-kvm1/run.out`).  An observation
   with its mechanism; nothing is changed.

8. **Smaller.**  At the pin a gate's image assembly rewrote the tracked
   `sys/src/libstd_r9/examples/ventitest/Cargo.lock` (cargo added a dependency the committed file lacked), so
   every pinned tree needed a guard or a restore; `92095d91`, pulled down during the review, records the
   dependency.  CI keeps a red gate's capture only for the quick gate:
   every other red names a `capture:` path on a runner that no one can read afterwards.  Under TCG a typed
   line now and then reaches `rc` mangled (`rc: #d/0: missing newline at end of line`) with the kernel's
   deliberate `sched: switch` marker printed inside its echo; the stream drivers type the command again,
   and the red run and a green run both show it.

---

## 9. Where the evidence is

Two places.  The small files the tables above are built from are committed beside this record, under `evidence/2026-12-12-x86-review/`, each under its name in the review's tree; the raw captures, each run's serial log and each red job's failed-step log, stay in scratch.

| what | where, under `target/ap-debug/review-1212/` |
|------|------------------------------------------|
| the `#25` series | `x/series-<shape>/`: `venue.txt`, `table.txt`, `verdict.txt`, a `run-NNN/` a run |
| the perfbench | `perf/ab/`: `TABLE.txt`, `verdict.txt`, a directory a boot |
| lane S | `s/pin/` (`venue.txt`, `table.txt`, a leg a directory); `s/table.txt` is its first two parts at `015cbfbd` |
| lane M | `m/`: `RED-015cbfbd.txt`, `table.txt`, `table-015cbfbd.txt`, `legacy-fix/table.txt`, the run directories it names |
| lane G | `g/`: `matrix.log`'s runs, a `*.run.log` and a capture directory a run; `matrix.log` |
| CI | `ci/`: `compare-015cbfbd-b812b5a3.txt`, `logs-<tip7>/` (each red job's failed steps' log), `check/` (the API's answers) |
| the scripts | `x/` (`conductor.sh`, `series.sh`, `queue.sh`, `parsecheck.expx`), `s/run*.sh`, `m/run*.sh`, `g-finish.sh`, `perf/ab.sh`, `records/` |

Scratch is untracked and was swept once before on this host; nothing above rests on it being kept — the record carries each reading, and the bundle carries each file a table was built from.
