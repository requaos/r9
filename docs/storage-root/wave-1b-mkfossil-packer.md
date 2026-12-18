# Wave 1 (`S1B`): Host Fossil Root Image Packer (`tools/mkfossil/` ONLY — `STOR-13`)

* **Worktree / Branch:** `../wt-stor-pack` / `feat/stor-13-mkfossil` (from `main`)
* **Exclusive Scope:** `tools/mkfossil/**` (brand-new standalone host crate, zero edits to any existing workspace file!)
* **Parallelism:** Runs 100% in parallel with `S1A`, `S1C`, and Venus GL bringup.

## Hard Rules
- Create ONLY files under `tools/mkfossil/`. Do NOT edit `Cargo.toml` at repo root, `xtask/`, `venti/`, `fossil/`, `port/`, or any arch crate.
- `#![forbid(unsafe_code)]`. Zero `unsafe`.
- All offsets and file sizes are `u64` (`STOR-08`).
- Must deterministically preserve Unix/Plan 9 directory structure, file bytes, file modes (`0o755` executables vs `0o644` regular files — preserve execute bits so `r9` `OEXEC` works on `/amd64/init`, `/arm64/init`, `/bin/*`!), and mtimes.
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~25k Tokens)
1. `fossil/src/fs.rs` (public `Fs` API: `format`, `open`, `mkdir`, `create`, `write_file` / `write`, `chmod` / mode handling, `snapshot`, `flush`)
2. `sys/src/libstd_r9/examples/fossilsrv/src/filedev.rs` (`FileBlockDev` over `std::fs::File`)
3. `sys/src/libstd_r9/examples/fossilsrv/Cargo.toml` (exact path dependencies to `venti`, `fossil`, `ds`)

---

## Locked CLI Contract (Consumed by `S2B` & `S3`)
```sh
mkfossil --from <stage_dir> --out <fossil.img> --size-mib <N> [--budget-mib <B>] [--verify]
```
* `--from <stage_dir>`: host directory tree (e.g. `target/images/aarch64/bootfs.stage` or `target/images/x86_64/chain.stage`).
* `--out <fossil.img>`: creates/truncates raw disk image to `size_mib * 1024 * 1024` bytes (refuse `< 16 MiB` cleanly).
* `--budget-mib <B>`: optional Venti/Fossil memory budget in MiB (default `64`).
* `--verify`: after closing and reopening the freshly written `fossil.img`, walks the entire Fossil tree and asserts every directory, file length, mode bit, and BLAKE3 digest matches `<stage_dir>` byte-for-byte!
* Prints one concise summary line on stdout:
  `mkfossil: packed <dirs> dirs, <files> files (<bytes> B) into <out> (<size_mib> MiB)`
* Exits `0` on success, non-zero with clear stderr message on error.

---

## Tasks (RED -> Implement -> 2x GREEN)
1. Create `tools/mkfossil/Cargo.toml` (standalone `[workspace]`, path deps to `../../venti`, `../../fossil`, `../../ds`, `../../crypto`).
2. Implement `tools/mkfossil/src/{lib.rs, filedev.rs, main.rs}`:
   - `FileBlockDev`: safe `std::fs::File` implementation of `venti::blockdev::BlockDevice` (handling `size`, `read_at`, `write_at`, `flush`).
   - Deterministic sorted tree walk over `<stage_dir>`:
     - Sort directory entries lexicographically so builds are reproducible.
     - Create every directory in `fossil::Fs` before its children (skip symlinks with a clear error or resolve regular files cleanly; check `bootfs.stage` has only regular files & dirs).
     - Copy every file in 64 KiB chunks (streaming — never slurping giant files unnecessarily), applying exact mode (`0o755` vs `0o644` / `mode & 0o777`) and mtime.
     - Commit an initial Fossil snapshot (`snap`) and flush the `BlockDevice`.
   - Implement `--verify`: reopen `fossil.img` from scratch, walk both `<stage_dir>` and `fossil::Fs`, compare entry sets, file modes, file lengths, and BLAKE3 hashes.

---

## RED-First Tests & Verification
Write unit/integration tests in `tools/mkfossil/tests/pack.rs`:
1. Pack a synthetic multi-level directory tree containing executable (`0o755`) and data (`0o644`) files, multi-chunk (`> 128 KiB`) binary files, nested directories, and identical duplicate files (verifying Venti dedup!).
2. Run `--verify` reopen check asserting 100% byte-for-byte, mode-for-mode, and directory-for-directory fidelity.
3. Verify error paths: missing `--from`, too-small `--size-mib`, corrupt image detection on `--verify`.

Run TWICE consecutively:
```sh
cargo test --manifest-path tools/mkfossil/Cargo.toml
cargo test --manifest-path tools/mkfossil/Cargo.toml
```
Commit cleanly on `feat/stor-13-mkfossil`.
