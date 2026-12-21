# 14-02 — the q35 desktop and the Venus 3D context (GFX-05, Phase 14 T1–T8)

* **Status: final — T8.8 and LB-4 closing records, 2026-12-21.**
  Branch `docs/t8-8-and-lb4-records`, rebased onto `main` `68268f38`; this
  record folds the T8.8 draft into main's S-C/T8.8 records
  (`7e791f69`, `21b93de3`, §9.5), the LB-4 Steps 1–7 results and the
  remaining lane results (Lane A gfx05 release-kernel verification, Lane B
  xtask cleanup, Lane C std-suite-a64, Lane D mem-pressure escalation,
  Lane E1 x86_64 Step 3, Lane E2 cpu). Every measurement here is quoted from
  a record named beside it; nothing is inferred. The detailed lane tables are
  in `docs/r9-x64-gate-venues.md`.
* **Executed:** 2026-12-18 through 2026-12-21 on two hosts under the split of
  D-25/D-26 (`docs/r9-desktop-convergence-plan.md` §3): the x86_64 KVM host
  took the 3D path, the q35 desktop kernel, the launcher half of LB-3, T6 and
  T7; the aarch64-darwin Mac took T8, the desktop's content and `r9Image`;
  LB-4's family moves ran on both hosts and in the `linux/amd64` Docker TCG
  venue.
* **Trackers:**
  `.planning/phases/14-guide-phase-7-graphics/14-02-PLAN.md` (T1–T8,
  D-01…D-33, evidence log, §9.5 S-C/T8.8) and
  `docs/r9-desktop-convergence-plan.md` (§1 state, §3 split/contracts, §4 T8,
  §6 S-A/S-B/S-C, §8 D-25…D-33, §9.1–§9.5).
* **Predecessor:**
  `.planning/phases/14-guide-phase-7-graphics/14-01-SUMMARY.md` — the live
  VirtIO-GPU wiring (GFX-01…GFX-04, landed `c7b64c77`, 2026-12-12).
* **Owner sign-off noted:** the release-kernel `gfx05-a64` fix is a one-line
  `port/src/devgpu.rs` change (heap allocation of the readback image); the
  owning diff is presented for owner review under §3.3, and `main` already
  carries the equivalent change in `68a39824`. The owner ticks in
  `.planning/REQUIREMENTS.md` and `.planning/ROADMAP.md` remain untouched;
  exact lines are listed below.

## Status at a glance

| Item | State | Record |
|---|---|---|
| T1 — the gpu gate's GL launch shape | done, landed `1383add8` | convergence plan §1.1 |
| T2 — capset decode at QEMU's 40 bytes | done, landed `bb3dc197` | plan 14-02 task table/evidence log |
| T3 — the readback path's kernel half | done, landed `5ea99ffd` | plan 14-02; T7.2 settled the hook flush (`ed1cd0da`) |
| T4 — `RESOURCE_MAP_BLOB` through the hostmem BAR | done, landed `382491eb` | plan 14-02; both arches map the aperture |
| T5 — the x86_64 desktop kernel | done, landed `108be520` | plan 14-02 "T5 built and run" |
| T6 — x86_64 desktop as a Fossil root over the store | gate landed (`c13c8b65`, `7d31e11e`); 4× green at 1024×768 and 1920×1080; Contract 6 partly met, NOT RUN rules listed below | plan 14-02, "The x86_64 host's parallel batch" |
| T7 — GFX-05's program (`gfx05`), Venus stream, present, gates | done: x86_64 gate green; aarch64 gate on the release kernel 2× GREEN (`68a39824`); oracle flake check in tree; `#G` owner/RBAC checks landed | convergence plan §9.1/§9.5; plan 14-02 T7 entries |
| T8.1…T8.7 — arm64 pass, Mac GL, evidence rules, content, `r9Image`, bridge, launcher | done; T8.6 bridge retired at T8.7; D-33 step 2 done 2026-12-21 | convergence plan §9.1–§9.4 |
| T8.8 — records & S-C | **done** (`7e791f69`, `21b93de3`, §9.5; this file finalizes the records) | convergence plan §9.5; this file |
| S-A (T8.4 + T6 start) | met: desktop content/base tree/session/`desktop.nix`, D-29 source trees; T6 mirror and `desktop-x64` gate | convergence plan §6 |
| S-B (`r9Image` + launcher) | met: T8.5 and LB-3's launcher half landed; T8.7 boots aarch64 through `r9-vm` | convergence plan §6, §9.3 |
| S-C (convergence) | **done 2026-12-21** (`0a0be1b6`, `7db90b53`, `a762a18f`; landed on main as `68a39824`, `9e715b19`): `boot-r9-desktop` aliases `r9-vm` for both arches; paqfs desktop retired; `gfx05-a64` release 2× GREEN; `desktop-a64` 2× GREEN on `a762a18f`; x86_64 KVM re-verification on the post-S-C tree remains the action noted in §9.5 | convergence plan §6, §9.5 |
| LB-4 family moves | Steps 1–5, 7 and the aarch64 single-guest gates moved with the results below; 38 of 61 `boot-r9-*` attrs on `r9-vm`; remaining legacy apps and blockers recorded in `docs/r9-x64-gate-venues.md` "LB-4 closing" | `docs/r9-x64-gate-venues.md` |

## What landed

### Launch base and desktop content (LB-1, LB-3, T8.4–T8.7, D-33, S-C)

