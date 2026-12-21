# 14-02 — the q35 desktop and the Venus 3D context (GFX-05, Phase 14 T1–T8)

* **Status: DRAFT — T8.8 records draft, 2026-12-21, branch `docs/t8-8-and-lb4-records`.**
  This is the draft of plan 14-02's closing record, grounded in the tree at
  `0a0730c7` and in the records linked below. Finalization (T8.8 and the LB-4
  closing records) is held for the orchestrator's follow-up with the other
  lanes' merged results, the worker wall-clock/capture-parity rows and the
  final retired-script list. Every measurement here is quoted from a record
  named beside it, or marked pending; nothing is inferred.
* **Executed:** 2026-12-18 through 2026-12-21 on two hosts under the split of
  D-25/D-26 (`docs/r9-desktop-convergence-plan.md` §3): the x86_64 KVM host
  took the 3D path, the q35 desktop kernel, the launcher half of LB-3, T6 and
  T7; the aarch64-darwin Mac took T8, the desktop's content and `r9Image`.
* **Trackers:** `.planning/phases/14-guide-phase-7-graphics/14-02-PLAN.md`
  (task table T1–T8, decisions D-01…D-33, evidence log) and
  `docs/r9-desktop-convergence-plan.md` (§1 state, §3 split and contracts, §4
  T8, §6 S-A/S-B/S-C, §8 decisions, §9 T8 log).
* **Predecessor:** `.planning/phases/14-guide-phase-7-graphics/14-01-SUMMARY.md`
  — the live VirtIO-GPU wiring (GFX-01…GFX-04, landed `c7b64c77`, 2026-12-12).

## Status at a glance

| Item | State | Record |
|---|---|---|
| T1 — the gpu gate's GL launch shape | done, landed `1383add8` | `docs/r9-desktop-convergence-plan.md` §1.1 |
| T2 — capset decode at QEMU's 40 bytes | done, landed `bb3dc197` | plan 14-02 task table and evidence log |
| T3 — the readback path's kernel half | done, landed `5ea99ffd` | plan 14-02; T7.2 later settled the hook flush (`ed1cd0da`) |
| T4 — `RESOURCE_MAP_BLOB` through the hostmem BAR | done, landed `382491eb` | plan 14-02; both arches map the aperture |
| T5 — the x86_64 desktop kernel | done, landed `108be520` | plan 14-02, "T5 built and run"; desktop smoke KVM ×2, TCG ×2 |
| T6 — x86_64 desktop as a Fossil root over the store | gate landed (`c13c8b65`, `7d31e11e`); gate 4× green; Contract 6 partly met, NOT RUN rules listed below | plan 14-02, "The x86_64 host's parallel batch" |
| T7 — GFX-05's program (`gfx05`), Venus stream, present, gates | x86_64 gate green; aarch64 gate + oracle check in tree; the plan's evidence log predates the last aarch64 gate commits | plan 14-02; convergence plan §9.1 |
| T8.1…T8.7 — arm64 pass, Mac GL, evidence rules, content, `r9Image`, root-disk bridge, launcher | done (T8.6 bridge retired at T8.7); D-33 step 2 done 2026-12-21 | convergence plan §9.1–§9.4 |
| T8.8 — the records | **draft — this file** (final fold-in pending) | this file |
| S-A (T8.4 + T6 start) | met: desktop content/base tree/session/`desktop.nix`, D-29 source trees; T6's mirror and `desktop-x64` gate landed | convergence plan §6; plan 14-02 |
| S-B (`r9Image` + launcher) | met: T8.5 and LB-3's launcher half landed; T8.7 boots aarch64 through `r9-vm` | convergence plan §6, §9.3 |
| S-C (convergence) | **open**: both gate files boot through `r9-vm`, but the convergence test is not green twice on each venue under all Contract 6 rules; `boot-r9-desktop` is still the arm64 paqfs script and `desktop.paq` / `boot-r9-desktop.sh` are not retired | convergence plan §6; plan 14-02 T6 gaps |

## What landed

### Launch base and desktop content (LB-1, LB-3, T8.4–T8.7, D-33)

