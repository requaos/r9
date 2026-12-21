---
last_mapped_commit: 9f8125c69f8fef08a37dc56486e0047fbf19e024
last_mapped_at: 2026-11-30
---
# External Integrations

**Analysis Date:** 2026-11-30

r9 has no databases, no cloud services, no auth providers and no webhooks. Its "integrations" are all
build-time and test-time supply relationships: the **Harvey** donor tree (a locked Nix flake input),
**crates.io** (through `Cargo.lock`), **Nix** (nixpkgs + rust-overlay), **QEMU** as the execution
substrate, the **GRUB2/xorriso/OVMF** boot-image chain, **GitHub Actions** CI, and the expect-driven
**gate tooling** (`gates/` + `nix/gates/` + `xtask/src/gate.rs`).

## APIs & External Services

**Harvey donor tree (the central integration):**
- **Harvey** (`github:requaos/harvey`) — Plan 9 4th-edition-derived userland in C that r9 boots.
  - SDK/Client: Nix flake input `harvey` (`flake.nix` `inputs.harvey.url`), locked in `flake.lock` to
    rev `c697666ba315f137ca2fd11768f835d04bd9f018` (narHash `sha256-VhB2RKggOVWGNjiMHC0s6OMK7q3khwskByCyaTFbKwg=`);
    `inputs.harvey.inputs.nixpkgs.follows = "nixpkgs"` so Harvey's packages build against r9's nixpkgs pin.
  - Drift, resolved 2026-12-01: `docs/harvey-supply.md` §1, the list-sha256 comments in
    `nix/harvey/tree-amd64.nix` / `tree-arm64.nix` and twelve `xtask/manifests` headers cited the older
    pin `bd7a6982…`. They name the lock's rev now; the twenty recorded list hashes were re-recorded by
    their recipes at it (all unchanged — the bump touched only `.expect` drivers, `nix/`, `.github`
    and `.planning` in Harvey). The lock stays authoritative.
  - Reverse pin: Harvey's own flake has an `r9` input (the nested `harvey.r9` lock node, an older r9
    revision). No `follows` is set on it — Harvey's `outputs` function needs it (`flake.nix` header, Pitfall 8).
  - Source acquisition (`flake.nix` `harveyTreeSrc`): when locked, `pkgs.fetchFromGitHub { rev, hash = narHash }`
    (a fixed-output fetch — the source never round-trips through a case-insensitive host filesystem); when
    overridden with a path input, `harvey.outPath`.
  - What r9 builds from it (`nix/harvey/`):
    - `build-env.nix` → `harvey-hostbin` (Harvey's host Plan 9 toolchain: plan9port `9c` as `pcc`, the
      vendored `6a/6c/6l`, `8a/8c/8l`, `7a/7c/7l`, `cpp`, `ar`, built by `sys/src/BUILDTOOLCHAIN`,
      `sys/src/cmd/BUILD`, `sys/src/cmd/unix/9cc/BUILD`) and `mkTreeDerivation` (the **proot** venue:
      `proot -0`, SANDBOX-EVIDENCE refusal when `/usr/bin/env` exists, case-fold/`~nix~case~hack~` assertions).
    - `tree-arm64.nix` → `harvey-tree-arm64`, `tree-amd64.nix` → `harvey-tree-amd64`: the full read-only
      userland trees (tier-0 libs, tiers 1–4, net section, stage-build programs, source-side fixtures).
      Work lists are extracted from the pinned tree at build time and sha256-asserted — re-record the
      `*Sha256` constants in both files at every pin bump.
    - `reference.nix` → `harvey-reference-amd64` (nine `<image>.members` lists: marker, chain, tier, net,
      services, churn, substrate, auth, cpu) and `harvey-reference-arm64` (`bootfs.members`): Harvey's own
      `mkimage.sh` run once on a writable tree copy, via a recording `mkpaqfs` shim. Auth members are
      recorded `opaque`; no key bytes reach the store (T-01-50).
    - `mkpaqfs.nix` → `harvey-mkpaqfs` (host `mkpaqfs`, plan9port `9c`/`9l`, builds on all three systems).
    - `authdomain-gen.nix` → `harvey-authdomain-gen` (host `cc` build of Harvey's `build/x86_64/authdomain-gen.c`
      + `authdom-donors/*.c`; Linux only — the donor `crypt.c` `encrypt()` clashes with macOS `unistd.h`).
  - Consumed by:
    - The devshell (`flake.nix` `devShells.default`): exports `R9_HARVEY_DIR_ARM64`, `R9_HARVEY_DIR_AMD64`,
      `R9_HARVEY_REFERENCE_AMD64`, `R9_HARVEY_REFERENCE_ARM64` (lazy), `R9_MKPAQFS` (eager),
      `R9_AUTHDOMAIN_GEN` (Linux), `R9_HARVEY_TREE_SYSTEM`.
    - xtask through ONE resolver, `xtask/src/harvey.rs` (`harvey_dir`): precedence `R9_HARVEY_DIR` (manual
      override) > `R9_HARVEY_DIR_ARM64`/`R9_HARVEY_DIR_AMD64` (must carry `<tree>/HARVEY-TREE` with the
      matching `arch=`; an unrealised `/nix/store` path is realised on first use by a printed
      `nix build <workspace>#packages.<R9_HARVEY_TREE_SYSTEM>.harvey-tree-<arch>`) > `HARVEY_SRC` (alias).
      No built-in default path; riscv64 has no tree. The `no_other_source_reads_a_harvey_tree_variable`
      test enforces that no other xtask file reads these variables.
    - The image assembler `xtask/src/image.rs` (`cargo xtask image --arch … --image <name>`): stages
      `harvey`-source manifest entries out of the read-only tree into `target/`, bakes
      `target/images/x86_64/<name>.paq` with `R9_MKPAQFS`, runs the `authdomain` / `ndb-template` generators
      (`R9_AUTHDOMAIN_GEN`), and writes the member list. `--compare-reference` diffs against the reference bake.
    - The gate wrappers `nix/gates/*.sh`, which require `R9_HARVEY_DIR_AMD64` (or `_ARM64`) with a `HARVEY-TREE` stamp.
  - What r9 reads from the tree (paths inside it): `arm64/include/ureg.h`, `amd64/include/ureg.h`
    (`cargo xtask ureg-check`); `build/aarch64/smoke-out/*` (the smoke initrd); `build/x86_64/root-tree/`
    (`rc/bin/{cpurc,termrc}`, `lib/namespace`, `lib/net*.rc`, `usr/glenda/lib/profile`) and
    `lib/netaddr.rc` (exported as `HARVEY_NETADDR_SEAM` for the tap gates); `amd64/bin/*`, `build/x86_64/out/boot`;
    `build/x86_64/tiers/*.txt`; `sys/src/cmd/paqfs/mkpaqfs.c`; `build/x86_64/authdom-donors/`.
  - Harvey flake outputs consumed directly (not rebuilt by r9): `harvey.packages.<system>.harness`
    (`checks.<system>.harvey-harness`, the nixpkgs-follow probe) and `harvey.packages.<system>.drawterm`
    (Linux; in the devshell and as `DRAWTERM_BIN` for the `drawterm`, `drawterm-gate-x64` apps).
  - Pin bump: `nix flake lock --override-input harvey github:requaos/harvey/<sha>` (prove the commit is
    pushed first with `git ls-remote`), commit `flake.lock` alone, re-record the tree list hashes
    (`docs/harvey-supply.md` §4).
  - Session-only local override: `nix develop --override-input harvey path:/path/to/harvey --no-write-lock-file`.