1. **LB-1 (`0ae9a6ad` … `5265c20e`)** — the bootstrap named by the boot
   string, `r9-rebuild boot-activate` as the resident supervisor, three hook
   phases, `test`/`confirm`/`status`/`rollback`; aarch64 and x86_64 switch
   gates both pass through the common base (`docs/launch-base/README.md`).
2. **T8.4 — the desktop's content on the store**
   (`e37adae6`, `af6b2697`, `c06d8878`, `24dd0d2c`) — shared
   `gates/nix/desktop.nix`, arm64 `xtask/manifests/arm64/desktop-base.toml`,
   desktop fixtures/session `termrc`, remaining catalog names; D-28 keeps
   Phase 20's `rc` and `r9-starship`. D-29 source-tree publication/realization
   (`942d83a5`..`f267a0c3`: `r9-fonts`, `r9-nerd-fonts`, `r9-wallpapers`) is
   checked on the T8.7 and S-C boots (`D29_SOURCE_TREES`,
   `D29_GENERATION_TREES`, `D29_NAMESPACE_EXTRA` PASS).
3. **T8.5 — `r9Image` (`nix/launch/image.nix`)**
   (`c80c2383`, `171ed279`, `4efb786c`, `f32e8481`; wired `d2056491`) —
   builds a Fossil root from a configuration and arch: base tree, signed
   `pkgs.idx`, store blobs, `environment.sourceTrees`, `/cfg/r9/*`; desktop
   `bootstrap = true` leaves `gen-0001` for the guest; missing blob fails the
   build, never the boot.
4. **LB-3's launcher half** (`fc29d1f1` → `8e53e646`, `5b6daeca`,
   `6c667cff`; five gates/retirements `9ef3a0e8`, `8e067536`, `d2056491`,
   `7109d646`) — `nix/launch/{venue,plan,vm}.nix`, `r9-vm.sh`,
   `prelude.expect`; five LB-3 gates run through
   `nix run .#r9-vm -- gates/nix/<gate>.nix` with capture parity
   (`docs/r9-x64-gate-venues.md`, LB-3 Task 6).
5. **T8.6/T8.7 — aarch64 root disk and launcher** (`73b7484e`, `be0a990c`,
   `018b4c16`, `6084cc2a`..`a30cd222`; bridge removal `223225cb`, `86db7146`,
   `ad0309e9`) — `gates/nix/desktop-a64.nix`, `desktop-a64-node.nix`,
   `gates/aarch64/desktop-a64.tail`; two-boot HVF gate `DESKTOP-A64-PASS`
   (wall 122 s / 105 s at `223225cb`; `gen-0001` install once, boot 2 no
   install, 8192 MiB root); `desktop-root-evidence.sh` composes boots from
   the launcher plan.
6. **D-33 step 2 — daemons under the resident supervisor** (`217818fa`,
   `3e8a766b`, `84305a15`, `e4c54b07` as recorded in plan §9; landed
   `8bec68be`, `d16cc8ae`, `eea3140b`, `406c5d2c`, `f65683c2`) — `plumber`,
   `cpusrv`, `crlsync` are supervisor units, `rio` session-owned; `units=7`,
   `started=6`, live `gen-0002` switch/rollback with `session_pending=1` and
   all PIDs kept; 2× GREEN HVF (296 s, 136 s); `services.crlsync.keyFile` in
   both option worlds.
7. **S-C and T8.8 (2026-12-21; `68a39824`, `9e715b19`, `7e791f69`,
   `21b93de3`; worker commits `0a0be1b6`, `7db90b53`, `a762a18f`)** —
   `boot-r9-desktop` now aliases `r9-vm` (`desktop-a64.nix` on aarch64,
   `desktop-x64.nix` on x86_64-linux; `boot-r9-desktop-a64` and
   `boot-r9-desktop-x64` exist; the x86_64 release app boots the full desktop
   + `gfx05` without tests). Retired: `nix/gates/boot-r9-desktop.sh`,
   `nix/gates/desktop-evidence.sh`, `xtask/manifests/arm64/{desktop,desktop-evidence}.toml`,
   `xtask/fixtures/desktop/evidence/{overlay.toml,termrc}`,
   `xtask/fixtures/desktop/namespace`; `desktop-root-evidence.sh` computes
   `E_PROGS_1` from `desktop-a64-node.nix` + `r9pkgs.nix` (100 catalog bins
   including `netmgr`, plus `/bin/ip/ipconfig`), and parity tests pin both
   `desktop-a64-node.nix` and `desktop-x64-node.nix` (40 packages/100 bins/
   3 source trees). `gfx05-a64` moved to the release `virtdesktop` kernel:
   `port/src/devgpu.rs` readback image heap-allocated (`alloc::vec!`),
   `gates/nix/gfx05-a64-node.nix` release, `sound = true`; `desktop-a64` 2×
   GREEN on clean `a762a18f` (wall 1186 s / 145 s; boot 1 ready 50.7 s / 46.4 s,
   boot 2 3.7 s; `units=7`; supervised PIDs + session `rio=144` kept across
   live switch/rollback; `DESKTOP-A64-PASS`). GL/Venus override on
   `desktop-a64` passed boot 1 twice (ready 111.9 / 109.2 s) and reached ready
   on boot 2 before the live-switch leg stalled in the unattended Cocoa
   session; `desktop-a64.nix` stays HVF 2D per D-30 while `gfx05-a64` proves
   Mac HVF Venus. S-C leaves x86_64 KVM re-verification (desktop-x64 and
   gfx05-x64 on the post-D-33/netmgr/S-C tree) as the action recorded in §9.5;
   prior KVM runs were `desktop-x64` 2× GREEN at 1024×768 and 2× at 1920×1080
   (`91da8d85`; +1 on `7d31e11e`) and `gfx05-x64` 2× KVM in hook and software
   modes (`94b779c1`).
