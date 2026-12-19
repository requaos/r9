# One desktop, two architectures: Phase 14 from `main`, and where the aarch64 host begins

* **Status:** plan, written 2026-12-19 on the x86_64 KVM host at `main` `c706c895`, at the owner's word: "Given that the foundation is already-in-place for it, I'd like to do T8 on my aarch64 agent host in parallel, so before we go any further please write a plan in docs that states our current phase 14 state and where the aarch64 host can begin to ensure both x86_64 and aarch64 hosts converge at the end with both architectures booting to a GL rio desktop with a full compliment of programs." Accepted by the owner on its report the same day ("yep, get it into main, commit the plan and it's records to main as well, then push main") and committed to `main` with its records. Nothing of T6, T7 or T8 is begun on either host.
* **Who executes where.** The aarch64 host — the Mac of the records, `darwin-aarch64` on Apple Silicon, where 14-01 was executed (`/Users/neilskinner/code/r9-phase14`) — takes **T8**. The x86_64 host — Linux under KVM, where the GL device has been measured — takes **the launcher half of wave LB-3, T6 and T7**. The split is §3; where the two meet is §6. If the aarch64 host is a Linux machine instead, everything below holds and only the display and accelerator lines change — say so in the log (§9).
* **Baseline:** `main` `e04d6503` — `c706c895`, the landing; `07586096`, another line's catalog work (§2.1); and `e04d6503`, the one-line fix §7's gap 8 names. Every fact below was read on `c706c895`, and again on `07586096` where that commit reaches. **The tracker:** `.planning/phases/14-guide-phase-7-graphics/14-02-PLAN.md` — its task table (T1…T8), its evidence log, and its decisions D-01…D-24; D-25…D-33 are in its "The fourth direction". **The base it stands on:** `docs/launch-base/README.md`.
* **Decisions:** D-25 and D-26 are taken (the owner's words, recorded in the tracker's "The fourth direction"). D-27…D-33 are the owner's, each with a recommendation in §8; the plan proceeds on the recommendation until the owner says otherwise, and a task that depends on one says so.

## 1. Where Phase 14 stands

### 1.1 On `main`

| What | Commits | What it gives |
|---|---|---|
| 14-01 — the live VirtIO-GPU wiring, GFX-01…GFX-04 | merged `c7b64c77` (2026-12-12) | the control queue, the `#G` and `#i` cores over a live device on `q35` and `virt`, the 2D scanout |
| T1 — the gpu gate's GL launch shape | `1383add8` | the x86_64 GL leg through the gate |
| T2 — the capset decode | `bb3dc197` | both architectures take the Venus branch when the host offers capset 4 |
| T4 — `RESOURCE_MAP_BLOB` | `382491eb` | a host-mappable blob through the hostmem BAR on both architectures; `devgpu: blob map selftest ok` at boot |
| T3 — the readback | `5ea99ffd` | a host-mappable blob's rectangle into the 2D scanout; `devgpu: readback selftest ok` at boot |
| T5 — x86_64's desktop kernel | `108be520` | `config_q35desktop.toml`: virtio-input, the host's mode, live resize |
| LB-1 — the launch base's first wave | `0ae9a6ad` … `5265c20e` | the bootstrap, `r9-rebuild boot-activate`, the resident supervisor, three hook phases; a switch gate on each architecture |

Upstream landed the same day, between the two rebases: Phase 20 (`docs/r9-modern-rc-and-starship-plan.md`) — the modern `rc`, true colour in `rio` and `vt`, `r9-starship`, `programs.rc` and `programs.starship` — on both architectures' target list. The arm64 desktop manifest grew to 114 files. After the landing, at 15:18, `07586096` ("complete program catalog and x86_64/aarch64 parity") made twenty of the desktop's missing names catalog bins, replaced `rio`'s hard-coded `/arm64/bin/rio` fallback and parameterized the package tests across both architectures — another line's work, on `main` before this plan was committed.

Not begun, on either host: T6, T7, T8; LB-2, LB-3, LB-4 (`gates/nix/` and `nix/launch/` do not exist).

### 1.2 The two architectures today (read from `main`)