1. **LB-1 (`0ae9a6ad` … `5265c20e`)** — the bootstrap named by the boot
   string, `r9-rebuild boot-activate` as the resident supervisor, three hook
   phases, `test`/`confirm`/`status`/`rollback`; the aarch64 and x86_64 switch
   gates both pass through the common base (`docs/launch-base/README.md`).
2. **T8.4 — the desktop's content on the store**
   (`e37adae6`, `af6b2697`, `c06d8878`, `24dd0d2c`) — the shared
   `gates/nix/desktop.nix`, arm64 `xtask/manifests/arm64/desktop-base.toml`,
   desktop fixtures and session `termrc`, and the remaining catalog names.
   D-28 keeps Phase 20's `rc` and `r9-starship` in the mirrored set. D-29
   source-tree publication/realization landed as `942d83a5`..`f267a0c3`
   (`r9-fonts`, `r9-nerd-fonts`, `r9-wallpapers`): the guest generations and
   `/lib/{font,font/bit,font/ttf,wallpaper}` binds are checked on the T8.7
   boots (`D29_SOURCE_TREES`, `D29_GENERATION_TREES`,
   `D29_NAMESPACE_EXTRA` PASS).
3. **T8.5 — `r9Image` (`nix/launch/image.nix`)**
   (`c80c2383`, `171ed279`, `4efb786c`, `f32e8481`; wired by `d2056491`) —
   builds a Fossil root from a configuration and arch: base tree, signed
   `pkgs.idx`, store blobs, `environment.sourceTrees`, `/cfg/r9/*`; the
   desktop image uses `bootstrap = true` so the guest installs `gen-0001`; a
   missing blob fails the build, never the boot.
4. **LB-3's launcher half** (`fc29d1f1` → `8e53e646`, `5b6daeca`,
   `6c667cff`; five gates and retirements `9ef3a0e8`, `8e067536`,
   `d2056491`, `7109d646`) — `nix/launch/{venue,plan,vm}.nix`,
   `r9-vm.sh`, `prelude.expect`; the five LB-3 gates run through
   `nix run .#r9-vm -- gates/nix/<gate>.nix` and their captures match the
   retired scripts' normalized lines (`docs/r9-x64-gate-venues.md`, "LB-3
   launch-base gates and Task 6 measurements").
5. **T8.6 / T8.7 — the aarch64 desktop root disk and the launcher**
   (`73b7484e`, `be0a990c`, `018b4c16`, `6084cc2a`..`a30cd222`; bridge removal
   `223225cb`, `86db7146`, `ad0309e9`) — `gates/nix/desktop-a64.nix` +
   `desktop-a64-node.nix` + `gates/aarch64/desktop-a64.tail`;
   `nix run .#r9-vm -- gates/nix/desktop-a64.nix` is two-step green under HVF
   on the committed tree (`DESKTOP-A64-PASS`; wall 122 s and 105 s at
   `223225cb`; `gen-0001` installed once on boot 1 and found without an install
   line on boot 2 at 8192 MiB); `desktop-root-evidence.sh` composes each boot
   from the same launcher plan; `desktop.paq` stays until S-C.
6. **D-33 step 2 — daemons under the resident supervisor**
   (`217818fa`, `3e8a766b`, `84305a15`, `e4c54b07` as recorded in plan §9;
   landed tree commits `8bec68be`, `d16cc8ae`, `eea3140b`, `406c5d2c`,
   `f65683c2`) — `plumber`, `cpusrv`, `crlsync` are supervisor units while
   `rio` stays session-owned; `units=7`, `started=6`, live `gen-0002`
   switch/rollback with `session_pending=1` and all PIDs kept; the gate is 2×
   green under HVF (296 s, 136 s) and `services.crlsync.keyFile` was added to
   both option worlds; the options reference then read 394 leaves.

### Phase 14 tasks (T1–T7)

1. **T1/T1b — the gate's GL launch shape and the pinned red** — the q35 2D leg
   passes ×3 under KVM; the Venus leg against `main`'s kernel is the recorded
   red `devgpu: short capset info response` (`14-02-RED.log`).