8. **Lane A — `gfx05-a64` release-kernel verification** — exact diff
   `- let mut image = [0u8; STRIDE * SIDE]; + let mut image =
   alloc::vec![0u8; STRIDE * SIDE];` in `port/src/devgpu.rs`;
   `gates/nix/gfx05-a64-node.nix` now `boot.kernelProfile = "virtdesktop"`
   (main's `68a39824` is the equivalent landed change; the worker branch had
   removed the debug `mkForce`). Lane verification: `cargo test -p port` 149 s;
   `nix build .#kernel-virt-desktop-release` 1056 s; `gfx05-a64` 2× GREEN
   run1 10845 s (ready 5.1 s, boot 8 s), run2 36.3 s (ready 5.1 s, boot 8 s);
   parity against the prior T8 debug capture: identical render/readback
   values except two informational context `N` lines absent. (Main's §9.5
   records its own integration runs on `a762a18f`: wall 470 s / 14 s, ready
   4.1 s / 4.4 s, boot 7 s, `GFX05-A64-PASS`.)

### Phase 14 tasks (T1–T7)

1. **T1/T1b — GL launch shape and pinned red** — q35 2D leg PASS ×3 under
   KVM; Venus leg red recorded as `devgpu: short capset info response`
   (`14-02-RED.log`).
2. **T2 — capset decode** — `decode_capset_info_resp` reads QEMU's 40-byte
   reply (`capset_id` at +24); `select_venus_capset` stops at zero entries;
   aarch64's `DesktopGpu` delegates to it; host tests and four clippy legs
   green; x86_64 Venus PASS ×2 KVM, aarch64 PASS ×2 TCG on the x86_64 host.
3. **T4 — `RESOURCE_MAP_BLOB`** — `Caps.shared_memory` (type-8 cap, id 1),
   hostmem BAR 4 aperture, `Aperture` backend, range allocator,
   `blob_map_selftest`; x86_64 256 MiB aperture at `0xe0000000` (SeaBIOS),
   aarch64 at `0x8010000000`; Venus leg requires
   `devgpu: blob map selftest ok`.
4. **T3 — readback** — host-mappable blob rectangle into 2D scanout with the
   copy's fence retired; three patterns read back; x86_64 grab differs from
   the T4 control in 126,976 pixels, all inside the three rectangles, with
   left/right/top controls exact; aarch64 proof by marker comparison. T7.2
   (`ed1cd0da`) settled the hook flush/present protocol: `HostBlit::blit`
   returns rows into the destination image as well as the scanout.
5. **T5 — q35 desktop kernel** (`108be520`) — `config_q35desktop.toml`,
   `kernel-q35-desktop-release`, virtio-input keyboard/tablet behind `gpu`,
   host-mode scanout/live resize, `B8G8R8A8`; desktop smoke PASS ×2 KVM, ×2
   TCG; gpu smoke PASS ×2 each device; audio boot check PASS every leg.
6. **T6 — x86_64 desktop Fossil root over the store** — amd64 base mirror
   (`c13c8b65`) and `desktop-x64` gate (`7d31e11e`), sharing
   `gates/nix/desktop.nix` and differing in `system.arch` and
   `boot.kernelProfile` alone. Four fresh-root runs rc 0
   with `DESKTOP-X64-PASS` (1024×768: 1116 s, 990 s; 1920×1080: 1048 s,
   1063 s); `gen-0001` installed once (`units=4`), boot 1 ready 738–807 s,
   boot 2 2.4–2.5 s. Manual only (no flake app/CI; D-32). Later T6/T8.8 items
   in plan 14-02: `boot-r9-desktop-x64` interactive sessions and release
   proof (`95b78256`, 5.1 s ready under Xvfb, 72 s; 12.7 s / 82 s on `:0`;
   `/bin` 109 names with all 96 manifest names, E-PROGS-1 reconciled to 99 +
   `/boot` entries); rc `2>` tail fix; real Nerd Fonts (`Hack`/`DejaVu Sans
   Mono`) in the shell (`928c046d`); gfx05 frame-at-window-place fix
   (`2abb58f5`, Item 3) and 2× GREEN `gfx05-x64`; launcher
   first-boot/kept-disk/audio-backend proofs (`4a`–`4c`).
