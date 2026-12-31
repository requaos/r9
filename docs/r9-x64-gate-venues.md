# x64 composed gates: venues

This page covers where and how to run the four x86_64 composed gates, and which of their known failures belong to the venue and which to the code:

| App | Script | Driver | Image |
|---|---|---|---|
| `boot-r9-smoke-x64` | [smoke-r9-x64.sh](../nix/gates/smoke-r9-x64.sh) | [smoke-r9.expect](../gates/x86_64/smoke-r9.expect) | `chain` + `cpu` (two legs) |
| `boot-r9-net-smoke-x64` | [smoke-r9-net-x64.sh](../nix/gates/smoke-r9-net-x64.sh) | [smoke-r9-net.expect](../gates/x86_64/smoke-r9-net.expect) | `net` |
| `boot-r9-auth-x64` | [smoke-r9-auth-x64.sh](../nix/gates/smoke-r9-auth-x64.sh) | [two-vm-l2-a.expect](../gates/mesh/two-vm-l2-a.expect), [two-vm-l2-b.expect](../gates/mesh/two-vm-l2-b.expect) (mesh-only) | `chain` (two guests) |
| `boot-r9-tier1-x64` | [tier1-r9-x64.sh](../nix/gates/tier1-r9-x64.sh) | [tier1-r9.expect](../gates/x86_64/tier1-r9.expect) | `tier` |

The apps exist only on `x86_64-linux`. The flake adds them under `optionalAttrs (system == "x86_64-linux")` because the BIOS ISO builder is the q35 channel's venue. On macOS they can run only inside an amd64 Linux container or VM.

