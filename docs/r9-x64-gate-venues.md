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