7. **T7 — GFX-05's program** — `r9-venus` protocol writer/ringless client and
   `gfx05` (host-visible `VkDeviceMemory` exported as a `#G` blob by upstream
   `USE_MAPPABLE`/`USE_CROSS_DEVICE` semantics; fence waited inside
   `vkQueueSubmit`; `blob` read via `#G` `load`; `#G` ctl `blit` root draw;
   present rows into window image, 2D scanout) plus kernel `export`/`load`,
   context-fenced submission and re-armed fence read (`5fa4dd0f`…`3f58a799`);
   `programs.gfx05.enable` in both option worlds; T7.2 (`e2160ceb`,
   `81e570ba`, `ed1cd0da`) `--window hook|software` and present protocol.
   Live: scratch-kernel grabs `GFX05-OK`, 53,640 clear-colour + 1
   triangle-colour pixels per grab (4 grabs); `gfx05-x64` 2× KVM in each
   mode + 1× TCG in each mode, `GFX05-X64-PASS`, four `GRAB-OK` grabs, 53,640
   clear-colour / 10,876 non-clear in frame; Mac HVF `gfx05` 2× green (§9.1,
   corner `40 00 00 ff`, centre `7f 79 75 ff`, 65,536 bytes, ~52 ms/5
   batches); release-kernel `gfx05-a64` 2× GREEN (above). Oracle:
   `gates/gpu/venus-oracle` + `checks.<system>.venus-oracle` (19 `r9-venus`
   + 4 `gfx05` tests, `27ef4e57`). `#G`/`#I` owner/permission checks and
   bound-principal RBAC capabilities landed (`81e44241`, `931baffa`); the
   plan's T7.2 owner-check note predates them. `gfx05` is enabled by the
   config option in the desktop/gate nodes rather than a manifest (manifests
   retired at S-C); adding it to the default desktop set is left to the owner.

### T8 on the aarch64 host and LB-4 closing

- **T8.1** — 9 runs PASS under `target/gates/t8/`: smoke HVF 297 s,
  net-smoke HVF 289 s, cpu HVF 253 s, tier-1 HVF 311 s / TCG 381 s; gpu-smoke
  2D HVF ×2 (189 s incl. build, 122 s; boot <2 s before 120 s timeout) and TCG
  ×2 (123 s, 122 s).
- **T8.2** — first probe `6dc4c675` reached Venus, failed
  `RESOURCE_CREATE_BLOB` `EINVAL`; 2026-12-20 fix (`nix/qemu-virgl.nix` +
  patches, `5f5dc296`→`7ea539fb`) unblocked macOS Venus and blob selftests
  (gpu smoke PASS ×2 HVF, PASS TCG with both selftests; HVF boot to
  `gpu: boot check PASS` ~2 s; unattended GL capture unavailable on Darwin).
- **T8.3** — baseline at `6dc4c675`: default 1024×768 + 1920×1080 965 s,
  0/40 & 0/56 retypes, 38+8 screenshots, 79/79 mouse traces; acme 396 s
  19/19; samplumb 418 s 7/11 with 4 baseline findings; the Contract 6 rule
  table is convergence plan §9.2.
- **T8.7 root evidence** — default 5590 s / 4583 s; acme 483 s / 562 s
  (20/20 both); samplumb 1020 s / 1386 s (core PASS; recorded baseline FAIL
  notes).
- **Lane B (housekeeping, no gate move)** — the `xtask` error's stale
  `gates/aarch64` path was corrected; actual retired driver
  `gates/aarch64/drive-r9.expect` deleted and `FULL_APPS_AARCH64_NO_SCRIPT`
  added (`090061a4`); `cargo test -p xtask` green 64.8 s.
- **Lane C — `boot-r9-std-suite-a64`** (`111e3d0f`, plus `a2c2e549`,
  `141f36cb`, `28466db2`): `gates/nix/std-suite-a64{,-node}.nix`,
  `gates/aarch64/std-suite-a64.tail`, retired `nix/gates/std-suite-a64.sh`.
  2× GREEN HVF: runA wall 3733 s (cold build; ready 2.6 s, boot 275 s),
  runB 287 s (ready 2.2 s, boot 275 s), 29/29 held, `stdsuite` 156 passed /
  0 failed / 16 ignored. Parity vs legacy Dec 20 HVF capture: runA
  1941/2080 legacy lines common (93.3%; 139 legacy-only + 41 modern-only
  expected), runB 1931/2080 (92.8%); runA vs runB 1971 common / 11
  legacy-only / 3 modern-only volatile. Check change: main `5eb0dc41` lets
  notes interrupt rendezvous waiters; stale pin
  `limit_a_kill_note_does_not_end_a_process_parked_in_rendezvous` replaced by
  `a_kill_note_ends_a_process_parked_in_rendezvous` (156/0 unchanged) and
  comments updated in `thread.rs`, `process.rs`, `std_upstream.rs`.
- **Lane D — `boot-r9-mem-pressure` escalated, not moved** — owner decision
  was `r9-vm` with `boot.root.method = "paqfs"` (documented paqfs exception
  alongside `boot-r9-legacy-9p-x64` and the installer medium), but the arm64
  `bootfs.paq` supply does not exist in `r9-vm`: flake has only
  `initrd-fossil-{x64,a64}` (three-file `boot-fossil.paq`, no userland); no
  flake package/derivation supplies `cargo xtask image --arch aarch64 --image
  bootfs`; `nix/launch/{vm,plan}.nix` know only boot-fossil/install initrds
  and build only flake supply (no checkout/cargo); `plan.nix` always attaches
  slot-3 root disk unless `isFossil`; `venue.memory = "256M"` already causes
  QEMU to rewrite `/memory@40000000` to 256 MiB; `palloc_max_frames=2048`
  rides via `boot.kernelParams`; `bootstrap = false` needed. Stays legacy
  `nix/gates/mem-pressure-r9.sh`; legacy baseline PASS 262 s, capture
  `wt-lb4-a64/target/gates/lb4-step2/boot-r9-mem-pressure-legacy-capture/mem-pressure-r9.log`
  (`managed_frames=2048`, `evict_calls=53`, `reclaimed=1270`,
  `dropped_text=1215`, `dropped_data=55`, `free_failures=0`);
  `boot-r9-mem-pressure-x64` is held by the same gap.