2. **T2 — capset decode** — `decode_capset_info_resp` reads QEMU's 40-byte
   reply (`capset_id` at +24); `select_venus_capset` stops at the device's
   zero entries; aarch64's `DesktopGpu` delegates. Host tests and four clippy
   legs green; the x86_64 Venus leg PASS ×2 under KVM, the aarch64 leg PASS ×2
   under TCG on the x86_64 host.
3. **T4 — `RESOURCE_MAP_BLOB`** — `Caps.shared_memory` (type-8 cap, id 1),
   the hostmem BAR 4 aperture, `Aperture` in the portable backend, device
   range allocator and map/unmap, `blob_map_selftest` at the boot check.
   x86_64 256 MiB aperture at `0xe0000000` (SeaBIOS) and aarch64 at
   `0x8010000000`; the Venus leg requires `devgpu: blob map selftest ok`.
4. **T3 — the readback** — a host-mappable blob's rectangle into the 2D
   scanout, with the copy's fence retired first; three patterns read back from
   the scanout; the x86_64 grab differs from the T4 control in 126,976 pixels,
   all inside the three rectangles, with the left/right/top controls exact;
   aarch64's proof is the marker's own readback comparison. T3's "hook and
   flush" point was settled in T7.2 (`ed1cd0da`): `HostBlit::blit` returns the
   copy's rows into the session-owned destination image as well as the scanout.
5. **T5 — the q35 desktop kernel** (`108be520`) — `config_q35desktop.toml`,
   `kernel-q35-desktop-release`, virtio-input keyboard/tablet behind `gpu`, host
   mode and live resize, `B8G8R8A8` scanout; the desktop smoke PASS twice under
   KVM and twice under TCG; the gpu smoke PASS twice on each device; audio boot
   check PASS in every desktop leg.
6. **T6 — the x86_64 desktop as a Fossil root over the store** — the amd64 base
   tree mirror (`c13c8b65`) and the `desktop-x64` gate (`7d31e11e`), sharing
   `gates/nix/desktop.nix` and differing in `system.arch` and
   `boot.kernelProfile` alone. Four fresh-root runs are rc 0 with
   `DESKTOP-X64-PASS` (1024×768: 1116 s and 990 s; 1920×1080: 1048 s and
   1063 s); each installs `gen-0001` once (`units=4`), `r9-system: ready` at
   738–807 s on boot 1 and 2.4–2.5 s on boot 2. The gate is manual only (no
   flake app, no CI job; D-32) and its venue needs Xvfb, xdotool, ImageMagick
   and python3 outside `r9-vm`'s closure. Where it stands against Contract 6 is
   in the table below.
7. **T7 — GFX-05's program** — `r9-venus`'s protocol writer and ringless client
   and `gfx05` (four/five batches; `VkDeviceMemory` exported as a `#G` blob by
   upstream `USE_MAPPABLE`/`USE_CROSS_DEVICE` semantics; fence waited inside
   `vkQueueSubmit`; `blob` read back with `load`; `blit` draws into the
   scanout), `programs.gfx05.enable` in both option worlds, and the kernel's
   `export`/`load`, context-fenced submission and re-armed fence read
   (`5fa4dd0f`…`3f58a799`, landed 2026-12-19). T7.2 (`e2160ceb`, `81e570ba`,
   `ed1cd0da`) adds `gfx05 --window hook|software` and the present protocol:
   the frame in a rio window from a blob-bound image, read from grabs
   (`GFX05-OK`, no `GFX05-FAIL`, 53,640 clear-colour pixels and 1
   triangle-colour pixel per grab on the scratch kernel; x86_64 host).
   `gates/nix/gfx05-x64.nix` is 2× green under KVM in each window mode
   (`wave2-kvm-hook-1/2`, `wave2-kvm-sw-1/2`) and once in each mode under TCG
   (`c-tcg-hook-1`, `c-tcg-sw-1`), each `GFX05-X64-PASS` with four `GRAB-OK`
   grabs reading 53,640 clear-colour pixels and 10,876 non-clear pixels in the
   frame. The Venus oracle check is in the flake (`checks.<system>.venus-oracle`,
   19 `r9-venus` + 4 `gfx05` tests against `gates/gpu/venus-oracle`, commit
   `27ef4e57`), and `gates/nix/gfx05-a64.nix` + `gates/aarch64/gfx05-a64.tail`
   exist (`27ef4e57`, debug kernel `36c760a6`); the convergence plan §9.1
   records live `gfx05` on Apple Silicon Metal/HVF 2× green on 2026-12-20
   (corner `40 00 00 ff`, centre `7f 79 75 ff`, 65,536 bytes, ~52 ms across all
   five batches once warm).
   The T7.2 note that `#G` needed an owner check is addressed in-tree by
   `81e44241` (Plan 9 owner/permission checks on `#G` and `#I`, `devperm`) and
   `931baffa` (bound-principal RBAC capabilities, `gpu` for `#G` clone); that
   is later than the plan's T7.2 note.

