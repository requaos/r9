# Plan 09-19 — the std's service surface (`std::os::fd`, `std::os::r9`, `r9-9p`): summary

**Status (2026-12-08).**  Built and verified on the branch
`plan-09-19-os-fd` over `main` at `ba28971` (`origin/main` = `2c50c25`,
one records commit behind `main`, unpushed): five implementation commits
(`10794b4` to `3f6a2a2`) plus these records, touching **no kernel byte** (`git diff
ba28971..3f6a2a2 -- port/ x86_64/ aarch64/ riscv64/ crypto/ ds/` is empty).
Landed and pushed the same day at the owner's word (below).

**Landed (2026-12-08).**  At the owner's word ("land it and then push"): `main` fast-forwarded cleanly from `ba28971` to `256908f` — all six commits (`10794b4` to `256908f`) keeping their hashes, zero kernel bytes changed.  The full landing pass (`verify-all.sh` on `256908f` from clean worktree `wt-land-1301`, clippy baseline `ba28971`): 6 of 6 commits checked and built four ways (warnings `26/41/38/45`); clippy IDENTICAL ×4; host suite 1804/0/4 (`test-user`: cmdlib 21, rhello 8 + shell, wc 14 + shell, r9-9p 48); aarch64 host tests 124/0 and 147/0; both boot-tests (`q35cpu` 3 s, `virtpanic` 16 s); quick gate under KVM (180 s) and TCG (186 s); std gate 323 stages under KVM (172 s) and TCG (211 s); all 16 flake gates green (`sd-x64` 40 s, `sd-high-frames-x64` 41 s, `sd` aarch64 94 s); plus both swap gates green on `3f6a2a2` (`x64-swap` 42 s, `a64-swap` 68 s).  Pushed to `origin/main` with these landing records (including `ba28971`).  Next plan: Phase 6 plan 06-01 (factotum).

## Commits on `plan-09-19-os-fd` (over `main` at `ba28971`)