- **Lane E2 — `boot-r9-cpu`** (kernel `a786eaee`, landed `28eb7dc7`;
  `f42feb02`, `d04789a2`, `1b777719`, `dc42cf13`): `virtcpu` gained `sd`;
  `gates/nix/cpu-a64{,-node}.nix`, `gates/aarch64/cpu-a64.tail`, retired
  `nix/gates/cpu-r9.sh`. 2× GREEN HVF: run1 1058 s (cold; ready 3.4 s, boot
  5 s), run2 30 s (ready 3.5 s, boot 5 s); `nix build .#kernel-virt-cpu` cold
  26:39.72 (final cached 1.02 s). Parity vs legacy Dec 17 HVF: 78/89 normalized
  legacy lines common, 11 legacy-only + 18 modern-only expected, 0 unexpected
  substantive diffs. Checks changed: paqfs→fossil root; bootconf re-keyed to
  launch-base bootstrap string + `bootconf-order`; fixture `cpurc` staged at
  `rc/bin/cpurc-fixture` via `venue.extraFiles` and run as
  `boot.postBootCommands` (tail stages seven markers); stat probe `rfork n`
  + `bind /dev/time` over `/lib/namespace` keeps wstat/remove refusals;
  capture `target/gates/cpu-r9/cpu-r9-boot1.log`; venue default `accel=tcg`
  (HVF via `R9_ACCEL=hvf`), pass line `R9-VM-PASS`.
- **Lane E1 — LB-4 Step 3 x86_64 gates** — one commit per gate, all 2× GREEN
  under container x86_64 TCG (Docker Rosetta, `R9_ACCEL=tcg`):
  `boot-r9-x64` 1535/85 s (ready 44.9/39.6 s, boot 75/71 s);
  `boot-r9-churn-x64` 974/491 s (38.7/30.1, 577/468);
  `boot-r9-smp-stress-x64` 622/318 s (27.8/27.0, 298/302);
  `boot-r9-std-x64` 2858/2538 s (28.4/31.1, 2546/2513);
  `boot-r9-large-memory-x64` 868/533 s (24.2/23.2, 600/509; 8G guest);
  `boot-r9-net-smoke-x64` family over one config: base 473/211 s
  (25.3/25.7, 205/204), high-bar/`nicbar` 210/210 (24.6/24.8, 201/202),
  high-frames/`palloc_high_first` 230/218 (27.6/25.6, 220/210), iommu 208/217
  (24.4/26.4, 198/209), uefi 208/211 (26.8/27.3, 198/202), heap-growth/
  `heapselftest` 218/217 (27.1/27.0, 209/209);
  `boot-r9-net-soak-x64` (`R9_ACCEL=tcg R9_NET=tap`) 715/444 s (24.7/26.5,
  422/436); `boot-r9-stress-x64` (default tap) 609/327 s (33.2/34.4,
  312/318). Retired scripts (8) and drivers (7) are listed in
  `docs/r9-x64-gate-venues.md` Step 3. Parity baseline only for
  `boot-r9-net-smoke-x64` (legacy 360 normalized lines, new 382, 353 common;
  7 legacy-only + 29 modern-only expected; no stage/check dropped); other
  gates had no legacy green baseline, checks preserved/changes recorded in
  the venues doc. Held: `boot-r9-services-x64` RED on pre-existing H20
  `B-cs-5`/`B-cs-7`/`/boot/sentinel.txt` shadowing (drafts under
  `target/gates/lb4-s3/services-blocker`); `boot-r9-tier1-x64` and
  `boot-r9-std-suite-x64` unblocked by main `9e01afbd` + Lane C fixes but not
  moved; `boot-r9-mem-pressure-x64` blocked by the paqfs gap.
  `xtask/src/gate.rs` (`68268f38`) exempts the moved apps; `cargo test -p
  xtask` green 58 s.
- **Concurrent main Steps 4/5/7 and tier1** (recorded in
  `docs/r9-x64-gate-venues.md` and commits `4025632a`, `cc6bf4e5`, `ec96da2f`,
  `a27751cd`, `14f4f0d2`, `82616e64`, `2e791186`, `b7a2328d`): Step 4 data
  disks (`boot-r9-sd`, `sd-x64`, `sd-high-frames-x64`, `venti-scale-x64`)
  with four swap gates held; Step 5 multi-guest orchestration with
  `boot-r9-mesh-two-vm-stream-crl-a64` moved and 11 legacy blockers (10
  `RootVfs` + `cpu-session-x64` venue); Step 7 two-stage installer medium
  (`boot-r9-installer`, `-x64` on `r9-vm`); `boot-r9-tier1` moved.

## Decisions D-01 … D-33

D-01…D-24 are in `.planning/phases/14-guide-phase-7-graphics/14-02-PLAN.md`;
D-25…D-33 are also in `docs/r9-desktop-convergence-plan.md` §8.

