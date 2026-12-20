# x86_64 KVM Host Handoff — T6 + LB-4 Step 1 + T7 x64 `r9-vm` Gate (Parallel)

You are executing the **x86_64 Linux/KVM host** parallel batch from `origin/main` (`7ea539fb` or newer), using subagents in parallel across three strictly disjoint worktrees that have **zero file overlap** with the five active worktrees running on the aarch64 Mac host.

---

## 0. Start Here (Pull `origin/main` First)

```sh
git fetch origin
git checkout main && git pull --ff-only origin main
```

Verify `main` is at `7ea539fb` or later. Key things already landed on `main` (DO NOT redo):
- **LB-1, LB-2, LB-3** are all complete on `main` (`r9Image` + `r9-vm` + `extraConfigs`/`extraFiles` + 5 Fossil-root/switch gates).
- **S-A and S-B** are met: `xtask/manifests/arm64/desktop-base.toml`, `gates/nix/desktop.nix`, `r9-fonts`/`r9-nerd-fonts`/`r9-wallpapers` source-tree publishing (D-29), and `programs.gfx05.enable` catalog entry are all on `main`.
- **`7ea539fb`** fixed 9 mismatched Vulkan constants in `sys/src/lib/r9-venus/src/protocol.rs` (including `PIPELINE_BIND_POINT_GRAPHICS: 1 -> 0`, `BUFFER_USAGE_TRANSFER_DST`, `IMAGE_USAGE_COLOR_ATTACHMENT`, `ACCESS_*`, `PIPELINE_STAGE_*`), which unblocked live `gfx05` on Apple Silicon Metal too.

---

## 1. Conflict Boundaries (What the aarch64 Mac Host Owns Right Now)

**DO NOT touch any of these files** on x86_64 so both hosts merge back onto `main` cleanly:
- `port/src/**` (Mac `wt-dev-owner-check` owns `#G`/`#I` owner + RBAC checks)
- `gates/nix/desktop.nix`, `gates/nix/desktop-a64.nix`, `xtask/fixtures/desktop/termrc`, `nix/gates/boot-r9-desktop.sh` (Mac `wt-desktop-t87-d33` owns T8.7 + D-33 Step 2)
- `gates/nix/*-a64*.nix`, `gates/aarch64/**`, aarch64 `nix/gates/*.sh`, `flake.nix` lines 1100–1260 and `checks` (Mac `wt-lb4-a64` & `wt-t7-a64-gate`)
- `gates/selfhost/**` (Mac `wt-sh-p5-selfhost`)

**Hard rules:**
- Zero kernel edits (`port/`, `aarch64/`, `x86_64/`, `riscv64/`), unless you separately pick up optional gap 8b (`x86_64/src/{netgate,main}.rs` test-cfg fix — keep that in its own branch if you do).
- Venue is host-side Nix only: never add options to `nix/modules/r9/*.nix` or the `r9-nixcfg` Rust schema (keep 100% parity green).
- **RED → Implement → 2× GREEN** on every gate; preserve all app names, CI job names, and pass markers.
- **No AI attribution** in commit messages (`Co-Authored-By`, etc.). **Do not push `main` or merge onto `main`** without owner approval — leave each branch cleanly committed and rebased on `main`.

---

## 2. Three Disjoint Worktrees to Run in Parallel

Create three worktrees from `main` (`7ea539fb`):

