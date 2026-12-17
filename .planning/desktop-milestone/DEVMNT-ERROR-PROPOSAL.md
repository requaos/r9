# DEVMNT-ERROR — an Rerror is the caller's error, not a console line

Status: port/src change, NEEDS OWNER APPROVAL. Branch `proposal/devmnt-error-noise` (one commit on
a8807d0e, not merged). Diff: `.planning/desktop-milestone/DEVMNT-ERROR-kernel.diff` (`git apply`
on a8807d0e). It carries the port change, its tests, and the gate and userspace updates that
consume it. No QEMU run was made.

## Problem

port/src/devmnt.rs `check_reply` (about :994) and `check_reply_words` (about :1020) print
`devmnt: server error: <ename>` on the kernel console for every Rerror.

- `check_reply` covers open, create, read, write, stat, wstat, remove, clunk and version. It then
  returns the generic `Err("devmnt: server error")`, so the caller never sees the server's words.
- `check_reply_words` (walk) already returns the ename as `Words`, but it prints as well.

Effects:

- Console noise. Every `rc` exec that tries `./name` first prints `devmnt: server error: file does
  not exist` (H13). nix/gates/x64-venue-sig.py needs `DEVMNT_NOISE_RE` just to ignore it. On
  dev_gpu aarch64 each line is also mirrored to the screen through DRAW and LIVE_GPU (H26).
- Lost meaning. std reads the error kind off the message (libstd_r9 `decode_error_kind`). So
  `remove_dir` of a non-empty ramfs directory is `Uncategorized` and not `DirectoryNotEmpty`, and a
  rename clash is not `AlreadyExists`. The stdsuite test
  `limit_through_a_mount_a_file_server_s_error_is_not_its_own_words` pinned this as a kernel limit.

Harvey (sys/src/9/port/devmnt.c): `mountio`/`mountrpc` handle `case Rerror: error(r->reply.ename)`
(:752), and `mntversion` handles `if(f.type == Rerror) error(f.ename)` (:193). Nothing is printed,
and the server's string becomes the syscall's errstr.

## How r9 carries error strings

- Port `Result<T>` is `Result<T, &'static str>`. Every device op (namec dispatch → devmnt
  open/read/write/create/remove/wstat/stat/clunk) and the arch syscall layer use it:
  `err(proc, msg: impl Into<Words>)`, aarch64/src/syscall.rs:250, x86_64 :277.
- `errstr::Words` (Static or Owned, ≤ ERRMAX-1 bytes) is the owned form. Only namec and devmnt walk
  return it, and the syscall layer already copies it into `proc.errstr` whole
  (`set_errstr_words`).

So a walk refusal can already carry any server text. For every other RPC, full pass-through means
changing devmnt's ten op signatures, namec's dispatch, and every syscall arm that calls them to
`Result<_, Words>`. That is the broad change.

## The change (the smallest correct step)

- No console print on Rerror, in either function. The tag-mismatch and unexpected-type prints stay:
  those are protocol violations, not server answers.
- Walk (`check_reply_words`): the ename passes through whole, as before. A malformed Rerror
  (undecodable ename) is now `devmnt: server error` instead of `<malformed Rerror>`.
- Every other RPC (`check_reply`): `server_words(ename)` returns the server's words as a
  `&'static str` when they are in `SERVER_WORDS`, and `ESERVER` = `"devmnt: server error"`
  otherwise. `SERVER_WORDS` is an exact-match table of:
  - Harvey's port/error.h texts (the strings Plan 9 servers and exportfs of a Plan 9 kernel
    return);
  - lib9p srv.c's own errors;
  - the error constants of r9's file servers (ramfs, paqfs, fossilsrv, plumber, acme, exportfs).

  Exact match means a server cannot get arbitrary text into a static string, and there is no
  allocation, no leak and no lock. It covers every string std classifies (`does not exist`,
  `permission denied`, `file exists`, `directory not empty`, `is a directory`, and so on).
- `ESERVER`, `SERVER_WORDS` and `server_words` are `pub`, so tests and later callers can use them.

`debug=`: the flags parser lives in arch code (`aarch64/src/debugflags.rs`,
`x86_64/src/debugflags.rs`), with no port hook. The print is not diagnostic in Harvey either, so no
flag is added. A future `debug=mnt` would need a port-side flag hook on both arches. That is listed
below and not done here.

### Lock, IRQ and ABI notes