### T8 on the aarch64 host

1. **T8.1 — the arm64 pass** — all 9 runs PASS on `6dc4c675` under
   `target/gates/t8/`: smoke HVF 297 s, net-smoke HVF 289 s, cpu HVF 253 s,
   tier-1 HVF 311 s and TCG 381 s; gpu-smoke 2D HVF ×2 (189 s incl. build,
   122 s; boot <2 s before the 120 s timeout) and TCG ×2 (123 s, 122 s).
2. **T8.2 — the GL device on the Mac** — the first `6dc4c675` probe reached
   Venus and failed `RESOURCE_CREATE_BLOB` with `EINVAL`; the 2026-12-20 fix
   (`nix/qemu-virgl.nix` + `nix/virglrenderer-macos-*.patch`,
   `5f5dc296`→`7ea539fb`) unblocked macOS Venus and both blob selftests: the
   gpu smoke is PASS ×2 under HVF and PASS under TCG with
   `devgpu: blob map selftest ok` and `devgpu: readback selftest ok`. Three
   answers: Venus branch taken and selftests pass; GL display capture on
   Darwin still unavailable unattended (no QMP surface; no Cocoa window in a
   non-interactive shell); HVF boot to `gpu: boot check PASS` ~2 s. D-30/D-31
   accordingly take aarch64 GL display evidence on the Mac where it works,
   else x86_64 TCG; x86_64's GFX-05 remains the convergence requirement.
3. **T8.3 — the baseline and Contract 6 rules** —
   `nix/gates/desktop-evidence.sh` baseline at `6dc4c675` (1024×768 +
   1920×1080: 965 s, 0/40 & 0/56 retypes, 38+8 screenshots, 79/79 mouse
   traces; acme 396 s, 19/19 PASS; samplumb 418 s, 7/11 with 4 baseline
   findings). The one shared table of evidence rules (E-BOOT-1/2, E-LOGIN-1,
   E-RES-1, E-LIVE-1..3, E-INPUT-1..3, E-FALLBACK-1, E-ACME-1, E-PLUMB-1,
   E-SAM-1, E-PROGS-1) is Contract 6 in `docs/r9-desktop-convergence-plan.md`
   §9.2.
4. **T8.4–T8.7 and D-33** are under "Launch base and desktop content" above;
   the T8.7 launcher-path Contract 6 matrix is in the convergence plan §9.3:
   aarch64 PASS 2× for `E-BOOT-1`, `E-BOOT-2`, `E-LOGIN-1`, `E-RES-1`,
   `E-LIVE-1..3`, `E-INPUT-1..3`, `E-FALLBACK-1`, `E-ACME-1`, `E-PLUMB-1`,
   `E-SAM-1`, `E-PROGS-1`; default both resolutions twice (5590 s / 4583 s),
   acme 20/20 twice (483 s / 562 s), samplumb core PASS twice (1020 s /
   1386 s; the recorded baseline notes stay FAIL, not regressions).

## Decisions D-01 … D-33

D-01…D-24 are in `.planning/phases/14-guide-phase-7-graphics/14-02-PLAN.md`;
D-25…D-33 are also in `docs/r9-desktop-convergence-plan.md` §8.