### Worktree 1: `../wt-t6-desktop-x64` (`feat/14-02-t6-desktop-x64`) — **T6: x86_64 Desktop on Launch Base (unlocks S-C convergence)**
- **Exclusive files:** `xtask/manifests/amd64/desktop-base.toml`, `gates/nix/desktop-x64.nix`, `gates/x86_64/desktop-x64*.tail` (and any x86_64-only evidence helper under `gates/x86_64/`).
- **Read first:** `docs/r9-desktop-convergence-plan.md` (§2, §3.2 contracts 2–6, §5.2, §9.2 Contract 6 rules `E-BOOT-1..E-PROGS-1`), `xtask/manifests/arm64/desktop-base.toml`, `gates/nix/desktop.nix`, `gates/nix/desktop-a64.nix`, `nix/launch/image.nix`.
- **Deliverables:**
  1. Mirror `xtask/manifests/arm64/desktop-base.toml` → `xtask/manifests/amd64/desktop-base.toml` (Contract 3: same paths, same fixtures, `/amd64/...` objtype; verify `cargo xtask` manifest pins pass).
  2. Create `gates/nix/desktop-x64.nix` importing `./desktop.nix` and overriding ONLY `system.arch = "x86_64"` and `boot.kernelProfile = "q35desktop"` (Contract 2 — do NOT edit `gates/nix/desktop.nix`), paired with its x86_64 KVM GL/Venus + QMP input venue (`gpu = "venus"`, `gpuDisplay = "gtk,gl=on"` or `"egl-headless"` under Xvfb, `input = true`, `sound = true`, `imageBootstrap = true`, `baseManifest = "desktop-base"`).
  3. Boot `rio` + full desktop closure through `nix run .#r9-vm -- gates/nix/desktop-x64.nix` under KVM (`1024×768` and `1920×1080`).
  4. Verify **2× GREEN** against:
     - `r9-system: ready gen-0001` on fresh boot + hard reboot finds `gen-0001` without re-installing (`E-BOOT-2`),
     - `devgpu: blob map selftest ok` & `devgpu: readback selftest ok`,
     - T5 QMP keyboard/tablet input + resize checks,
     - Shared Contract 6 rules (`E-BOOT-1..E-PROGS-1`, including live `r9-rebuild switch`/`rollback` with `rio` PID unchanged, and D-29 `r9-fonts`/`r9-nerd-fonts`/`r9-wallpapers` realized).
     - Record any rule x86_64 cannot meet with its reason (Contract 6: never silently drop a check).

### Worktree 2: `../wt-lb4-x64-s1` (`feat/launch-base-family-x64-s1`) — **LB-4 Step 1: `boot-r9-smoke-x64` (+ `-release`, `-smp1`, `-avx2-tcg`) onto `r9-vm`**
- **Exclusive files:** `gates/nix/smoke-x64*.nix`, `gates/x86_64/smoke-x64*.tail`, `nix/gates/smoke-r9-x64.sh` (retired once last app moves), `flake.nix` lines ~1370–1377 and ~1409–1417 (`boot-r9-smoke-x64` and `boot-r9-smoke-x64-release`), `.github/workflows/gates.yml` (ONLY the x86_64 smoke jobs if their invocation needs adjustment).
- **Read first:** `docs/launch-base/wave-4-the-family-moves.md` (Step 1 & Hard Rules), `nix/gates/smoke-r9-x64.sh`, `gates/nix/{fossil-root-x64,r9pkgs-switch-x64}.nix`, `.github/workflows/gates.yml`.
- **Goal:** Move `boot-r9-smoke-x64` (chain + cpu legs, plus `-release`, `-smp1`, `-avx2-tcg` venue shapes) onto Fossil roots + `r9-vm` — **clearing the pre-existing `MODSTASHMAX` CI reds on `main`**!
- **Deliverables:**
  1. Declarative node + venue configs under `gates/nix/` and minimal `.tail` drivers under `gates/x86_64/`.
  2. One-line `mkVmApp` aliases in `flake.nix` for `boot-r9-smoke-x64` and `boot-r9-smoke-x64-release` (exact app names and pass markers preserved).
  3. Capture parity vs retired `smoke-r9-x64.sh` (every check kept), wall clocks recorded (KVM & TCG), `actionlint .github/workflows/gates.yml` exits 0, `nix flake check --no-build` passes.
  4. **2× GREEN** on `nix run .#boot-r9-smoke-x64` (KVM and TCG) and `nix run .#boot-r9-smoke-x64-release`, plus `-smp1` / `-avx2-tcg` venue overrides, then retire `nix/gates/smoke-r9-x64.sh`.

