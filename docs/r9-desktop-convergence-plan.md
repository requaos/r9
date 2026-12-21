# One desktop, two architectures: Phase 14 from `main`, and where the aarch64 host begins

* **Status:** plan, written 2026-12-19 on the x86_64 KVM host at `main` `c706c895`, at the owner's word: "Given that the foundation is already-in-place for it, I'd like to do T8 on my aarch64 agent host in parallel, so before we go any further please write a plan in docs that states our current phase 14 state and where the aarch64 host can begin to ensure both x86_64 and aarch64 hosts converge at the end with both architectures booting to a GL rio desktop with a full compliment of programs." Accepted by the owner on its report the same day ("yep, get it into main, commit the plan and it's records to main as well, then push main") and committed to `main` with its records. Nothing of T6, T7 or T8 is begun on either host.
* **Who executes where.** The aarch64 host — the Mac of the records, `darwin-aarch64` on Apple Silicon, where 14-01 was executed (`/Users/neilskinner/code/r9-phase14`) — takes **T8**. The x86_64 host — Linux under KVM, where the GL device has been measured — takes **the launcher half of wave LB-3, T6 and T7**. The split is §3; where the two meet is §6. If the aarch64 host is a Linux machine instead, everything below holds and only the display and accelerator lines change — say so in the log (§9).
* **Baseline:** `main` `e04d6503` — `c706c895`, the landing; `07586096`, another line's catalog work (§2.1); and `e04d6503`, the one-line fix §7's gap 8 names. Every fact below was read on `c706c895`, and again on `07586096` where that commit reaches. **The tracker:** `.planning/phases/14-guide-phase-7-graphics/14-02-PLAN.md` — its task table (T1…T8), its evidence log, and its decisions D-01…D-24; D-25…D-33 are in its "The fourth direction". **The base it stands on:** `docs/launch-base/README.md`.
* **Decisions:** D-25…D-33 are all taken (D-25 and D-26 on the plan's report; D-27…D-33 decided by the owner on 2026-12-19, recorded in §8 and `.planning/phases/14-guide-phase-7-graphics/14-02-PLAN.md` "The fourth direction").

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

**Not in the first convergence, said here so it is found now and not later**: the GPUI compositor; the full HVF series; LB-2 and LB-4. *(Update 2026-12-19, **D-29**: store-delivered fonts and wallpapers — `r9-fonts`, `r9-nerd-fonts`, `r9-wallpapers` published and realized by `pkg-publish` and `r9-rebuild` — ARE required before S-C.)*

## 3. The split and the contracts

### 3.1 Who owns what

Each file has one owner until §6 joins the two. A file both need is a contract (§3.2), not an edit.

| Area | aarch64 host — T8 | x86_64 host — LB-3's launcher half, T6, T7 |
|---|---|---|
| The package set: the 21 names still missing (`07586096` took the other twenty) in `sys/src/lib/r9-nixcfg/src/pkgs.rs`, `nix/pkgs/r9pkgs.nix`, `sys/src/lib/r9-nixcfg/tests/pkgs.rs` | owns (T8.4.1) | consumes |
| The base tree of a desktop root: `xtask/manifests/arm64/desktop-base.toml`, `xtask/fixtures/desktop/**`, the desktop's `termrc` and the activation prologue under `xtask/fixtures/root/rc/` | owns (T8.4.2, T8.4.3) | mirrors into `xtask/manifests/amd64/desktop-base.toml` once it lands |
| The configuration: `gates/nix/desktop.nix` (one module for both), the per-arch node modules (`desktop-a64-node.nix`) and the host-side gate file `desktop-a64.nix` (venue, T8.7) | owns (T8.4.4, T8.7) | `gates/nix/desktop-x64-node.nix`: the module, `system.arch = "amd64"`, `boot.kernelProfile = "q35desktop"`, nothing else; `desktop-x64.nix` carries its venue |
| The image builder `nix/launch/image.nix` (`r9Image`) and its function in `flake.nix` | owns (T8.5 — LB-3's Task 1) | consumes |
| The venue, the launcher `r9-vm`, the driver prelude (`nix/launch/venue.nix`, `vm.nix`, `prelude.expect`), the `boot-r9-*` alias lines of `flake.nix`, the five configurations of `wave-3-image-venue-launcher.md` Task 4, the CI jobs | consumes (T8.7) | owns |
| `nix/gates/boot-r9-desktop.sh` (paqfs path) and the desktop evidence drivers (`desktop-root-evidence.sh` boots through the `r9-vm` plan since T8.7) | owns (T8.6, T8.7) | — ; the script retires into the venue at S-C |
| The evidence rules (T8.3) and the driver that declares a pass | owns; drafts the rules from its baseline | applies them to x86_64 |
| x86_64: `rio`'s first boot, `desktop-x64.nix`, the input evidence, GFX-05's program and gate | — | owns |
| Kernel bytes | none expected; any is shown to the owner first (§3.3) | none expected; the same |
| Records: the `14-02-SUMMARY.md` draft, `HowItWorks.md`, the codebase map, the stale lines (T8.8) | owns the draft | reviews; the ticks in REQUIREMENTS and ROADMAP are the owner's |

Branches, one per area, each from `main`: `feat/14-02-t8-desktop-content` (T8.4), `feat/launch-base-image` (T8.5), `feat/14-02-t8-desktop-root` (T8.6); on the x86_64 host `feat/launch-base-launcher`, `feat/14-02-t6-desktop-x64`, `feat/14-02-t7-gfx05`.

### 3.2 The contracts

A change to one is a new line here, on the host that needs it, before the other host builds on it.

1. **One package set, by catalog name.** A name joins in `pkgs.rs` and `r9pkgs.nix` together, proven by `tools/nixcfg-parity`. The names are the architecture's own paths (`/<objtype>/bin/<name>`), so the set is the same file on both sides.
2. **One configuration.** `gates/nix/desktop.nix` is a module; `desktop-a64-node.nix` and `desktop-x64-node.nix` import it and differ in `system.arch` and `boot.kernelProfile` alone. Anything else that differs between the two is a defect in the split. The gate files `desktop-a64.nix` and `desktop-x64.nix` carry the node plus the host-side venue only.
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

Until the launcher lands, `nix/gates/boot-r9-desktop.sh` carries two additions, marked as the bridge and removed at T8.7: a root disk attached as virtio-blk at PCI slot 3 (`addr=0x3`, as both switch gates attach it), and the Fossil root's boot string through the bootargs it already passes — `bootargs=fossil!#S/sdF0/data fossilbudget=128 init=/rc/bin/r9-bootstrap -t r9_config=/cfg/r9/configuration.nix` — with the three-file initrd (`boot-fossil` gives `target/images/aarch64/boot-fossil.paq`). The GL device and input/sound are the script's; the bridge and its pin were removed at T8.7, and `desktop.paq` stays until S-C.

Proof, twice: `r9-system: ready gen-0001` on a fresh image; the login; `rio`; the rules of T8.3 at both sizes; a hard reboot that finds the generation and installs nothing; `r9-rebuild switch` changing the desktop without restarting `rio` (the declarative desktop's live switch, now on the launch base); and the writes §7's gap 2 predicts, each recorded as it is met.

### T8.7 — Through the launcher (at S-B)

**Done (2026-12-20, `aarch64-darwin`):** `gates/nix/desktop-a64.nix` is the gate file (`node = ./desktop-a64-node.nix; venue = {...}`), its driver is `gates/aarch64/desktop-a64.tail`, and `nix run .#r9-vm -- gates/nix/desktop-a64.nix` boots the two-boot HVF 2D desktop gate. The T8.6 bridge and its pin are removed from `boot-r9-desktop.sh`; `desktop-root-evidence.sh` composes each boot from the same launcher plan (`r9-vm --print`). `desktop.paq` stays until S-C. Evidence is in §9.3.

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
| **S-B** | `r9Image` (T8.5) and `r9-vm` (the launcher half) | T8.7 done 2026-12-20: the desktop boots through the launcher on aarch64; the bridge is removed |
| **S-C** | Both `desktop-a64.nix` and `desktop-x64.nix` boot through `r9-vm` (aarch64 2× GREEN on `a762a18f`, x86_64 2× GREEN recorded on KVM `91da8d85`/`7d31e11e`, re-verification pending on x86_64 KVM post-D-33/S-C) | **Done 2026-12-21** (`feat/desktop-convergence-sc`: `0a0be1b6`, `7db90b53`, `a762a18f`): `boot-r9-desktop` aliases `r9-vm` for both architectures; `desktop.paq`, `desktop.toml`, `desktop-evidence.toml`, `nix/gates/boot-r9-desktop.sh`, `nix/gates/desktop-evidence.sh` retired; `gfx05-a64` switched to release `virtdesktop`; T8.8 docs updated (owner ticks in `.planning/REQUIREMENTS.md` and `ROADMAP.md` left for owner). See §9.5. |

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

## 8. Decisions — the owner's (RESOLVED 2026-12-19)

Recorded as D-25…D-33 in `.planning/phases/14-guide-phase-7-graphics/14-02-PLAN.md`, "The fourth direction". All nine decisions are taken.

| # | Decision | Owner decision (2026-12-19) |
|---|---|---|
| **D-25** | T8 on the aarch64 host, in parallel, from `main` after the landing | **Taken** — execute T8 on the aarch64 host in parallel |
| **D-26** | The split of §3: aarch64 owns desktop content + `r9Image`; x86_64 owns launcher half, T6 and T7 | **Taken** — split as written in §3 |
| **D-27** | Where T6 starts: with wave 3 (after S-A) or after wave 4 step 8 | **With wave 3** (right after S-A); wave 4 step 8 keeps arm64 symmetry alone |
| **D-28** | Does the amd64 mirror carry Phase 20's additions (`r9-starship`, modern `rc`)? | **Yes** — mirror the arm64 desktop manifest as it is, with `r9-starship` and modern `rc` |
| **D-29** | Are store-delivered fonts and wallpapers part of "the full complement"? | **Require before S-C** — implement full source-tree publication and realization (`r9-fonts`, `r9-nerd-fonts`, `r9-wallpapers`) in `pkg-publish` and `r9-rebuild` before convergence (S-C) |
| **D-30** | Where aarch64's GL display evidence is taken | **Mac if T8.2 works, else x86_64 TCG** (and Mac for 2D desktop evidence) |
| **D-31** | Is GFX-05 required on aarch64 at convergence? | **x86_64 at convergence; aarch64 per T8.2's answer** |
| **D-32** | A CI leg for the desktop | **Manual only, no CI leg** — keep desktop gates manual/local only; do not add desktop jobs to CI |
| **D-33** | The desktop's daemons (`plumber`, `cpusrv`, `crlsync`) under the supervisor | **Keep in `termrc` session first**, then move under the resident supervisor in T8.4's second step (`rio` remains session-owned and untouched by switches) |

## 9. T8's log — filled in on the aarch64 host

One line per task as it starts and as it ends: the commit each run was taken at, what was measured, and every place the tree differed from this plan. The evidence rules of T8.3 and the three answers of T8.2 go here in full.

| Task | State | Commits | Evidence and what it showed |
|---|---|---|---|
| T8.0 Start | **done** (2026-12-19) | `6dc4c675` | `Darwin 27.0.0 arm64` (`/Users/neilskinner/code/r9`, GNU `sed` 4.10). `cargo xtask test` PASS on aarch64 host (verifies `e04d6503`). Built `.#qemu-virgl`, `.#kernel-virt`, `.#kernel-virt-cpu`, `.#kernel-virt-desktop-release`. |
| T8.1 The arm64 pass | **done** (2026-12-19) | `6dc4c675` | All 9 runs PASS under `target/gates/t8/`: `boot-r9-smoke` HVF 297s, `boot-r9-net-smoke` HVF 289s, `boot-r9-cpu` HVF 253s, `boot-r9-tier1` HVF 311s, `boot-r9-tier1` TCG 381s; `gates/gpu/gpu-smoke.sh` aarch64 2D (`virtio-gpu-pci`) HVF ×2 (189s incl. build, 122s; actual boot <2s before `R9_GPU_TIMEOUT=120`) and TCG ×2 (123s, 122s). |
| T8.2 The GL device on the Mac | **done** (2026-12-19; **unblocked 2026-12-20**) | `6dc4c675` → `57a5cc93`+ | Initial `6dc4c675` run failed `RESOURCE_CREATE_BLOB` with `EINVAL`. **Fixed 2026-12-20** in `nix/qemu-virgl.nix` (in-process Venus init + Darwin `SOCK_STREAM` socketpair + `-Drender-server-worker=thread` + disabling `VIRGL_HAS_MAP_FIXED` on Darwin HVF): `gates/gpu/gpu-smoke.sh` (`virtio-gpu-gl-pci,blob=true,venus=true,hostmem=256M`, `cocoa,gl=es`) now **PASS ×2 on HVF** and **PASS on TCG** with `devgpu: blob map selftest ok` and `devgpu: readback selftest ok`. See §9.1. |
| T8.3 The baseline and the rules | **done** (2026-12-19) | `6dc4c675` | `desktop-evidence.sh` on HVF (`cocoa,gl=off`): default `1024x768` + `1920x1080` (965s, 0/40 & 0/56 retypes, 38+8 screenshots, 79/79 mouse traces with 0 anomalies, all live switch/rollback/wheel/fallback checks recorded); `acme` leg (396s, **19/19 PASS**, 0/11 retypes); `samplumb` leg (418s, **7/11 PASS**, 4 baseline findings recorded, 0/16 retypes). Shared evidence rules table (Contract 6) in §9.2. |
| T8.4 The content on the store | **done** (2026-12-19) | `e37adae6`, `af6b2697`, `c06d8878`, `24dd0d2c`; D-29 `942d83a5`..`f267a0c3` | Shared `desktop.nix`, arm64 `desktop-base.toml`/fixtures/termrc, catalog names (`e37adae6`), and D-29 source-tree publication/realization (`r9-fonts`, `r9-nerd-fonts`, `r9-wallpapers`); `tools/nixcfg-parity` desktop-content checks green. Guest realization verified on the T8.7 boots (§9.3). |
| D-33 step 2 (T8.4) | **done** (2026-12-21) | `217818fa`, `3e8a766b`, `84305a15`, `e4c54b07` | `plumber`, `cpusrv`, `crlsync` moved under the resident supervisor, `rio` session-owned; `nix run .#r9-vm -- gates/nix/desktop-a64.nix` **2× GREEN** at `e4c54b07` (296 s, 136 s); `units=7`, `started=6`, live `gen-0002` switch/rollback with `session_pending=1` and all PIDs kept. See §9.4. |
| T8.5 `r9Image` | **done** (2026-12-19) | `c80c2383`, `171ed279`, `4efb786c`, `f32e8481`; wired by `d2056491` | `nix/launch/image.nix` (`r9Image`): the desktop image packs the base tree, index, store blobs and D-29 source trees under `/cfg/r9`; bootstrap=true leaves gen-0001 for the guest; `pkg-publish` fails a missing blob at build, never the boot. |
| T8.6 From a root disk | **done** (2026-12-19/20; bridge retired T8.7) | `73b7484e`, `be0a990c`, `018b4c16`, `6084cc2a`..`a30cd222`; removal `223225cb` | Built the T8.6 root-disk bridge in `boot-r9-desktop.sh` and the 2,048-line `desktop-root-evidence.sh`; the bridge and its pin were removed at T8.7 (`223225cb`; paqfs `desktop.paq` stays until S-C). The driver now boots through the launcher plan; its T8.7 runs are in §9.3. |
| T8.7 Through the launcher | **done** (2026-12-20/21) | `223225cb`, `86db7146`, `ad0309e9` | Gate file/venue (`desktop-a64.nix` + `desktop-a64-node.nix`), `gates/aarch64/desktop-a64.tail`, bridge removal and evidence-driver rewire; 2× GREEN gate and Contract 6 evidence in §9.3. |
| T8.8 The records & S-C | **done** (2026-12-21, `aarch64-darwin`; x86_64 KVM rerun + owner ticks noted) | `0a0be1b6`, `7db90b53`, `a762a18f` | Switched `gfx05-a64` to release `virtdesktop` (1-line `port/src/devgpu.rs` stack-buffer fix for owner review, **2× GREEN** on HVF/Venus); aliased `boot-r9-desktop` to `r9-vm` for both arches and retired `boot-r9-desktop.sh`, `desktop-evidence.sh`, `desktop.toml`, `desktop-evidence.toml`, and legacy paqfs fixtures; `boot-r9-desktop` (`desktop-a64.nix`) **2× GREEN** on clean `a762a18f`; updated `HowItWorks.md`, `README.md`, `docs/r9-desktop-customization.md`, `docs/r9-declarative-desktop-plan.md`. See §9.5. |

### 9.1 T8.2 — The GL device on the Mac (2026-12-19, `6dc4c675`)

Commands run with `PATH="/nix/store/xql2z1hkn19cc727wmi9vfjybk2fydh0-qemu-virgl-11.1.2/bin:$PATH"`:

- `R9_ARCHS=aarch64 R9_ACCEL=hvf R9_GPU_DEVICE=virtio-gpu-gl-pci R9_GPU_DISPLAY="cocoa,gl=es" R9_GPU_TIMEOUT=25 R9_GATE_OUT=target/gates/t8/gpu-gl-hvf-1 bash gates/gpu/gpu-smoke.sh`
- `R9_ARCHS=aarch64 R9_ACCEL=tcg R9_GPU_DEVICE=virtio-gpu-gl-pci R9_GPU_DISPLAY="cocoa,gl=es" R9_GPU_TIMEOUT=25 R9_GATE_OUT=target/gates/t8/gpu-gl-tcg-1 bash gates/gpu/gpu-smoke.sh`
- Direct `cocoa,gl=on` probe and `-d trace:virtio_gpu_cmd_res_create_blob,trace:virtio_gpu_cmd_res_map_blob,guest_errors` trace probe (`target/gates/t8/probe-{gl-es,gl-on,trace}.*`).

Three answers:

1. **Does the device run, and does the kernel take the Venus branch?**
   - Both `-display cocoa,gl=es` and `-display cocoa,gl=on` start cleanly under both HVF and TCG (`cocoa,gl=on` prints `VREND: macOS Desktop GL 3.2+ - forcing Core Profile`).
   - The kernel discovers `bar4` (`host memory aperture 0x10000000 bytes at pa 0x8010000000`), negotiates `0x100000019` (`venus on`), publishes `#G venus, #i scanout`, reports `mode venus display 1280x800`, and passes `draw 64x64 flush ok` + `gpu: boot check PASS`.
   - **Blob selftests FAIL on macOS `qemu-virgl` (both HVF and TCG):** QEMU trace shows `virtio_gpu_cmd_res_create_blob res 0x2, size 65536` → `virgl_cmd_resource_create_blob: virgl blob create error: Invalid argument` → `virtio_gpu_virgl_process_cmd: ctrl 0x10c, error 0x1200`, producing `devgpu: blob map selftest FAIL: devgpu: device reported an unspecified error` and `devgpu: readback selftest FAIL: devgpu: device reported an unspecified error`.
2. **Can the display be captured?**
   - QMP `screendump` is unavailable on GL devices (`no surface`).
   - In the non-interactive agent shell session on macOS, `CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID)` returned no on-screen QEMU window for `screencapture -l`, so automated unattended GL capture on Darwin is not available without an interactive WindowServer / Screen Recording grant.
3. **What does a boot cost under HVF with the GL device?**
   - ~2 s from QEMU start to `gpu: boot check PASS` under HVF with `qemu-virgl` + `cocoa,gl=es` (cold `virtgpu` build + 25 s timeout = 102 s total; prebuilt 12 s trace probe reached `tick 16` before `SIGTERM`).

**Impact on D-30 & D-31:** Under the taken decisions D-30 and D-31, **aarch64 GL/Venus and GFX-05 display evidence is taken on the x86_64 host under TCG** (where Linux `virglrenderer` supports `RESOURCE_CREATE_BLOB` / `RESOURCE_MAP_BLOB` and Xvfb GTK window grabs), while the Mac takes **aarch64 2D desktop evidence under HVF** (`cocoa,gl=off` + QMP `screendump`).

**Update (2026-12-20, on `57a5cc93`) — macOS Venus & blob selftests UNBLOCKED (2× GREEN HVF + GREEN TCG):**

Root cause of the `6dc4c675` `EINVAL` failure was four packaging/patch defects in `nix/qemu-virgl.nix` (zero kernel bugs):
1. QEMU's `qemu-venus-virtio-gpu-virgl.patch` omits `VIRGL_RENDERER_RENDER_SERVER` under `CONFIG_METAL` (passing only `VIRGL_RENDERER_VENUS`), but `src/virglrenderer.c:931` only called `proxy_renderer_init()` when `VIRGL_RENDERER_RENDER_SERVER` was set — leaving `state.proxy_initialized == false`, so `CTX_CREATE` silently returned `EINVAL` and `RESOURCE_CREATE_BLOB` hit `virgl_context_lookup(1) == NULL`.
2. `nix/qemu-virgl.nix` omitted `-Drender-server-worker=thread`, leaving `ENABLE_RENDER_SERVER_WORKER_THREAD` disabled so `proxy_server_create(in_process=true)` was not compiled in.
3. `virglrenderer-macos-unified.patch` left `SOCK_SEQPACKET` in both `#ifdef __APPLE__` branches of `render_socket_pair` / `proxy_socket_pair` (macOS rejects `AF_UNIX` `SOCK_SEQPACKET` with `EPROTONOSUPPORT`), despite implementing full `SOCK_STREAM` framing.
4. Once Venus initialized, TCG passed immediately while HVF hit `blob map selftest FAIL: an unmapped blob's bytes stayed in its range`: QEMU 11.1.2 enabled `VIRGL_HAS_MAP_FIXED` on Darwin, replacing host pages via `mmap(MAP_FIXED)` without an MMU notifier for Apple's `Hypervisor.framework` (`hv_vm_map`), leaving stale HVF Stage-2 mappings.

Fixed in `nix/qemu-virgl.nix` (`nix/virglrenderer-macos-venus-inprocess.patch`, `nix/qemu-virgl-darwin-no-map-fixed.patch`, `-Drender-server-worker=thread`). Re-verified with `PATH="/nix/store/x4jdd5ym2s0pnzp2hq7qxs0l8hm7483b-qemu-virgl-11.1.2/bin:$PATH"`:
- HVF ×2 (`target/gates/t8/gpu-gl-hvf-green-{1,2}/gpu-aarch64.log`): **PASS**, both carrying `devgpu: blob map selftest ok (65536-byte blobs in a 268435456-byte aperture, map_info 0x1, 0x0 -> 0x20000 on remap; pattern kept, freed range clear)` and `devgpu: readback selftest ok (...)`.
- TCG (`target/gates/t8/gpu-gl-tcg-green-1/gpu-aarch64.log`): **PASS**, identical markers.
- Unattended Cocoa GL display capture remains constrained by macOS WindowServer/Screen Recording in non-interactive shells, while live Venus + MoltenVK execution is now unblocked on Mac HVF.

**Live `gfx05` on Apple Silicon Metal / HVF (2026-12-20, 2× GREEN):**

Testing `/arm64/bin/gfx05` live on HVF (`virtdesktop` kernel, `virtio-gpu-gl-pci,blob=true,venus=true,hostmem=256M`, `-display cocoa,gl=es`, Apple M5 Max / MoltenVK 1.4.2) surfaced and resolved three more bugs:
1. `virglrenderer.c:804`: on macOS (`!has_eventfd()`), `virgl_renderer_init` cleared `VIRGL_RENDERER_THREAD_SYNC` without clearing `VIRGL_RENDERER_ASYNC_FENCE_CB`, so neither the sync thread nor `virgl_renderer_poll()` retired Venus context fences; also fixed missing parentheses in `render_socket.c` / `proxy_socket.c` for partial `SOCK_STREAM` reads (`nix/virglrenderer-macos-venus-inprocess.patch`).
2. `vn_protocol_renderer_info.h`: `virglrenderer-venus-metal-func-ptrs.patch` added `EXT_external_memory_metal` to `struct vn_info_extension_table` without adding `{ "VK_EXT_external_memory_metal", 603, 1 }` to `_vn_info_extensions[]` (and bumping `185` → `186`), leaving `GetMemoryMetalHandleEXT == NULL` on `export_memory` and shifting subsequent extension flags by 1 byte (`nix/virglrenderer-macos-venus-inprocess.patch`).
3. `sys/src/lib/r9-venus/src/protocol.rs`: fixed 9 Vulkan constants against `vulkan_core.h`, including `PIPELINE_BIND_POINT_GRAPHICS` (`1` → `0`, which had bound graphics pipelines to `VK_PIPELINE_BIND_POINT_COMPUTE` and crashed MoltenVK's `MVKCmdDraw::encode` on a NULL graphics pipeline), plus `BUFFER_USAGE_TRANSFER_DST`, `IMAGE_USAGE_COLOR_ATTACHMENT`, `ACCESS_*`, and `PIPELINE_STAGE_*`.

Re-verified 2× GREEN on HVF (`target/gates/t8/gfx05-hvf/gfx05-green{,-2}.log`, `/nix/store/a4i1ih37jnh552a65mjb6pdxaqyqxfw5-qemu-virgl-11.1.2`):
- `r9-venus` 19 tests + clippy clean; `gfx05` clippy clean.
- Both boots pass `blob map selftest ok`, `readback selftest ok`, `gpu: boot check PASS`, `/arm64/bin/gfx05 --base '#G' --no-draw` (`GFX05-OK triangle 128x128 read back and checked, not drawn`; corner `40 00 00 ff`, centre `7f 79 75 ff`, 65536 bytes read back via `VK_EXT_external_memory_metal` / `MTLHeap`), and `/arm64/bin/gfx05 --base '#G'` (`GFX05-OK triangle 128x128 drawn at 16,16 in the scanout`) in ~52 ms across all 5 Vulkan batches once warm.

### 9.2 T8.3 — Shared Desktop Evidence Rules (Contract 6, baselined at `6dc4c675`)

Every desktop boot on the launch base (`desktop-a64.nix` and `desktop-x64.nix`) is held to these rules. Baseline captures live under `target/gates/desktop-evidence/20261219T212644Z-6dc4c6751f81/` (`default`: `1024x768` + `1920x1080`), `target/gates/desktop-evidence/t8-3-acme-6dc4c675/` (`acme`), and `target/gates/desktop-evidence/t8-3-samplumb-6dc4c675/` (`samplumb`).

| Rule ID | Check (marker / QMP input / capture) | Source | Baseline on `6dc4c675` (paqfs, arm64 HVF) |
|---|---|---|---|
| **E-BOOT-1** | Serial carries `gpu: boot check PASS`, `audio: boot check PASS`, `virtio-input: keyboard`, `virtio-input: tablet`, `virtio-gpu: 2D scanout <W>x<H> bound`, and zero panic/fault lines | `boot-r9-desktop` + `serial.log` | PASS at `1024x768` and `1920x1080` |
| **E-BOOT-2** | On the launch base (Fossil root): `r9-system: ready gen-0001` on fresh boot; hard reboot finds `gen-0001` without re-installing | `r9-bootstrap` + `boot-activate` | (Launch-base rule; applied at T8.6/T6) |
| **E-LOGIN-1** | `fbcons` login prompt appears (`01-login-prompt`), accepts `glenda` + passphrase via keyboard (`login_fields_typed=2`), sets `#c/hostowner=glenda`, and launches `rio` | `termrc` + `fbcons` | PASS at `1024x768` and `1920x1080` |
| **E-RES-1** | Boots and renders at both `1024x768` and `1920x1080` with `extended_input=present` (`/dev/draw/mousex`) and named `#i/*/damage` present | `desktop-evidence.sh` (`default`) | PASS (`1024x768` & `1920x1080`, 0 retypes) |
| **E-LIVE-1** | `r9-rebuild build` stages next gen without moving `current`, changes 0 pixels outside shell text, and leaves all desktop PIDs unchanged | `desktop-evidence.sh` (`default`) | PASS (`0` px diff, `pids same` at both sizes) |
| **E-LIVE-2** | `r9-rebuild switch` (and `switch --apply`) moves `current`, `rio` live-reloads theme/appearance (`px_classic` → `px_example`, >0 px changed outside shell text), and `rio` PID is never killed/restarted (`session_pending=1`, `processes_delta=none`) | `desktop-evidence.sh` (`default`) | PASS (`484032` / `1263340` px diff, `pids same`) |
| **E-LIVE-3** | `r9-rebuild rollback` restores `gen-0001` pixel-exact (`0` px diff vs classic) with `rio` PID unchanged | `desktop-evidence.sh` (`default`) | PASS (`0` px diff, `pids same` at both sizes) |
| **E-INPUT-1** | All 16 chord, button, wheel, and unfocused-hover mouse traces match reference records with `anomalies=0` (`records=79`) | `desktop-evidence.sh` (`mousetrace`) | PASS (`records=79 anomalies=0`) |
| **E-INPUT-2** | `input.scroll.wheel.enable` live toggle: `true` scrolls shell (`>0` px changed up, `0` back), `false` ignores wheel (`0` px up/back), rollback restores scrolling | `desktop-evidence.sh` (`default`) | PASS (on: `2420` px; off: `0` px; rollback: `2260` px) |
| **E-INPUT-3** | Window move and resize over QMP tablet update `rio` window rect (`85 77 767 537` → `265 107 827 477`) and keep named clients intact | `desktop-evidence.sh` (`default`) | PASS (`25-move-step-1`..`30-named-client-later`) |
| **E-FALLBACK-1** | Corrupt `desktop.cfg` retains prior appearance with diagnostics; missing wallpaper falls back to solid color; menu reload picks up newly staged asset; Plan 9 `.font`/TGA tile renders; missing font falls back to builtin | `desktop-evidence.sh` (`default`) | PASS (`31-corrupt-current`..`37-final-rollback-classic`) |
| **E-ACME-1** | `acme` autolaunch + full H22 leg: draws tag/body colours, keyboard typing, B1 select, B2 exec word & selection, `/mnt/acme/index`, `/mnt/wsys`, `/dev/cons` → `+Errors`, wheel scroll, resize relayout & rect, clean Exit (0 processes, undrawn), clean stdio, relaunch + second Exit, 0 `9P2000` serial lines | `desktop-evidence.sh` (`acme`) | PASS (**19/19 `acme_check_*` PASS**, 0/11 retypes) |
| **E-PLUMB-1** | `plumber` posts `/srv/plumb.<user>.<pid>`, sets `$plumbsrv`, mounts `/mnt/plumb` (10 entries), and executes `Local` rule | `desktop-evidence.sh` (`samplumb`) | PASS (`srv`, `mnt`, `local` PASS; *baseline note:* `rules` readback & `edit` reader currently FAIL on `main` — track, do not regress) |
| **E-SAM-1** | `sam` + `samterm` draw file layer, open/dismiss B3 menu, accept keyboard typing, and receive `plumb -d edit` into `samterm` | `desktop-evidence.sh` (`samplumb`) | PASS (`draws`, `b3_menu`, `typing`, `running`, `plumb` PASS; *baseline note:* `write` to `/tmp/r9ev/sam.txt` & 2 lingering `samterm` procs after `q` currently FAIL on `main` — track, do not regress) |
| **E-PROGS-1** | Every program of the desktop manifest set (`desktop.toml`: 99 program files across 35 crates, including Phase 20's `rc` & `r9-starship`, `guitools`, `games`, `bar`, `paint`, `vwhois`, `webfs`, `r9-git`) is present by name under `/bin`, and one of each kind starts from `rio` | §2.1 + `desktop.toml` | Baseline set: 99 files / 35 crates on `desktop.paq` (21 names remaining for T8.4(1)) |

### 9.3 T8.7 — Through the launcher, 2× GREEN (2026-12-20, `aarch64-darwin`)

**What landed.** `gates/nix/desktop-a64.nix` is now the host-side gate file:
`node = ./desktop-a64-node.nix;` (the shared `desktop.nix` module plus
`system.arch = "arm64"` and `boot.kernelProfile = "virtdesktop"`, unchanged)
and a `venue` declaring the desktop-a64 series, HVF, 4 CPUs, 1024 MiB, the 2D
`virtio-gpu-pci` at 1024x768, virtio keyboard/tablet and sound, headless
`display = "none"` with `gpu_res=1024x768 desktop_autologin=1`, two boots over
a persistent root, `imageBootstrap = true`, `stageTimeout = 600` and
`driver = ../aarch64/desktop-a64.tail`. The tail checks the desktop convergence
markers on both boots, the fresh-`gen-0001` install on boot 1, its absence on
the hard reboot, and the guest-side D-29 trees. The T8.6 bridge and its pin
are removed from `nix/gates/boot-r9-desktop.sh` and the tree; `desktop.paq`
and the paqfs path stay until S-C. The launcher pin is
`nix/gates/tests/test_desktop_a64_launcher.sh` (RED before the gate file,
GREEN). `tools/nixcfg-parity/tests/desktop_content.rs` evaluates
`desktop-a64-node.nix` and asserts the wrapper/venue shape and the bridge's
retirement; the desktop-content tests are 2× GREEN.

**The gate — 2× GREEN.** Both runs were the declarative command
`nix run .#r9-vm -- gates/nix/desktop-a64.nix` from the worktree at commit
`223225cb` (the tail fix was amended into that commit before these runs):

- Run 1: 2026-12-20T14:20:05Z → 14:22:07Z, wall 122 s; boot 1 ready at 44.1 s
  (wall 53 s), boot 2 ready at 1.6 s (wall 11 s). Log
  `target/gates/desktop-a64-green1.log`; captures
  `target/gates/desktop-a64/run1-green/desktop-a64-boot{1,2}.log`.
- Run 2: 2026-12-20T14:22:09Z → 14:23:54Z, wall 105 s; boot 1 ready at 44.3 s
  (wall 53 s), boot 2 ready at 2.1 s (wall 10 s). Log
  `target/gates/desktop-a64-green2.log`; captures
  `target/gates/desktop-a64/run2-green/desktop-a64-boot{1,2}.log`.

Both runs print `R9-VM: desktop-a64 boot 1 of 2 PASS`, `... boot 2 of 2 PASS`
and `DESKTOP-A64-PASS`. Each boot's capture carries `gpu: boot check PASS`,
`audio: boot check PASS`, `virtio-input: keyboard (Keyboard)` / `tablet
(Pointer)`, `virtio-gpu: 2D scanout 1024x768 bound (resource 1)`, and
`r9-system: ready gen-0001`; zero panic/fault/FAIL lines. Boot 1 prints
`Installed gen-0001 sysname=desktop digest=6fe55fc9... units=4`; boot 2 on the
persistent root prints no install line.

**D-29 guest verification (on both gate boots and both evidence runs).**
`cat /cfg/r9/current` is `gen-0001`; under
`/cfg/r9/generations/gen-0001/`: `lib/font` = `bit ttf`, `lib/font/bit` =
`fixed jis lucm misc shinonome`, `lib/font/ttf` = `tiny-fallback.ttf
tiny-primary.ttf`, `lib/wallpaper` = `test-alpha.png test-check.tga
test-shore.png`; the bound `/lib/font`, `/lib/font/bit`, `/lib/font/ttf` and
`/lib/wallpaper` expose the same trees. `svc/namespace.extra` carries
`bind /cfg/r9/generations/gen-0001/lib/font /lib/font` and
`bind /cfg/r9/generations/gen-0001/lib/wallpaper /lib/wallpaper` (the
`r9-nerd-fonts` root `/lib/font/ttf` is nested under the `/lib/font` bind by
`source_tree_guest_roots`). The evidence meta records
`D29_SOURCE_TREES=PASS ... lib_ok=True gen_ok=True namespace_ok=True`,
`D29_GENERATION_TREES=PASS current=gen-0001 ...` and
`D29_NAMESPACE_EXTRA=PASS: ...` on every boot.

**Contract 6 evidence on the launcher path.** `desktop-root-evidence.sh` now
composes each boot from `nix run .#r9-vm -- --print --run-dir ...` (the same
`desktop-a64.nix` gate file; per-boot `venue.display`, `venue.gpuXres/Yres`
and `venue.kernelParams` overrides; image/DTB/qemu.argv from the plan) and
keeps its QMP/serial wrapper, persistence and fresh-copy semantics. It also
takes `R9_EVIDENCE_KERNEL_PKG` / `R9_EVIDENCE_INITRD` (venue overrides for
prebuilt supply), `R9_EVIDENCE_IMAGE_SIZE_MIB` (default 8192; the live-switch
generations need the T8.6 8 GiB root), and the QMP pacing overrides
(`R9_EVIDENCE_QMP_SCALE`, `R9_EVIDENCE_TRACE_SCALE`,
`R9_EVIDENCE_ACME_CELL`, `R9_EVIDENCE_ACME_LONG_WAIT`,
`R9_EVIDENCE_B3_HOLD`, `R9_EVIDENCE_MENU_WAIT`,
`R9_EVIDENCE_SAM_PLUMB_DELAY`, `R9_EVIDENCE_SAM_PLUMB_WAIT`), and its
`wait_serial` avoids a pipefail SIGPIPE race. The QMP/Unix socket lives in the
short `/tmp/r9root.*` directory (104-byte cap). The acme runs were taken at
`cf80aa44`, samplumb at `800386fd` / `86db7146`, and default at `86db7146`
(`dirty=yes` in all: only this §9 document was being written; `ad0309e9` is a
test-literal cleanup after them), with the T8.6 baseline 8 GiB root image
`h4hz0z1x.../root.img` and the prebuilt `wlcrjvk...` desktop kernel /
`as4akdjx...` boot-fossil initrd (byte-identical to the flake build of this
tree; see meta `root_image_sha256=6ba45b13657d...`,
`initrd_sha256=9356b633...`). The host was under heavy memory/disk load for
the whole session (fseventsd 30+ GiB); the QMP pacing overrides above and
longer command timeouts (900 s) keep the same checks green without changing
any assertion.

- Command (each case): `nix develop --command env R9_EVIDENCE_OUT=... R9_EVIDENCE_CASE=<default|acme|samplumb> R9_EVIDENCE_RESOLUTIONS=... R9_EVIDENCE_CMD_TIMEOUT=900 R9_EVIDENCE_TIMEOUT=7200 R9_EVIDENCE_FOLLOW_WAIT=15 R9_EVIDENCE_ACME_CELL=6x13 R9_EVIDENCE_ACME_LONG_WAIT=30 R9_EVIDENCE_B3_HOLD=2000 R9_EVIDENCE_MENU_WAIT=60 R9_EVIDENCE_SAM_PLUMB_DELAY=6 R9_EVIDENCE_SAM_PLUMB_WAIT=180 R9_ROOT_IMAGE=/nix/store/h4hz0z1hxgncdcdknl95h6cnbm021rc2-r9-image-arm64-desktop-base-0/root.img R9_EVIDENCE_KERNEL_PKG=/nix/store/wlcrjvk8z2ix3al7s8612dizddv2y9b2-r9-kernel-virt-desktop-release-wip R9_EVIDENCE_INITRD=/nix/store/as4akdjxwpxg7l0kpwlcds9z10lp4gnj-r9-initrd-fossil-a64-wip/boot-fossil.paq bash nix/gates/desktop-root-evidence.sh` (QMP scale: acme 3, samplumb 12, default 1; trace scale 6).
- `acme` (1024×768, two runs, 20/20 checks): run 1 2026-12-20T19:21:22Z →
  19:29:25Z wall 483 s (`target/gates/t8-7/root-evidence/run1-acme/1024x768/meta.txt`,
  log `target/gates/t8-7/evidence-acme-run1.log`); run 2 19:29:25Z → 19:38:47Z
  wall 562 s (`run2-acme/1024x768/meta.txt`,
  `evidence-acme-run2.log`). Both `E_ACME_1=PASS: acme_checks=20 PASS, 0 FAIL`.
- `samplumb` (1024×768, two runs, core rows PASS with the baseline notes):
  run 1 21:43:12Z → 22:00:12Z wall 1020 s
  (`run1-samplumb/1024x768/meta.txt`, `evidence-samplumb-run1.log`); run 2
  2026-12-20T23:09:41Z → 23:32:47Z wall 1386 s
  (`run2-samplumb/1024x768/meta.txt`, `evidence-samplumb-run2.log`). Both
  `E_PLUMB_1=PASS: core=3/3 baseline_note=... rules/edit FAIL` and
  `E_SAM_1=PASS: core=5/5 baseline_note=... write/exit FAIL` (the recorded
  baseline notes; not regressions).
- `default` (1024×768 + 1920×1080, two runs):
  - run 1: 2026-12-20T23:32:47Z → 2026-12-21T01:05:57Z, wall 5590 s
    (1024×768 boot finished 00:22:14Z, 1920×1080 boot finished 01:05:56Z);
    `target/gates/t8-7/root-evidence/run1-default/{1024x768,1920x1080}/meta.txt`,
    log `target/gates/t8-7/evidence-default-run1.log`.
  - run 2: 2026-12-21T01:05:57Z → 02:22:20Z, wall 4583 s (1024×768 boot
    finished 01:51:56Z, 1920×1080 boot finished 02:22:19Z);
    `target/gates/t8-7/root-evidence/run2-default/{1024x768,1920x1080}/meta.txt`,
    log `target/gates/t8-7/evidence-default-run2.log`.
  - Rows on every boot: `E_BOOT_1` PASS (gpu/audio/keyboard/tablet/2D scanout
    at 1024x768 and 1920x1080, fatal=0), `E_BOOT_2_fresh` PASS on 1024×768
    (`Installed gen-0001` once) and `E_BOOT_2_hard_reboot` PASS on 1920×1080
    (prior QEMU SIGKILL, no install line), `E_LOGIN_1` PASS
    (`fields_typed=2 hostowner=glenda rio_pids=13`), `E_RES_1` PASS (both
    sizes, `extended_input=present named_damage=3`), `E_LIVE_1/2/3` PASS
    (gen-0002/0003/0004, `px_diff=0` build, `484032`/`1263340` switch, `0`
    rollback, PIDs same), `E_INPUT_1` PASS
    (`records=79 anomalies=0 traces_same=16/16`), `E_INPUT_2` PASS
    (`on=2404/3284px off=0px rollback=2260/3060px`), `E_INPUT_3` PASS,
    `E_FALLBACK_1` PASS (`corrupt_diag=1..2`, all fallbacks), `E_PROGS_1`
    PASS (`manifest=99 crates=35 all_present=99/99 bin_names=107 init=True`)
    and the three `D29_*` checks PASS with `current=gen-0001`.
  - `E_PLUMB_1` and `E_SAM_1` keep the baseline notes above: core 3/3 and 5/5
    PASS, with `plumb_check_rules`, `plumb_check_edit_reader`,
    `sam_check_write` and `sam_check_exit_process` recorded FAIL as on main.
- Summary: Contract 6 rows `E-BOOT-1`, `E-BOOT-2`, `E-LOGIN-1`, `E-RES-1`,
  `E-LIVE-1..3`, `E-INPUT-1..3`, `E-FALLBACK-1`, `E-ACME-1`, `E-PLUMB-1`,
  `E-SAM-1`, `E-PROGS-1` are PASS 2× on the launcher path (acme 20/20 twice,
  samplumb core PASS twice, default both resolutions twice).

**Deviations and findings.** (1) The gate file is a wrapper plus
`desktop-a64-node.nix` so the node keeps contract 2's two assignments; the
parity test and §3 text were updated. (2) The gate venue keeps the 1024 MiB
image (2 boots, 122 s / 105 s), while `desktop-root-evidence.sh` requests
`venue.imageSizeMiB=8192` for the live-switch evidence (`R9_ROOT_IMAGE`
supplied the existing T8.6 8 GiB image for the runs above); `E_INPUT_1`
regressed to 78 records without trace pacing and `E_LIVE_2` saw transient
`r9-rebuild`/`starship` PIDs under load, both fixed by pacing/`FOLLOW_WAIT=15`
without weakening a check. (3) `svc/namespace.extra` carries the two bind lines
that cover all three D-29 trees: `r9-nerd-fonts`'s `/lib/font/ttf` is nested
under `r9-fonts`'s `/lib/font` bind (the existing `source_tree_guest_roots`
behaviour). (4) The evidence driver needed host-side hardening for the
launcher path: short QMP socket, optional venue kernel/initrd/image overrides,
`wait_serial` without the pipefail SIGPIPE race, and the pacing envs.

### 9.4 D-33 step 2 — plumber, cpusrv and crlsync under the supervisor (2026-12-21, `aarch64-darwin`, `e4c54b07`)

**What changed.** `gates/nix/desktop.nix` enables `services.desktop.plumber`
and `services.crlsync`, sets `services.crlsync.keyFile = "/adm/mesh/login.keys"`
and `services.crlsync.sources = [ "r9=/adm/mesh" ]`, sets
`networking.domain = "r9"` (the emitted cpusrv unit's `dom=r9`, matching termrc
and the desktop fixtures), and moves the service namespace setup into
`system.activationScripts.desktop-services`: `#l`/`#I` into `/net`, `#G`/`#A`
and `#i/mouse` into `/dev`, `ipconfig loopback /dev/null`, DHCP
`ipconfig -D ether /net/ether0` (soft fallback), `factotum -s factotum -m
/mnt`, `ramfs -m /n/dom`, `ramfs` for `/tmp`, and `bind -c /tmp /n/tmp`;
`environment.variables` sets `user=glenda home=/usr/glenda` for the plumber
unit. `xtask/fixtures/desktop/termrc` now only polls `/srv/plumb.*`, mounts
`$plumbsrv` on `/mnt/plumb` and exports `$plumbsrv`; the daemons and DHCP
moved earlier, to activation (before the session). `r9-rebuild`'s generation
emits 7 units sorted `audiomux,cpusrv,crlsync,plumber,rio,starship,webfs`
with `rio` session-owned (`started=6`): `cpusrv` is emitted when the desktop
package set carries it, `crlsync` gets `-k /adm/mesh/login.keys`, and
`plumber -f -p <gen>/svc/plumbing` posts `/srv/plumb.<user>.<pid>` and serves
in the foreground. `plumber -f` is the supervisor form of the existing
`startfsys`; a rules-file change still changes the unit hash and restarts it,
leaving the session's mount stale until the next login. `rio` accepts
`R9_RIO_NO_INPUT=1` to skip physical keyboard/mousex so the gate can launch a
session-owned rio without taking serial input; `desktop-a64-gen2-node.nix`
changes only `services.desktop.theme.preset = "dark"`, so the switch keeps all
6 supervised units and marks rio `session_pending`. `services.crlsync.keyFile`
was added end to end: Nix module and `nix/modules/r9-node-options.nix`, Rust
schema/canonical JSON and emitter, options audit/tests/fixture, and
`docs/r9-nix-options-reference.md` (394 leaves). `HostProcessLauncher`
pre-creates a unit's log file before opening it, because fossilsrv buffers
writes to a freshly created file until its clunk (without this, a long-lived
unit's log read 0 bytes on r9).

**Gate evidence (2× GREEN).** Both runs:
`nix run .#r9-vm -- gates/nix/desktop-a64.nix` in the worktree, no changes
between runs.

- Run 1: start `2026-12-21T04:37:40Z`, end `04:42:36Z`, wall 296 s, exit 0;
  boot 1 `r9-system: ready` 43.3 s (59 s wall), boot 2 ready 3.7 s (68 s
  wall), both PASS, `DESKTOP-A64-PASS`.
  `target/gates/desktop-a64-green1.log`, meta `.green1.meta`, captures
  `target/gates/desktop-a64/run1-green/desktop-a64-boot{1,2}.log`.
- Run 2: start `2026-12-21T04:42:36Z`, end `04:44:52Z`, wall 136 s, exit 0;
  boot 1 ready 43.0 s (59 s wall), boot 2 ready 3.5 s (68 s wall), both PASS,
  `DESKTOP-A64-PASS`. `target/gates/desktop-a64-green2.log`, meta
  `.green2.meta`, captures `run2-green/desktop-a64-boot{1,2}.log`.
- Fresh/hard-reboot: boot 1 of both runs has
  `Installed gen-0001 sysname=desktop digest=1913d8af71b39d294f9aa546e1c807285733795dd68a9a4407ed90176d77303c units=7`;
  boot 2 installs nothing, and the D-29 checks (fonts, wallpapers,
  `namespace.extra` binds) stay green on every boot (`every required string is
  in the capture (0)`).
- Supervisor/units on both boots:
  `r9-hook system.activationScripts/desktop-services ok`,
  `r9-sup: OK gen=gen-0001 kept=0 stopped=0 reloaded=0 started=6`,
  `STATUS gen=gen-0001 desired=gen-0001 previous=- state=stable
  session=pending(gen-0001)
  units=audiomux,cpusrv,crlsync,plumber,rio,starship,webfs`, and
  `A2-SUP-CTL=present`. Plumber posted `/srv/plumb.glenda.{48,43}` in run 1
  (boot 1 / boot 2) and `/srv/plumb.glenda.{47,44}` in run 2; `$plumbsrv`
  matched, `/mnt/plumb/{rules,send,edit}` were present and `rules` contained
  `Local` (`A2-PLUMBER-MOUNT=ok`). crlsync installed `/n/dom/r9/revoked.roar`
  (`A2-CRLSYNC-CRL=ok`), and `/sys/log/cpusrv.log` held `listening on
  0.0.0.0:17010` (`A2-CPUSRV-LISTEN=ok`). Run 1 boot 2 PIDs:
  `plumber=43 cpusrv=39 crlsync=41`; run 2 boot 2: `plumber=44 cpusrv=39
  crlsync=41`.
- Live switch/rollback on boot 2 of both runs, with a real session-owned rio
  (`A2-RIO-PID=144` both runs):
  `OK gen=gen-0002 kept=6 stopped=0 reloaded=0 started=0`,
  `desktop: session reload pending (gen-0002)`,
  `APPLIED kept=6 stopped=0 reloaded=0 started=0 session_pending=1`,
  `STATUS gen=gen-0002 desired=gen-0002 previous=gen-0001 state=stable
  session=pending(gen-0002) units=audiomux,cpusrv,crlsync,plumber,rio,starship,webfs`,
  `/cfg/r9/current` `gen-0002`, then
  `Rolled back to gen-0001 kept=6 stopped=0 reloaded=0 started=0`,
  `desktop: session reload pending (gen-0001)`,
  `APPLIED kept=6 stopped=0 reloaded=0 started=0 session_pending=1`,
  `STATUS gen=gen-0001 desired=gen-0001 previous=gen-0002 state=stable
  session=pending(gen-0001) units=audiomux,cpusrv,crlsync,plumber,rio,starship,webfs`,
  `/cfg/r9/current` `gen-0001`. `A2-PIDS-SWITCH-SAME` and
  `A2-PIDS-ROLLBACK-SAME` were identical to the boot PIDs with `rio=144`
  (`A2-BOOT2-OK`), proving no supervised daemon or rio was restarted.
- Host checks at `e4c54b07`: `tools/nixcfg-parity` `desktop_content` (5) and
  `options` (5), `r9-nixcfg` (all), `r9-rebuild` (all, incl. 28 supervisor +
  ensure-log unit), `fbcons --lib` (6), `plumber` (29),
  `nix/gates/tests/test_desktop_a64_launcher.sh` PASS,
  `python3 -I xtask/fixtures/desktop/evidence/gen.py --check` OK,
  `nix flake check --no-build` GREEN, plus rc parsing of both termrc and
  `check-a2.rc`.

**Deviations and findings.** (1) Runtime REDs fixed before GREEN: rc rejects
`plumbsrv=` (empty assignment is a syntax error; use `plumbsrv=()` and
`srv=()`), and this rc has no `break`; coreutils `grep` has no `-q` (redirect
to `/dev/null`); rc leaves a cursor escape before the first check output line
(tail matches `A2-SUP-CTL=present$`); a freshly created Fossil file's writes
are buffered by fossilsrv until clunk (the supervisor now pre-creates unit log
files); rio's std threads each have `/proc` entries named `rio`, so the gate
matches the session's `$apid` against that set instead of taking the first
line. (2) The desktop-a64 venue uses `imageSizeMiB = 8192` (the 1 GiB image
filled on the second generation's source trees during the live-switch leg; the
T8.6 evidence already used 8 GiB). (3) The gate's `check-a2.rc` is staged via
`venue.extraFiles` and `configuration-gen2.nix` via `venue.extraConfigs`; the
node keeps its two assignments, and the check's unit order is the sorted
manifest order (`audiomux,cpusrv,crlsync,...`). (4) `R9_RIO_NO_INPUT` is a
gate-only input hook; rio remains session-owned, and switch/rollback report
`session_pending=1` rather than touching it. (5) The termrc session no longer
starts DHCP/loopback/factotum/ramfs or the daemons; those run in
`desktop-services` activation, so DHCP is earlier (and soft-offline if
unavailable). (6) Plumber rules changes still restart the unit through its
hash, so the existing session mount of `/mnt/plumb` is replaced only at next
login; the accepted D-33 step keeps `rio` session-owned.

### 9.5 S-C & T8.8 — Convergence, release `gfx05-a64`, and legacy desktop retirement (2026-12-21, `aarch64-darwin`)

Executed on `feat/desktop-convergence-sc` (branched from `main` `0a0730c7`):

1. **`gfx05-a64` release switch (`0a0be1b6`).**
   - **RED probe:** Running `gates/nix/gfx05-a64.nix` against `kernel-virt-desktop-release` at `0a0730c7` reproduced the crash noted in `e3002866`: after printing `devgpu: blob map selftest ok` and `devgpu: readback selftest ok`, the kernel took an EL1 data abort with `far_el1 = 0xff0b00ffff0a00ff` (the little-endian pixel pair `0xFF0A_00FF`/`0xFF0B_00FF` from `readback_selftest` columns `x=10, 11`). Root cause: `aarch64/src/l.S` allocates a 64 KiB boot stack (`STACKSZ = 4096*16`), and `port/src/devgpu.rs:2763` allocated `let mut image = [0u8; STRIDE * SIDE];` (65,536 bytes) on the stack, overflowing into BSS in release layout.
   - **Fix:** 1-line change in `port/src/devgpu.rs` (`alloc::vec![0u8; STRIDE * SIDE]`, matching the file's other selftest/row buffers; **flagged for owner diff review before integrating to `main` per §3.3**); switched `gates/nix/gfx05-a64-node.nix` from `virtdesktop-debug` to release `virtdesktop`; added `sound = true;` to `gates/nix/gfx05-a64.nix` so `audio: boot check PASS` prints with zero `FAIL` lines.
   - **2× GREEN on clean `a762a18f` (`nix run .#gfx05-a64`):**
     - Run 1 (`target/gates/sc-gfx05-a64-clean1/gfx05-a64-boot1.log`): wall 470 s (incl. image build), `r9-system: ready` at 4.1 s, boot wall 7 s, `GFX05-A64-PASS`.
     - Run 2 (`target/gates/sc-gfx05-a64-clean2/gfx05-a64-boot1.log`): wall 14 s (warm), `r9-system: ready` at 4.4 s, boot wall 7 s, `GFX05-A64-PASS`.
     - Both captures carry `venus on`, `devgpu: blob map selftest ok`, `devgpu: readback selftest ok`, `gpu: boot check PASS`, `audio: boot check PASS`, corner `40 00 00 ff`, centre `7f 79 75 ff`, `65536 bytes read back`, `GFX05-OK triangle 128x128 read back and checked, not drawn`, and `GFX05-OK triangle 128x128 drawn at 16,16 in the scanout`. Pre-commit runs on `0a0be1b6` were also 2× GREEN (`target/gates/sc-gfx05-a64-green{1,2}/`, boot wall 8 s / 9 s). `cargo test -p port --lib virtio_gpu_tests`: 37/37 PASS.

2. **Launcher alias & legacy paqfs retirement (`7db90b53`).**
   - `flake.nix`: `boot-r9-desktop` now aliases `r9-vm` via `mkVmApp` (`desktop-a64.nix` on `aarch64-{darwin,linux}`, `desktop-x64.nix` on `x86_64-linux`), with explicit `boot-r9-desktop-a64` and `boot-r9-desktop-x64` aliases; removed unused `defaultResolution`, `desktopQemu`, and `bootR9DesktopRuntimeInputs`.
   - Retired (`git rm`): `nix/gates/boot-r9-desktop.sh`, `nix/gates/desktop-evidence.sh`, `xtask/manifests/arm64/desktop.toml`, `xtask/manifests/arm64/desktop-evidence.toml`, `xtask/fixtures/desktop/evidence/overlay.toml`, `xtask/fixtures/desktop/evidence/termrc`, and `xtask/fixtures/desktop/namespace`.
   - Rewired consumers so zero dangling references remain: `nix/gates/desktop-root-evidence.sh` computes `E_PROGS_1` directly from `gates/nix/desktop-a64-node.nix` + `nix/pkgs/r9pkgs.nix` (100 catalog bins including `netmgr`, plus `/bin/ip/ipconfig`), `xtask/fixtures/desktop/evidence/gen.py` generates only the retained `wall/*` and `font/*` test assets (`--check` PASS), `xtask/src/{image,multicall}.rs`, `sys/src/lib/r9-nixcfg/tests/pkgs.rs` (verifies all 100 desktop bins on both `desktop-a64-node.nix` and `desktop-x64-node.nix`), `tools/nixcfg-parity/tests/desktop_content.rs` (adds `desktop-x64-node.nix` host-Nix/Rust parity and pins the S-C retirements), and `nix/gates/tests/test_desktop_a64_launcher.sh` (verifies `boot-r9-desktop --print` matches `r9-vm --print gates/nix/desktop-a64.nix`).

3. **aarch64 `boot-r9-desktop` (`desktop-a64.nix`) 2× GREEN on clean `a762a18f` (HVF 2D):**
   - Run 1 (`target/gates/sc-desktop-a64-green1/desktop-a64-boot{1,2}.log`): wall 1186 s (incl. image build); boot 1 `Installed gen-0001 sysname=desktop digest=82d3102e... units=7`, `ready` at 50.7 s (68 s wall); boot 2 no reinstall, `ready` at 3.7 s (72 s wall); D-29 fonts/wallpapers + `namespace.extra` binds ok; supervised `plumber=43 cpusrv=39 crlsync=41` + session `rio=144` kept across live `gen-0002` switch and rollback (`session_pending=1`, `A2-BOOT2-OK`); `DESKTOP-A64-PASS`.
   - Run 2 (`target/gates/sc-desktop-a64-green2/desktop-a64-boot{1,2}.log`): wall 145 s (warm); boot 1 `ready` at 46.4 s (63 s wall), boot 2 `ready` at 3.7 s (71 s wall); identical `units=7` digest, supervised PIDs (`plumber=44 cpusrv=39 crlsync=41`, `rio=144`) kept across switch/rollback; `DESKTOP-A64-PASS`.
   - **GL/Venus override check on `desktop-a64` (`--set venue.gpu=venus --set venue.gpuDisplay=cocoa,gl=es`):** Boot 1 passed twice (`ready` 111.9 s / 109.2 s, wall 173 s / 176 s) with both Venus selftests (`blob map` + `readback`), `gpu: boot check PASS`, `audio: boot check PASS`, fresh `gen-0001` (`units=7`), D-29 trees, and `A2-BOOT1-OK`. Boot 2 reached `r9-system: ready gen-0001` (4.0 s), D-29 checks, supervised daemons, and `A2-RIO-PID=144`, then stalled inside `r9-rebuild switch` while session `rio` was actively running against `virtio-gpu-gl-pci` + `cocoa,gl=es` in the unattended Cocoa session (timed out at 90 s and 240 s; captures under `target/gates/sc-desktop-a64-venus{1,2}/`). `desktop-a64.nix` remains on HVF 2D per D-30, while Mac HVF Venus is proved by `gfx05-a64` (2× GREEN).

4. **x86_64 status (Darwin host vs Linux KVM host):**
   - Verified on `aarch64-darwin`: `desktop-x64-node.nix` evaluates cleanly in both `r9-nixcfg` and host Nix `evalR9Node` (bit-exact JSON parity, 2 assignments per Contract 2, identical 40-package / 100-bin closure and 3 D-29 source trees as `desktop-a64-node.nix`, including `netmgr`, `plumber`, `crlsync`); `apps.x86_64-linux.boot-r9-desktop` and `boot-r9-desktop-x64` evaluate to valid flake apps; `xtask/manifests/amd64/desktop-base.toml` carries `/mnt/{acme,wsys,plumb}` and plumbing rules.
   - Cannot execute on `aarch64-darwin`: `r9-vm --print gates/nix/desktop-x64.nix` (and even `--set venue.accel=tcg`) is rejected because `aarch64-darwin` carries no x86_64 ISO builder (`nix/launch/vm.nix` gates `isoBuilder` and `ovmf` to `x86_64-linux`), and `desktop-x64.nix` / `desktop-x64.tail` require Linux KVM, `gtk,gl=on`, Xvfb, `xdotool`, ImageMagick `import`, and `/proc/[pid]/stat`.
   - Prior KVM runs: `desktop-x64.nix` ran 2× GREEN at 1024×768 and 2× GREEN at 1920×1080 on `91da8d85` (plus 1× on `7d31e11e`), and `gfx05-x64.nix` ran 2× GREEN under KVM in both `hook` and `software` modes on `94b779c1` (recorded in `.planning/phases/14-guide-phase-7-graphics/14-02-PLAN.md` lines 2034–2054). **Action needed on x86_64 KVM host after integrating S-C:** re-run `nix run .#boot-r9-desktop` (`desktop-x64.nix`) and `gates/x86_64/gfx05-x64-window.sh` (`gfx05-x64.nix`) 2× GREEN on the post-D-33/`netmgr`/S-C tree (since `desktop.nix` gained D-33 step 2 `units=7` and `netmgr` after `7d31e11e`).

5. **Host checks & T8.8 records (`a762a18f` + this log):**
   - Host checks all GREEN: `tools/nixcfg-parity` (20/20), `r9-nixcfg` (205/205), `xtask --lib` (217/217; pre-existing `smoke-r9.sh` failure in `xtask --bin` `gate.rs` untouched), `port --lib virtio_gpu_tests` (37/37), `retire-check --strict` (5/5), `gen.py --check`, `test_desktop_a64_launcher.sh` (including `boot-r9-desktop` alias equality), and `nix flake check --no-build`.
   - Updated docs (`a762a18f`): `HowItWorks.md`, `README.md`, `docs/r9-desktop-customization.md` (§9, §11, §12 stale x86_64 virtio-input and font limitations), and `docs/r9-declarative-desktop-plan.md` (widened release-target line per D-03/S-C and live-evidence pointer).
   - **Owner ticks left untouched per §3.1/T8.8:** `.planning/REQUIREMENTS.md` (`GFX-05` line 243/435 still notes `"this repo's pinned QEMU has no virtio-gpu-gl-pci"` — true only of Darwin stock QEMU, superseded by `qemu-virgl` + Linux KVM/TCG) and `.planning/ROADMAP.md`.