1. **`10794b4`** — *the overlay lint's signature directories and `std::os::fd`.*
   Widened `xtask/src/overlay_lints.rs` from `std/src/sys` to `std/src`,
   added `SIGNATURES` (`os/fd`, later `os/r9`) with
   `#![deny(unsafe_op_in_unsafe_fn)]` (D-22), added
   `std/src/os/fd/{mod,raw,owned}.rs` (upstream's types and traits over
   r9's floors), `rt::{adopt,borrowed,stdio_fd}`, backend accessors and
   conversions (`File`, `PipeReader`/`PipeWriter`, `ChildStdin`/`Stdout`/`Stderr`,
   stdio + locks, the three sockets, `IsTerminal`), edit #27 in
   `xtask/src/std_overlay.rs`, and the initial 10 checks of
   `examples/srvtest` in `xtask/manifests/amd64/chain.toml`.
2. **`7cb6173`** — *`std::os::r9`: the name space, a posted service, open flags and process groups.*
   Added `sys5` and `bind`/`unmount`/`mount`/`rfork_here`/`ORCLOSE` in
   `pal/r9/raw.rs`, `std/src/os/r9/{mod,fs}.rs` (`MountFlags`, `Rfork`
   without `RFPROC`, `bind`, `unmount`, `mount`, `rfork_self`, `post_service`,
   `OpenOptionsExt`, `PermissionsExt`), edit #28 in `std_overlay.rs`, and
   10 name-space checks in `examples/srvtest` (20 checks).
3. **`ce15ec9`** — *the fork, the wait, and the child's leave of its parent's arena.*
   Added `rt::FORK` / `rt::fork_under`, `alloc::left_the_parent` (the child
   detaches its parent's `shared` arena segment and resets its bookkeeping
   before any child code runs), `std::os::r9::{fork, wait, WaitMsg}`
   reusing `process/r9/waitmsg.rs`, added `os/r9` to `SIGNATURES`, and the
   two leading fork checks in `examples/srvtest` (22 checks).
4. **`437f24a`** — *`r9-9p`: the 9P2000 protocol library (`#![forbid(unsafe_code)]`).*
   New std library crate at `sys/src/libstd_r9/examples/r9-9p/` beside
   `cmdlib` (listed in `xtask/src/testuser.rs`'s `USER_CORES`), no external
   dependencies: `fcall` (`convM2S`/`convS2M`, all 27 types), `stat`
   (`convD2M`/`convM2D`/`statcheck`), `frame` (`read9pmsg`/`readn`, single
   write), and `serve` (lib9p's `srv()` without threads over `Handler`).
   48 unit tests keeping 78 of the donor's own answers in `tests/donor.txt`,
   pinned by two host oracles against Harvey's C as compiled.
5. **`3f6a2a2`** — *the service leg (`srvtest`, 28 checks) and leg 4k in the std gate.*
   Extended `examples/srvtest` with six mounted-service checks (an in-memory
   tree served via `r9_9p::serve` over `io::pipe()`, posted at `/srv/srvtest`,
   mounted on `/mnt`, read/written/created/removed/stat'd through `std::fs`,
   64 KiB each way — sixteen of the kernel's 4072-byte messages), tightened
   `ns-bind-after` to verify `/dev/null` survives `MAFTER`, and added leg 4k
   to `gates/x86_64/std-r9.expect` (+64 stages, 259 -> 323; tenth whole-capture
   count of 28 `ok` lines and 0 `FAIL`) and `nix/gates/std-r9-x64.sh`.

## Deviations from the approved plan (all reported to the owner)

1. **Default 1 (D-22) reshaped to signature directories.**  The plan proposed
   letting a non-floor file declare an `unsafe fn` signature under
   `#![forbid(unsafe_code)]`.  Rustc rejects the declaration itself under
   `forbid(unsafe_code)`, and a parent module's attribute reaches submodules.
   `xtask/src/overlay_lints.rs` instead defines `SIGNATURES = &["os/fd", "os/r9"]`:
   no unsafe operation (`block`, `unsafe impl`, `unsafe trait`, `extern` block)
   is permitted there; every file under a signature directory says
   `#![deny(unsafe_op_in_unsafe_fn)]` so rustc proves every signature's body
   contains no unsafe operation; and a signature directory declaring no
   signature fails the lint, reviewed like `FLOORS`.  No new floor module was
   added (`FLOORS` remains the five).
2. **`PermissionsExt` added beside `OpenOptionsExt` (`7cb6173`).**  What sets a
   mode should read one back; `os::r9::fs::PermissionsExt` exposes the mode word.
3. **`rt::fork_under` kept separate from `rt::fork_child` (`ce15ec9`).**  A child
   forked to stay in the image must detach its parent's shared allocator arena
   (`alloc::left_the_parent()`); a child forked to exec (`fork_child`) touches
   no heap before exec and releases `SG_CEXEC` segments automatically.  Keeping
   them distinct leaves the spawn path untouched.
4. **`read9pmsg` minimum message length (`437f24a`).**  The plan wrote "under 8";
   Harvey's `read9pmsg.c` checks `len <= BIT32SZ` (4 or less).  `r9-9p`
   matches the C as compiled.

## Findings for the kernel (observed, pinned as the kernel has them, none fixed here)

*(2026-12-08: findings 2, 3 and 4 are fixed by plan 13-01's deferred fix list — its
items 1, 5 and 6 — each red first against the pin below; the
`.planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/`
directory's `13-01-DEFERRED-SUMMARY.md`.  Finding 1 stands as recorded.)*

1. **`Chan::dup` is a value copy — offsets part after `dup(2)` (`10794b4`).**
   In `port/src/dat.rs`, `Chan::dup` copies the `Chan` value (including its
   offset), so a duplicated descriptor starts where the original stood and the
   two offsets then advance independently, where Plan 9 shares one offset
   (`#d/N` is the same dup).  Pinned in `fd-owned-clone-is-dup`; overlay docs
   no longer claim a shared offset.
2. **Union directory listing returns the head alone (`7cb6173`, `3f6a2a2`).**
   Deferred from plan 13-01, now pinned live in `ns-bind-after`: after
   `bind("#S", "/dev", MAFTER)`, `/dev/sdctl` opens and `/dev/null` remains
   openable, while `read_dir("/dev")` lists 12 entries with `[]` from `#S`.
3. **A mount leaves only by its mount point (`3f6a2a2`).**
   `unmount(Some("/srv/srvtest"), "/mnt")` fails with
   `unmount: name not in union (os error 6)` and `/mnt/hello` still serves the
   tree (`Pgrp::unmount` in `port/src/pgrp.rs` matches `e.to` alone, not the
   mounted pipe `mchan`, unlike the donor's `cunmount`).  Pinned in
   `srv-unmount-by-name`; `unmount(None, "/mnt")` removes the mount.
4. **The kernel holds its end of a mounted pipe past the unmount (`3f6a2a2`).**
   In `port/src/devmnt.rs` (`fversion`), `io_r` and `io_w` hold two `Chan::dup`s
   of the pipe end inside `Mnt`, and `set_shared_mnt_session` parks `Arc<Mnt>`
   on `Pipe::mnt_session[side]` (`port/src/devpipe.rs`), which nothing clears on
   unmount.  After `unmount(None, "/mnt")` and dropping both the `/srv/srvtest`
   posting and the user's pipe end, `/srv/srvtest` disappears while five seconds
   on the server's `read` has still not returned (`srv-the-end`; also measured
   at 20 seconds).  The server thread is therefore detached rather than joined.
5. **Other recorded kernel/donor facts:**
   - The kernel's descriptor table holds 32 slots (`MAX_FDS`), answering
     `open: no free fd`.
   - The donor's `ramfs` masks a new file's mode by its parent directory's
     (root `0775`, so unasked `0666` becomes `0664`), while `#s` preserves the
     bits it is given (`0666` unasked, `0600` for `post_service`).
   - One-off during step 3 host testing: `xtask::image::tests::ndb_template_strips_the_named_rows_and_substitutes_the_seam_values`
     hit `ETXTBSY` (`Text file busy (os error 26)`) on its own scratch
     `fake-mkpaqfs` script, then passed three times running and in all clean
     verifications; not in 09-19's code, noted for the owner.

## `r9-9p` against the donor as compiled (`437f24a`)

Two host oracles drove Harvey's C (`convM2S.c`, `convS2M.c`, `convD2M.c`,
`convM2D.c`, `statcheck.c`, `read9pmsg.c`; and lib9p's `srv.c`, `fid.c`,
`req.c`, `intmap.c`, `mem.c`, `util.c`) compiled verbatim with gcc against
`r9-9p`:

- **Codec oracle:** **516,929 cases, 0 differences** (A 864, B 3,874,
  C 3,786, D 768, E 90, F 280,000, G 2,100, H 21, L 59 refused by Rust where
  the donor truncates 16-bit lengths, Z 180 strings with interior NULs, S
  222,035 stat records — 305 undersized buffers written not at all by Rust
  where the donor writes the size and returns 2 — R 3,152 `read9pmsg` cases).
- **Serve oracle:** **64,190 conversations across 4 server profiles,
  0 differences** (48,600 to end of file with identical bytes and
  fid counts; 15,469 donor deaths — 13,163
  `abort` on replies exceeding negotiated `msize`, 2,306
  `respond` `assert(0)` on reply types sent as requests — with identical wire
  bytes and Rust ending by error; 4 reads under
  `msize < 24`; 91 donor `strdup(NULL)` faults on walk from
  an auth fid; 26 self-flushes).
- **Donor quirks caught by the oracle:** `write on fid with open mode 0x%ux`
  prints decimal followed by literal `x` (`0x4294967295x`); an empty `Twstat`
  stat buffer decodes as zeroed `Stat` and fails as `wstat -- attempt to change
  type`; a `Tattach` with `afid == fid` succeeds the afid lookup because
  `allocfid` runs first; `read` under `msize < 24` gets `msize - (HEADER_LEN + 4)`.
- **Documented divergences:** 16-bit length overflows refused (59 cases);
  undersized stat buffer left untouched (305 cases); strings preserve interior
  NULs (180 cases); stream I/O errors returned rather than mapped to EOF;
  donor crashes/faults/silent drops become `Err` after clunking all live fids;
  `Tflush` of itself answered; walk from an auth fid clones empty `uid`;
  `Tread` under `msize < 24` bounded to reply room; `Handler::{attach, walk1,
  read, write}` have no defaults.

## Detached-thread reading for plan 06-01 (scratch, not staged)

Measured in a KVM boot (`target/ap-debug/p9-19/detach-probe/serial.log`): a
detached `std::thread` **outlives `main`** on r9.  `main` (pid 8) returned and
`rc` prompted `% `; the detached thread (pid 9) ran five 400 ms ticks,
allocated on the shared heap, wrote `/tmp/detach-alive`, and exited cleanly
(`process 9 exited: ""`) with unchanged heap (2,400,256 bytes).

## Verification (every commit from a clean worktree, `wt-land-1301`)

| Commit | `xtask check` | `xtask test` (passed/failed/ignored) | Clippy (4 legs vs `ba28971`) | Guest gates |
|---|---|---|---|---|
| `10794b4` (S1) | rc=0 | 1756/0/4 | IDENTICAL ×4 | `std-kvm` 259 stages (192 s), `std-tcg` 259 stages (237 s) |
| `7cb6173` (S2) | rc=0 | 1756/0/4 | IDENTICAL ×4 | `std-kvm` 259 stages (172 s), `std-tcg` 259 stages (208 s) |
| `ce15ec9` (S3) | rc=0 | 1756/0/4 | IDENTICAL ×4 | `std-kvm` 259 stages (169 s), `std-tcg` 259 stages (206 s) |
| `437f24a` (S4) | rc=0 | 1804/0/4 | IDENTICAL ×4 | host-only crate (+48 tests); no image change |
| `3f6a2a2` (S5, tip) | rc=0 | 1804/0/4 | IDENTICAL ×4 | `std-kvm` 323 stages (173 s), `std-tcg` 323 stages (211 s), `swap-x64` (42 s), `swap-a64` (68 s), `sd-x64` 80 stages (42 s), `sd-high-frames-x64` 88 stages (42 s) |

- **Mutations caught (17 total, every one applied, built, caught, restored; `09-19-RED.log`):**
  1 arena hazard mutation (`fork-arenas-apart`); 4 `r9-9p` codec mutations;
  7 `r9-9p` serve mutations; 5 guest mutations (`OwnedFd::drop`, `try_clone`,
  `post_service` without `ORCLOSE`, `post_service` with newline, `ns_bind_after`
  under `MREPL`), followed by a green clean control (`srvtest: PASS 28 checks`).
- **Formatting:** `rustfmt --check` hunk counts across all 22 Rust files touched
  by `ba28971..3f6a2a2` added 0 hunks (`std_overlay.rs` stays at base's 7).
- **Unsafe audit:** overlay totals moved from 72 blocks / 28 fns / 6 impls / 1
  extern block to **82 blocks / 37 fns / 6 impls / 1 extern block** (+10 blocks in existing floors, +1 `sys5` in `raw.rs`, +8 `unsafe fn` signatures in `SIGNATURES`); `r9-9p` is `#![forbid(unsafe_code)]`; `srvtest` has 4 `unsafe` blocks (calling `fork`, `borrow_raw`, `from_raw_fd`); 0 kernel sites changed.