| # | Decision (short) | State / record |
|---|---|---|
| D-01 | Fix in `port/src` as isolated reviewed diffs; aarch64 `DesktopGpu` shrinks to arch-specific | done for T2; later `port/src` diffs approved per task |
| D-02 | The 3D path first: gate, decode, transport, then desktop kernel/image | followed: T1–T4 before T5–T7 |
| D-03 | x86_64 is a second desktop release target beside arm64: same evidence bar, records, and `docs/r9-declarative-desktop-plan.md:3` widened | done: release-target line widened in this records draft; x86_64 desktop gate landed |
| D-04 | "virgl" is the Venus design, capset 4 | done: no virgl GL capset path |
| D-05a | Memory — upstream Venus semantics; device named `#G`; `alloc … export` | done: `gfx05` creates a host-visible `VkDeviceMemory`, exports it through `#G` and binds with standard Venus commands; no private opcode or host patch |
| D-05b | Presentation — readback into a host-mappable staging blob; `supports_host_blit()` stays false | done: T3 kernel half, T7 draw, T7.2 rows into destination image |
| D-06 | The x86_64 desktop boots a Fossil root disk | done: desktop-base mirror + gate |
| D-07 | Packages reach the root through the signed package store | done: `r9Image`, `pkg-publish`, `r9-rebuild` |
| D-08 | Package set is arm64's desktop manifest mirrored for amd64 | done: `c13c8b65`; current `desktop.toml` 114 files at plan baseline, 115 `[[file]]` entries after netmgr `0a0730c7` |
| D-09 | arm64 desktop moves to the same shape; `desktop.paq` retired | **partly**: `desktop.nix`/`desktop-a64.nix` done; `desktop.paq` retirement at S-C |
| D-10 | The guest bootstraps itself (`install` on no `current`, bind `sw/<objtype>/bin` before login) | done: E-BOOT-2 PASS on both gates |
| D-11 | One launch base: `boot-r9-*` gates as r9 Nix configurations with hooks | done: LB-1/LB-3/LB-4 wave; family move still in progress |
| D-12 | Bootstrap named by boot string's `init=` runs `install` or `boot-activate`, then `exec init` | done: LB-1 |
| D-13 | Resident supervisor built (`boot-activate`, `switch`/`test`/`confirm`/`rollback`) | done: LB-1; D-33 moves daemons under it |
| D-14 | Scope all of `r9-rebuild-cmd-design.md` §5–§7 (supervisor, nvram unsealing, key genesis, agent) | LB-1/LB-2 series; see `docs/launch-base/` |
| D-15 | Three ordered hook sets (`preActivationCommands`, `activationScripts.<name>`, `postBootCommands`) | done: LB-1 |
| D-16 | Gate images host-realized (`gen-0001`); the desktop keeps first-boot path | done: `r9Image` default host install; desktop `bootstrap = true` |
| D-17 | Stash-red smokes: hand conversion skipped; stay red until LB-4 moves the smoke (amended) | done: LB-4 Step 1 moved the x86_64 smoke and removed the `MODSTASHMAX` panic |
| D-18 | Off the Fossil root: `legacy-9p-x64` and one paqfs installer gate; `virtcpu` gets `sd` and `boot-r9-cpu` moves (confirmed) | `legacy-9p-x64` stays by exception; cpu/installer moves pending LB-4 steps 6–7 |
| D-19 | Plan's home: `docs/launch-base/` series; T6 is first customer | done: `docs/launch-base/README.md` and waves 1–4 |
| D-20 | 22 design-vs-code points put to the owner one by one before LB-2 | record in `wave-2-genesis-nvram-agent.md` appendix |
| D-21 | T1–T4 committed on a branch in build order; plan/docs records separate; nothing pushed | done: T1/T2/T4/T3 commits and records landed `671751ea` |
| D-22 | T1–T4 on TCG evidence; owner's arm64 quick pass on Darwin follows | done as T8.1 (owner's pass 9 runs); arm64 T2/T3/T4/T7 owed by owner |
| D-23 | x86_64 check while `main` is red: exactly `main`'s six red gates and all others green | record in 14-02-PLAN landing entry |
| D-24 | Order of work: T5 first, then LB-1 | done |
| D-25 | T8 on the aarch64 host in parallel, from `main` after the landing | done: T8.1–T8.7; T8.8 draft here |
| D-26 | Split: aarch64 owns desktop content + `r9Image`; x86_64 owns launcher half, T6, T7 | followed as §3 |
| D-27 | T6 starts with wave 3, right after S-A | done: T6 gate landed 2026-12-20 |
| D-28 | amd64 mirror carries Phase 20's `r9-starship` and modern `rc` | done |
| D-29 | Store-delivered fonts and wallpapers required before S-C | done: source-tree publication/realization; guest checks PASS on T8.7 boots |
| D-30 | aarch64 GL display evidence on Mac if T8.2 works, else x86_64 TCG; 2D desktop evidence on Mac | T8.2 unblocked macOS Venus/HVF; display capture still unattended-constrained; 2D on Mac |
| D-31 | GFX-05 required on x86_64 at convergence; aarch64 per T8.2's answer | x86_64 gate green; aarch64 live HVF 2× green §9.1; aarch64 gate in tree |
| D-32 | Desktop gates manual only; no CI leg | followed: desktop/gfx05 gates have no flake app/CI job (gfx05-a64 has an app) |
| D-33 | Keep daemons in `termrc` first, then move under supervisor in T8.4 step 2 (`rio` session-owned) | done: step 2 landed (`8bec68be` etc.), gate 2× green |