**Package supply:**
- **crates.io** — only through `Cargo.lock` (107 packages). The Nix kernel/emitter derivations vendor
  offline with `pkgs.rustPlatform.importCargoLock` over TWO lockfiles (the workspace `Cargo.lock` and the
  toolchain's `lib/rustlib/src/rust/library/Cargo.lock`, needed by `-Z build-std`), `symlinkJoin`ed under
  the load-bearing name `cargo-vendor-dir` (`flake.nix` `cargoDeps`). A rustup host build fetches normally.
- **nixpkgs** (`github:NixOS/nixpkgs`, ref `nixos-unstable`, rev `1c89083e451e891152365b799595cf7790a43325`)
  and **oxalica/rust-overlay** (rev `c85ccd343087c57da6021cafa1647142ad03e32e`) — flake inputs (`flake.lock`).
  rust-overlay provides `rust-bin.fromRustupToolchainFile ./rust-toolchain.toml` (the single pin source).

**Virtualization:**
- **QEMU** (`pkgs.qemu`; `HowItWorks.md` records measurements on qemu 11.1.2) — every boot:
  - x86_64: `qemu-system-x86_64 -M q35 -accel kvm -cpu host -smp 2 -m 1024M -cdrom <ISO> -nographic -serial mon:stdio`
    (+ `-device virtio-net-pci-non-transitional` and a `filter-dump` pcap per run). Accelerator comes only
    from `--accel` > `R9_ACCEL` > TOML (`x86_64/lib/config_*.toml` `[qemu] accel = "kvm"`) — no silent
    downgrade; TCG selects `-cpu qemu64`. Optional legs: `-bios ${pkgs.OVMF.fd}/FV/OVMF.fd` (UEFI),
    `-machine kernel-irqchip=split -device intel-iommu`, `nicbar=0x180000000`, `-m 8G`.
  - aarch64: `qemu-system-aarch64 -M virt,gic-version=2 -cpu cortex-a72 -accel tcg -kernel <ELF> -dtb aarch64/lib/virt-gicv2.dtb`
    (`--accel hvf` swaps to gicv3 + `-cpu host`); Pi 3B/4B via `-M raspi3b|raspi4b` with the gzipped flat image.
  - Netdev argv for x86_64 is emitted ONLY by `config::netdev_args` (`xtask/src/config.rs`), shared by the
    in-process boots and the exported bin `xtask/src/bin/r9-netdev-args.rs` (`packages.netdev-args`,
    `R9_NETDEV_EMITTER`). Modes: `slirp` (`-netdev user` with hostfwd `tcp:127.0.0.1:17010-:17010`,
    `tcp:127.0.0.1:5670-:567`), `tap` (`br=br0`, `helper=/run/wrappers/bin/qemu-bridge-helper`), `vmnet-socket`
    (`/var/run/socket_vmnet`, darwin). Data lives in `[qemu.netdev]` of each `x86_64/lib/config_q35*.toml`.
  - riscv64: `qemu-system-riscv64 -M virt -cpu rv64 -smp 4 -m 1024M -kernel …` (`xtask/src/main.rs:QemuStep`).

**Boot-image toolchain:**
- **GRUB2 + xorriso** — `packages.iso-builder` (`bin/r9-iso-builder KERNEL-ELF OUTDIR [--append=CMDLINE] [--efi] [MODULE-PATH MODULE-NAME …]`,
  defined inline in `flake.nix` `isoBuilderFor`): `grub-mkrescue` under a pinned-date xorriso wrapper
  (`SOURCE_DATE_EPOCH`, `R9_ISO_DATE`, `R9_ISO_VOLID`), kernel staged `objcopy --strip-all` with store-hash
  zero-zap, loader config emitted from the template `x86_64/lib/grub.cfg` (`@R9-MODULE@`, `@R9-APPEND@`).
  Three doors, one implementation: `packages.boot-iso` (pure derivation, kernel-only), `lib.bootIso`
  (pure-eval), and the Harvey/gate compose apps. xtask's dev ISO (`xtask/src/main.rs:build_x86_64_iso`)
  uses the same template but keeps symbols (strip-debug) and skips the pinned wrapper.
- **GRUB EFI (patched)** — `pkgs.grub2_efi.overrideAttrs` + `nix/grub2-efi-leave-module-pages-alone.patch`;
  `grub-mkimage -O x86_64-efi` builds `EFI/boot/bootx64.efi` onto a 4 MiB FAT image (`mtools`) added as an
  alternate El Torito entry (`--efi`). Measured on OVMF 202608.
- **OVMF** — `pkgs.OVMF.fd` for the `boot-r9-net-smoke-uefi-x64` leg.
- **dtc** — `fdtput` patches `/chosen linux,initrd-start/end` (two 32-bit big-endian cells per u64) into a
  `target/` copy of the DTB before an aarch64 initrd boot (`xtask/src/config.rs:prepare_initrd_dtb`); the
  gate wrappers also use it for `/chosen/bootargs`.
- **llvm-objcopy** (`llvm-tools`) — aarch64/riscv64 flat images and gzipped Pi image (`gzip`); x86_64 ships the ELF.

**Host tools for the Harvey tree build:**
- **plan9port** (`pkgs.plan9port`) — `mk`, `rc`, `9c`, `9l`, `sed`, `yacc`, `lex`, `awk`. `$PLAN9/bin` is
  LAST on PATH in every venue and `writeShellApplication` (its 9p `mount` must not shadow util-linux `mount`).
- **proot** — the ptrace-based fake root for the Harvey tree derivations (`nix/harvey/build-env.nix`); the
  `unshare` venue is deliberately absent (refused inside the nix sandbox on AppArmor-restricted builders).

**Gate-only peers and clients:**
- **drawterm** (Harvey's package, Linux) — the X client for the cpu-session gate; fed by **Xvfb** (`xorgserver`)
  and **xdotool** (`nix/gates/drawterm-gate-x64.sh`, `gates/x86_64/drawterm-gate.expect`, `nix/gates/drawterm-x64.sh`).
- **host-echo** — r9's own `nix/gates/host-echo.c` built as `hostEchoX64Pkg` (`HOST_ECHO_X64`), a poll()-concurrent
  TCP echo peer run as the soak/stress gate's child (`nix/gates/soak-r9-net-x64.sh`, `nix/gates/stress-r9-net-x64.sh`).
- **net-doctor** — `nix/gates/net-doctor.sh` wrapped as the `net-doctor` app and exported as `R9_NET_DOCTOR`;
  read-only host-state checks for slirp/tap/vmnet (`ip`, `ss`, sysctl, nft, the setuid helper, `/etc/qemu/bridge.conf`).
- **Miri** — a second rust-overlay toolchain derivation (`toolchainMiri` = the four components + `miri`) exported
  as `R9_MIRI_TOOLCHAIN`; used only by `cargo xtask miri` (`xtask/src/miri.rs`).
- **Remote Linux builder (aarch64-darwin only)** — lima VM `ssh-ng://r9-lima-builder` or Determinate's native
  Linux builder; owner-only host configuration (`docs/harvey-supply.md` §2–§3). r9 itself carries no builder config.

## Data Storage

**Databases:**
- None. All persistent state is files: baked paqfs images under `target/images/<arch>/` (magic `0x529AB12B`,
  trailer `0x6B46E688`), ISOs, serial captures, pcaps, member lists, and the nix store paths.

**File Storage:**
- Git-tracked source (the workspace) + the nix store (read-only kernels, ISO builder, Harvey trees, reference bakes).
- Build outputs in gitignored `target/` (`.gitignore`: `/target`, `/result`, `/graphify-out/`); `result` is a
  symlink to the last `nix build` output (currently a `r9-boot-iso-<shortRev>` store path). `graphify-out/`
  is a generated code-graph cache, not committed.
- The Harvey trees are read-only by construction; every writer (image assembler, reference bake) copies to a
  writable staging area and the gates verify the tree is unmodified afterwards (`nix store verify --no-trust`).

**Caching:**
- The nix store (substitution from the binary cache) and cargo's `target/` directory. Image assemblies carry a
  staleness check (`xtask/src/main.rs:image_stale`; the `R9_SKIP_BUILD` hatch is removed). No application-level cache.

## Authentication & Identity

**Auth Provider:**
- Custom — the Plan 9 **p9sk1** domain, generated per bake on the host by `harvey-authdomain-gen`
  (`R9_AUTHDOMAIN_GEN`) when a manifest carries an `authdomain` entry (the `auth` and `cpu` images). No
  OAuth/LDAP/external IdP anywhere; nothing is fetched at runtime.
  - Implementation: bake-time in `xtask/src/image.rs` (`GENERATORS = ["authdomain", "ndb-template"]`); the
    store carries only the generator executable, never a domain (T-01-48).
  - Credentials: `target/images/x86_64/cpu.creds` at mode 0600 (`R9_CREDS_FILE`, `R9_DEMO_USER`,
    `R9_DEMO_PWFILE`); the drawterm gate's password file is 0600 and its value never rides argv or the
    environment (T-01-58).
  - In-guest listeners reachable from the host only via the loopback-bound slirp hostfwd pair (below).
- **CI identity:** `permissions: contents: read` on every job; no secrets or tokens are passed to any workflow.

## Monitoring & Observability

**Error Tracking:**
- None (no Sentry-class service). Kernel panics print to the serial console; every expect driver
  fast-fails on the `panic` / `cpurc: FAIL` vocabularies for the whole run (`expect_before`).

**Logs:**
- Per-gate serial captures under `target/gates/<out-dir>/*.log` (e.g. `smoke-r9-x64/smoke-r9.log`,
  `smoke-r9-x64/smoke-r9-cpu.log`, `tier1-r9-x64/`, `churn-r9-x64/`, `services-r9-x64/`, `soak-r9-net-x64/`,
  `stress-r9-net-x64/`, `net-smoke-{high-bar,high-frames,iommu,uefi,heap-growth}-x64/`, `large-memory-x64/`).
  The app attr name and the output directory differ for most x64 apps — the map is
  `xtask/src/gate.rs:FULL_APP_OUT_DIRS_X86_64` (pinned by `full_tier_output_dirs_match_the_scripts`).
- In-process harness logs: `target/boot-test-<config>.log`, `target/boot-test-<config>.pcap`,
  `target/qemu-<config>.pcap` (`xtask/src/main.rs:BootTestStep`, `QemuStep`).
- Quick/full gate records: `target/gate/<run-id>/` (`full.tsv`); KVM evidence: `target/kvm-evidence/`
  (`scripts/kvm-evidence.sh`, pushed to an evidence branch, never main).
- Every wrapper prints its full qemu shape, store paths and capture paths before launching
  (`== r9 tree:` / `== r9 kernel package:` lines); `KERNDATE` rides the bake.
- CI evidence lives in the workflow logs only — neither workflow uses `actions/upload-artifact`.

## CI/CD & Deployment

**Hosting:**
- None — r9 is a kernel; "deployment" is a reproducible ISO/ELF in the nix store booted under QEMU.
  The GitHub repo (`git@github.com:requaos/r9.git`) runs CI only.

**CI Pipeline (GitHub Actions, nix-based):**
- `.github/workflows/xtask.yml` — `on: push` to `main` and `pull_request` to `main`; `ubuntu-latest` except
  `test-aarch64-host` (`ubuntu-24.04-arm`). Bare-cargo jobs (rustup installs the pinned toolchain):
  `lint` (`cargo xtask check`, `cargo xtask clippy`, plus the gated-config clippy legs `--arch aarch64 --config virtshell`
  and `--arch x86-64 --config q35cpu`), `tests` (`cargo xtask test`), `build-x86_64`, `build-aarch64`,
  `build-aarch64-virtshell`, `build-aarch64-virtchurn`, `build-aarch64-virtcpu`, `build-riscv64`, `test-aarch64-host`;
  and the nix job `boot-test-x86-64` (120 min): `nix build .#harvey-tree-amd64 .#harvey-tree-arm64`,
  `nix build .#boot-iso` (the per-commit byte-change check), then `cargo xtask boot-test` under `nix develop`
  for `q35`, `q35lowmcfg`, `q35net` at `--accel tcg --cpu qemu64`.
- `.github/workflows/gates.yml` — `on: push` (all branches) and `workflow_dispatch`; 20 jobs, each
  `nix run .#<app>` under explicit `R9_ACCEL=tcg` (hosted runners are KVM-less; 90-min timeouts, 120 for
  the stress/pressure/std/quick-gate legs, 60 for large-memory):
  aarch64 — `boot-r9-smoke` (plus a `R9_SMP=1` step), `boot-r9-net-smoke`, `boot-r9-cpu`, `boot-r9-tier1`,
  `boot-r9-smp-stress`, `boot-r9-mem-pressure`;
  x86_64 — `boot-r9-net-smoke-x64`, `boot-r9-auth-x64`, `boot-r9-smoke-x64-smp1` (`R9_SMP=1`),
  `boot-r9-smoke-x64-avx2-tcg` (`R9_CPU="qemu64,+avx,+avx2,+xsave,+xsaveopt"`), `boot-r9-smp-stress-x64`,
  `boot-r9-mem-pressure-x64`, `boot-r9-std-x64`, `boot-r9-net-smoke-high-bar-x64`,
  `boot-r9-net-smoke-heap-growth-x64`, `boot-r9-net-smoke-uefi-x64`, `boot-r9-net-smoke-high-frames-x64`,
  `boot-r9-net-smoke-iommu-x64`, `boot-r9-large-memory-x64` (`R9_LARGEMEM_LOAD=0`), and
  `quick-gate-tcg` (`nix develop -c cargo xtask gate --arch x86-64 --accel tcg`).
- Not in CI (owner legs): the tap apps `boot-r9-net-soak-x64`, `boot-r9-stress-x64`, the interactive
  `boot-r9`, `boot-r9-x64`, `boot-r9-tier1-x64`, `boot-r9-churn-x64`, `boot-r9-services-x64`,
  `drawterm-gate-x64`, `drawterm`, `net-doctor`.
- `cargo xtask gate --full` (`xtask/src/gate.rs`) runs `FULL_APPS_X86_64` (10 apps) / `FULL_APPS_AARCH64` (6 apps)
  via `nix run .#<name>` after `nix eval` checks each exists; the two tap apps are excluded.
- Supply-chain rules (both workflows): every action pinned by full 40-char SHA —
  `actions/checkout@11d5960a326750d5838078e36cf38b85af677262` (v4),
  `DeterminateSystems/nix-installer-action@3138316df39ed29be04236d7ffc686fa525866aa` (v23, `extra-conf:
  experimental-features = nix-command flakes`); `permissions: contents: read`; no secrets; no
  `continue-on-error` on any gate job (a red gate turns the workflow red).
- Venue discipline: the quick gate's required witness is a local x86_64 Linux **KVM** run (`GATE-VENUE`
  otherwise); hosted TCG is a best-effort second witness; CI-green is Linux only.

**Reproducibility contract:**
- Kernel bytes: `--remap-path-prefix` (`NIX_BUILD_TOP`→`/build`, workspace→`/r9`) in `xtask/src/config.rs:apply_path_remap`;
  `rust-toolchain.toml` is never to gain a component (the toolchain store path is embedded in each kernel).
- ISO bytes: pinned-date xorriso wrapper, strip-all kernel stage, store-hash zero-zap, the template-emitted
  `grub.cfg`; `packages.boot-iso` is a pure derivation (no `outputHash`).

## Environment Configuration

**Required env vars:**
- Every flake app sets its own supply header (`mkScriptApp` in `flake.nix`) — run gates via `nix run .#<app>`,
  never by hand. The contract each `nix/gates/*.sh` header documents:
  - x86_64 gates: `R9_KERNEL_X64_PKG`, `R9_ISO_BUILDER`, `R9_NETDEV_EMITTER` (net/cpu legs), `R9_HARVEY_DIR_AMD64`,
    `R9_MKPAQFS`, `R9_AUTHDOMAIN_GEN` (auth/cpu images), `R9_NET_DOCTOR` + `HOST_ECHO_X64` +
    `HARVEY_NETADDR_SEAM` (soak/stress/tap), `DRAWTERM_BIN` (drawterm apps).
  - aarch64 gates: `R9_KERNEL_PKG` (`kernel-virt`, or `kernel-virt-cpu` for `boot-r9-cpu`), `R9_HARVEY_DIR_ARM64`, `R9_MKPAQFS`.
  - User knobs: `R9_ROOT`, `R9_GATE_OUT`, `R9_ACCEL` (`kvm`|`tcg`), `R9_CPU`, `R9_SMP`, `R9_MEM`, `R9_MEM_PATH`,
    `R9_NET` (`slirp`|`tap`|`vmnet`), `R9_SYSTEM` (`terminal`|`cpu`), `R9_QEMU`, `R9_ISO_APPEND`, `R9_QEMU_ARGV`,
    `R9_UEFI`, `R9_REQUIRE`, `R9_LARGEMEM_LOAD`, `R9_MEM_SIZES`, `KERNDATE`, `GATE_MODE`.
- Devshell: `R9_HARVEY_DIR_ARM64`, `R9_HARVEY_DIR_AMD64`, `R9_HARVEY_TREE_SYSTEM`, `R9_HARVEY_REFERENCE_AMD64`,
  `R9_HARVEY_REFERENCE_ARM64`, `R9_MKPAQFS`, `R9_MIRI_TOOLCHAIN`, `R9_AUTHDOMAIN_GEN`, `OBJCOPY`.
- Manual overrides (never exported by the devshell): `R9_HARVEY_DIR`, `HARVEY_SRC`.
- xtask tool overrides: `CARGO`, `RUSTC`, `OBJCOPY`, `QEMU`, `TARGET`, `R9_BOOT_TEST_TIMEOUT`,
  `R9_BOOT_TEST_FIRST_MARKER_TIMEOUT`.

**Secrets location:**
- None in the repository. No `.env`, credential, key or keystore files exist in the tree (existence check only).
  Per-bake auth material lives under gitignored `target/` at mode 0600 and never enters git or the store.
  The only credentials-adjacent host config (tap ACL `/etc/qemu/bridge.conf`, the setuid
  `/run/wrappers/bin/qemu-bridge-helper`) belongs to the host NixOS configuration, not this repo.

## Webhooks & Callbacks

**Incoming:**
- None.

**Outgoing:**
- None. No code in the repository performs an HTTP call at run time; the only network fetches are Nix
  resolving the locked flake inputs and cargo fetching the locked crates on a non-Nix host.
  Service-style endpoints exist only in-guest, reached from the host through the loopback-bound slirp pair:
  - guest `tcp/567` (authsrv) ← host `127.0.0.1:5670` (remapped because unprivileged binds below 1024 fail);
  - guest `tcp/17010` (cpu listener, the drawterm target) ← host `127.0.0.1:17010`;
  - guest `tcp/7` echo (net smoke).
  - The tap venue uses the bridge `br0` with addresses taken only from the tree's `lib/netaddr.rc`
    (`HARVEY_NETADDR_SEAM`), never literals in r9 scripts.

---

## Update 2026-12-21 — launch-base CI and Phase 14 venues

- The CI and venue notes above are the 2026-11-30 snapshot.
  `.github/workflows/gates.yml` now has 41 jobs and carries the five LB-3
  launch-base jobs (`boot-r9-fossil-root` first, `boot-r9-fossil-root-x64`,
  `boot-r9-fossil-root-uefi-x64`, `boot-r9-r9pkgs-switch`,
  `boot-r9-r9pkgs-switch-x64`; `8e067536`), and moved `boot-r9-*` jobs keep
  their names and commands while running as `r9-vm` configurations
  (`gates/nix/*.nix`, `nix/launch/*`). Desktop and GPU gates
  (`desktop-a64.nix`, `desktop-x64.nix`, `gfx05-x64.nix`, `gfx05-a64`,
  `desktop-root-evidence.sh`) are manual/local only (D-32; no CI job).
  `gfx05-a64` and `boot-r9-desktop` are flake apps; `desktop-x64` and
  `gfx05-x64` need host tools outside the launcher closure (Xvfb, xdotool,
  ImageMagick `import`, python3). At the LB-4 close 38 of 61 `boot-r9-*`
  attrs run on `r9-vm` and 23 remain legacy scripts; the retired scripts and
  blockers are in `docs/r9-x64-gate-venues.md`.
- Venues/tools: the x86_64 KVM host (i7-1260P) is the GL/Venus measurement
  venue; Apple Silicon `aarch64-darwin` with `nix/qemu-virgl.nix` (QEMU
  11.1.2 + virglrenderer 1.3.0 + MoltenVK) runs the HVF 2D and Venus legs;
  `desktop-x64` ran under KVM with a GTK GL window. Launch-base and desktop
  images do not use the old `R9_HARVEY_*` supply: the desktop manifests are
  pure Rust fixtures and `r9Image` builds root disks from configurations.
  `qemu-virgl` is Darwin-only; the macOS Venus blob fixes are
  `nix/qemu-virgl-{cocoa-gl-listener,darwin-no-map-fixed}.patch` and
  `nix/virglrenderer-macos-venus-inprocess.patch`. The x86_64 LB-4 Step 3
  runs used a `linux/amd64` Docker container over Rosetta (`R9_ACCEL=tcg`).
- `docs/r9-x64-gate-venues.md` records the current wall clocks, parity rows,
  LB-4 closing counts and retired-file lists; `docs/r9-desktop-convergence-plan.md`
  §3 records the host split and contracts. Options parity is pinned by
  `r9-nixcfg`/`tools/nixcfg-parity` (`docs/r9-nix-options-reference.md`,
  395 leaves).

---

*Integration audit: 2026-11-30; launch-base and Phase 14 update: 2026-12-21*