- No locks are added. `check_reply` runs on the RPC owner's thread, as before. A lookup is a linear
  scan of about 85 short strings, and it runs only on the error path.
- No error-string comparison in port or the arches depends on `"devmnt: server error"`. I grepped
  for `== "` and `Err("...") =>` matches. namec's `is_timeout_err` reads walk `Words`, which are
  unchanged. A server answering `interrupted` now yields `interrupted`. No syscall arm treats that
  string specially: the arch `"interrupted"` sites only produce it.

## What the rest (full pass-through) would take (not in the diff)

1. Change devmnt's op results (`open`, `create`, `read`, `write`, `remove`, `wstat`, `stat`,
   `clunk`) to `Result<_, Words>`, and namec's dispatch (`open_chan`, `pread`, `pwrite`,
   `remove_chan`, `wstat_chan`, ...) with them. Each arch syscall arm already accepts
   `impl Into<Words>` in `err()`, so the arch side is mostly `map_err` removal. It is several
   hundred lines across port and both arches, which is why it is a separate step.
2. Or use a bounded intern cache: leak each distinct ename once, at most N entries, into a ranked
   lock-protected set (ds/), so that `&'static str` can carry any text. This is smaller, but it is
   a leak by design, and a hostile server can fill it. It is not recommended over (1).
3. Optional `debug=mnt`: a port `devmnt::set_trace(bool)` hook, armed by both arches'
   debugflags, to bring the console line back for debugging.

## Consumers updated

- port/tests/devmnt_test.rs:
  - `devmnt_remove_refused_is_loud_and_leaks_no_fid` now expects `permission denied`, the fake's
    words;
  - `devmnt_wstat_refused_is_loud_and_leaks_no_fid` now expects `file already exists`;
  - new `an_rerror_is_the_server_s_words` covers listed and unlisted words, an embedded NUL, an
    empty ename, the table's uniqueness and ERRMAX bound, unlisted words through `devmnt::open`
    giving `ESERVER`, and a walk refusal keeping the server's words.
- gates/x86_64/std-r9.expect:
  - `fs-not-empty` now matches `directory not empty (os error N)`;
  - `fs-rename` now matches `file exists (os error N)`, ramfs's EEXIST;
  - the three comments that said the kernel prints a `devmnt: server error` line are removed or
    reworded.
- sys/src/libstd_r9/tests/stdsuite/fs.rs: the `limit_…` test becomes
  `through_a_mount_a_file_server_s_error_is_its_own_words`. It asserts `directory not empty` and
  `ErrorKind::DirectoryNotEmpty`. The stdsuite pin counts (`Pin::tests(600, 0, 149, 0, 15, 0)`)
  are unchanged, because it is still one test.
- sys/src/libstd_r9/README.md: the kernel-limit sentence is updated.
- nix/gates/x64-venue-sig.py `DEVMNT_NOISE_RE` and its test are left as they are. They only
  filter the old line, and they are still needed to classify captures from older kernels. With the
  diff the line no longer appears, so they are inert.
- No aarch64 expect, and no other gate, matches the console line. I grepped gates/ and nix/gates
  for `server error`.

## Verification done

On the branch (a8807d0e plus this commit):

- `cargo xtask test`: exit 0. 180 suites, 3639 passed, 0 failed. devmnt_test has 34 tests,
  including the new one.
- `cargo xtask clippy`: exit 0 for all four configurations:
  - default: 135 warnings;
  - `--arch aarch64 --config virtshell`: 110;
  - `--arch aarch64 --config virtdesktop`: 114;
  - `--arch x86-64 --config q35cpu`: 139.

  None falls on a changed line.
- The stdsuite change (`sys/src/libstd_r9/tests/stdsuite/fs.rs`) is a guest test. It is not built
  by `cargo xtask test`, so the std-suite gate is its check. `ErrorKind::DirectoryNotEmpty` has
  been stable since 1.83, so it builds on the pinned nightly.

## Recommended QEMU confirmation (after approval)

1. `std-r9` x86_64 (the fstest `fs-not-empty` and `fs-rename` stages, and the srvtest leg), and
   `std-suite` on both arches (the renamed stdsuite test).
2. `net-smoke` (x86_64 and aarch64): exportfs and import refusals, as a regression check.
3. One desktop evidence boot: grep the capture for `devmnt: server error` and expect 0.
4. The auth and cpu venue legs through `x64-venue-sig`: confirm that no
   `file-does-not-exist` cause is newly attributed.