| # | Decision (short) | State / record |
|---|---|---|
| D-01 | Fix in `port/src` as isolated reviewed diffs; aarch64 `DesktopGpu` shrinks to arch-specific | done for T2; later `port/src` diffs approved per task |
| D-02 | The 3D path first: gate, decode, transport, then desktop kernel/image | followed: T1–T4 before T5–T7 |
| D-03 | x86_64 is a second desktop release target beside arm64: same evidence bar, records, `docs/r9-declarative-desktop-plan.md:3` widened | done: release-target line widened on main (`7e791f69`); desktop-x64 gate landed |
| D-04 | "virgl" is the Venus design, capset 4 | done: no virgl GL capset path |
| D-05a | Memory — upstream Venus semantics; device named `#G`; `alloc … export` | done: `gfx05` creates host-visible `VkDeviceMemory`, exports it through `#G`, binds standard Venus; no private opcode/host patch |
| D-05b | Presentation — readback into host-mappable staging blob; `supports_host_blit()` stays false | done: T3 kernel half, T7 draw, T7.2 rows into destination image |
| D-06 | x86_64 desktop boots a Fossil root disk | done: desktop-base mirror + gate |
| D-07 | Packages reach the root through signed package store | done: `r9Image`, `pkg-publish`, `r9-rebuild` |
| D-08 | Package set is arm64's desktop manifest mirrored for amd64 | done (`c13c8b65`); config closure 40 packages/100 bins at S-C |
| D-09 | arm64 desktop moves to same shape; `desktop.paq` retired | done at S-C (`9e715b19`): `desktop.paq`/`desktop.toml` retired |
| D-10 | Guest bootstraps itself (`install` on no `current`, bind `sw/<objtype>/bin` before login) | done: E-BOOT-2 PASS both gates |
| D-11 | One launch base: `boot-r9-*` gates as r9 Nix configurations with hooks | done: LB-1/3/4; 38 of 61 attrs on `r9-vm`, legacy apps/blockers documented |
| D-12 | Bootstrap named by boot string's `init=` runs `install` or `boot-activate`, then `exec init` | done: LB-1 |
| D-13 | Resident supervisor built (`boot-activate`, `switch`/`test`/`confirm`/`rollback`) | done: LB-1; D-33 moves daemons under it |
| D-14 | Scope all of `r9-rebuild-cmd-design.md` §5–§7 (supervisor, nvram unsealing, key genesis, agent) | LB-1/LB-2 series; see `docs/launch-base/` |
| D-15 | Three ordered hook sets (`preActivationCommands`, `activationScripts.<name>`, `postBootCommands`) | done: LB-1 |
| D-16 | Gate images host-realized (`gen-0001`); desktop keeps first-boot path | done: `r9Image` default host install; desktop gate `bootstrap = true`; `boot-r9-desktop-x64` uses host-realized image (recorded in plan) |
| D-17 | Stash-red smokes: hand conversion skipped; stay red until LB-4 moves the smoke (amended) | done: LB-4 Step 1 moved x86_64 smoke, removed `MODSTASHMAX` |
| D-18 | Off Fossil root: `legacy-9p-x64` and one paqfs installer gate; `virtcpu` gets `sd` and `boot-r9-cpu` moves (confirmed) | `legacy-9p-x64` stays by exception; installer moved on `r9-vm` with paqfs install initrd (Step 7); `virtcpu`/cpu moved (kernel `a786eaee`/`28eb7dc7`); `mem-pressure` paqfs exception documented |
| D-19 | Plan's home: `docs/launch-base/` series; T6 first customer | done: `docs/launch-base/README.md` and waves 1–4 |
| D-20 | 22 design-vs-code points put to owner one by one before LB-2 | record in `wave-2-genesis-nvram-agent.md` appendix |
| D-21 | T1–T4 committed on branch in build order; records separate; nothing pushed | done: T1/T2/T4/T3 and records landed `671751ea` |
| D-22 | T1–T4 TCG evidence; owner's arm64 quick pass on Darwin follows | done as T8.1 (9 runs); arm64 T2/T3/T4/T7 pass owed by owner |
| D-23 | x86_64 check while `main` red: exactly `main`'s six red gates, all others green | record in 14-02-PLAN landing entry |
| D-24 | Order of work: T5 first, then LB-1 | done |
| D-25 | T8 on aarch64 host in parallel from `main` | done: T8.1–T8.8/S-C |
| D-26 | Split: aarch64 owns content + `r9Image`; x86_64 owns launcher half, T6, T7 | followed as §3 |
| D-27 | T6 starts with wave 3 right after S-A | done: T6 gate landed 2026-12-20 |
| D-28 | amd64 mirror carries Phase 20's `r9-starship` and modern `rc` | done |
| D-29 | Store-delivered fonts/wallpapers required before S-C | done: source-tree publication/realization; guest checks PASS |
| D-30 | aarch64 GL display evidence Mac if T8.2 works else x86_64 TCG; 2D desktop ev on Mac | T8.2 unblocked Mac Venus/HVF; `gfx05-a64` release proves Venus; `desktop-a64` stays HVF 2D |
| D-31 | GFX-05 x86_64 at convergence; aarch64 per T8.2 answer | x86_64 `gfx05-x64` green; `gfx05-a64` release 2× GREEN |
| D-32 | Desktop gates manual only; no CI leg | followed: desktop/gfx05 gates no CI jobs (`gfx05-a64`, `boot-r9-desktop` are apps) |
| D-33 | Daemons keep in `termrc` first then move under supervisor in T8.4 step 2 (`rio` session-owned) | done: step 2 landed (`8bec68be` etc.), 2× green |