## Verification summary (measurements quoted from records)

- **T5 desktop smoke** — KVM ×2 PASS (03:01:47–03:10:57), TCG ×2 PASS
  (03:14:38–03:24:44); gpu smoke ×2 software + GL PASS; `cargo xtask test`
  3991 passed / 0 failed / 11 ignored (plan 14-02, "T5 built and run").
- **T8.7 launcher gate** — HVF 2× GREEN at `223225cb`: wall 122 s (boot 1
  ready 44.1 s / wall 53 s; boot 2 ready 1.6 s / wall 11 s) and 105 s (44.3 s /
  53 s; 2.1 s / 10 s); `DESKTOP-A64-PASS`.
- **D-33 step 2 gate** — HVF 2× GREEN at `e4c54b07`: wall 296 s and 136 s;
  boot 1 43.3 s / 43.0 s, boot 2 3.7 s / 3.5 s; `units=7`, `started=6`,
  `Installed gen-0001 … units=7`, live `gen-0002` switch/rollback with PIDs
  kept; host tests all green.
- **T8.3 baseline** — default 1024×768 + 1920×1080: 965 s, 0/40 & 0/56 retypes,
  38+8 screenshots, 79/79 mouse traces with 0 anomalies; acme 396 s 19/19;
  samplumb 418 s 7/11 with 4 recorded baseline findings.
- **T8.7 root evidence** — default run 1 5590 s, run 2 4583 s; acme run 1 483 s
  (20/20), run 2 562 s (20/20); samplumb run 1 1020 s (core PASS), run 2
  1386 s (core PASS; baseline FAIL rows recorded).
- **T6 desktop-x64** — four fresh-root runs rc 0 with `DESKTOP-X64-PASS`:
  1116 s, 990 s (1024×768) and 1048 s, 1063 s (1920×1080); boot 1 ready
  738–807 s, boot 2 ready 2.4–2.5 s, `gen-0001` installed once with `units=4`.
  A rerun on the pushed tip `7d31e11e` was rc 0 in 1028 s (ready 777.7 s boot 1,
  2.4 s boot 2) but built and booted beside other runs — not a measurement.
- **T7 gfx05-x64** — 2× under KVM in each window mode + 1× under TCG in each
  mode; each `GFX05-X64-PASS` with four `GRAB-OK` grabs: 53,640 clear-colour
  pixels, 10,876 non-clear pixels in the frame, 1 exact triangle-colour pixel.
- **T8.2 / live gfx05** — HVF gpu smoke ×2 PASS and TCG once with both blob
  selftests; live `gfx05` on HVF ×2 green (§9.1, ~52 ms across 5 batches).
