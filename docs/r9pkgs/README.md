# `r9pkgs` Declarative Package Management, Venti CAS Binary Store & Missing Desktop Apps Plan

> **Media-mobility alignment (2026-12-29):** The NixOS guest store is a compatibility projection beside this plan's generation-local `sw/` trees, not a replacement or another realization mechanism. Media handoff and rollback snapshots have their own explicit retention/lease roots; package GC roots alone do not guarantee a live handoff's content remains available. Coordinate store/realizer changes through `.planning/media-mobility/DEPENDENCIES.md`.

* **Scope:**
  1. **NixOS-style `r9pkgs` catalog & layer assignment** (`boot.initrd.packages`, `environment.systemPackages`, `environment.sourceTrees`) in both `nix/modules/r9-node-options.nix` and `sys/src/lib/r9-nixcfg/`, with 1:1 `tools/nixcfg-parity/` enforcement and role auto-wiring (including `migd` + `migctl` from merged `d31363be`).
  2. **Immutable Venti CAS package store (`R9PKG01`) & atomic `r9-rebuild` generations** — every binary/package version resolves to a signed 64-hex BLAKE3 `venti://<score>`, realized zero-copy into `/cfg/r9/generations/gen-NNNN/sw/` on Fossil for instant updates, instant bit-exact rollbacks, GC root retention, and zero-wire `.text` migration via `migd`.
  3. **Complete desktop & self-hosting app coverage:** promote `stats` (plus `winwatch`, `lens`, `page`, `vt`) in `guitools` to live `rio` windows over `/dev/sysstat` + `/dev/swap` + `r9-draw`, and implement **`bar`**, **`paint`**, **`vwhois`**, **`webfs`**, and **`r9-git`** (pure-Rust Git over `gix` with 64 KiB-paged `pread` pack reader & strict geometric packfile maintenance) as `#![forbid(unsafe_code)]` `libstd_r9` packages.
  4. **General manifest audit:** enforce a strict initrd allowlist for `paqfs` and move all other binaries + `/sys/src` source trees onto declarative Fossil rootfs manifests.
* **Parallelism Guarantee:** **Zero kernel (`port/`, `aarch64/src/`, `x86_64/src/`) or GPU/Venus (`r9-venus`, `r9-gpui`, `rio`, `gates/gpu/`) files are touched.** Wave 1 (7 tracks) can run 100% in parallel with Venus GL bringup AND `docs/storage-root/`.

---

## 1. Parallelized Wave & Subagent Execution Map

```text
Wave 1 (7× Parallel — ZERO Overlapping Files, 0 Kernel Files, 0 Venus Files)
  ├─ [R1A] wave-1a-r9pkgs-schema-parity.md  (r9pkgs catalog + r9-nixcfg + r9-node-options + parity)
  ├─ [R1B] wave-1b-guitools-live-stats.md   (examples/guitools/: live rio stats/winwatch/lens/page/vt)
  ├─ [R1C] wave-1c-app-bar.md               (examples/bar/: 9front status bar)
  ├─ [R1D] wave-1d-app-paint.md             (examples/paint/: interactive r9-draw bitmap painter)
  ├─ [R1E] wave-1e-app-vwhois.md            (examples/vwhois/: mail/contact face & identity viewer)
  ├─ [R1F] wave-1f-app-webfs.md             (examples/webfs/: webfs(4) /mnt/web 9P HTTP filesystem)
  └─ [R1G] wave-1g-app-r9-git.md            (examples/r9-git/: pure-Rust gix Git, 64K pread, geometric gc)
        │
        ▼  (after R1A; R2 can run alongside R1B–R1G or right after them)
Wave 2 (Serial — Package Store, r9-rebuild Realizer & Manifest Audit)
  └─ [R2]  wave-2-venti-pkgstore-rebuild.md (R9PKG01 Venti store, r9-rebuild sw/ generations, xtask audit)
        │
        ▼  (after R1B..R1G, R2, and docs/storage-root/ S3)
Wave 3 (Serial — Full Integration & Live Venti Switch/Rollback 2x GREEN Gate)
  └─ [R3]  wave-3-integration-gate.md       (merge all branches, nixcfg-parity, live switch+rollback 2x GREEN)
```

### Exclusive File Ownership Per Track