## Verification summary

- **T5 desktop smoke** — KVM ×2 PASS (03:01:47–03:10:57), TCG ×2 PASS
  (03:14:38–03:24:44); gpu smoke ×2 software + GL PASS; `cargo xtask test`
  3991 passed / 0 failed / 11 ignored (plan 14-02).
- **T8.7 launcher gate** — HVF 2× GREEN at `223225cb`: wall 122 s (boot 1
  ready 44.1 s / wall 53 s; boot 2 1.6 s / 11 s) and 105 s (44.3 / 53;
  2.1 / 10); `DESKTOP-A64-PASS`.
- **D-33 step 2** — HVF 2× GREEN at `e4c54b07`: wall 296 s / 136 s; boot 1
  43.3 / 43.0 s, boot 2 3.7 / 3.5 s; `units=7`, `started=6`; live switch and
  rollback kept PIDs; host tests green.
- **T8.3 baseline / T8.7 root evidence** — numbers above; acme 20/20 twice;
  samplumb core PASS twice with recorded baseline FAIL notes.
- **T6 desktop-x64** — four fresh-root runs rc 0: 1116 s, 990 s (1024×768),
  1048 s, 1063 s (1920×1080); boot 1 ready 738–807 s, boot 2 2.4–2.5 s,
  `gen-0001` once, `units=4`; rerun on `7d31e11e` rc 0 in 1028 s (ready
  777.7 s / 2.4 s; beside other runs, not a measurement).
- **T7 gfx05-x64 / live / release** — x86_64 gate 2× KVM each mode + 1× TCG
  each mode, 4 `GRAB-OK` grabs, 53,640 clear-colour / 10,876 non-clear / 1
  exact triangle pixel; Mac HVF `gfx05` 2× green (§9.1, ~52 ms/5 batches);
  release `gfx05-a64` 2× GREEN (lane A: run1 10845 s, run2 36.3 s, ready
  5.1 s, boot 8 s; main §9.5: 470 s / 14 s, ready 4.1 / 4.4 s, boot 7 s);
  oracle check 19 + 4 tests.
- **S-C desktop-a64** — 2× GREEN on `a762a18f` (wall 1186 s / 145 s; boot 1
  ready 50.7 / 46.4 s, boot 2 3.7 s; `units=7` digest; PIDs kept across
  switch/rollback); GL/Venus override boot 1 twice green, boot 2 live-switch
  stall recorded.
- **Lane C std-suite-a64** — 2× GREEN HVF: runA 3733 s (ready 2.6 s, boot
  275 s), runB 287 s (2.2 s, 275 s), 29/29, `stdsuite` 156/0/16; parity
  runA 1941/2080 (93.3%), runB 1931/2080 (92.8%); runA vs runB 1971 common.
- **Lane D mem-pressure** — stays legacy; baseline PASS 262 s with
  `managed_frames=2048`, `evict_calls=53`, `reclaimed=1270`,
  `dropped_text=1215`, `dropped_data=55`, `free_failures=0`; escalation
  documented above and in venues Step 2.
- **Lane E2 boot-r9-cpu** — 2× GREEN HVF: 1058 s (cold) / 30 s; ready
  3.4 / 3.5 s, boot 5 / 5 s; parity 78/89 common, 0 unexpected; kernel build
  26:39.72 cold / 1.02 s cached.
- **Lane E1 LB-4 Step 3** — all rows 2× GREEN under container x86_64 TCG
  (wall/ready/boot tables in venues Step 3); net-smoke parity 353/360 common,
  no check dropped; retired 8 scripts + 7 drivers.
- **Lane B xtask cleanup** — `cargo test -p xtask` green 64.8 s; Lane E1
  follow-up `68268f38` green 58 s.
- **LB-3 Task 6** — `std-suite-x64` image build 885 s; ready 36.4 s first /
  31.0 s isolated (31 s boot / 58 s command wall); gates clocks/parity in
  venues.
- **LB-4 Step 1/2/4/5/7** — Step 1 8 green runs across four x64 smoke forms
  (KVM app wall 207/36 s, boots 13/12 and 13/11; TCG 165/161 s, boots 75/81
  and 78/75; release TCG 184 / KVM 27; smp1 TCG 183; avx2 160); Step 2
  tables above + venues; Step 4/5/7 rows in venues.
- **Options reference** — `docs/r9-nix-options-reference.md` reads **395 leaf
  options** at this tree; regenerated with `R9_UPDATE_OPTION_DOCS=1` and
  verified unchanged by both `r9-nixcfg` and `tools/nixcfg-parity` options
  tests (`option_reference_matches_generated_markdown` 1/1 each).

### Contract 6 status on each architecture