- **LB-3 Task 6** — `std-suite-x64` image build 885 s; ready 36.4 s first /
  31.0 s isolated (31 s boot wall, 58 s command wall); reproduced gates' clocks
  and parity in `docs/r9-x64-gate-venues.md`.
- **LB-4 Step 1** — x86_64 smoke through `r9-vm`: 8 green runs across all four
  app forms, KVM app wall 207 s / 36 s (boots 13/12 s, 13/11 s), TCG 165 s /
  161 s (boots 75/81 s, 78/75 s), `-release` TCG 184 s, KVM 27 s, `-smp1`
  TCG 183 s, `-avx2-tcg` TCG 160 s; per-leg wall/parity rows in
  `docs/r9-x64-gate-venues.md`, "LB-4 Step 1".
- **LB-4 Step 2 (current tree record)** — aarch64 gates moved: `boot-r9`,
  `boot-r9-smoke`, `boot-r9-smoke-release`, `boot-r9-net-smoke`,
  `boot-r9-smp-stress`, `boot-r9-std-a64`; command walls and parity in
  `docs/r9-x64-gate-venues.md`, "LB-4 Step 2"; three gates remain blocked
  (`boot-r9-tier1`, `boot-r9-mem-pressure`, `boot-r9-std-suite-a64`). Final
  wall-clock/parity rows and the complete retired-script list are pending the
  orchestrator's follow-up.

### Contract 6 status on each architecture

| Rule | aarch64 (`desktop-a64.nix`, §9.3) | x86_64 (`desktop-x64.nix`, plan 14-02 T6 table) |
|---|---|---|
| E-BOOT-1 | PASS 2× at 1024×768 | MET both sizes (boot checks, input, 2D scanout, both selftests, no panic) |
| E-BOOT-2 | PASS 2×, `gen-0001` install once and found on hard reboot | MET |
| E-LOGIN-1 | PASS 2× | MET |
| E-RES-1 | PASS 2× both sizes | MET (1024×768 and 1920×1080) |
| E-LIVE-1/2/3 | PASS 2× | **NOT RUN** |
| E-INPUT-1/2 | PASS 2× | **NOT RUN** |
| E-INPUT-3 | PASS 2× | PARTLY MET (move/resize read from wsys; "named clients intact" not checked) |
| E-FALLBACK-1 | PASS 2× | **NOT RUN** |
| E-ACME-1 | 20/20 PASS twice | **NOT RUN** |
| E-PLUMB-1 / E-SAM-1 | core PASS twice, baseline notes recorded | **NOT RUN** |
| E-PROGS-1 | PASS 2× (`manifest=99 crates=35 all_present=99/99 bin_names=107 init=True`) | MET as written in tail (93 top-level names + 2 subdirs; `clock` and `catclock` started) — count unreconciled with 99 |
| T5 resize rule | n/a | **NOT MET** — recorded, not enforced by the gate (ground keeps boot-time extent after grow) |

## Records and links

