# Wave 1 (`S1C`): `boot(8)` Fossil Root Method & Minimal Initrd Manifests (`STOR-13`)

* **Worktree / Branch:** `../wt-stor-boot` / `feat/stor-13-boot-fossil` (from `main`)
* **Exclusive Scope:** `sys/src/libstd_r9/examples/boot/src/lib.rs`, `xtask/manifests/{amd64,arm64}/boot-fossil.toml`
* **Parallelism:** Runs 100% in parallel with `S1A`, `S1B`, and Venus GL bringup.

## Hard Rules
- Edit ONLY `sys/src/libstd_r9/examples/boot/src/lib.rs` and create `xtask/manifests/{amd64,arm64}/boot-fossil.toml`. Do NOT touch kernel files, `xtask/src/`, `venti/`, `fossil/`, or GPU crates!
- `#![forbid(unsafe_code)]`. Zero `unsafe`.
- **ZERO regression on default `paqfs` boot!** When `bootargs` / `method` does NOT specify `fossil!...`, the exact existing `paqfs` sequence and output (`paqfs...version...`, `BootFlags::AFTER_CREATE` on `/`) MUST remain byte-for-byte identical.
- Keep `boot` argument/path lengths short (`< 96` bytes) to respect `r9`'s 128-byte exec arg limit.
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~25k Tokens)
1. `sys/src/libstd_r9/examples/boot/src/lib.rs` (complete file + unit tests)
2. `sys/src/libstd_r9/examples/fossilsrv/src/main.rs` (exact CLI flags: `--dev`, `--stdio`, `--budget`)
3. `xtask/manifests/arm64/bootfs.toml` (lines 1-90, manifest schema)
4. `xtask/manifests/amd64/chain.toml` (lines 1-90, manifest schema)

---

## Locked `bootargs` / Method Contract
* Method parser reads `options.method` first, falling back to `#e/bootargs` tokens:
  * Token `fossil!<dev>` -> `RootMethod::Fossil { dev, index: None }` (e.g. `fossil!#S/sdF0/data`)
  * Token `fossil!<dev>!<index_dev>` -> `RootMethod::Fossil { dev, index: Some(index_dev) }` (e.g. `fossil!#S/sdF0/data!#S/sdF1/data`)
  * Anything else (empty, `paqfs`, `embed`, `-c`, `-t`) -> `RootMethod::Paqfs` (existing behavior untouched!).
* Optional `#e/fossilbudget` env file (decimal MiB, default `"64"`).

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: Extend `BootOps` & `boot()` (`sys/src/libstd_r9/examples/boot/src/lib.rs`)
1. Add `pub enum RootMethod { Paqfs, Fossil { dev: String, index: Option<String> } }` and `pub fn resolve_root_method<O: BootOps>(ops: &mut O, options: &Options) -> RootMethod`.
2. Add method to `BootOps`:
   ```rust
   fn mount_fossil(&mut self, dev: &str, index: Option<&str>, budget_mib: &str) -> Result<(), String>;
   ```
3. In `boot(ops, options)`:
   - Keep `bind("#c", "/dev", ...)`, `bind("#e", "/env", ...)`, `bind("#s", "/srv", ...)`, `bind("/", "/", REPLACE)` identical.
   - Branch on `resolve_root_method(ops, options)`:
     - `RootMethod::Paqfs`: exact existing `paqfs...` -> `mount_bootfs(BOOTFS_ARCHIVE)` -> `version...` -> `bind("/root", "/", AFTER_CREATE)` -> `bind("/root", "/tmp", REPLACE_CREATE)`.
     - `RootMethod::Fossil { dev, index }`:
       1. `ops.bind("#S", "/dev", BootFlags::AFTER_CREATE)?;` (so `#S` is also visible under `/dev/sd*`).
       2. `ops.print("fossil...");`
       3. `ops.mount_fossil(&dev, index.as_deref(), &budget_mib)?;`
       4. `ops.print("version...");`
       5. **`ops.bind("/root", "/", BootFlags::REPLACE_CREATE)?;`** (replaces `/` with the writable Fossil root — NO read-only `paqfs` shadowing `/`!).
       6. `ops.bind("/root/tmp", "/tmp", BootFlags::REPLACE_CREATE)` (falling back to `ops.bind("/root", "/tmp", BootFlags::REPLACE_CREATE)` if `/root/tmp` is absent).
   - Keep `#c/time` fallback, `start_swap()`, `service()`, `init_command()`, and `exec()` identical!
4. Implement `SystemBoot::mount_fossil`:
   - Check `/boot/fossilsrv` exists (error loudly `"no /boot/fossilsrv to serve fossil root"` if missing).
   - Create `std::io::pipe()`, clone server end for stdin+stdout, spawn `/boot/fossilsrv` with `["--dev", dev, "--budget", budget_mib, "--stdio"]` (appending `["--index", idx]` when `index` is `Some(idx)`).
   - Post client pipe fd as `/srv/boot` (mode `0o666`, no `ORCLOSE`) and `mount(client, None, "/root", MountFlags::MREPL | MountFlags::MCREATE, "")` — exact same proven idiom as `mount_bootfs`!

### Task 2: Minimal Initrd Manifests (`xtask/manifests/{amd64,arm64}/boot-fossil.toml`)
Create two tiny initrd manifests (`schema = 1`, `image = "boot-fossil"`) containing ONLY:
* Directories: `/boot`, `/dev`, `/env`, `/root`, `/srv`, `/tmp`
* Files (`source = "rust"`, `mode = "0755"`):
  * `/boot/boot` (`target/std/{x86_64,aarch64}/boot.elf`)
  * `/boot/fossilsrv` (`target/std/{x86_64,aarch64}/fossilsrv.elf`)
  * `/boot/paqfs` (`target/std/{x86_64,aarch64}/paqfs.elf`)
*(Because `/amd64/init`, `/arm64/init`, `/bin/rc`, and `/rc/lib/rcmain` are intentionally ABSENT from this initrd, a successful boot to `rc` mathematically proves the entire OS loaded from `#S` Fossil!)*

---

## RED-First Tests & Verification
1. Write failing host unit tests in `sys/src/libstd_r9/examples/boot/src/lib.rs` first:
   - `fossil_bootargs_mounts_fossil_and_replaces_root`: `#e/bootargs = "fossil!#S/sdF0/data"` -> asserts `#S` bound, `mount_fossil("#S/sdF0/data", None, "64")` called (NEVER `mount_bootfs`), `/root` bound on `/` with `REPLACE_CREATE`, and `/<objtype>/init` exec'd.
   - `fossil_bootargs_with_index_device_and_custom_budget`: `"fossil!#S/sdF0/data!#S/sdF1/data"` + `#e/fossilbudget = "128"` -> asserts `mount_fossil("#S/sdF0/data", Some("#S/sdF1/data"), "128")`.
   - Existing `paqfs` boot tests stay 100% untouched and green.
2. Implement and run TWICE consecutively:
```sh
cargo xtask test-user
cargo xtask test-user
cargo xtask std --arch aarch64 --program boot
cargo xtask std --arch x86-64 --program boot
cargo xtask std --arch aarch64 --program fossilsrv
cargo xtask std --arch x86-64 --program fossilsrv
```
Commit cleanly on `feat/stor-13-boot-fossil`.