| | aarch64 | x86_64 |
|---|---|---|
| Desktop kernel profile | `aarch64/lib/config_virtdesktop.toml` — `exec, bootchain, ether, ip, sd, cap, gpu, audio`; the flake's `kernel-virt-desktop-release` | `x86_64/lib/config_q35desktop.toml` — the same nine; `kernel-q35-desktop-release` |
| Input | virtio keyboard and tablet: runes to `#c/cons`, samples to `#i/mouse` and `#i/mousex` | the same since T5 |
| The GL device | `virtio-gpu-gl-pci` with Venus: green under TCG on the x86_64 host (T2's, T4's and T3's aarch64 legs). **Never run on the Mac** — no record exists | `virtio-gpu-gl-pci,blob=true,venus=true,hostmem=256M` under KVM: the gpu smoke green twice on each device |
| Boots a Fossil root | `boot-r9-fossil-root`; the switch gate through the bootstrap (LB-1), under TCG on the x86_64 host only — it has not run on the Mac | `boot-r9-fossil-root-x64`, `-uefi-x64`; the x86_64 switch gate (LB-1), TCG and KVM |
| The desktop userland | boots: `nix run .#boot-r9-desktop`, the `desktop.paq` image (114 files), the `fbcons` login, `rio` | **never booted**: `rio` is in `cpu.toml` alone and T5's desktop smoke boots the chain image. All 35 programs build for x86-64 (63 MB of ELF) |
| Display evidence | serial markers; a QMP `screendump` on the 2D device; none on the GL device | a grab of the GTK GL window under Xvfb (T5) |
| In CI | TCG jobs on x86_64 runners; no GPU job and no desktop job | the same; no GL leg |

### 1.3 The gap to the goal

1. **The desktop's new shape is not built**: a Fossil root whose programs come from the package store, activated by the launch base (D-06, D-07, D-09, D-10, D-11). The launch base has its first wave; it lacks the image builder and the launcher (LB-3), and the desktop's own content — which packages, which files, which session.
2. **x86_64 has never run its desktop userland** (T6).
3. **GFX-05**, the triangle in a rio window, has no program (T7).

## 2. The goal, stated so both hosts can test it

**The convergence test.** On each architecture, from one configuration, a boot of a Fossil root with the desktop kernel profile, the GL device, virtio-input and sound (through the launcher once it exists, `nix run .#r9-vm -- gates/nix/desktop-<arch>.nix`; until then through `boot-r9-desktop.sh`, §4's T8.6), which shows:

1. `r9-system: ready gen-0001` on the first boot — the generation realized from the store by the guest's bootstrap (D-10; D-16 keeps the first-boot path for the desktop).
2. On the GL device, at boot: `devgpu: blob map selftest ok` and `devgpu: readback selftest ok`.
3. The `fbcons` login (the image's test domain, `glenda`), then `rio` — and the desktop's evidence rules (T8.3) at 1024×768 and at 1920×1080.
4. Every program of the desktop set present by name, and one of each kind started from rio (§2.1).
5. On x86_64, GFX-05's triangle in a rio window, read from a grab of the GL window. On aarch64 the same program, if the Mac's Venus works (D-31).

**"A GL rio desktop"** is the desktop kernel bound to `virtio-gpu-gl-pci` with Venus (capset 4, D-04): `rio` draws the 2D desktop on that device's scanout, and a 3D client presents through the blob readback. It is not the GPUI compositor: `services.desktop.windowManager` is an option that `r9-rebuild` does not consume yet.

### 2.1 "The full complement of programs"

The arm64 desktop manifest as it stands is the set (D-08): `xtask/manifests/arm64/desktop.toml`, 114 files — 99 program files from 35 builds, 96 of them under `/arm64/bin`, and 15 fixtures.

On the store a generation writes one file per catalog bin, so every name must be one. On `c706c895` 55 were and 41 were not. `07586096` made twenty of them bins — `ls wc echo`, the fourteen remaining `guitools` aliases, `sam`'s `aux/samterm`, `cpusrv`'s `cpu` and `import` — so on `main` **75 are and 21 are not**: the 18 of `games` (`4s 5s ana blabs catclock festoon juggle jukebox jukefs life mahjongg memo mp3dec mp3enc playlistfs sokoban sudoku xs`), `factotum`'s `session`, `guitools` itself, and `ipconfig` — the catalog has it at `/<objtype>/bin/ip/ipconfig`, the manifest at `/arm64/bin/ipconfig`. (The 14-02 plan said "40"; its own list sums to 41.) Phase 20's additions, `r9-starship` and the modern `rc`, are in both the manifest and the catalog.

**Not in the first convergence, said here so it is found now and not later**: fonts beyond `rio`'s builtin face, and wallpapers, through the store (§7, gap 1 — D-29); the GPUI compositor; the full HVF series; LB-2 and LB-4.

## 3. The split and the contracts

### 3.1 Who owns what

Each file has one owner until §6 joins the two. A file both need is a contract (§3.2), not an edit.

| Area | aarch64 host — T8 | x86_64 host — LB-3's launcher half, T6, T7 |
|---|---|---|
| The package set: the 21 names still missing (`07586096` took the other twenty) in `sys/src/lib/r9-nixcfg/src/pkgs.rs`, `nix/pkgs/r9pkgs.nix`, `sys/src/lib/r9-nixcfg/tests/pkgs.rs` | owns (T8.4.1) | consumes |
| The base tree of a desktop root: `xtask/manifests/arm64/desktop-base.toml`, `xtask/fixtures/desktop/**`, the desktop's `termrc` and the activation prologue under `xtask/fixtures/root/rc/` | owns (T8.4.2, T8.4.3) | mirrors into `xtask/manifests/amd64/desktop-base.toml` once it lands |
| The configuration: `gates/nix/desktop.nix` (one module for both) and `gates/nix/desktop-a64.nix` | owns (T8.4.4) | `gates/nix/desktop-x64.nix`: the module, `system.arch = "amd64"`, `boot.kernelProfile = "q35desktop"`, nothing else |
| The image builder `nix/launch/image.nix` (`r9Image`) and its function in `flake.nix` | owns (T8.5 — LB-3's Task 1) | consumes |
| The venue, the launcher `r9-vm`, the driver prelude (`nix/launch/venue.nix`, `vm.nix`, `prelude.expect`), the `boot-r9-*` alias lines of `flake.nix`, the five configurations of `wave-3-image-venue-launcher.md` Task 4, the CI jobs | consumes (T8.7) | owns |
| `nix/gates/boot-r9-desktop.sh` as a bridge to a root disk, and its driver | owns (T8.6) | — ; retired into the venue at S-C |
| The evidence rules (T8.3) and the driver that declares a pass | owns; drafts the rules from its baseline | applies them to x86_64 |
| x86_64: `rio`'s first boot, `desktop-x64.nix`, the input evidence, GFX-05's program and gate | — | owns |
| Kernel bytes | none expected; any is shown to the owner first (§3.3) | none expected; the same |
| Records: the `14-02-SUMMARY.md` draft, `HowItWorks.md`, the codebase map, the stale lines (T8.8) | owns the draft | reviews; the ticks in REQUIREMENTS and ROADMAP are the owner's |

Branches, one per area, each from `main`: `feat/14-02-t8-desktop-content` (T8.4), `feat/launch-base-image` (T8.5), `feat/14-02-t8-desktop-root` (T8.6); on the x86_64 host `feat/launch-base-launcher`, `feat/14-02-t6-desktop-x64`, `feat/14-02-t7-gfx05`.

### 3.2 The contracts

A change to one is a new line here, on the host that needs it, before the other host builds on it.

1. **One package set, by catalog name.** A name joins in `pkgs.rs` and `r9pkgs.nix` together, proven by `tools/nixcfg-parity`. The names are the architecture's own paths (`/<objtype>/bin/<name>`), so the set is the same file on both sides.
2. **One configuration.** `gates/nix/desktop.nix` is a module; `desktop-a64.nix` and `desktop-x64.nix` import it and differ in `system.arch` and `boot.kernelProfile` alone. Anything else that differs between the two is a defect in the split.
3. **One base tree, the same paths on both sides.** `desktop-base.toml` on each side stages the same paths from the same fixtures. A file one side needs and the other does not is written in §9's log before it is added.
4. **One session.** The logged-in `termrc` session owns `rio` — the declarative desktop's rule (`docs/r9-desktop-customization.md` §10): `rio` follows `/cfg/r9/current`, and a switch never stops, starts or restarts it. On the launch base the session begins with the activation and ends in `exec rio`. `desktop_autologin=1` stays the headless escape to `rc -i`.
5. **The image builder's interface** is `docs/launch-base/README.md` §2 ("The root disk", "The venue") and `wave-3-image-venue-launcher.md` Task 1: in — the configuration, the architecture, the kernel profile; out — the root disk, and what the launcher needs to boot it. The desktop's image has `bootstrap = true`.
6. **The evidence rules are one list** (T8.3): each rule names its check; both hosts apply all of them; a rule one architecture cannot meet is recorded with its reason, never dropped.
7. **`flake.nix`** is the one file both add to: the image function there, the apps here. Each keeps to its own lines; the second to land takes the rebase.

### 3.3 The rules both hosts work under

The repo's standing rules and the launch base's guardrails (`docs/launch-base/README.md` §4), unchanged: a `port/src` diff is shown to the owner before it is integrated (`aarch64/`, `x86_64/`, `xtask/` need no diff review); an x86_64 kernel byte is checked by green CI, an aarch64 kernel byte by the owner's quick pass on the Darwin venue; arm64 is the reference for x86_64; no push without the owner's word; no AI attribution in a commit; `#![forbid(unsafe_code)]` in every crate touched or created; RED, then the change, then green twice; a red is recorded before its fix; a claim is measured with a control before it is made; `R9_DISPLAY=none` alone is not desktop evidence; the design documents in `docs/` are the owner's — this one included.

**Landing.** A branch lands by rebase onto `main` and fast-forward, its records commit separate; a green is twice before the word to land is asked for.

**Evidence stays where it was made** — under each host's `target/gates/`, not tracked — and §9's log names the commit each run was taken at.

## 4. The aarch64 host: T8 from `main`

Read first: this plan; `.planning/phases/14-guide-phase-7-graphics/14-02-PLAN.md` — its decisions, "T5 built and run on the x86_64 KVM venue" and the last entry, the landing; `docs/launch-base/README.md` §2 and §5; `docs/r9-desktop-customization.md`; `.planning/HANDOFF.md`'s "Standing rules from the owner" and "Practical notes" (a short checkout path, for the 104-byte socket path cap; GNU `sed` is on `PATH`; on HVF a typed line is kept short — `r9 exec` caps an argument at 128 bytes and the PL011 console buffer is 256).

### T8.0 — Start

`git fetch origin`: `main` is `e04d6503` or later — it carries the fix §7's gap 8a names. At `c706c895` and at `07586096` the first `cargo xtask test` on an aarch64 host fails to compile. A worktree at a short path; `nix develop`.

Then ground this plan against the tree, as every plan is on the host that executes it: each path, option and marker it names. Where the tree differs, §9's log says so and the task follows the tree.

### T8.1 — The owner's arm64 pass over the landed kernel bytes (D-22)

T2, T4 and T3 changed `aarch64/src/platform/virt/pci.rs` and `port/`, and landed on evidence taken under TCG on the x86_64 host. The pass is the quick pass of `.planning/HANDOFF.md` — tier-1 on HVF and on TCG; smoke, net-smoke and cpu once on HVF — and the gpu smoke's aarch64 legs, `gates/gpu/gpu-smoke.sh` with `R9_ARCHS=aarch64`: the 2D leg (`virtio-gpu-pci`), then the GL leg (`R9_GPU_DEVICE=virtio-gpu-gl-pci`), under HVF (`R9_ACCEL=hvf`) and under TCG, each twice. The GL leg's markers, besides the 2D leg's: `venus on`, `mode venus`, `devgpu: blob map selftest ok`, `devgpu: readback selftest ok`. Record the markers and each boot's clock.

### T8.2 — The GL device on the Mac, measured for the first time

No record of a GL run on this venue exists. `nix/qemu-virgl.nix` builds QEMU 11.1.2 there with virglrenderer 1.3.0 (VirGL and Venus over Metal) and `-display cocoa,gl=es`; `boot-r9-desktop` already uses that QEMU (`desktopQemu` in `flake.nix`) — on the 2D device, with `cocoa,gl=off`.

The probe is the gpu smoke's GL leg on the Mac: `qemu-virgl`'s `qemu-system-aarch64` first on `PATH` (the script takes the binary from `PATH`), `R9_ARCHS=aarch64 R9_ACCEL=hvf R9_GPU_DEVICE=virtio-gpu-gl-pci R9_GPU_DISPLAY=cocoa,gl=es` (the script's default `egl-headless` is a Linux display; if `cocoa,gl=es` is refused, try `cocoa,gl=on` and record which).

Three answers, each written in §9 with its command:

* **Does the device run, and does the kernel take the Venus branch?** The four GL markers of T8.1.
* **Can the display be captured?** QMP `screendump` answers `no surface` for a GL device on the x86_64 host. On the Mac, try `screencapture -l <window-id>` of the Cocoa window, with a control — a window known to show something (the kernel's own selftest patterns are on the display until the first flush over them).
* **What does a boot cost** under HVF with the GL device.

What it decides: where aarch64's GL evidence is taken (D-30), and whether GFX-05 has an aarch64 leg (D-31).

### T8.3 — The desktop's baseline, and the evidence rules

On the paqfs image, on `main`:

1. `nix run .#boot-r9-desktop`: boots to `rio` with Phase 20's `rc` and `r9-starship`. Record what a user sees and can start, program by program.
2. The evidence venue, whose live run `docs/r9-declarative-desktop-plan.md` §9 still lists as open: inside `nix develop`, `R9_KERNEL_PKG=$(nix build --no-link --print-out-paths .#kernel-virt-desktop-release) bash nix/gates/desktop-evidence.sh`. It boots at 1024×768 and 1920×1080, logs in over serial, injects input by QMP, captures by QMP `screendump`, and "records observations and never declares a gate pass". Keep its output under `target/gates/desktop-evidence/`.

From both, write **the evidence rules**: one table — rule, check (a marker; a QMP input and the effect observed; a capture), where it comes from (an evidence leg, the `termrc`, a program) — that the desktop on the launch base must meet unchanged. This table is what the x86_64 host is held to: it goes into §9 and is contract 6.

### T8.4 — The desktop's content on the store

**(1) The 21 names.** `07586096`, from another line of work, took twenty of the forty-one this plan first counted; before starting, read `main` again — if that line has taken the rest, this step is their proof alone. RED first: `tools/nixcfg-parity` fails on the catalog's mismatch; then `pkgs.rs` and `nix/pkgs.nix`; then it passes twice. The shape to settle there, and record: each name a bin of the package whose build provides it — the 18 as bins of `games`, as `07586096` did for `guitools`' aliases; `guitools` itself; `session` on `factotum`. One path differs between the manifest and the catalog: `ipconfig` is `/arm64/bin/ipconfig` in the manifest and `/<objtype>/bin/ip/ipconfig` in the catalog (the path the `bootfs` and `suite` images stage). Add the manifest's path as a bin beside the catalog's, so nothing that uses `/ip/ipconfig` moves (a package lists more than one bin — `r9-starship` does). Proof: `cargo xtask pkg-publish --arch aarch64 --only <the desktop's packages>` publishes every name; `nix_and_rust_pkg_catalogs_match_exactly` passes.

Whether the set is listed in `desktop.nix` or auto-wired into the desktop role (`DESKTOP_SYSTEM_PACKAGES` is thirteen names on `07586096`): list it in `desktop.nix`; leave the role's default alone.

**(2) The base tree**, `xtask/manifests/arm64/desktop-base.toml`: what must exist before the first activation, and no program that the store provides — `/<objtype>/init`, `rc` and `rcmain`, `r9-bootstrap`, `r9-rebuild`, `bind`, `cat`, `test`, `/rc/bin/{termrc,cpurc}`, `/lib/namespace` (the desktop's, which binds `#i` at `/dev/draw`), `/adm/users`, `/adm/timezone/local`, the domain's `/adm/mesh/*`, `/dev/mouse` (the bind target), `/sys/lib/plumb/*`, `/usr/glenda/lib/{profile,plumbing,mesh.vault}` — the fifteen fixtures of today's manifest, each from `xtask/fixtures/`. `desktop.toml` itself is not touched: `desktop.paq` stays as it is until S-C.

**(3) The session.** The launch base's `termrc` (`xtask/fixtures/root/rc/launch-base/termrc`) starts `boot-activate &` and then `exec rc -i`; no desktop session exists on it. The design to ground and record:

* an **activation prologue** that both sessions start with — `boot-activate &` when `/cfg/r9/current` exists, then a wait for its verdict (`ready`, `FAIL`, or a timeout), so that the generation's binaries are bound before anything is exec'd;
* the **desktop session** — today's `xtask/fixtures/desktop/termrc` with the prologue at its head and nothing else changed: `factotum -s`, `crlsync`, the `fbcons` login, the device binds, `ipconfig`, `cpusrv`, `plumber`, `exec rio`. The daemons stay in the session in this step (D-33).

Both switch gates must stay green: the aarch64 one on the Mac (its first run there — LB-1's ran under TCG on the x86_64 host), the x86_64 one by CI's `boot-r9-r9pkgs-switch-x64` once the branch is pushed.

**(4) The configuration**: `gates/nix/desktop.nix` and `desktop-a64.nix` — `services.desktop.enable = true` with today's defaults, `programs.rc` and `programs.starship` as the paqfs desktop behaves (T8.3 measures whether they do anything there: that image has no `/cfg/r9`), `environment.systemPackages` = the set, `environment.sourceTrees = [ "r9-fonts" ]` (not delivered yet — §7, gap 1), `boot.kernelProfile = "virtdesktop"`, `boot.root` as the switch gates write it (`method = "fossil"`, `device = "#S/sdF0/data"`, `budgetMiB`). The device binds stay in the session in this step.

### T8.5 — `r9Image`: a root disk from a configuration (LB-3's Task 1, on this host)

As `docs/launch-base/wave-3-image-venue-launcher.md` Task 1 writes it, with its pins (an image whose configuration names one package: the guest's file is byte-equal to the published blob; an image with a missing blob fails the build, never the boot), and the desktop as its first customer. Inputs the configuration, the architecture and the kernel profile; the base tree by architecture — `desktop-base.toml` for the desktop, `bootfs` and `chain` for the gate configurations; `/cfg/r9/{configuration.nix,pkgs.idx,pkgs-store/}`; `bootstrap = true` for the desktop, the host-realized `gen-0001` for the others; `mkfossil --verify`.

* The host `r9-rebuild install --root <stage>` takes `--arch`; without it the architecture is the build host's.
* Record, for the desktop on each architecture: the image's size, and the build's wall clock. This is the first large closure through the builder — 99 program files, about 63 MB on x86-64 — against the 1 GiB image the switch gates pack, 53% used after three boots of a small set.

### T8.6 — The aarch64 desktop from a root disk (the bridge)

Until the launcher lands, `nix/gates/boot-r9-desktop.sh` carries two additions, marked as the bridge and removed at T8.7: `R9_DISK=<root.img>` (virtio-blk at PCI slot 3, `addr=0x3`, as both switch gates attach it), and the Fossil root's boot string through the `R9_BOOTARGS` it already passes — `bootargs=fossil!#S/sdF0/data fossilbudget=128 init=/rc/bin/r9-bootstrap -t r9_config=/cfg/r9/configuration.nix` — with the three-file initrd (`R9_DESKTOP_IMAGE=boot-fossil` gives `target/images/aarch64/boot-fossil.paq`). The GL device is `R9_GPU_DEVICE`; input and sound are the script's.

Proof, twice: `r9-system: ready gen-0001` on a fresh image; the login; `rio`; the rules of T8.3 at both sizes; a hard reboot that finds the generation and installs nothing; `r9-rebuild switch` changing the desktop without restarting `rio` (the declarative desktop's live switch, now on the launch base); and the writes §7's gap 2 predicts, each recorded as it is met.

### T8.7 — Through the launcher (at S-B)

When `r9-vm` is on `main`: `nix run .#r9-vm -- gates/nix/desktop-a64.nix`, twice, the same proof as T8.6; the bridge is removed from `boot-r9-desktop.sh`. `desktop.paq` stays until S-C.

### T8.8 — The records

The `14-02-SUMMARY.md` draft; `HowItWorks.md`; the codebase map. The lines that are stale, for the owner to tick or widen: `docs/r9-desktop-customization.md` §12 ("x86_64 q35 has no virtio-input device" — untrue since T5); `.planning/REQUIREMENTS.md` GFX-05 ("this repo's pinned QEMU has no `virtio-gpu-gl-pci`" — true of the Darwin venue's stock QEMU alone); `docs/r9-declarative-desktop-plan.md`'s release-target line, widened per D-03.

## 5. The x86_64 host, meanwhile

1. **LB-3's launcher half** (`wave-3-image-venue-launcher.md` Tasks 2 and 3): the venue — `gpu` among its fields, with the GL device's properties as T5's gate launches them — `r9-vm`, the driver prelude; proven on x86_64 with root disks staged the way the switch gates stage them until `r9Image` lands; then Task 4's five configurations, Task 5's CI jobs, Task 6's measurement.
2. **T6, after S-A**: `xtask/manifests/amd64/desktop-base.toml` (the mirror) and `gates/nix/desktop-x64.nix`; `rio`'s first boot on x86_64 — the T5 kernel and the smallest image that carries it — then the full set from the store; the input evidence by T5's rules (keyboard and tablet by QMP; a line typed in pieces and its echo read back; a resize answered by a record of its own size); the rules of T8.3.
3. **T7 — GFX-05's program**: the Venus factory constructed live; an image's memory exported as a blob by upstream semantics (D-05a); the triangle rendered, copied into a host-mappable blob, its fence retired, drawn into a rio window from the blob (D-05b); a catalogued package with its option (D-07) — which adds its name to the set by contract 1. T3's first open point — what the hook does at the client's next flush — is settled here.
4. **S-C**: the convergence.

## 6. Where the two hosts meet

| | On `main` | Then |
|---|---|---|
| **S-A** | T8.4: the package set, the arm64 base tree, the session, `desktop.nix` | The x86_64 host's T6 starts: the mirror, `desktop-x64.nix` |
| **S-B** | `r9Image` (T8.5) and `r9-vm` (the launcher half) | T8.7: the desktop boots through the launcher on aarch64; the bridge is removed |
| **S-C** | Both `desktop-a64.nix` and `desktop-x64.nix` boot through `r9-vm`, the convergence test of §2 green twice on each venue | `boot-r9-desktop` is the launcher's alias for both architectures; `desktop.paq`, `nix/gates/boot-r9-desktop.sh` and the bridge are retired; the records (T8.8), the owner's ticks |

Whichever is ready lands first, one branch at a time, each rebased onto `main` before its fast-forward.

## 7. Found while grounding this plan — what both hosts will meet

1. **The store delivers no file that is not a program.** A source package (`r9-fonts`, `r9-nerd-fonts`, `r9-wallpapers`) is published with a placeholder score and no tree, and `r9-rebuild` writes nothing for it; the paqfs desktop stages no font tree either (the evidence overlay stages one Plan 9 face by hand). So Phase 20's TTF faces reach no guest today, and a desktop on the store has `rio`'s builtin face until a tree is published and realized. D-29.
2. **Writes on a Fossil root.** LB-1's findings, unfixed: rc's `>` cannot overwrite a file that exists (2); the bootstrap's rc writes its variables into the root's `/env` (10); a base tree's empty `/net` and `/env` shadow what binds onto them (11); about seven 64 KiB blocks a small write (4). The desktop writes — `rc`'s history, the plumber's state, `r9-starship`'s — so measure on the first root-disk boot, and record each before its fix.
3. **The desktop's size on the store is unmeasured.** 99 program files; 63 MB of ELF on x86-64, `sam` alone 22 MB (why, unlooked).
4. **No gate declares the desktop's pass.** `boot-r9-desktop` execs QEMU and returns its status; `desktop-evidence.sh` records and never declares. The convergence test needs a driver that declares, on each venue.
5. **No CI leg** runs the GL device or the desktop (D-03: a CI leg for the GL device is probed before it is promised). D-32.
6. **A launch-base change proved on the Mac is checked on x86_64 by CI alone**, until the owner's word pushes it.
7. **T3's points, still T7's**: the hook's behaviour at the client's next flush; the selftest's patterns stay on the display until something flushes over them — whether the desktop's first flush clears them is T6's to see; aarch64's display evidence by marker only, which T8.2 may lift.
8. **The architecture crates' test targets are compiled under almost no cfg set.** CI runs the `x86_64` crate's default leg on x86_64 and the `aarch64` crate's default and virtshell legs on arm64; nothing builds a desktop or gpu cfg set in test mode. Two defects were found here on 2026-12-19, after CI's `test-aarch64-host` went red on `main` `c706c895`: (a) the landing broke the `aarch64` crate's virtshell leg — `gpu_bar_at` is built under `any(test, dev_gpu)` and read `GPU_BAR_OFFSET`, built under `dev_gpu` alone — so `cargo xtask test` fails to compile on every aarch64 host, the Mac included; the fix is one attribute line, `e04d6503` on `main`, verified here under `qemu-aarch64` (188, 216 and 216 tests green twice; the loaded kernel image byte-identical); (b) `main`'s own, in no CI leg and at least since 2026-12-14: the `x86_64` crate's tests do not compile under a q35 cfg set that has `dev_exec` and `dev_ether`, the desktop's among them — `netgate.rs`'s tests call `cpu::sti()`, which `8bde1b9c` made `not(dev_exec)`, and `main.rs` calls `start_aps_and_self_check()`, which is `cfg(not(test))`. Unfixed. On the x86_64 host both crates' legs are built and run by `target/ap-debug/a64-host/a64-host-tests.sh` and `x64-host-tests.sh` (not tracked; the toolchain, the cross linker and the emulator they need are in the store).

## 8. Decisions — the owner's

Recorded as D-25…D-33 in `.planning/phases/14-guide-phase-7-graphics/14-02-PLAN.md`, "The fourth direction".

| # | Decision | Recommendation |
|---|---|---|
| **D-25** | T8 on the aarch64 host, in parallel, from `main` after the landing — *taken, the owner's word* | — |
| **D-26** | The split of §3: the aarch64 host owns the desktop's content and `r9Image`; the x86_64 host owns the launcher half, T6 and T7 — *taken on this plan's report: the owner's "yep" answered its three asks* | as written: the reference architecture defines what the desktop is; the host with the GL device builds how it is launched |
| D-27 | Where T6 starts: with wave 3 (the plan's T6 cell and D-19) or after the family's move (`wave-4-the-family-moves.md` step 8) | with wave 3; step 8 then keeps the arm64 symmetry alone |
| D-28 | Does the amd64 mirror carry Phase 20's additions (`r9-starship`, the modern `rc`)? | yes — mirror the manifest as it is |
| D-29 | Are fonts and wallpapers through the store part of "the full complement"? | not in the first convergence; a tree published and realized is a small wave after S-C |
| D-30 | Where aarch64's GL display evidence is taken | the Mac, if T8.2 shows the device and a capture; else the x86_64 host under TCG for the GL legs, and the Mac for the desktop on the 2D device |
| D-31 | Is GFX-05 required on aarch64 at convergence? | x86_64 at convergence; aarch64's leg follows T8.2's answer — the requirement says "on QEMU", and D-03 says "the same evidence bar" |
| D-32 | A CI leg for the desktop | after S-C: one TCG leg per architecture on the 2D device (the boot to `rio`, and the rules that need no display); a GL leg only where a runner has the device |
| D-33 | The desktop's daemons (`plumber`, `cpusrv`, `crlsync`) under the supervisor | T8.4's second step, after the first root-disk boot; a switch never touches `rio` |

## 9. T8's log — filled in on the aarch64 host

One line per task as it starts and as it ends: the commit each run was taken at, what was measured, and every place the tree differed from this plan. The evidence rules of T8.3 and the three answers of T8.2 go here in full.

| Task | State | Commits | Evidence and what it showed |
|---|---|---|---|
| T8.0 Start | not begun | | |
| T8.1 The arm64 pass | not begun | | |
| T8.2 The GL device on the Mac | not begun | | |
| T8.3 The baseline and the rules | not begun | | |
| T8.4 The content on the store | not begun | | |
| T8.5 `r9Image` | not begun | | |
| T8.6 From a root disk | not begun | | |
| T8.7 Through the launcher | not begun | waits for S-B | |
| T8.8 The records | not begun | | |