- Decisions and tasks: `.planning/phases/14-guide-phase-7-graphics/14-02-PLAN.md`
  (D-01…D-33, T1–T8, evidence log with every run's capture paths).
- Convergence plan and T8 log: `docs/r9-desktop-convergence-plan.md` §3
  (contracts), §4 (T8 tasks), §6 (S-A/S-B/S-C), §8 (owner decisions),
  §9 (T8.0–T8.8 log, Contract 6 table, evidence runs, D-33 step 2).
- Launch base: `docs/launch-base/README.md` and
  `wave-1-activation-supervisor-hooks.md`,
  `wave-2-genesis-nvram-agent.md`,
  `wave-3-image-venue-launcher.md`, `wave-4-the-family-moves.md`.
- x86_64 venues, LB-3 measurements and LB-4 steps:
  `docs/r9-x64-gate-venues.md`.
- Options reference: `docs/r9-nix-options-reference.md` (regenerate after final
  merges with
  `nix develop --command env R9_UPDATE_OPTION_DOCS=1 cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml --test options option_reference_matches_generated_markdown -- --exact`;
  `tools/nixcfg-parity/tests/options.rs` checks it is not stale).
- Records diff (this draft): `HowItWorks.md`, `.planning/codebase/*.md`,
  stale-line edits in `docs/r9-desktop-customization.md` §9/§12 and
  `docs/r9-declarative-desktop-plan.md` line 3.

## Left open / finalization checklist

**S-C / convergence**
- `boot-r9-desktop` is still `nix/gates/boot-r9-desktop.sh` assembling the
  arm64 paqfs image; `desktop.paq` and the script retire at S-C. Both
  `desktop-a64` and `desktop-x64` already boot through `r9-vm`, and D-29's
  store-delivered fonts/wallpapers are verified on the aarch64 gate.
- x86_64 Contract 6: the rules marked **NOT RUN** above (E-LIVE-1..3,
  E-INPUT-1/2, E-FALLBACK-1, E-ACME-1, E-PLUMB-1, E-SAM-1), E-INPUT-3's
  "named clients intact" half, E-PROGS-1's count reconciliation, and T5's
  resize rule (NOT MET, recorded not enforced). T6's other gaps: no flake app,
  no CI job (manual only, D-32), first boot 738–807 s.
- T7: the manifest entry for `gfx05` (no desktop manifest names it in this
  tree), the aarch64 pass/leg per D-31 (§9.1's live HVF proof and the in-tree
  `gfx05-a64` gate are the current evidence), and the aarch64/release kernel
  follow-up: `36c760a6` boots `gfx05-a64` on `virtdesktop-debug`; a follow-up
  branch (`083d1347`, not merged at this HEAD) moves it to the release desktop
  kernel.
- `fix/namec-mcreate-tier1` (`d8a425b1`, not merged at this HEAD) addresses the
  `boot-r9-tier1` LB-4 Step 2 blocker; the other two Step 2 blockers remain
  recorded in `docs/r9-x64-gate-venues.md`.
- The T7.2 `#G` owner-check note is addressed in-tree by `81e44241` and
  `931baffa`; the plan's T7.2 text predates them and should be read with that
  in mind.

**LB-4 closing records (final fold-in)**
- Final 54-app count: how many apps stand on the common base, which stay off
  it (`legacy-9p-x64`, the paqfs installer medium) and why.
- Final retired script list (current tree already retires LB-3's four scripts,
  LB-4 Step 1's `nix/gates/smoke-r9-x64.sh` + `gates/x86_64/smoke-r9.expect`,
  and Step 2's `smoke-r9.sh`, `smoke-r9-net.sh`, `smp-stress-r9.sh`,
  `std-r9-a64.sh`; the complete list and the final worker wall-clock/parity
  rows come with the orchestrator's follow-up).
- `docs/r9-x64-gate-venues.md` closing rewrite (not touched in this draft).
- `docs/r9-nix-options-reference.md` regenerated at the close (storage 395
  leaves at this HEAD; the command is above).

**Owner ticks (not edited here — `.planning/REQUIREMENTS.md` and
`.planning/ROADMAP.md` are the owner's)**
- `.planning/REQUIREMENTS.md:243` — GFX-05 checkbox and text (the claim "this
  repo's pinned QEMU has no `virtio-gpu-gl-pci`" is true of the Darwin venue's
  stock QEMU alone); `.planning/REQUIREMENTS.md:435` — GFX-05 summary row.
- `.planning/ROADMAP.md:30` — v3.4 milestone line (GFX-05 remaining);
  `:395` — Phase 14 checkbox/status line; `:432` — Phase 14 plans paragraph
  (says pinned QEMU has no device model and only 14-01 is named); `:433` — open
  questions (256×256 scanout / unparsed `RESOURCE_MAP_BLOB` are done); `:571`
  — Phase 14 progress table row.
- Stale-line edits made here: `docs/r9-desktop-customization.md` §9 B1 row and
  §12 "Old kernels" (x86_64 q35 now has virtio-input via T5's `q35desktop`
  profile) and `docs/r9-declarative-desktop-plan.md` line 3 (release target
  widened per D-03).