### Worktree 3: `../wt-t7-x64-gate` (`feat/14-02-t7-gfx05-x64-gate`) — **T7 x86_64 `r9-vm` GL Grab Gate + `7ea539fb` Re-Verification**
- **Exclusive files:** `gates/nix/gfx05-x64.nix`, `gates/nix/gfx05-x64-node.nix`, `gates/x86_64/gfx05-x64.tail`, and any grab-check script under `gates/gpu/` or `gates/x86_64/`.
- **Read first:** `.planning/phases/14-guide-phase-7-graphics/14-02-PLAN.md` (lines 1936–1995), `sys/src/libstd_r9/examples/gfx05/src/main.rs`, `nix/launch/{venue,plan,r9-vm.sh}`.
- **Deliverables:**
  1. Re-verify `gfx05 --window hook` and `gfx05 --window software` on x86_64 KVM **with `7ea539fb`'s fixed `r9-venus` Vulkan constants** (`PIPELINE_BIND_POINT_GRAPHICS = 0`, etc.) — check how many triangle-colour pixels now appear in the grab vs the old 1-pixel reading!
  2. Build a standalone declarative `gates/nix/gfx05-x64.nix` (using `programs.gfx05.enable = true` from `r9-nixcfg`/`r9pkgs` + `rio` + Xvfb GTK GL window grab + pixel count verification).
  3. Prove **2× GREEN** via `nix run .#r9-vm -- gates/nix/gfx05-x64.nix` (both `--window hook` and `--window software` control).

---

## 3. Parallel Subagent Execution Plan

- **Wave 0 (3 parallel `explore` subagents — read-only recon):**
  - **Explore 1 (T6):** inspect `xtask/manifests/arm64/desktop-base.toml`, `gates/nix/desktop.nix`, `xtask/src/image.rs` manifest tests, and `nix/launch/{image,venue,plan}.nix` for `desktop-x64.nix`.
  - **Explore 2 (LB-4 Step 1):** inspect `nix/gates/smoke-r9-x64.sh`, `gates/x86_64/smoke*.expect`, `flake.nix:1369–1418`, and `.github/workflows/gates.yml` x86_64 smoke jobs.
  - **Explore 3 (T7 x64 gate):** inspect `target/gates/gpu/14-02-T7/live/` (existing `window.sh`, `window.exp`, `count-frame.py`, `rcmain-hook.py`) and `nix/launch/{venue,plan,r9-vm.sh}` to see how GTK/GL + Xvfb grab plugs into `r9-vm`.

- **Wave 1 (3 parallel `general` subagents — one per worktree, zero overlapping files):**
  - **Subagent 1 (`../wt-t6-desktop-x64`):** implement `amd64/desktop-base.toml` + `desktop-x64.nix` + tail/evidence driver, verify `cargo xtask` tests + `nix flake check --no-build`.
  - **Subagent 2 (`../wt-lb4-x64-s1`):** implement `smoke-x64*.nix` + `.tail` + `flake.nix` lines 1370–1417 + `gates.yml` (if needed), verify `nix flake check --no-build` + `actionlint`.
  - **Subagent 3 (`../wt-t7-x64-gate`):** re-verify `7ea539fb` on `gfx05 --window hook|software`, implement `gates/nix/gfx05-x64*.nix` + tail + grab verifier.

- **Wave 2 (2× GREEN Verification & Optional Bonus Timings):**
  - Run the KVM / TCG **2× GREEN** proofs for all three worktrees (keep any wall-clock measurements isolated on a quiet host).
  - *Bonus if time permits on a quiet host:* run `nix run .#r9-vm -- gates/nix/std-suite-x64.nix` natively under Linux TCG & KVM to fill in the native x86_64 Task 6 numbers that the Mac host could only approximate under Docker Rosetta (`docs/r9-x64-gate-venues.md`).

---

## 4. Deliverable

Commit cleanly in logical commits on each of the 3 branches (no AI attribution, no push to `main`) and report:
1. Branch names, commit hashes, and file summaries across all 3 worktrees (`git diff --stat main` confirming zero overlap with the Mac host's claimed files).
2. **2× GREEN** results for T6 (`desktop-x64.nix` at `1024×768` & `1920×1080`, Contract 6 scorecard), LB-4 Step 1 (`boot-r9-smoke-x64`, `-release`, `-smp1`, `-avx2-tcg` + capture parity + wall clocks), and T7 (`gfx05-x64.nix` hook & software pixel counts after `7ea539fb`).
3. `nix flake check --no-build` and `actionlint` status.
4. Stop for owner approval before fast-forwarding onto `main` and pushing.