Status: H16 reported on 2026-12-16. It was [x64-venue.yml](../.github/workflows/x64-venue.yml) run 49909018004 on branch `ci/x64-venue-h16`, on a GitHub-hosted `Linux 7.0.0-1020-azure x86_64` runner with `/dev/kvm` usable. Each of the four gates ran under KVM and under TCG at two refs: the base `9fe5bde4+1c0334ce` and HEAD `1ad674d5`. The tooling is `nix/gates/x64-venue-check.sh` and `nix/gates/x64-venue-sig.py` (the signature comparator). Verdict: **no failure is venue-only.** Every failure seen under Docker/Rosetta reproduces with the same signature on native KVM and native TCG, so all of them are code. The full results are in [H16 results](#h16-results-2026-12-16).

## H16 results (2026-12-16)

| Gate | Base 9fe5bde4+1c0334ce, KVM / TCG | HEAD 1ad674d5, KVM / TCG | Verdict | Status after 1ad674d5 |
|---|---|---|---|---|
| smoke-x64 (`R9_SMP=1`) | `timeout@cpu-keyfs-ok` (hmntgen wedge), both | **PASS** / **PASS** | code (H12 wedge), fixed | fixed by H12 plus the mesh-only re-scope |
| net-smoke-x64 | KVM did not reach a verdict / `explicit-fail@ipconfig` (`dhcp recv: timeout`) | **PASS** / `timeout@v6-udp-echo` | code: H13 DHCP fixed; v6-udp-echo is a timing-dependent kernel race that TCG exposes | v6-udp-echo root-caused and fixed by UDP-CONNECT (`65bce0b9`: blocking devip reads honour a pending note; [UDP-CONNECT-findings.md](../.planning/desktop-milestone/UDP-CONNECT-findings.md)). Not yet re-run in CI |
| auth-x64 | `timeout@keysread` (hmntgen wedge), both | `timeout@A-ramfs-mounted`, both | code: the expect waited for a `ramfs: mounted on` line that H20.1's postmountsrv refactor removed | expectation fixed on `fix/ci-expectations` (merged in wave 3). Not yet re-run in CI |
| tier1-x64 | `T1-FAIL nm`, `T1-FAIL fpprobe`, both | the same, both | code | open (H11): `nm: /lib/tier1/nm-input.6: not an ELF or Plan 9 a.out`; fpprobe exits with `note: bad note stack (stack spoofing refused)` |

Native wall clock in seconds (KVM / TCG). Each figure includes the image bake:

| Gate | Base | HEAD |
|---|---|---|
| smoke-x64 (`R9_SMP=1`) | 1617 / 1226 (failing, includes a 600 s stage timeout) | 686 / 390 (passing) |
| net-smoke-x64 | 122 / 162 | 94 / 779 (TCG failing at the 600 s stage timeout) |
| auth-x64 | 783 / 798 | 495 / 492 (failing, includes a 600 s stage timeout) |
| tier1-x64 | 159 / 367 | 113 / 209 |

The artifacts of run 49909018004 are `x64-venue-HEAD-49909018004` and `x64-venue-9fe5bde4_1c0334ce-49909018004`. Each holds `summary.md`/`.tsv`/`.json` and, per accel and gate, the gate log plus its serial captures. The companion [gates.yml](../.github/workflows/gates.yml) run 49909017884 at the same commit had 15 jobs pass and 21 fail. Its triage is in the tracker. The root causes were the ramfs marker (RC1), the devip UDP race (RC2, UDP-CONNECT) and stale std expectations (RC3, `fix/ci-expectations`).

## Venues

| Venue | Accel | Status | Caveats |
|---|---|---|---|
| Native amd64 Linux with `/dev/kvm` | `kvm` (the default) | Reference venue. Exercised by H16 on a GitHub-hosted runner with KVM enabled (x64-venue.yml) | The user needs access to `/dev/kvm`. `R9_CPU` defaults to `host`. |
| Native amd64 Linux, no KVM | `R9_ACCEL=tcg` | Supported | The gate refuses to fall back to TCG silently: without `/dev/kvm` you must set `R9_ACCEL=tcg`. `R9_CPU` defaults to `qemu64`. |
| GitHub Actions `ubuntu-latest` | `R9_ACCEL=tcg` | Used by [gates.yml](../.github/workflows/gates.yml) on every push | Jobs: `boot-r9-smoke-x64-smp1` (`R9_SMP=1`), `boot-r9-smoke-x64-avx2-tcg`, `boot-r9-net-smoke-x64` and `boot-r9-auth-x64`, each with `timeout-minutes: 90`. tier1-x64 has no job in gates.yml, so it runs only by hand or through H16's manual workflow. |
| Docker Desktop amd64 container on Apple Silicon (Rosetta) | `R9_ACCEL=tcg` | Fallback only. H16 found that none of its H11 failures was venue-only: all of them reproduce natively | QEMU is itself an x86_64 binary translated by Rosetta, and it runs TCG inside that, so expect it to be several times slower than native TCG. There is no `/dev/kvm`. Nix needs `sandbox = false` and `filter-syscalls = false`. Timing-sensitive stages (600 s per stage) are the first suspects. |

## Host requirements and nix setup

- An amd64 Linux host or container, with Nix and flakes enabled (`experimental-features = nix-command flakes`).
- Run every app from the r9 checkout root. The scripts refuse to run when `$R9_ROOT/Cargo.toml` or the `xtask/manifests/amd64/<image>.toml` manifests are missing.
- Flakes see only tracked or staged files. Commit or `git add` your changes before you run a gate.
- The flake app's runtime inputs supply qemu, expect, procps (the survivor sweep), iproute2 (the hostfwd `ss` check) and the Rust toolchain for `cargo xtask image`. Nothing else needs to be installed on the host.
- Allow for disk space and a first-run build: each gate bakes its image into `target/images/x86_64/*.paq`. Observed sizes were chain about 8 MB, cpu about 61 MB, net about 14 MB and tier about 41 MB.

## Per-gate settings

Every gate takes `R9_ACCEL=kvm|tcg` (default `kvm`), `R9_CPU` (default `host` under KVM, `qemu64` under TCG), `R9_QEMU`, `R9_GATE_OUT` and `KERNDATE`. The machine is always q35. Each expect stage has a 600 s timeout, sized for TCG.

| Gate | `-smp` | Other env | Capture (under `target/gates/`) | Observed wall clock, Docker/Rosetta TCG, failing runs |
|---|---|---|---|---|
| smoke-x64 | `R9_SMP`, default 2. Use `R9_SMP=1` for the single-CPU leg, which is what CI and every milestone run used | `R9_MEM` (default 1024M), `R9_MEM_PATH`, `R9_SMOKE_LOG`, `R9_CPU_LOG`, `R9_SMOKE_DRIVER`. The `boot-r9-smoke-x64-release` app runs the release kernel | `smoke-r9-x64/smoke-r9.log`, `smoke-r9-x64/smoke-r9-cpu.log` | 1504–2779 s. Includes the `cpu` image bake and one 600 s stage timeout |
| net-smoke-x64 | fixed at 2 | `R9_MEM`, `R9_MEM_PATH`, `R9_QEMU_ARGV`, `R9_REQUIRE`, `R9_UEFI`, `R9_ISO_APPEND`, `R9_NET_LOG` | `smoke-r9-net-x64/smoke-r9-net.log` | 158–188 s, aborting at the first `netip: FAIL` |
| auth-x64 | two guests on a QEMU stream link | `R9_MESH_EXPECT=mounted` (default) or `refused` (mesh-only rewrite; the p9sk1 sweep and its demo password are retired) | `smoke-r9-auth-x64/` | not yet measured since the mesh-only rewrite |
| tier1-x64 | fixed at 2, with `-m 1024M` | `R9_TIER1_LOG`, `R9_TIER1_DRIVER` | `tier1-r9-x64/tier1-r9.log` | 298–334 s |

For native KVM and native TCG durations, see [H16 results](#h16-results-2026-12-16). A passing native smoke run takes about 7 minutes under KVM and about 6.5 under TCG. A failing stage adds its 600 s timeout.

The `smoke-x64` row and the two figures above describe the retired script. Since 2026-12-20 the app runs two `r9-vm` configurations on Fossil roots — see [LB-4 Step 1](#lb-4-step-1--the-x86_64-smoke-on-the-common-base-2026-12-20); a KVM run is about half a minute once the tree is built. The row is rewritten at the wave's close.

Typical runs:

```sh
R9_SMP=1 R9_ACCEL=tcg nix run .#boot-r9-smoke-x64
R9_ACCEL=tcg nix run .#boot-r9-net-smoke-x64
R9_ACCEL=tcg nix run .#boot-r9-auth-x64
R9_ACCEL=tcg nix run .#boot-r9-tier1-x64
```

On a KVM host, drop `R9_ACCEL=tcg`.

## One QEMU at a time, and cleanup

Run these gates one after another, never in parallel on the same host or checkout:

- The cpu leg of smoke-x64 and net-smoke-x64 bind the fixed slirp hostfwd ports `127.0.0.1:17010` and `127.0.0.1:5670` ([config_q35.toml](../x86_64/lib/config_q35.toml)).
- auth-x64 binds no TCP port. Its two guests share a QEMU `stream` netdev on a Unix socket, `$R9_GATE_OUT/run.XXXXXX/mesh.sock`, made per run ([two-vm-l2-common.tcl](../gates/mesh/two-vm-l2-common.tcl)). It cannot collide with the others on ports, but it still shares `target/images/x86_64/` and the CPU budget, so run it serially too. Keep `R9_GATE_OUT` short on macOS (the socket path limit is 104 bytes).
- All four gates rebuild images into the same `target/images/x86_64/`.
- Under TCG, a second guest also steals CPU from the 600 s stage budget.

Each script tags its QEMU with a unique `-name` (`R9_RUN_TAG`). Its EXIT trap kills only that tagged QEMU with `pkill -f '[q]emu-system-x86_64.*<tag>'`, so a QEMU from another run is never killed. After an interrupted run (for example a killed `nix run` or a container restart):

```sh
pgrep -af '[q]emu-system-x86_64'          # look for survivors; kill only your own
ss -ltnp | grep -E ':(17010|5670)\b'      # the hostfwd ports must be free
rm -rf target/gates/<gate>/run.*          # stale per-run scratch dirs, if the trap did not run
```

Unix sockets: these four gates use stdio serial and slirp only, so they create no Unix sockets. Other gates do use sockets, for example the desktop evidence venue's QMP and the mesh gates. On macOS a Unix socket path is limited to 104 bytes. Run socket-using gates from a short path, not from a deep `.claude/worktrees/...` or `/private/tmp/...` scratch directory. The same applies to any socket created under a macOS path that is bind-mounted into a container.

## Known failures

These were seen under Docker Desktop amd64 / Rosetta / TCG at `77f3fc6f` (main `9fe5bde4` plus the x64 symbol-strip fix), at `c94cdd47`, at a pre-B1-kernel control, and on `fix/x64-image-debuginfo`. The signatures were identical in every case (tracker H11). The logs were kept in the session scratchpad under `x64base-out/`, `x64fix/` and `x86check/ctr/`, which may since have been removed.

| Gate | Signature | Explanation so far | Fix status | Verdict |
|---|---|---|---|---|
| smoke-x64 (cpu leg) | `smoke-r9-x64: TIMEOUT at stage: cpu-keyfs-ok` | H12: `/bin/hmntgen /mnt` never exited, which wedged cpurc. The Rust mntgen joined its server thread instead of detaching the way Harvey's `postmountsrv` does | Retired by the mesh-only gate re-scope: the cpu leg no longer runs keyfs or mntgen ([GATE-RESCOPE-MESH-ONLY.md](../.planning/desktop-milestone/GATE-RESCOPE-MESH-ONLY.md)). The H12 fix (`eae30632`, `a540154a`) stays merged | **code** (reproduced natively by H16 at the base ref); retired (mesh-only) |
| auth-x64 | `smoke-r9-auth-x64: TIMEOUT at stage: keysread` | Same hmntgen wedge (H12), seen under `auth-sweep.rc` | Retired: `auth-sweep.rc` and the `auth` image are gone; the gate is now the certified x64 mesh | **code** (reproduced natively by H16 at the base ref); retired (mesh-only) |
| net-smoke-x64 | `ipconfig: dhcp: dhcp recv: timeout`, then `netip: FAIL ipconfig` | H13: the Rust ipconfig had no `add :: ::` preconfig, freed its reply conv as soon as it announced it, and did not use headers mode. DISCOVER never reached the wire | Fixed in userspace by `e4ea190a` (H13; [H13-findings.md](../.planning/desktop-milestone/H13-findings.md)). Verified by H16: DHCP passes on KVM and TCG at `1ad674d5` | **code, fixed** (base reproduces natively) |
| tier1-x64 | `T1-FAIL nm` (`nm: /lib/tier1/nm-input.6: not an ELF or Plan 9 a.out`), `post-pass FAILED — missing T1-OK nm` | Not yet root-caused (H11) | open | **code** (same on native KVM and TCG, both refs; H16) |
| tier1-x64 | `T1-FAIL fpprobe` (process exits with `note: bad note stack (stack spoofing refused)`) | Not yet root-caused (H11) | open | **code** (same on native KVM and TCG, both refs; H16) |
| smoke-x64 / auth-x64 (and services-x64) | keyfs/authsrv/exportfs/debug/secuser legs fail with "file does not exist" / not found | H20.4 stopped staging about 64 multi-call names that had no implementation, among them 33 auth names that pointed at `auxtools.elf` | Expected after H20.4 (`d9a0bac3`, on `integ/h20-wave1`). Owner decision MESH-ONLY: the authsrv/keyfs/secuser/debug legs are retired, and exportfs is restaged for local uses (H20.4 exportfs crate) | code, by design (not venue) |
| any leg that starts `secstored` / `secstore -S` | prints why it refuses and exits 1 without listening | H20.6: r9 has no PAK, so secstored fails closed instead of serving unauthenticated | By design (`00860726`, on `integ/h20-wave1`) | code, by design (not venue) |

The verdicts use three classes: **venue** (the failure reproduces only under Docker/Rosetta), **code** (it reproduces on native TCG/KVM or in CI) and **fixed** (it is gone at HEAD). H16 found no venue-only failure. The logs are in the run 49909018004 artifacts listed under [H16 results](#h16-results-2026-12-16). Re-run `x64-venue.yml` (or push a `ci/x64-venue*` branch) after the next x64 code change to classify new signatures.

## Docker Desktop amd64 (Rosetta) recipe

Use this only when no amd64 Linux host or CI is available. This is the recipe used throughout this milestone.

1. Record the containers and volumes you already have, then start a throwaway container. Mount the main checkout read-only (not a worktree, because a worktree's `.git` is a file) and a short output directory:

   ```sh
   O=/tmp/r9x64; mkdir -p "$O"
   docker ps -a --format '{{.Names}}' > "$O/containers-before.txt"
   docker volume ls -q > "$O/volumes-before.txt"
   docker run -d --name r9x64 --platform linux/amd64 --privileged --cpus=6 \
     -v /path/to/r9:/mnt/r9:ro -v "$O":/out ubuntu:24.04 sleep infinity
   ```

2. Save this as `$O/setup.sh` and run `docker exec r9x64 bash /out/setup.sh > $O/setup.log 2>&1`. This is the milestone's setup script, verbatim:

   ```bash
   #!/bin/bash
   set -euxo pipefail
   export DEBIAN_FRONTEND=noninteractive
   apt-get update -qq
   apt-get install -y -qq curl xz-utils git sudo gcc rsync ca-certificates >/dev/null
   id builder || useradd -m -s /bin/bash builder
   echo 'builder ALL=(ALL) NOPASSWD:ALL' > /etc/sudoers.d/builder
   mkdir -p /etc/nix
   cat > /etc/nix/nix.conf <<NC
   sandbox = false
   filter-syscalls = false
   experimental-features = nix-command flakes
   max-jobs = 2
   cores = 3
   NC
   mkdir -m 0755 -p /nix && chown builder /nix
   sudo -u builder -H bash -c 'curl -sSfL https://nixos.org/nix/install | sh -s -- --no-daemon'
   sudo -u builder -H bash -c 'git config --global --add safe.directory "*"; git clone -q /mnt/r9 ~/r9'
   ```

3. Run the gates one at a time, as `builder`, from the clone inside the container. Do not build on the bind mount. Pass `HOME` explicitly: with `docker exec -u builder` alone `HOME` is unset, so the nix profile is never sourced.

   ```sh
   docker exec -u builder -e HOME=/home/builder -e USER=builder r9x64 bash -c '
     . ~/.nix-profile/etc/profile.d/nix.sh
     cd ~/r9 && git fetch -q /mnt/r9 <branch> && git checkout -q --detach FETCH_HEAD
     run() { n=$1; shift; t0=$(date +%s); "$@" > /out/gate-$n.log 2>&1; echo "$n rc=$? $(( $(date +%s)-t0 ))s" | tee -a /out/gates-summary.txt; }
     run smoke-smp1 env R9_SMP=1 R9_ACCEL=tcg nix run .#boot-r9-smoke-x64
     run net-smoke  env R9_ACCEL=tcg nix run .#boot-r9-net-smoke-x64
     run auth       env R9_ACCEL=tcg nix run .#boot-r9-auth-x64
     run tier1      env R9_ACCEL=tcg nix run .#boot-r9-tier1-x64'
   ```

   The serial captures are under `/home/builder/r9/target/gates/<gate>/` in the container. Copy them out with `docker exec r9x64 cat ...` before you remove the container.

4. Clean up, and check that you left nothing behind:

   ```sh
   docker rm -f r9x64
   docker ps -a --format '{{.Names}}' | diff - "$O/containers-before.txt" && echo containers-same
   docker volume ls -q | diff - "$O/volumes-before.txt" && echo volumes-same
   ```

   Remove any git bundle or worktree you created for the run (`git worktree prune`). Keep `ubuntu:24.04` only if it was there before.

Per the standing owner rule, an x86_64 kernel byte change still needs the x64 TCG gates in an amd64 Docker container, with cleanup afterwards, until CORR-02 lands. After CORR-02 lands, green CI on the commit is the check ([STATE.md](../.planning/STATE.md), Standing Owner Rules).

## LB-3 launch-base gates and Task 6 measurements (2026-12-19/20)

The five launch-base gates now run as `nix run .#r9-vm -- gates/nix/<gate>.nix`
(and through the unchanged `boot-r9-*` app names).  Host: Apple M5 Max,
aarch64-darwin, 18 CPU, 128 GiB; aarch64 guests used `R9_ACCEL=hvf`, x86_64
guests used Docker Desktop `linux/amd64` (`r9lb3`) with `R9_ACCEL=tcg`
(Rosetta emulation; no `/dev/kvm`).

### Task 6 — `std-suite-x64` image and boot

`gates/nix/std-suite-x64.nix` builds the suite base manifest
(`baseManifest = "suite"`), arch x86_64, kernel profile q35,
`imageBootstrap = false`, 1024 MiB root, 128 MiB budget, 17-package closure
(`beacon bind boot cat coreutils discover domctl echo factotum init ls mount
nettools paqfs ramfs rc wc`), fixed builder pubkey `ecba5a95…ea1d`.

| Measurement | Result |
|---|---|
| `r9Image` image build wall clock | 885 s (14 m 45 s; no concurrent builds, one TCG guest booting), output `/nix/store/7hwxy4xlkqsg762qinrdfbpcf3x545ll-r9-image-amd64-suite-0`, `root.img` 1,073,741,824 bytes |
| QEMU start to `r9-system: ready` | 36.4 s first run (one other TCG guest booting); 31.0 s isolated rerun |
| `r9-vm` boot wall clock / command wall clock | 31 s / 58 s isolated rerun (PASS, `R9-VM-PASS`) |
| Legacy `boot-r9-std-suite-x64` paqfs gate today | not re-run locally: its `cargo xtask image --image suite` rebuild under Rosetta was not rerun; the job is red on main at `c706c895` (plan record) and CI-runner timings await push |

Logs: `target/gates/launch-base/lb3/task6-image-build.log`,
`task6-boot.log`, `task6-boot-isolated.log`, and
`target/gates/launch-base/lb3/final-x64/task6/`.

### Reproduced gates, wall clocks and parity

Each gate was run twice on the committed tree (`cecb98a6`) through
`nix run .#r9-vm -- gates/nix/<gate>.nix`; both runs PASS.  Wall clocks are
the whole command, including Nix evaluation/build of anything not yet cached;
per-boot clocks are the prelude's `== boot N wall clock` and
`== boot N r9-system: ready at` lines.  Capture parity compares every
normalized line of the retired script's capture against the candidate
(numbers, addresses and digests normalized; ANSI cursor escapes, QEMU spawn
lines, console tear fragments and volatile duplicate scheduler/heap/status
poll lines handled as described in the logs).  Baselines: aarch64
fossil-root at `81550404`; aarch64 switch at LB-1's captures (`5265c20e`);
x86_64 fossil/UEFI/switch from the retired scripts at `3fc6ac3d` (main
after `81550404`; the x86_64 shim retired runs used prebuilt chain and
boot-fossil images copied from `wt-lb2` at the same commit because Rosetta
image assembly is the retired script's slow path; the x86_64 switch retired
run rebuilt `r9-rebuild`, `migctl`, `gui`/stats and the other stale target
ELFs from `3fc6ac3d`).

| Gate | Runs (command wall s) | Boot ready / wall clocks | Parity vs retired |
|---|---|---|---|
| `fossil-root-a64` (HVF) | run1 660 s (cold Nix kernel build), run2 41 s | run1 ready 4.9/3.0 s, walls 6/4 s; run2 ready 4.8/3.1 s, walls 6/3 s | 416/416 lines (a64 baseline; run1's `fossil...sched` tear matched in pieces) |
| `r9pkgs-switch-a64` (HVF) | run1 158 s, run2 155 s | run1 ready 12.6/3.5 s, walls 106/15/7 s; run2 ready 13.4/3.9 s, walls 112/18/8 s | 652/652 lines (LB-1 a64 baseline) |
| `fossil-root-x64` BIOS (TCG) | run1 234 s, run2 278 s | run1 ready 97.4/69.4 s, walls 102/82 s; run2 ready 122.2/66.8 s, walls 129/82 s | 450/450 lines |
| `fossil-root-uefi-x64` (TCG) | run1 344 s, run2 299 s | run1 ready 145.9/96.8 s, walls 169/104 s; run2 ready 112.5/88.3 s, walls 117/110 s | 472/472 lines (torn `fossil...exec` matched in pieces; volatile scheduler count ignored) |
| `r9pkgs-switch-x64` (TCG) | run1 1431 s, run2 1446 s | run1 ready 196.4/67.0 s, walls 1046/262/81 s; run2 ready 226.1/66.4 s, walls 1073/254/90 s | 1020/1020 lines (volatile status-poll repetitions ignored) |

Retired-script wall clocks on this host: aarch64 fossil-root 617 s cold
(22:20:59–22:31:16; the plan's 2026-12-18 range was 3 m 33 s–5 m 20 s per
leg); aarch64 switch LB-1 captures 126 s (104 + 15 + 7 s per boot); x86_64
fossil BIOS shim 137 s, UEFI shim 149 s; x86_64 switch shim 1521 s (boot
walls 1109 + 292 + 98 s).  The legacy aarch64 and x86_64 fossil gates spent
most of their wall clock assembling images; the new path builds the root
image once per content-addressed derivation and reuses it (a64 run2 41 s;
x86_64 fossil run2 278 s).

Regression smokes: `nix run .#boot-r9-smoke` PASS (aarch64, HVF; 489 s
including its cargo image assembly; capture
`target/gates/launch-base/lb3/final-a64/smoke/smoke-r9.log`).
`nix run .#boot-r9-smoke-x64` (x86_64, TCG): the chain leg passed its 54
stages; the cpu leg stops at the known pre-existing `MODSTASHMAX` panic
(`dev_exec: module stash length 0x4000000 != tag length 0x63cca11`) recorded
on `main` in the plan (`de359b83`, D-17), unchanged by LB-3. The images for
this run were staged by the host-native `xtask image` and supplied through
the app's `R9_ROOT` to avoid repeating the legacy Rosetta image bake; captures
`target/gates/launch-base/lb3/final-x64/smoke/smoke-r9{,-cpu}.log`.

## LB-4 Step 1 — the x86_64 smoke on the common base (2026-12-20)

`boot-r9-smoke-x64` (and its `-release` form; `-smp1` and `-avx2-tcg` are environment forms of it) now runs two `r9-vm` configurations, each on its own Fossil root: `gates/nix/smoke-x64-chain.nix` (the chain leg — the chain manifest's tree, the terminal service, `bootstrap = false`) and `gates/nix/smoke-x64-cpu.nix` (the cpu leg — the cpu manifest's tree, `bootstrap = true`, the hostfwd on 17010 as a second netdev). `mkSmokeX64App` in `flake.nix` runs them in that order and prints the retired driver's composite line, `smoke-r9-x64: ALL STAGES PASS — chain leg: …; cpu-chain leg: …`. `nix/gates/smoke-r9-x64.sh` and `gates/x86_64/smoke-r9.expect` are gone. `R9_ACCEL`, `R9_CPU` and `R9_SMP` still select the venue (r9-vm reads them) and `R9_GATE_OUT` still names the capture root; the CI jobs' commands did not change. The cpu leg's `MODSTASHMAX` panic — the cause of the three red `gates` jobs since `2a8e45e3` — is gone with the module stash it overflowed: each image is realized on its Fossil root.

Host: the x86_64 KVM host (i7-1260P, 16 logical CPUs, `/dev/kvm`), the committed tree `ddbf476d` (fast-forwarded onto `main` unchanged). Each run was on a fresh root. Wall clocks are the whole app, Nix's build of anything not yet cached included.

| Form | Accel | Green runs | App wall clock | Boot 1 wall clock, chain leg / cpu leg |
|---|---|---|---|---|
| `boot-r9-smoke-x64` | KVM (`R9_ACCEL=kvm`) | 2 | 207 s (the tree's rebuild included), 36 s | 13 s / 12 s, then 13 s / 11 s |
| `boot-r9-smoke-x64` | TCG (the default) | 2 | 165 s, 161 s | 75 s / 81 s, then 78 s / 75 s |
| `boot-r9-smoke-x64-release` | TCG | 1 | 184 s | 58 s / 63 s |
| `boot-r9-smoke-x64-release` | KVM | 1 | 27 s | 10 s / 9 s |
| `-smp1` (`R9_SMP=1`) | TCG | 1 | 183 s | 79 s / 96 s |
| `-avx2-tcg` (`R9_CPU=qemu64,+avx,+avx2,+xsave,+xsaveopt`) | TCG | 1 | 160 s | 75 s / 77 s |

Every run exited 0 with the composite pass line and 30 `smoke-r9-x64: stage ok` lines — 28 for `-smp1`, whose two legs print no `smp-online` line. Against the retired script's figures above (about 7 minutes under KVM, 6.5 under TCG) a KVM run is now about half a minute once the tree is built.

**Capture parity** (a binary-safe normalizer — numbers, addresses and digests normalized — since the host's `grep` chokes on NUL bytes and a shell comparer had printed `0 / 0`): the chain leg keeps 194 of the retired driver's lines and prints 214; its six old-only lines are the venue's own (the paqfs line, two no-disk lines, SeaBIOS's probe text, the `ls -l` owner now `glenda`, ps's paqfs line) and 26 are new. The cpu leg's six old-only lines include the two `MODSTASHMAX` panic lines; 49 are new. The printed stage names fell from 53 to 43: the prompt sub-stages are the prelude's `run` now, and `paqfs` became `root`.

**Checks that changed — recorded, none dropped silently:**

- The default accelerator is the venue's, `tcg` (the retired app's was KVM); `R9_ACCEL=kvm` selects KVM as before.
- `KERNDATE` is not read: the launch base's image builder stamps its own.
- The prelude's `match_max` is 262144 (the retired driver set 1048576).
- The cpu leg forwards 17010 only; the old argv carried a second forward on 5670 that nothing used.
- The bootconf seed line is re-keyed to `init=/rc/bin/r9-bootstrap -c`.
- The cpu leg prints `/bin/factotum: '/bin/factotum' file does not exist` — the launch base's cpurc names a binary the cpu tree does not stage; benign for the ladder, a wart in the fixture — and `cpusrv: no mesh_ca key …`.
- A bare `panic` on the wire fails the leg at once (`fail_on {panic}` in both tails). The retired driver's `expect_before` net never caught the `MODSTASHMAX` panic, so every old red rode the 600 s stage timeout.
- Captures live under `R9_GATE_OUT` (default `target/gates/smoke-r9-x64`, `…-release` for the release form), one directory per series (`smoke-r9-x64`, `smoke-r9-x64-cpu`).

**Not done:** the rest of the wave (steps 2–8); this document's closing rewrite — the `smoke-x64` row above still describes the retired script until then; `gates/x86_64/smp-stress.expect:5` and `gates/x86_64/tier1-r9.expect:9,13` still name the deleted `smoke-r9.expect` in comments (their machinery was copied from it; history, not calls); the three CI jobs first ran on the pushed tip at this landing — that run, not this table, is their CI record.

Logs (the x86_64 host alone): `target/gates/launch-base/lb4-s1/wave2/` (`summary.txt`, one directory per run, `tools/parity.py`), the retired app's red on the untouched tree at `target/gates/launch-base/lb4-s1/red-run-old-app.log`, and the implementer's `REPORT.md` beside it.

## LB-4 Step 2 — aarch64 single-guest gates

Each gate moved one at a time onto the launch base (Fossil root, fresh root
per boot, root at PCI slot 3, the prelude and a series tail).  Runs are
`env R9_ACCEL=hvf nix run .#<app>` in `wt-lb4-a64` (run1 then run2,
sequential); command wall clocks include Nix evaluation/builds, boot
ready/wall clocks are the prelude's lines.  The host carried heavy concurrent
Nix and guest load from other sessions during these runs (load average
~30–40), so command wall clocks are upper bounds.  Parity compares normalized
capture line multisets against the retired app's fresh HVF capture; expected
differences are the Fossil root/boot line, launch-base activation/hook lines,
hook-vs-prompt command echo ordering, capture file naming/location, and the
`R9-VM` PASS line.

| Gate | Runs (command wall s) | Boot ready / wall clocks | Parity vs retired |
|---|---|---|---|
| `boot-r9` (HVF) | run1 2436 s (cold shared Nix build), run2 404 s | run1 3.2 s / 5 s; run2 2.4 s / 5 s | no legacy run (interactive foreground QEMU, no driver/checks/pass marker); new checks prompt + `stacksmoke: depth 64 ok` preserved |
| `boot-r9-smoke` (HVF) | legacy 506 s; run1 968 s (cold shared Nix build), run2 56 s; CI `R9_SMP=1` 65 s | run1 5.6 s / 45 s; run2 5.7 s / 44 s; smp1 6.0 s / 43 s | 902/917 legacy normalized lines common; 15 legacy-only + 50 modern-only all expected (Fossil/activation/overlay/tears); 0 unexpected substantive diffs; all checks preserved (RED `ls-bin-rc` fixed) |
| `boot-r9-smoke-release` (HVF) | legacy 477 s; run1 413 s, run2 47 s | run1 5.0 s / 39 s; run2 4.9 s / 38 s | 902/917 legacy normalized lines common; 15 legacy-only + 50 modern-only all expected; 0 unexpected substantive diffs; all checks preserved; `smoke-r9.sh` retired |
| `boot-r9-net-smoke` (HVF) | legacy 272 s; run1 405 s, run2 28 s | run1 2.0 s / 21 s; run2 2.1 s / 21 s | 172/183 legacy normalized lines common; 11 legacy-only + 18 modern-only all expected (Fossil/activation/slot-3 disk/prompt); 0 unexpected substantive diffs; all checks preserved; `smoke-r9-net.sh` retired |
| `boot-r9-smp-stress` (HVF) | legacy 268 s; run1 260 s (after RED→fix), run2 24 s | run1 2.1 s / 18 s; run2 2.1 s / 17 s | 1647/1664 legacy normalized lines common; 17 legacy-only + 244 modern-only all expected (Fossil/activation/slot-3 disk/generation-overlay `ls /bin` 10x/worker-pid wait); 0 unexpected substantive diffs; all checks preserved (RED bare `wait` fixed to `wait $a/$b/$c`); `smp-stress-r9.sh` retired |
| `boot-r9-std-a64` (HVF) | fresh main run failed at `timetest` under earlier host load (255 s: 100 ms sleeps measured 150 ms); existing Dec 17 HVF capture PASS 125.5 ms used for parity | run1 469 s (cold build), run2 26 s (two consecutive PASS on retry after host load dropped; earlier 5 draft attempts RED only at `timetest` 139.7–148.7 ms) | run1 3.7 s / 21 s; run2 2.3 s / 17 s | 663/687 legacy normalized lines common (687 legacy / 712 modern); 24 legacy-only + 49 modern-only all expected (Fossil/activation/slot-3 disk/activation-process `wedgedbg` lines, plus Dec 17 capture predating `/dev/platformseed` and `principal` and old devroot error wording); 0 unexpected substantive diffs; all checks preserved, timetest PASS 11 (run1 126.8/125.8 ms, run2 125.1/125.8 ms); `std-r9-a64.sh` retired |
| `boot-r9-tier1` (HVF) | legacy 274 s; run1 2587 s (cold Nix kernel/initrd build under concurrent host load), run2 52 s | run1 17.2 s / 19 s; run2 17.5 s / 19 s | 220/234 legacy normalized lines common (234 legacy / 240 modern); 14 legacy-only + 20 modern-only all expected (Fossil/activation/slot-3 disk/bootconf/prompt); 0 unexpected substantive diffs; exact 44 T1-OK + 23 T1-SKIP + 9/9 writeprobe (`WP-OK union-create`) + `stacksmoke: depth 64 ok` parity after `port/src/namec.rs::create_chan_union` MCREATE fix; `tier1-r9.sh` retired |
| `boot-r9-cpu` (HVF) | legacy Dec 17 HVF capture; `nix build .#kernel-virt-cpu` cold 26:39.72 (final commit cached 1.02 s) | run1 1058 s (cold kernel/initrd/image rebuild; ready 3.4 s, boot 5 s), run2 30 s (ready 3.5 s, boot 5 s) | kernel `a786eaee` (`28eb7dc7` on `main`) adds `sd` to `virtcpu`; 78/89 normalized legacy lines common; 11 legacy-only + 18 modern-only all expected; 0 unexpected substantive diffs. Checks changed: root paqfs→fossil; bootconf line re-keyed to the launch-base bootstrap string plus `bootconf-order`; fixture `cpurc` staged at `rc/bin/cpurc-fixture` via `venue.extraFiles` and run as `boot.postBootCommands` (the tail stages seven markers); stat probe runs `rfork n` + `bind /dev/time` over `/lib/namespace` to keep the wstat/remove refusals; capture is `target/gates/cpu-r9/cpu-r9-boot1.log`; venue default `accel = "tcg"` (HVF via `R9_ACCEL=hvf`), pass line `R9-VM-PASS`; `cpu-r9.sh` retired |
| `boot-r9-std-suite-a64` (HVF) | legacy Dec 20 HVF capture; pins 156/0 | runA 3733 s (cold build; ready 2.6 s, boot 275 s), runB 287 s (ready 2.2 s, boot 275 s) | 29/29 held; `stdsuite` 156 passed / 0 failed / 16 ignored; parity runA 1941/2080 legacy normalized lines common (93.3%; 139 legacy-only + 41 modern-only all expected), runB 1931/2080 (92.8%; runA vs runB 1971 common, 11 legacy-only + 3 modern-only volatile). Check change: main `5eb0dc41` lets notes interrupt rendezvous waiters; replaced the stale `stdsuite` pin `limit_a_kill_note_does_not_end_a_process_parked_in_rendezvous` with `a_kill_note_ends_a_process_parked_in_rendezvous` (156/0 unchanged), with comments updated in `thread.rs`, `process.rs` and `std_upstream.rs`; `std-suite-a64.sh` retired |

Housekeeping from the same pass (no gate moved): the `xtask` error
(`gates/aarch64` typo in `xtask/src/gate.rs`) was a stale path; the actual
retired driver was `gates/aarch64/drive-r9.expect`, deleted with
`FULL_APPS_AARCH64_NO_SCRIPT` added for the moved scriptless apps (`090061a4`).
`cargo test -p xtask` green in 64.8 s.

### LB-4 Step 2 — gates stopped on blockers (not moved)

Each stopped gate was left on its legacy app; no check was weakened and no
red gate was committed.  Full evidence and root-cause notes are in
`target/gates/lb4-step2/<gate>-blocker.txt`; red captures/logs are under
`target/gates/lb4-step2/`.

| Gate | Legacy baseline | Draft run (command wall s) | Blocker |
|---|---|---|---|
| `boot-r9-mem-pressure` (HVF) | PASS, 262 s; capture `wt-lb4-a64/target/gates/lb4-step2/boot-r9-mem-pressure-legacy-capture/mem-pressure-r9.log` (`managed_frames=2048`, `evict_calls=53`, `reclaimed=1270`, `dropped_text=1215`, `dropped_data=55`, `free_failures=0`) | run1 409 s, RED before ready | **Documented paqfs-root exception** (owner decision: `r9-vm` with `boot.root.method = "paqfs"` planned, but the arm64 `bootfs.paq` supply does not exist in `r9-vm`). On the Fossil-root base `fossilsrv` (pid 4) hit `user fault: out of memory: nothing to page` at `palloc: managed_frames=2048` (8 MiB cap): the Fossil heap store needs the venti index floor 32 MiB + 4 MiB block cache; the retired paqfs root had no guest `fossilsrv`. See the escalation below. |

**Escalation — why `boot-r9-mem-pressure` stays legacy.** The owner decided
`r9-vm` with `boot.root.method = "paqfs"` (the documented paqfs exception
alongside `boot-r9-legacy-9p-x64` and the installer medium). The gap:
`flake.nix` carries only `initrd-fossil-{x64,a64}` (`boot-fossil.paq`, three
files, no userland); no flake package/derivation supplies arm64 `bootfs.paq`
(`cargo xtask image --arch aarch64 --image bootfs`); `nix/launch/{vm,plan}.nix`
know only the boot-fossil/install initrds and build only the flake supply (no
checkout/cargo), so paqfs `bootfs` cannot boot; `plan.nix` also always attaches
the slot-3 root disk unless `isFossil`; `venue.memory = "256M"` already causes
QEMU to rewrite `/memory@40000000` to 256 MiB; `palloc_max_frames=2048` is
carried via `boot.kernelParams`; `bootstrap = false` is needed. `boot-r9-mem-pressure-x64`
is held by the same paqfs-initrd gap.

## Launching the x86_64 desktop — `boot-r9-desktop-x64` (2026-12-20)

Not a gate, and no CI job (D-32): the desktop a person sits at, on the launch base. From the checkout root, with a display:

    nix run .#boot-r9-desktop-x64

A QEMU window (GTK, GL) opens with the r9 desktop: the release desktop kernel (`q35desktop`), the GL/Venus device, virtio keyboard and tablet, the sound device, under KVM. The configuration is the `desktop-x64` gate's (`gates/nix/desktop-x64-node.nix`: the shared desktop module, the full program set of the arm64 desktop manifest) with `gfx05` added (`gates/nix/desktop-x64-release-node.nix`); the venue is the gate's. No test runs: the series' tail (`gates/x86_64/desktop-x64-release.tail`) says where things are and leaves the seat to the window until QEMU leaves.

**A session.**

1. The first launch of a tree builds the kernel, the initrd, the ISO builder and the root image — the image compiles the desktop's packages (8 min 39 s on this host). Later launches find them in the store.
2. Every launch boots a fresh copy of the image. Its generation is realized when the image is built (`imageBootstrap = false`), so `r9-system: ready gen-0001` comes at 5.1 s under Xvfb and 12.7 s on the display `:0` — against 738–807 s for the `desktop-x64` gate's first boot, which leaves the install to the guest (D-10, D-16). `--set venue.imageBootstrap=true` is the gate's path, at this launcher too.
3. Log in at the window: `glenda` / `glenda`. rio starts and opens acme over its shell window; press the part of the shell window acme leaves visible, and type there.
4. `gfx05` is in the image and nothing starts it. In a shell window: `gfx05 --base '#G' --window hook` (or `software`).
5. Close the window to end the session: the launcher ends 0 and prints `DESKTOP-X64-RELEASE: the session ended`. A ctrl-C at the terminal ends it too: the launcher ends 1 and keeps the run directory.

**Knobs** are the launcher's (`nix run .#r9-vm -- --help`): `--set venue.gpuXres=1920 --set venue.gpuYres=1080` picks the scanout's size at launch — the desktop does not repaint a live resize, so choose it here — and `R9_MEM`, `R9_SMP`, `R9_XRES`, `R9_YRES`, `R9_GATE_OUT` are the environment forms. `R9_DESKTOP_DISK=<path>` keeps a root disk across launches: the app boots that disk in place (seeding it from the image on first use) and writes `<path>.stamp` naming the image it was made from; a later launch warns when the tree's image has moved on, while the kept root still boots its own generation (upgrading it is the launch base's switch). `--set venue.audioBackend=pa|pipewire|alsa|…` (or `R9_AUDIODEV`) picks QEMU's `-audiodev` driver for the sound device; the default `none` is silent.

**The window.** The window QEMU opens (1280×1008) shows the scanout at the host's GTK scale, 2 here — the login screen's 42-row title bar is 84 px tall in it, as in a 2048-wide window — so it holds the top-left 640×480 of a 1024×768 scanout. Resize or maximize it for the whole desktop; at 2048×1584 the scanout is shown whole at 2×.

**Where things are.** The console capture is `target/gates/desktop-x64-release/desktop-x64-release-boot1.log`. The run directory beside it (the ISO, the root's copy, the QMP socket) is removed when the session ends 0 and kept when it does not.

**Not.** Without `R9_DESKTOP_DISK` nothing persists across launches (the root is a copy of the image; `--set venue.rootImage=<path>` boots a given root image in a copy unless `venue.rootInPlace=true`). Audio is on `venue.audioBackend`, `none` by default. The window's title is the launcher's run tag.

**Recorded** (tree `95b78256`, under KVM): two full sessions ended by the window — under Xvfb (5.1 s to ready, 72 s) and on the display `:0` (12.7 s to ready, 82 s) — each with `/bin` holding 109 distinct names, every one of the arm64 desktop manifest's 96 under it (`aux/samterm` in its subdirectory), no `GFX05` line before gfx05 was typed, and gfx05 by hand `GFX05-OK` with the triangle read from a grab; one session interrupted (the launcher ended 1 in about a second, no QEMU left); one on the gate-style, guest-installed root through the same launcher. The evidence log is plan 14-02's.

**Recorded (tree `7752ccb8`, under KVM, 2026-12-21).** The gate's first-boot path through the launcher (`--set venue.imageBootstrap=true`, the release node with gfx05): two runs — `Installed gen-0001 … units=7`, `r9-system: ready` at 830.9 s and 853.2 s (the gate's boot 1 was 738–807 s), the desktop up, `/bin/gfx05` listed, the window closed, the launcher ended 0. A kept disk (`R9_DESKTOP_DISK`): a file written in session 1 was read in session 2 in two clean pairs; an interrupted session (launcher ended 1) left a disk the next launch booted and read; the stamp's warning after the image changed printed and the disk still booted. Audio: the null sink's monitor recorded silence on `venue.audioBackend = none` and the tone on `pa` (twice), `pipewire` and `alsa`.

## LB-4 Step 3 — x86_64 single-guest gates (2026-12-21)

One commit per gate; each moved gate is 2× GREEN under the container x86_64
TCG venue (`linux/amd64` Docker over Rosetta, `R9_ACCEL=tcg`; host Apple M5
Max, `aarch64-darwin`).  Command wall clocks include Nix evaluation/builds.

| Gate | Runs (command wall s) | Boot ready / wall clocks |
|---|---|---|
| `boot-r9-x64` | 1535 / 85 | 44.9 / 39.6 s ready; 75 / 71 s boot |
| `boot-r9-churn-x64` | 974 / 491 | 38.7 / 30.1 s ready; 577 / 468 s boot |
| `boot-r9-smp-stress-x64` | 622 / 318 | 27.8 / 27.0 s ready; 298 / 302 s boot |
| `boot-r9-std-x64` | 2858 / 2538 | 28.4 / 31.1 s ready; 2546 / 2513 s boot |
| `boot-r9-large-memory-x64` | 868 / 533 | 24.2 / 23.2 s ready; 600 / 509 s boot; 8G guest |
| `boot-r9-net-smoke-x64` (base) | 473 / 211 | 25.3 / 25.7 s ready; 205 / 204 s boot |
| `boot-r9-net-smoke-high-bar-x64` (`nicbar`) | 210 / 210 | 24.6 / 24.8 s ready; 201 / 202 s boot |
| `boot-r9-net-smoke-high-frames-x64` (`palloc_high_first`) | 230 / 218 | 27.6 / 25.6 s ready; 220 / 210 s boot |
| `boot-r9-net-smoke-iommu-x64` | 208 / 217 | 24.4 / 26.4 s ready; 198 / 209 s boot |
| `boot-r9-net-smoke-uefi-x64` | 208 / 211 | 26.8 / 27.3 s ready; 198 / 202 s boot |
| `boot-r9-net-smoke-heap-growth-x64` (`heapselftest`) | 218 / 217 | 27.1 / 27.0 s ready; 209 / 209 s boot |
| `boot-r9-net-soak-x64` (`R9_ACCEL=tcg R9_NET=tap`) | 715 / 444 | 24.7 / 26.5 s ready; 422 / 436 s boot |
| `boot-r9-stress-x64` (default tap venue) | 609 / 327 | 33.2 / 34.4 s ready; 312 / 318 s boot |

The six `boot-r9-net-smoke*` apps run one configuration
(`gates/nix/smoke-r9-net-x64.nix`) with venue overrides.  Retired scripts (8):
`nix/gates/{boot-r9-x64,churn-r9-x64,smp-stress-r9-x64,std-r9-x64,large-memory-r9-x64,smoke-r9-net-x64,soak-r9-net-x64,stress-r9-net-x64}.sh`.
Retired drivers (7):
`gates/x86_64/{churn-r9,large-memory,netsoak-r9,smoke-r9-net,smp-stress,std-r9,stress-r9}.expect`.

**Parity.** Only `boot-r9-net-smoke-x64` had a legacy green baseline
(`r9/target/gates/is4-approved-x64/.../HEAD-73f6a23c/tcg/net-smoke.out/smoke-r9-net.log`):
legacy 360 normalized line occurrences, new 382, 353 common; 7 legacy-only +
29 modern-only all expected launch-base/venue differences; no stage/check
dropped.  The other x64 gates had no legacy green baseline; checks were
preserved and their changes recorded: `std-x64` kept 355 stage patterns
(`NotFound` wording accepts both, `/dev` platformseed expectation, Tcl/global/ELF
resolver fixes); `smp-stress` replaced bare `wait` with explicit waits + PID
staging; `large-memory` capture naming; `net-smoke` uses one config and
compact `--set venue.qemuArgs=<json>` (finding: `r9-vm.sh`'s `R9_QEMU_ARGV`
uses `jq -Rn` non-compact output, breaking multi-token env overrides — left
untouched); `soak`/`stress` capture names; the rest is the general TCG
default/prelude naming.

**Held / blocked.** `boot-r9-services-x64` is held RED on the pre-existing H20
`B-cs-5` `!attr=rattr` ndb/cs missing failure (`devmnt: server error` fatal in
the prelude), `B-cs-7` cs host `*`, and `/boot/sentinel.txt` shadowed by the
initrd `/boot`; no check was weakened (drafts under
`target/gates/lb4-s3/services-blocker`).  `boot-r9-tier1-x64` and
`boot-r9-std-suite-x64` are unblocked by main's namec MCREATE `9e01afbd` and
Lane C's fixes but were not moved in this pass; `boot-r9-mem-pressure-x64` is
blocked by the paqfs initrd gap recorded under Step 2.  `xtask/src/gate.rs`
(`68268f38`) exempts `boot-r9-x64`, `boot-r9-smoke-x64`, `boot-r9-net-smoke-x64`,
`boot-r9-churn-x64`, `boot-r9-smp-stress-x64` in `FULL_APPS_X86_64_NO_SCRIPT`
and `boot-r9-net-soak-x64` / `boot-r9-stress-x64` in
`TAP_APPS_X86_64_NO_SCRIPT`; `cargo test -p xtask` green in 58 s.

## LB-4 Step 4 — Data disks and `venti-scale-x64` (2026-12-21)

With the Fossil root at PCI slot 3 (`#S/sdF0`, `virtio-blk-pci-non-transitional`), `nix/launch/{venue.nix,plan.nix,r9-vm.sh,vm.nix}` gained sparse (`size`), transitional (`device = "virtio-blk-pci"`), and `inPlace` data-disk options at PCI slots 4 and up (`#S/sdF1`, `#S/sdF2`), plus `diffutils` (`cmp`) in `r9-vm`. `sys/src/libstd_r9/examples/swapstress/src/main.rs` was also updated so `swapstress tier2 [<device>]` accepts an optional Tier-2 block device path (default `#S/sdF0/data`) instead of hardcoding `#S/sdF0/data`.

Host: Apple M5 Max (`aarch64-darwin`, HVF for aarch64; throwaway `linux/amd64` Docker container over `r9lb3cache` with `R9_ACCEL=tcg` under Rosetta for x86_64).

| Gate | Runs (command wall s) | Boot ready / wall clocks | Parity & checks |
|---|---|---|---|
| `boot-r9-sd` (HVF) | run1 2568 s (dirty-tree kernel rebuild), run2 61 s | run1 2.2 s / 15 s (boot 1), 2.0 s / 10 s (boot 2); run2 2.2 s / 15 s (boot 1), 2.4 s / 10 s (boot 2) | Slots 3/4/5 (`#S/sdF0` root, `#S/sdF1` transitional `1af4:1001`, `#S/sdF2` modern `1af4:1042`); `virtio-blk: 3 disks bound`, 3 BAR4s (`+0x10000/+0x20000/+0x30000`), 3 armed IRQs, `ls -p /dev` (20 entries incl. `platformseed` + `sdF0..2`), all `dd`/`part`/`delpart`/MD5 checks and byte-for-byte host `cmp` on both persisted disks across both boots; `sd-r9.sh` retired |
| `boot-r9-sd-x64` (TCG, Rosetta) | run1 (incl. cold chain base build), run2 134 s | run1 28.6 s / 44 s (boot 1), 25.8 s / 39 s (boot 2); run2 25.2 s / 39 s (boot 1), 40.2 s / 84 s (boot 2) | Slots 3/4/5 (`#S/sdF0` root, `#S/sdF1` transitional `1af4:1001`, `#S/sdF2` modern `1af4:1042`); `sdtest` over `#S/sdF1`/`#S/sdF2`, 3 IOAPIC GSI lines, `ls -l '#S'` & `'#S/sdF1'`, byte-for-byte host `cmp` on both persisted disks across both boots |
| `boot-r9-sd-high-frames-x64` (TCG, Rosetta) | run1 184 s, run2 150 s | run1 38.6 s / 71 s (boot 1), 57.6 s / 101 s (boot 2); run2 42.4 s / 67 s (boot 1), 46.3 s / 70 s (boot 2) | Reuses `sd-x64-node.nix` + `sd-x64.tail` (`-m 8G`, `palloc_high_first=1 blkbar=0x300000000`); all 5 required strings verified (`palloc: first frame above 4 GiB handed out`, `virtio-blk: 3 disks bound; pages above the 4 GiB alias: 3 of 3; BARs above it, mapped: 3 of 3`, and BAR4s `0x300000000`/`0x300004000`/`0x300008000`); `sd-r9-x64.sh` retired |
| `boot-r9-venti-scale-x64` (manual only, D-35) | image build 103 s (warm chain base); live 512M / `#S/sdF1/data` probe 95 s (`mount 64` + `names 64` PASS) | probe boot ready 64.2 s (TCG, Rosetta) | Sized against LB-3 Task 6 (31–36.4 s `std-suite`, 67–122 s `fossil-root` TCG -> `stageTimeout = 600` gives 5×–18× headroom; `memory = "512M"` gives headroom for ~108 MiB kernel `.bss` + 64 MiB root `fossilsrv` + 64 MiB `ventitest`); 300 TiB store shifted to slot 4 (`#S/sdF1/data`) via `VENTITEST_DEVICE`; `R9_VENTI_IMG` (`inPlace = true`) and `R9_VENTI_CHECK_CAPTURE` (positive `#S/sdF1/data` & negative `#S/sdF0/data` rejection) preserved; `venti-scale-x64.sh` retired |

### LB-4 Step 4 — gates stopped on blockers (not moved)

All four swap gates remain on their legacy paqfs apps without weakening any assertion (same architectural family as LB-4 Step 2's `boot-r9-mem-pressure` blocker):

| Gate | Draft probe (accel) | Blocker |
|---|---|---|
| `boot-r9-swap-x64` | TCG (Rosetta): boot ready 66.3 s (`indexDevice = "#S/sdF1/data"`, `budgetMiB = 2`, `palloc_max_frames=4096 zram=8M`), `bigblock: PASS`, RED at `bb-clean-swap` | Resident launch-base daemons (`fossilsrv`, `factotum`, `r9-rebuild` supervisor) hold ~2,727 of the 4,096 managed frames; ~385 cold daemon pages stay legitimately stored in zram after `bigblock` exits (`385/2048 swap`, `zram: bytes=3802 arenas=5` steady across all 8 readings), failing the `0/N swap` and `zram: bytes=0 arenas=0` post-exit leak checks |
| `boot-r9-swap-tier2-x64` | TCG (Rosetta): boot ready 62.1 s, `bigblock: PASS`, `swapstress: tier2 attached #S/sdF2/data as fd 4`, RED at `dirtied` | `swapstress`'s 1.4× (5,732-page) workload on top of the ~2,727-frame resident daemon footprint exhausts reclaimable frames during text `page-in` over 9P/`fossilsrv`, hitting `user fault: out of memory: nothing to page` and killing `r9-rebuild`, `rc`, and `init` |
| `boot-r9-swap-tier2` (aarch64) | HVF: boot ready 6.4 s (`indexDevice = "#S/sdF1/data"`, `budgetMiB = 2`), `bigblock: PASS`, `swapstress: tier2 attached #S/sdF2/data as fd 4`, RED at `dirtied` | Identical to `boot-r9-swap-tier2-x64`: `user fault: out of memory: nothing to page` kills `r9-rebuild` (pid 11), `rc` (pid 7), `init` (pid 1), and `swapstress` (pid 89) inside `palloc_max_frames=4096` |
| `boot-r9-swap` (aarch64) | Same `palloc_max_frames=4096 zram=8M` resident-daemon conflict as `boot-r9-swap-x64` | Same `0/N swap` / `zram: bytes=0 arenas=0` resident-daemon blocker; additionally requires host `xtask symbolize` over the built `elftest.elf`, which `r9Image` does not yet expose as an output artifact |

## LB-4 Step 5 — multi-guest mesh gates

Multi-guest cluster orchestration, packaged host `domctl` (`packages.<system>.domctl`),
prelude-adapted `gates/mesh/l2-common.tcl`, and all four transports (`slirp-hostfwd`
with ephemeral TCP ports, `stream`, `vde` via unprivileged `vde_switch` in short
`/tmp/r9m.XXXXXX` socket dirs, and macOS `vmnet` via `socket_vmnet_client`) landed
in `nix/launch/` with zero kernel edits.

| Gate | Runs (command wall s) | Boot ready / wall clocks | Status & parity |
|---|---|---|---|
| `boot-r9-mesh-two-vm-stream-crl-a64` (HVF) | run1 1216 s (cold commit-tagged kernel+initrd build), run2 67 s | node A ready 1.9 s / wall 16 s; node B ready 1.7–1.9 s / wall 10 s | **2× GREEN** (`6c38e857`); Fossil root on both nodes (slot 3, zero `paqfs...`), `mesh: bulkpage pager selftest ok`, `ramfs` + `factotum -s` + prompt-paced feed readback (4/4, 5/5), server-side CRL refusal (`mesh: bootstrap refused` ×3 on A), zero local factotum refusal, zero `hello from std`; expected diffs are Fossil/activation lines and `RAMFS-STARTED` prompt-sync echo |

### The mesh discovery gate on the x86_64 KVM host: a read timeout inside a frame (2026-12-30)

`boot-r9-mesh-discovery-x64` was green in CI's TCG leg and failed 5 times in 8 runs here under KVM at `a32aaeb0`, always at one line: after `discover: rebound mount=1`, `cat /n/remote/lib/namespace` answers `aeadloop: invalid sealed read or EOF (os error 1)` and the gate waits out `ROAM-OK` (122 s against a pass's 66–72 s).

**Where it is.** With the exporter's connection job instrumented, the roam is four connections: the mount's first one, a standby the client closes cleanly, one more that carries no data, and the one to the server's new address (`169.254.9.11`) that carries the failing request. On that one the attach (174 B) and the rebind's reclaim (118 B) are read and answered within 8 ms; the reader then sits through a first idle timeout of 1100 ms, and in a failure its second read ends at 1034 ms and at 1056 ms in the two traced runs — not the 1100 ms an empty read takes — with `mesh: read timeout`, and the read after it refuses in 0 ms (`mesh certified export refused`). The loop detaches, the connection closes, and the client's sealed reader reports EOF. In the traced pass the same read returns the 91-byte walk whole at 995 ms and the rest of the exchange reads in 0–1 ms.

**The cause.** `read_frame_timeout` (`port/src/mesh/certified.rs`) checked its deadline at the top of both of its loops, before asking whether anything had been read. A frame whose first bytes arrived after its 1000 ms idle deadline and before the 100 ms read crossing it ended was consumed, then reported as `mesh: read timeout`. Both callers take that error as "nothing arrived": the connection loop steps its deferred work and reads again, and the next read starts inside the frame, takes bytes of it for a length prefix, and refuses it. By the wire the server's stack ACKed the walk 1 ms after it arrived and FINned 2 ms later; nothing was held below the exporter. The driver sends the walk as soon as it sees the rebind marker, about 2.1 s after the rebind, which lands it 0–130 ms into the second read's crossing window — a pass before the deadline, a refusal after it.

**The fix.** The idle timeout is returned only before a frame's first byte. Once a byte is in hand the frame is read to its end, with the same wait again for its remainder; a peer that stops halfway is refused with `mesh: read stalled`, which neither caller recovers from, and a peer that closes inside a frame is refused as before. The worst case stays bounded at two waits. Five host tests drive the reader over a wire with a clock (the SMP test tick hook): the frame arriving after the deadline, its prefix straddling it, an idle reader, a frame that stops halfway, and a peer that closes inside a frame; the first two and the stall fail on the old checks with the gate's own error.

The client's own readers (`devmnt`'s `LocalExtReadIo`, `aead_loop`'s `read_reply`) fail closed on a timeout inside a message and tear the session down, so the exporter was the only reader that carried the continue-after-partial-read shape.

**Reading the wire.** A capture is only conclusive packet by packet (seq, ack, length); a listing that groups a direction's packets into runs prints the run's first packet time, and an ACK followed 2.2 s later by the data reads as though the data came at once.

**KVM results with the fix** — `a32aaeb0` and this change alone, `R9_ACCEL=kvm`, fresh images each run: `boot-r9-mesh-discovery-x64` passed 5 times in 5 runs (wall 63–176 s, the longest with its image build), where `a32aaeb0` alone had passed 3 times in 8. Captures in `target/gates/x64-verify-1229/disc-fix{1..5}/`. The TCG leg is CI's and was not run here.

### LB-4 Step 5 — gates stopped on kernel/venue blockers (not moved in `flake.nix`)

Ten of the twelve Step 5 gates hit a single kernel blocker on the Fossil-root
launch base: `port/src/mesh.rs:1278` (`RootVfs::new`) hardcodes
`crate::devroot::root().attach_root()`, exporting the three-file `boot-fossil`
initrd (`bin`, `boot`, `dev`, `env`, `fd`, `proc`, `root`, `srv`) instead of the
exporting process's Fossil root `/`.  Per the launch-base isolation guarantee, no
kernel bytes were edited; all 11 remaining apps stay on their working legacy
scripts in `flake.nix`, while their multi-guest configurations and tails are
staged under `gates/nix/` and `gates/mesh/` with `--print` / `nix eval` plan
verification and live HVF transport evidence under `target/gates/lb4-step5/`.

| Gate(s) | Transport / Venue | Probe evidence | Blocker |
|---|---|---|---|
| `boot-r9-mesh-two-vm-a64` | `slirp-hostfwd` (HVF) | `target/gates/lb4-step5/mesh-two-vm-a64-blocker/` — A ready 1.8 s, announced 564 on ephemeral host port 50957; B dialed and mounted | `port/src/mesh.rs:1278`: `/mnt/arm64/bin/rhello: '/mnt/arm64' no such file (os error 3)` |
| `boot-r9-mesh-two-vm-stream-a64`, `-rekey-a64` | `stream` (HVF) | `stream` + `domctl` + `factotum` + Noise IK proved 2× GREEN on `-crl-a64`; `--print` plans verified | `port/src/mesh.rs:1278`: positive mount execs `/mnt/arm64/bin/rhello` from exported root |
| `boot-r9-mesh-three-vm-vde-a64`, `-star-a64` | `vde` (HVF) | `target/gates/lb4-step5/mesh-three-vm-vde-star-a64-blocker/` — `vde_switch` started, B & C mounted A concurrently (`MOUNT-OK` on both) | `port/src/mesh.rs:1278`: `/tmp/arm64/bin/rhello: '/tmp/arm64' no such file (os error 4)` |
| `boot-r9-mesh-two-vm-vmnet-a64` | `vmnet` (Darwin HVF) | `target/gates/lb4-step5/mesh-two-vm-vmnet-a64-blocker/` — `socket_vmnet_client` launched both guests, B got `MOUNT-OK` | `port/src/mesh.rs:1278`: `/mnt/arm64/bin/rhello: '/mnt/arm64' no such file (os error 4)` |
| `boot-r9-mesh-discovery-a64` | `stream` (HVF) | `target/gates/lb4-step5/mesh-discovery-a64-blocker/` — `meshscale=10`, `groups=0x4` + `sign=` feeds, `MOUNT-OK` at `/n/remote` | `port/src/mesh.rs:1278`: `cat: can't open /n/remote/lib/namespace: '/n/remote/lib' no such file (os error 1)` |
| `boot-r9-mesh-two-vm-x64`, `boot-r9-mesh-discovery-x64`, `boot-r9-auth-x64` | `slirp-hostfwd` / `stream` (`x86_64-linux`) | `nix eval` plans verified for `x86_64-linux` (109–122 B boot strings, 1 deduplicated `r9Image`) | `port/src/mesh.rs:1278` (positive mounts) + `x86_64-linux`-only `iso-builder` (`grub2` unavailable on `aarch64-darwin`) |
| `boot-r9-cpu-session-x64` | `stream` (`x86_64-linux`) | `nix eval` plan verified for `x86_64-linux` (2 images: cpu + terminal; 109 B boot string) | Not affected by `RootVfs` (uses userspace `cpusrv` on TCP 17010); venue-blocked on `aarch64-darwin` (`iso-builder` / `grub2` is `x86_64-linux`-only) |

### The canonical export/rexec two-guest gate on Fossil roots (2026-12-30)

`boot-r9-canonical-export-rexec-x64` was created for the canonical full-parity pass with the cpu manifest's tree staged as a boot module. At 234 MB that module overran the kernel's 64 MiB stash (`x86_64/src/l.S` `MODSTASHMAX` — the smoke gate's cpu leg above hit the same panic), and the gate ran nowhere, as its own entry in `docs/development/testing-and-ci.md` said. It now runs through the launch base as `boot-r9-smoke-x64` does: `gates/nix/canonical-export-rexec-x64.nix` gives each guest the cpu manifest's tree on its own Fossil root (512 MiB image, 96 MiB root budget, node A the `stream` server), the two `gates/mesh/canonical-export-rexec-{a,b}.tail` drivers replace the two `*.expect` ones, and `nix/gates/canonical-export-rexec-x64.sh` generates the fixture per run and stages it, with the two guest rc scripts, through the venue's `extraFiles` — the aarch64 Fossil-export gate's method. The per-run private keyblobs thereby enter the Nix store for the image build, as that gate's do; the ISO form kept them in a boot image. None enters argv or a log.

Host: the x86_64 KVM host, `R9_ACCEL=kvm`, the tree `a32aaeb0` plus this branch. Each run on fresh roots; wall clocks are the whole app, Nix's image build included (about fourteen minutes when the kernel rebuilds, seven when it does not).

| Run | Wall s | Reached | Stopped at |
|---|---|---|---|
| 1 | — | node A booted from its Fossil root and typed its setup script | `rc: line 88: token '=': syntax error` |
| 2 | 359 | node A: factotum serving, its RPC file present | `ce-a: FAIL factotum-profile` |
| 3 | 454 | node A: `SETUP-OK`; node B: mounted, `base.txt` and `sub/inner.txt` read through the kernel exporter with the right bytes | `ce-b: FAIL content-…/sub/union/from-a` |
| 4 | 400 | the same, the export being `root=/` | the same |
| 5–7 | 817–851 | node B also reads both union members and the nested posted ramfs through the export (the replay fix below) | its first create: `new.txt: can't open: devmnt: server error` |
| 8, 9 | 813, 741 | the same, the clone and the sync fix landing between runs | the create, then the close of the written file |
| 10 | 861 | node B: `EXPORT-OK`, `ISOLATION-OK` | `ce-b: FAIL rebind`: the fixture rebound a live mount, and the server refused it, as the contract requires |
| 11 | stopped by hand | node B: `CLIENTS-OK`, `REBIND-OK`, `REXEC-IO-OK`, `REXEC-CONCURRENT-OK`, `UNAUTH-OK`, both active calls started; node A: its first publication done | node A's marker: `PHASE-successor-quota-OK` where its driver waits for `PHASE-publish-OK` |
| 12 | 427 | **`CANONICAL-EXPORT-REXEC-PASS`**: every phase of both guests | — |
| 13 | 836 | **`CANONICAL-EXPORT-REXEC-PASS`** again, from the committed stack: this branch rebased onto the frame-reader fix, tree `80d5a22b` | — |

**Kernel defects this gate found, fixed** — each with a test that fails on the old code; none of the export's security checks relaxed:

- **A bind inside a posted service was dropped from the replayed namespace.** The fixture's union is two binds of directories under `/tmp`, and on the launch base `/tmp` is a posted service: a mount entry is recorded as that service whenever the mounted channel belongs to one, a bind as much as a mount (`port/src/pgrp.rs`, `detailed_mount_snapshot`), and the exporter's blueprint kept a `Remote9p` record only when its spec named a posted `#s/` or `/srv/` service (`port/src/mesh/certified.rs`, `NamespaceBlueprint::capture`). Both members were dropped and the union's mount point stayed the empty directory underneath. An unlabelled service record whose spec is a path is now filed as a bind of that path when the path runs through a kept posted service (`chan_vfs::admit_mounts`); nothing through the relocated root is refiled, and a labelled mount never is.
- **A 9P clone never reached the backend.** The kernel's mount client creates through a clone of the directory's fid (the walk with no name). Neither of the exporter's filesystems overrode the `ExportVfs` trait's `clone_fid`, so the session ran the default, which answers the qid and does nothing: the session knew the fid, the backend did not, and the create was refused `mesh: bad fid`. Both forward the clone now (`port/src/mesh/chan_vfs.rs`).
- **A client's sync was refused for a backend that cannot speak it.** A mount that negotiated fenced writes closes a written file with a `Tsync` first, and keeps the fid if that is refused. The exporter answered by syncing its own backend mount, and a backend session without the feature refuses `Tsync` (`devmnt: Tsync requires FEAT_BURST_FENCED_WRITES`): every close of a written file failed. Nothing is in flight on such a backend, so the exporter's sync says so now (`ChanVfs::sync_fid_state`).
- **A removed fid kept its handle on the client.** 9P clunks the fid a `Tremove` names whether or not the remove succeeds, and the mount client forgot the handle only on a clunk. At the next rebind the client replays a reclaim for every handle it holds; the resumed session refused the one it no longer held and the whole resume failed (`devmnt: the server refused the reclaim`), leaving the mount dead after a lost link (`port/src/devmnt.rs`, `Mnt::remove`).

**Defects of the fixture, found and fixed** — every one older than this move: neither guest script had ever been parsed by a real `rc`, and no phase after `export-initial` had ever run on a guest. The phases were brought up by replaying the driver's whole sequence by hand over the gate's own images, the edited scripts loaded from a disk (three to six minutes against a gate cycle). No check was removed and none relaxed.

- four `key=value` argument words were unquoted, and `rc` ends a word at a bare `=` (`'key='^$var` now); one negative check named `service=rexexec`, which would have been refused for the wrong reason (the plan's word is `service=rexec`).
- the server grepped `proto=mesh_id` in its factotum's `ctl`. A `-P` profile factotum keeps its one static key and PSK out of the key ring (`factotum/src/proto/noise_ik/resident.rs` `Resident::load`), so `ctl` is empty by construction and the check could not pass; the mount is the proof it wanted.
- the cpu manifest's tree already carries every program the scripts type; a first wrapper staged coreutils under fourteen of those names and so replaced the real `wc` with a binary that has no `wc` (`coreutils: unknown tool -c`).
- the export is `root=/`, as every other mesh gate's is (their generated `export.rc`), and the client reads the tree under test at `<mount>/tmp/export-root`.
- the nested ramfs was mounted over a private pipe, which no export can replay: it is posted now (`ramfs -S ce-mem`), as the launch base posts `/tmp`. The check is the same.
- `/tmp` was mounted before the script named the host owner, and a mount keeps the user it attached with: everything the script made under `/tmp/export-root` is the first user's (0775), while the export's user is ada, whom the ramfs then refused. That one directory is 0777. The server's `/tmp` is too: each command the rexec server starts gets its own attach as the user. And `/usr/ada` is made — the rexec server starts every command in the user's home, which did not exist.
- a builtin's failed redirect abandons the block it is in, so the `|| fail` after a write on the export never ran: each such write goes through `cat` now.
- the rebind phase rebound a live mount and expected success; the contract refuses that (`mesh: session already active`). `clients-ok` checks the refusal and that the mount still serves; node A's new phase `drop-link` removes and restores its address, as the discovery gate's roam does, which detaches both sessions; `rebind-resume` checks the dead mount refuses I/O, rebinds both mounts, and reads and writes through both.
- node A's `publish` reassigned `name`, so its marker named the publication instead of the phase (run 11).
- the demote policy granted walk, read and stat only. The exporter takes a shared lease on every read, so the read the next phase requires was denied; the policy grants `LEASE_READ` now, the mask `exportfs.rs`'s own demote test uses.
- the remote commands: `echo out` ends with a newline (`-n`); `>[2=1]` put the stderr line on stdout (`>[1=2]`); `while(true)` needs a `true` the tree lacks (`while()`); `sleep` is a coreutils alias a rexec'd command never sees, its `/lib/namespace` replacing `/bin` with the tree's own (`/bin/hsleep`); and a call that forwards no stdin read the console the driver types into — in one replay of four, the driver's next line was lost (`/dev/null`).
- listen1 sends a rexec call's stderr to a sink unless asked for a log. The setup asks, and node A's `fail` prints it: the server's own reason (`rexec: exec rc: the child's directory: '/usr/ada' file does not exist`) reaches no other file.

**Seen three times in hand-driven pairs, in about forty-five boots, and in no gate run: a wedge at node A's setup.** Right after the exporter announces, the setup's next `exec` (`sleep 1`) never completes. The kernel prints `wedgedbg: fully idle — dumping (pipe-RPC wedge shape)`, and the dump is the same each time: the setup's child blocked in the kernel with no timeout, the control write that started the export blocked as it should be (it returns only when the export ends), the listener asleep in its accept, and the watchdog worker shown running. The first sighting predates every kernel change of this branch. Captures: `probe-ce-a/{diag1,rexex1,drygate6}/serial.log`, since overwritten by later probes under the same names (only `diag1/steps.txt` still shows the setup's timeout), so the dump's text survives in this paragraph alone. Recorded, not explained; set aside as plan `06-15`.

**Also seen:** `devmnt: unexpected reply tag … (dropped)` on node A in two of the thirteen runs, each during the first publication while `churngate` still ran — run 11 (`8291`, `8292`) and run 13 (`10332`); in no probe capture.

**Result:** the gate passes under KVM twice, run 12 from the working tree and run 13 from the committed stack (this branch on `fix/mesh-export-frame-reader-timeout`; the aarch64 `kernel-virt` cross-builds from that tree). The gate is in no CI workflow; TCG was not run here (CI owns that leg).

Logs (x86_64 host): `target/gates/x64-verify-1229/` — `canonical-fossil{2..13}/` (`node-{a,b}.log`, each run's root images under `run.*/nodes/`), `canonical-keep/` (the ISO form's last boot and its kept `boot.iso`), and the hand-driven probes under `probe-ce-a/` (`parse.sh`, `pair.sh`, `drygate.sh`).

**06-15 follow-up (2026-12-31), host work only.** Branch `fix/06-15-canonical-gate` over `9d477937` adds the one-shot wedge autopsy and dropped-reply provenance described in `06-15-SUMMARY.md`: process CPU/run-queue/syscall/rendezvous state, mount RPC tag/type/owner/age/effective-timeout/send state, and pipe bytes/flags/waiters. Mount, pipe, and run-queue snapshots are taken before `PROC_TABLE`; only owned data is read while it is held. Both exact unexpected-reply sites retain their old line and, under `debug=wedge`, add mount identity and bounded abandoned-request history with the original exit error. The client sends no `Tflush`; an `interrupted` record is the note/dequeue/late-reply shape, not proof of server cancellation.

Two deterministic lifecycle defects were fixed RED-first: a post-send reader-contention error returned without dequeuing (a late reply could silently route into an orphaned slot), and deadline-overflow validation happened after queue insertion (an unsent slot survived). Their RED failures and the venue error are in `06-15-RED.log`; `cargo xtask check` and the focused/full `port` tests pass. These fixes are not claimed as the cause of either historical gate sign.

**x86_64 KVM venue (2026-12-31).** The branch was rebased onto `2f9806ae` and the capture-led work done on the x86_64 KVM host. The setup wedge was captured with the new autopsy (`b011`, `b018`, `b022`, never-used capture names, kept with SHA-256 sums under `target/gates/c0615a-keep/`) and classified: `wedgedbg: spin cpu=0 lock=mesh-cert-poll` with `park pid=110 note=devmnt: concurrent rpc this era` and `ticks=` frozen. The mesh-export listener kproc holds the export's poll lock across `stage_reload`'s blocking publication read while the mesh-export watchdog kproc spins on it on cpu 0 with IRQs masked, freezing the timebase and the block IRQ; fossilsrv's disk `pread`, the setup child's `exec` and the listener's one-tick park never complete. Fixed: the poll gate is a parked `BusyCell` token (a second poller sleeps a tick and retries), `wait_once` parks a tick for kprocs, and the rename/admission waits bound themselves by the wall deadline (RED test `a_second_poller_parks_while_the_first_blocks_in_a_publication_read`). The same venue found and fixed a pre-existing stream-corruption defect: an interrupted read lost the part of a frame already taken from the pipe (`TLV area length is not a multiple of 8`, then an OOM panic); `LocalExtReadIo` and the plain frame reader now resume the partial frame, bound the extended reply by the negotiated msize before allocating, and finish a partially written request before the next frame (RED tests in `stream_resume_tests`). The gate's dropped replies were captured with provenance in `c0615a` (four) and `c0615b` (one): all the D1 shape (`exit=interrupted error=interrupted`, effective timeout 0, `send_complete=true`, `/root` and `/tmp` mounts, owner killed by a `kill`/`hangup` note) and recorded as the design working. Post-fix soak: 200 setup boots on the fixed kernel (`b024..b223`, three parallel lanes): all PASS, no `wedgedbg` dump. Final tree under KVM twice: `c0615-final1` (tree `72f9a2d1`): `CANONICAL-EXPORT-REXEC-PASS`, exit 0; `c0615-final2`: `CANONICAL-EXPORT-REXEC-PASS`, exit 0. Evidence under `target/gates/c0615a-keep/`, `target/gates/c0615a/boots/` and `target/gates/c0615b/`; details in `06-15-SUMMARY.md` and `06-15-RED.log`.

## LB-4 Step 7 — installer medium (2026-12-21)

The two-stage installer medium landed as `boot-r9-installer` and
`boot-r9-installer-x64`, both `mkVmApp` configurations over
`gates/nix/installer-{a64,x64}.nix` (boot 1 boots the paqfs install initrd
with `boot.root.method = "paqfs"` and `boot.initrd.profile = "install"`; `inst`
formats a blank Fossil disk and runs `r9-rebuild install --yes`; boot 2
reboots onto the installed Fossil root via boot-fossil).  Supporting pieces:
`nix/launch` paqfs-install initrd / blank slot-3 disk / two-stage boot
support, `xtask/manifests/{arm64,amd64}/install.toml` and the install rc
fixtures, and `inst --root --fossil-root --non-interactive`
(`a27751cd`, `14f4f0d2`, `82616e64`, `2e791186`).  No wall-clock/parity row for
Step 7 is recorded in this document.

## LB-4 closing — app count and retired files (2026-12-21)

At `main` `68268f38` (the rebased closing tree) the flake has **61**
`boot-r9-*` app attributes.  **38** run on the `r9-vm` base: 24 `mkVmApp`
configurations (including `boot-r9-desktop`/`boot-r9-desktop-a64`, the
installer pair, the desktop/S-C aliases and the moved single-guest gates), 2
`mkSmokeX64App` apps (`boot-r9-smoke-x64`, `boot-r9-smoke-x64-release`), and
12 shell wrappers invoking `r9-vm` (`boot-r9-desktop-x64` interactive desktop,
`boot-r9-venti-scale-x64` manual gate, `boot-r9-std-x64`,
`boot-r9-large-memory-x64`, the six `boot-r9-net-smoke*` apps,
`boot-r9-net-soak-x64`, `boot-r9-stress-x64`).  **23** remain on legacy
scripts: `boot-r9-mem-pressure` (documented paqfs exception);
`boot-r9-mem-pressure-x64`, `boot-r9-legacy-9p-x64`, `boot-r9-swap`,
`boot-r9-swap-tier2`, `boot-r9-swap-x64`, `boot-r9-swap-tier2-x64` (paqfs/9P
or Step 4 blockers); `boot-r9-bootstrap`, `boot-r9-bootstrap-x64` (LB-2
legacy scripts); the Step 5 multi-guest apps `boot-r9-mesh-two-vm-a64`,
`boot-r9-mesh-two-vm-stream-a64`, `boot-r9-mesh-two-vm-stream-rekey-a64`,
`boot-r9-mesh-three-vm-vde-a64`, `boot-r9-mesh-three-vm-vde-star-a64`,
`boot-r9-mesh-discovery-a64`, `boot-r9-mesh-two-vm-vmnet-a64`,
`boot-r9-mesh-two-vm-x64`, `boot-r9-mesh-discovery-x64`, `boot-r9-auth-x64`
and `boot-r9-cpu-session-x64`; and the Step 3 held x86_64 apps
`boot-r9-tier1-x64`, `boot-r9-services-x64`, `boot-r9-std-suite-x64`
(`boot-r9-mem-pressure-x64` is counted above).

Compared with the wave's opening inventory (54 apps, two expected to stay off
the base), only `boot-r9-legacy-9p-x64` stays off the base by design; the
installer medium is on `r9-vm` (Step 7) and `boot-r9-mem-pressure` is the
documented paqfs exception (it did not move), with the remaining legacy apps
held by the blockers recorded under Steps 2–5.

**Retired gate scripts (26).**
- LB-3 (4): `nix/gates/{fossil-root-r9,fossil-root-r9-x64,r9pkgs-switch-r9,r9pkgs-switch-r9-x64}.sh`
- Step 1 (1): `nix/gates/smoke-r9-x64.sh`
- Step 2 (8): `nix/gates/{boot-r9,smoke-r9,smoke-r9-net,smp-stress-r9,std-r9-a64,tier1-r9,cpu-r9,std-suite-a64}.sh`
- Step 3 (8): `nix/gates/{boot-r9-x64,churn-r9-x64,smp-stress-r9-x64,std-r9-x64,large-memory-r9-x64,smoke-r9-net-x64,soak-r9-net-x64,stress-r9-net-x64}.sh`
- Step 4 (3): `nix/gates/{sd-r9,sd-r9-x64,venti-scale-x64}.sh`
- S-C/T8.8 (2): `nix/gates/{boot-r9-desktop,desktop-evidence}.sh`

Also retired: the T8.6 bridge pin `nix/gates/tests/test_t8_6_bridge.sh`;
the 9 expect drivers `gates/aarch64/drive-r9.expect` and
`gates/x86_64/{churn-r9,large-memory,netsoak-r9,smoke-r9-net,smoke-r9,
smp-stress,std-r9,stress-r9}.expect`; and at S-C
`xtask/manifests/arm64/{desktop,desktop-evidence}.toml` plus the legacy
desktop fixtures.
