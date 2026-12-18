# Wave N1 (`N1C`): Desktop (`bar`/`plumber`/`fbcons`), Webfs, Upas, Audiomux, `r9-git`, Toolchain & Users Options

* **Worktree / Branch:** `../wt-nix-n1c` / `feat/nixcfg-desktop-programs` (branched from merged `N0`)
* **Exclusive Scope:**
  - `nix/modules/r9/{desktop-apps,programs-users}.nix`
  - `sys/src/lib/r9-nixcfg/src/schema/{desktop_apps,programs_users}.rs`
  - `gates/nixcfg/fixtures/*-{bar,webfs,upas,git,toolchain,users}-*.nix`
* **Parallelism:** Runs 100% in parallel with `N1A` and `N1B`!

## Hard Rules
- Edit ONLY the exclusive files listed above. Do NOT touch `schema/mod.rs`, `r9-node-options.nix`, `merge.rs`, `emit.rs`, `nixcfg-parity/src/lib.rs`, or `r9-rebuild/`.
- `#![forbid(unsafe_code)]`.
- Preserve ALL existing `services.desktop.*` theme/font/input/shadow options and error codes byte-for-byte!
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~35k Tokens)
1. `nix/modules/r9/{desktop-apps,programs-users}.nix` (post-N0)
2. `sys/src/lib/r9-nixcfg/src/schema/{desktop_apps,programs_users}.rs` (post-N0)
3. `sys/src/libstd_r9/examples/{bar,webfs,r9-git,audiomux,upas}/src/main.rs` (skim real CLI flags!)

---

## Options to Add (1:1 in Both Nix & Rust Submodules)

### 1. Desktop Sub-Services (`desktop-apps`)
* `services.desktop.bar` (`bar`):
  - `enable`: `bool` (default `false`, or opt-in alongside `vdbar`)
  - `position`: enum `"tl"` | `"tr"` | `"bl"` | `"br"` | `"t"` | `"b"` (default `"br"`, `E_DESKTOP_BAR_POS`)
  - `separator`: `str` (default `" | "`)
  - `width`: `ints.unsigned` (default `0` = auto)
  - `dateFormat`: `str` (default `"%Y-%m-%d %H:%M"`)
  - `showSysstat`: `bool` (default `true`)
  - `showSwap`: `bool` (default `true`)
* `services.desktop.plumber` (`plumber`):
  - Keep `enableR9Enroll`; add `enable` (`bool`, default `config.services.desktop.enable`), `rulesFiles` (`listOf str`, default `["/sys/lib/plumb/basic"]`), `extraRules` (`listOf str`, default `[]`).
* `services.desktop.fbcons` (`fbcons`):
  - `enable`: `bool` (default `false`)
  - `font`: `nullOr str` (default `null`)
* `services.audio.mux` (`audiomux`):
  - `enable`: `bool` (default `config.services.audio.enable`)
  - `sampleRate`: `ints.positive` (default `48000`, `E_AUDIO_SAMPLE_RATE` allowing `8000..=192000`)
  - `channels`: `ints.positive` (default `2`, `1..=8`, `E_AUDIO_CHANNELS`)
  - `bufferMs`: `ints.positive` (default `20`)

### 2. Webfs, Upas Mail & Chat (`desktop-apps`)
* `services.webfs` (`webfs(4)`):
  - `enable`: `bool` (default `config.services.desktop.enable`)
  - `mountPoint`: `str` (default `"/mnt/web"`)
  - `srvName`: `nullOr str` (default `"webfs"`)
  - `userAgent`: `str` (default `"r9-webfs/1.0"`)
  - `timeoutMs`: `ints.positive` (default `30000`)
  - `maxRedirects`: `ints.unsigned` (default `10`, `0..=32`, `E_WEBFS_REDIRECTS`)
* `services.upas` (`upas` / `upas-tools` + `vwhois`/`faces`):
  - `enable`: `bool` (default `false`)
  - `maildir`: `str` (default `"/mail/box"`)
  - `faceDict`: `str` (default `"/lib/face/.dict"`)
  - `imap.enable`: `bool` (default `false`)
  - `imap.listenAddr`: `str` (default `"tcp!*!143"`)
  - `smtp.enable`: `bool` (default `false`)
* `services.chat` (`chat-rs`):
  - `enable`: `bool` (default `false`)
  - `srvName`: `str` (default `"chat"`)

### 3. Programs (`programs.git`, `programs.toolchain`) & Per-User Accounts (`users.users.<name>`) (`programs-users`)
* `programs.git` (`r9-git` — geometric packfiles + 64 KiB paged `pread`!):
  - `enable`: `bool` (default `true`)
  - `geometricFactor`: `ints.positive` (default `2`, range `2..=16`, `E_GIT_GEOMETRIC_FACTOR`)
  - `packCacheMiB`: `ints.positive` (default `16`, range `1..=4096`, `E_GIT_PACK_CACHE`)
  - `allowFullRepack`: `bool` (default `false` — preserves `QTIMMUTABLE` base packs by default!)
  - `defaultBranch`: `str` (default `"main"`)
  - `userName`: `nullOr str` (default `null`)
  - `userEmail`: `nullOr str` (default `null`)
* `programs.toolchain` (self-hosting config aligned with `docs/selfhost-prep-roadmap.md`):
  - `enable`: `bool` (default `false`)
  - `rustcBackend`: enum `"cranelift"` | `"llvm"` (default `"cranelift"`)
  - `clangEnable`: `bool` (default `false`)
  - `apexSysroot`: `str` (default `"/sys/lib/apex"`)
  - `vendorDir`: `str` (default `"/sys/src/r9/vendor"`)
  - `pipeProcMacros`: `bool` (default `true`)
* `users.users.<name>` (NixOS-style per-user profiles, alongside `users.principals`):
  - `home`: `str` (default `"/usr/<name>"`)
  - `groups`: `listOf str` (default `[]`)
  - `packages`: `listOf str` (default `[]`, validated against `r9pkgs`!)
  - `shell`: `str` (default `"/bin/rc"`)
  - `profile`: `nullOr str` (default `null`)

---

## RED-First Fixtures & Verification
Add positive & negative `.nix` fixtures under `gates/nixcfg/fixtures/`:
- `valid-bar-webfs-upas.nix`, `valid-git-toolchain-users.nix`
- `invalid-bar-pos.nix` (`E_DESKTOP_BAR_POS`), `invalid-git-geometric.nix` (`E_GIT_GEOMETRIC_FACTOR`), `invalid-webfs-redirects.nix` (`E_WEBFS_REDIRECTS`), `invalid-user-pkg.nix` (`E_UNKNOWN_PKG`).
Add unit tests in `desktop_apps.rs` and `programs_users.rs` and run:
```sh
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
cargo xtask check
```
Commit cleanly on `feat/nixcfg-desktop-programs`.