| Rule | aarch64 (`desktop-a64.nix`, §9.3/§9.5) | x86_64 (`desktop-x64.nix`, plan 14-02 T6 table) |
|---|---|---|
| E-BOOT-1 | PASS 2× at 1024×768; S-C boot 1/2 pass | MET both sizes (boot checks, input, 2D scanout, both selftests, no panic) |
| E-BOOT-2 | PASS 2×; S-C `gen-0001` install once, no reinstall boot 2 | MET |
| E-LOGIN-1 | PASS 2× | MET |
| E-RES-1 | PASS 2× both sizes | MET (1024×768 and 1920×1080) |
| E-LIVE-1/2/3 | PASS 2×; S-C live switch/rollback PIDs kept | **NOT RUN** |
| E-INPUT-1/2 | PASS 2× | **NOT RUN** |
| E-INPUT-3 | PASS 2×; S-C seat drag/resize recorded | PARTLY MET (move/resize read from wsys; "named clients intact" not checked) |
| E-FALLBACK-1 | PASS 2× | **NOT RUN** |
| E-ACME-1 | 20/20 PASS twice | **NOT RUN** |
| E-PLUMB-1 / E-SAM-1 | core PASS twice, baseline notes recorded | **NOT RUN** |
| E-PROGS-1 | PASS 2× (`manifest=99 crates=35 all_present=99/99 bin_names=107 init=True`) | checked 93 top-level + 2 subdir names in the gate tail; S-C recomputes from node as 100 catalog bins + `/bin/ip/ipconfig`; live `boot-r9-desktop-x64` proof reconciled the 99-name manifest row |
| T5 resize rule | n/a | **NOT MET** — recorded, not enforced by the gate |

## Records and links

- Decisions, tasks, evidence log: `.planning/phases/14-guide-phase-7-graphics/14-02-PLAN.md`
  (D-01…D-33, T1–T8, §9.5 S-C/T8.8, Items 1–4 desktop-x64 evidence).
- Convergence plan and T8/S-C log: `docs/r9-desktop-convergence-plan.md`
  §3 contracts, §4 T8, §6 S-A/S-B/S-C, §8 D-25…D-33, §9.1–§9.5.
- LB-4 venues, wall clocks, parity, blockers, closing counts/retired files:
  `docs/r9-x64-gate-venues.md` (Steps 1–5, 7, closing).
- Launch base: `docs/launch-base/README.md`, `wave-1`…`wave-4`.
- Options reference: `docs/r9-nix-options-reference.md` (395 leaves;
  regenerate with `nix develop --command env R9_UPDATE_OPTION_DOCS=1 cargo
  test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml --test options
  option_reference_matches_generated_markdown -- --exact`; verify without the
  env var and with `tools/nixcfg-parity`'s options test).
- Records diff (this pass): `HowItWorks.md`, `.planning/codebase/*.md`,
  `docs/r9-x64-gate-venues.md`, `docs/r9-nix-options-reference.md` (regenerated
  unchanged).

## Outstanding / notes

- **x86_64 S-C re-verification action** (from §9.5): re-run
  `nix run .#boot-r9-desktop` (`desktop-x64.nix`) and
  `gates/x86_64/gfx05-x64-window.sh` (`gfx05-x64.nix`) 2× GREEN on the
  post-D-33/`netmgr`/S-C tree; prior KVM runs stand as recorded.
- **Contract 6 x86_64** NOT RUN rules (E-LIVE-1..3, E-INPUT-1/2,
  E-FALLBACK-1, E-ACME-1, E-PLUMB-1, E-SAM-1), E-INPUT-3's "named clients
  intact" half and T5 resize rule remain recorded; desktop gates stay manual
  only (D-32).
- **LB-4 remaining legacy apps**: 23 of 61 `boot-r9-*` attrs stay on legacy
  scripts — `boot-r9-mem-pressure` (documented paqfs exception; did not move),
  `boot-r9-mem-pressure-x64` (same gap), `boot-r9-legacy-9p-x64` (9P is its
  test), four swap gates (Step 4 resident-daemon blockers), `boot-r9-bootstrap`
  and `-x64` (LB-2 legacy scripts), eleven Step 5 multi-guest/cpu-session
  apps (ten `mesh.rs:1278 RootVfs` blockers + `cpu-session-x64` venue), and
  three Step 3 x64 apps (`tier1-x64` and `std-suite-x64` unblocked but not
  moved; `services-x64` held RED on pre-existing H20 failures). Complete
  retired-script/driver list is in `docs/r9-x64-gate-venues.md` closing.
- **T7**: default desktop does not start/enable `gfx05` (the release app
  enables `programs.gfx05.enable`; the gate boot has it); `tools/mig-verify`
  host tool still does not compile since T3 removed the old `host_blit` trait
  method (plan T7 finding 7); `x86_64` crate tests under q35 desktop cfg set
  remain uncovered (plan §7 gap 8b).

**Owner ticks (not edited here — `.planning/REQUIREMENTS.md` and
`.planning/ROADMAP.md` are the owner's)**
- `.planning/REQUIREMENTS.md:243` — GFX-05 checkbox and text (the claim "this
  repo's pinned QEMU has no `virtio-gpu-gl-pci`" is true of Darwin stock QEMU
  alone); `.planning/REQUIREMENTS.md:435` — GFX-05 summary row.
- `.planning/ROADMAP.md:30` — v3.4 milestone line (GFX-05 remaining);
  `:395` — Phase 14 checkbox/status line; `:432` — Phase 14 plans paragraph
  (says pinned QEMU has no device model and only 14-01 is named); `:433` —
  open questions (256×256 scanout / unparsed `RESOURCE_MAP_BLOB` are done);
  `:571` — Phase 14 progress table row.
- Stale-line edits on main (`7e791f69`): `docs/r9-desktop-customization.md`
  §9/§11/§12 and `docs/r9-declarative-desktop-plan.md` line 3 already carry
  the widened release target and x86_64 virtio-input/font corrections; this
  branch kept main's versions.