| ID | Plan File | Worktree / Branch | Exclusive File Scope | Depends On |
|---|---|---|---|---|
| **R1A** | `wave-1a-r9pkgs-schema-parity.md` | `../wt-pkg-schema` / `feat/r9pkgs-schema` | `nix/pkgs/r9pkgs.nix`, `nix/modules/r9-node-options.nix`, `sys/src/lib/r9-nixcfg/**`, `tools/nixcfg-parity/**`, `gates/nixcfg/fixtures/**` | `main` |
| **R1B** | `wave-1b-guitools-live-stats.md` | `../wt-pkg-stats` / `feat/guitools-live-gui` | `sys/src/libstd_r9/examples/guitools/**` | `main` |
| **R1C** | `wave-1c-app-bar.md` | `../wt-pkg-bar` / `feat/app-bar` | `sys/src/libstd_r9/examples/bar/**` | `main` |
| **R1D** | `wave-1d-app-paint.md` | `../wt-pkg-paint` / `feat/app-paint` | `sys/src/libstd_r9/examples/paint/**` | `main` |
| **R1E** | `wave-1e-app-vwhois.md` | `../wt-pkg-vwhois` / `feat/app-vwhois` | `sys/src/libstd_r9/examples/vwhois/**` | `main` |
| **R1F** | `wave-1f-app-webfs.md` | `../wt-pkg-webfs` / `feat/app-webfs` | `sys/src/libstd_r9/examples/webfs/**` | `main` |
| **R1G** | `wave-1g-app-r9-git.md` | `../wt-pkg-git` / `feat/app-r9-git` | `sys/src/libstd_r9/examples/r9-git/**` | `main` |
| **R2** | `wave-2-venti-pkgstore-rebuild.md` | `../wt-pkg-store` / `feat/r9pkgs-ventistore` | `sys/src/lib/r9-pkgstore/**`, `sys/src/libstd_r9/examples/r9-rebuild/**`, `xtask/src/{pkgstore,multicall,image}.rs`, `xtask/manifests/**` | R1A |
| **R3** | `wave-3-integration-gate.md` | `../wt-pkg-int` / `integ/r9pkgs` | Merge R1A–R1G + R2 (+ `integ/stor-10-13`), live Venti switch/rollback gate | R1A–R1G, R2 |

---

## 2. Locked Contracts Across All Waves

### Canonical `r9pkgs` Names & Default Layers
* **Initrd-eligible (`layer = "initrd"` allowlist):** `boot`, `fossilsrv`, `ventisrv`, `paqfs`, `factotum`, `ipconfig`, `mount`, `bind`, `rc`, `cat`, `ramfs`, `inst`.
* **Core & Cluster (`layer = "system"`):** `coreutils`, `archivetools`, `auxtools`, `devtools`, `doctools`, `fstools`, `nettools`, `cpusrv`, `exportfs`, `migd`, `migctl`, `r9-cc`, `r9-rebuild`, `beacon`, `discover`, `domctl`, `enroll`, `enrollsrv`, `roadssrv`, `crlsync`, `upas`, `upas-tools`, `audiomux`, `r9sl`, `r9-infer`, **`r9-git`** (also exposes `/bin/git`).
* **Desktop & GUI (`layer = "system"`):** `rio`, `acme`, `sam`, `plumber`, `plumb`, `fbcons`, `chat-rs`, `games`, `guitools` (plus sub-aliases `stats`, `clock`, `mclock`, `colors`, `winwatch`, `faces`, `lens`, `page`, `vt`, `gview`, `abaco`, `png`, `jpg`, `gif`, `bmp`, `tga`, `ico`, `ppm`, `topng`, `toppm`, `togif`, `toico`, `awd`, `vncs`, `vncv`), **`bar`**, **`paint`**, **`vwhois`**, **`webfs`**.
* **Source Trees & Assets (`layer = "source"`):** `r9-src` (`/sys/src/r9`), `libstd-r9-src` (`/sys/src/libstd_r9`), `r9-man` (`/sys/man`), `r9-fonts` (`/lib/font`), `r9-wallpapers` (`/lib/wallpaper`).

### Nix Configuration Options
```nix
boot.initrd.profile = "local";          # "local" | "net" | "install"
boot.initrd.packages = [ ... ];         # list of r9pkgs names (allowlist-validated)
environment.systemPackages = [ ... ];   # list of r9pkgs names realized in Fossil gen-NNNN/sw
environment.sourceTrees = [ ... ];      # list of r9pkgs source/asset bundles realized on Fossil
system.pkgIndex = "/cfg/r9/pkgs.idx";   # or "/n/dom/<dom>/pkgs/<arch>.idx" (signed R9PKG01)
```

### Signed Venti Package Record (`R9PKG01`)
* Canonical little-endian / text-line manifest carrying: `magic = "R9PKG01"`, `arch` (`amd64` | `arm64`), `created_unix`, sorted entries `(name, version, venti_score_hex64, layer, bins[], tree_root)`, and a 64-byte Ed25519 signature over the canonical body verified against the node/domain CA public key.

---

## 3. Standing Guardrails
1. **Zero kernel or Venus GL edits.**
2. **`#![forbid(unsafe_code)]`** in every crate touched or created.
3. **1:1 Nix <-> Rust schema parity:** every new option/default/error code in `r9-nixcfg` MUST match `nix/modules/r9-node-options.nix` identically and pass `tools/nixcfg-parity/`.
4. **RED -> Implement -> 2x GREEN.**
5. **Commit messages:** NEVER add AI/Claude attribution trailers. Never run `git push` without owner approval.
