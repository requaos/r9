# Plan 09-07 — std::fs, std::io and paths over Plan 9 files: summary

**Status (2026-12-04): EXECUTED and committed on `main`, not pushed —
two commits after `697211a` (`3ec83fc` the backend, `68df1f0` the leg),
this plan's records (`c343c05`), and the repair its verification forced
(`056bf9c`, the overlay's lint locks).  No kernel file changed.  STD-02
carries a Progress note on its line and is not ticked: the tick is the
owner's, as STD-K05's was.**

## What was built

- **The fs backend** (`…/sys/fs/r9.rs`, new, 807 lines,
  `#![forbid(unsafe_code)]`), reached through the applier's tenth
  dispatch edit (`sys/fs/mod.rs`'s r9 arm):

  | `std::fs` | on r9 | note |
  |---|---|---|
  | `File::open`, `OpenOptions::open` | `open(2)`, `create(2)` | `create` is the kernel's open-or-create (an existing file is truncated unless OEXCL), so the backend keeps std's meanings itself: `.create(true)` opens and creates only on not-found, `.truncate(true)` creates, `.create_new(true)` creates with OEXCL |
  | `read`, `write`, `write_all` … | `pread`, `pwrite` at offset −1 | −1 is the stream |
  | `seek` | `seek(2)`, the result written into a caller's `u64` | bases 0, 2, 1 for Start, End, Current |
  | an append handle | a seek to the end before each write | needs a seekable file |
  | `metadata` | `fstat(2)` | the record decoded in the overlay |
  | `read_dir` | open OREAD, `fstat` to require a directory, `pread` 8 KiB at a time | an entry carries its own record: its `metadata()` and `file_type()` make no second call |
  | `create_dir` | `create(OREAD\|OEXCL, DMDIR\|0o755)` | a directory that exists is refused |
  | `remove_file`, `remove_dir` | `remove(2)` | the same call: the kernel decides |
  | `rename` | `stat`, the record rebuilt with the new last element, `wstat(2)` | refused today: no device implements `wstat` |
  | `canonicalize` | open OREAD, `fd2path(2)`, `resolved` | below |
  | `copy` | `io::copy`, the source's `0o777` in the create's perm | |
  | `set_permissions` (path and handle) | `wstat`, `fwstat` | refused today |
  | `exists`, `try_exists` | `stat` | |
  | `try_lock`, `set_len` on a handle, `set_times` | — | `Unsupported` |
  | `hard_link`, `symlink`, `readlink` | — | upstream's `unsupported.rs` by path: Plan 9 has neither |

  The stat(5) record: 41 fixed little-endian bytes (`size[2] type[2]
  dev[4] qid.type[1] qid.vers[4] qid.path[8] mode[4] atime[4] mtime[4]
  length[8]`), then `name`, `uid`, `gid`, `muid`, each by a 16-bit
  length.  A directory read returns whole records; a buffer that is not
  a whole one is `InvalidData`.  `FilePermissions::readonly()` reads
  `0o200`; `set_readonly` writes `0o222`.  `Metadata::modified()` and
  `accessed()` are the record's seconds over the epoch (the backend's
  time type until plan 09-10); `created()` is unsupported.  A file is a
  directory by DMDIR and a file otherwise — r9 has no symbolic link, so
  `is_symlink()` is false and `symlink_metadata` is `metadata`.

- **The floors** (`…/sys/pal/r9/`): `raw.rs` gains `sys3` and ten
  wrappers — `chdir`, `dup`, `create`, `fd2path`, `remove`, `seek`,
  `stat`, `fstat`, `wstat`, `fwstat` — the path's longest length
  (`PATHMAX`, 16 KiB) and `name`, the NUL form every name-taking call
  checks (`open` and `segattach` take it too now).  `mod.rs` gains
  `named` (a path to its NUL bytes, an interior NUL the error it is on
  every platform) and `fd2path` (the kernel's name, cut at its NUL, the
  empty name of the root given as `/`).

- **Paths** (`…/sys/pal/r9/os.rs`): `getcwd` opens `.` and asks its
  name — Plan 9 has no syscall for it; the donor's `getwd` does the
  same — and `chdir` is the syscall.  `temp_dir` (`/tmp`) and
  `home_dir` (none) were the first plan's.

- **`std::io`**: the error kinds read off the kernel's words —
  `file exists` is AlreadyExists beside `already exist`; `directory
  opens` is IsADirectory beside `is a directory`; `negative offset`
  InvalidInput; `stream device` NotSeekable; `not empty`
  DirectoryNotEmpty; `not implement` and `has no create` Unsupported.
  `IsTerminal` (`…/sys/io/is_terminal/r9.rs`, new, forbidding unsafe)
  is an `fd2path` against the console's names.  std gives the trait to
  seven types and hands each to the backend as it is; an `AsFd` would
  be the way to a descriptor, and r9's std has no `std::os::fd` (below)
  — so each of the seven names its descriptor through a crate-private
  `Console` trait.  `io_slice` is upstream's `unsupported.rs` by path
  (edit eleven), `IoSlice`'s `Deref` being unconditional in `io/mod.rs`.

- **The applier** (`xtask/src/std_overlay.rs`): nine dispatch edits,
  twelve now.  Each new one is anchored on a neighbouring arm's text
  (the fs arm on the vexos arm and the dispatch's closing brace,
  io_slice on the uefi arm through `mod is_terminal {`, is_terminal on
  the motor arm through `mod kernel_copy;`), and a new test stacks every
  anchor of a file between a `before`, a `between` and an `after`, so
  the tests prove the anchors of one file do not overlap.

- **The leg** (`68df1f0`): the example `fstest` (723 lines) and its
  eighteen stages in the std gate; the venue (below).

## The venue, measured

The chain image's `/tmp` is a directory of paqfs, which has no create
(`rc: can't open: namec: device has no create`, 2026-11-28), so the leg
needed a 9P-served directory it can create in.  **ramfs** — Harvey's
in-memory file server — joins the chain manifest as a Harvey member
(`/amd64/bin/ramfs`; the services and auth images stage it as
`hramfs`).  Run bare, it mounts itself on `/tmp`; the gate types `ramfs`
before `/bin/fstest`.  It is no member of Harvey's chain bake, so
`cargo xtask image --image chain --compare-reference` — a check run by
hand, by no gate — names it `added`.  Deliberate: an r9 venue member.

Other facts the plan measured in the guest, on `697211a`'s kernel:

- The standard streams are `/dev/cons` to `fd2path`.
- ramfs stamps real mtimes (about 1.796e9 s on 2026-12-04); the kernel's
  devices say 0.
- `/dev/./pid` gives `/dev/pid`; the root gives the empty name.
- A non-empty directory's removal, a rename, a permission change: each
  refused — the first by words that do not say why (finding 1), the
  other two by the kernel's own `wstat: device does not implement wstat`
  (the limits below).

## The RED, kept (`09-07-RED.log`)

The overlay as it stood at `697211a` — none of the plan's files — with
the plan's two manifest entries.  In the guest under KVM: `fstest: open
/tmp/no-such-file: operation not supported on this platform`, then
`fstest: FAIL open-missing: kind Unsupported, want NotFound`.  The first
check's expectation of the kernel's words was corrected at GREEN (`the
kernel's are "namec: does not exist"`); the log's header says so.

## Verification

On the final sources — after the two backends' `#![forbid(unsafe_code)]`
and the formatting:

- The std gate, sixty-four stages (forty-six + eighteen), by `nix run
  .#boot-r9-std-x64`: **KVM twice, TCG once** — `fstest: PASS 32
  checks` each time, the whole capture counted (32 `ok` lines, no
  `FAIL`).
- The chain image changed, so its other gates — on the sources before
  the two `#![forbid(unsafe_code)]` attributes and the formatting, which
  change no instruction's meaning: smoke-x64 KVM 38 stages, TCG 38, TCG
  at `-smp 1` 37, TCG with AVX2 38; the x86_64 swap gate under KVM 36.
  On the final sources the smoke gate under KVM once more, 38; the
  others were not run again.
- Host: `cargo xtask test` 1,555 passed, 0 failed, 4 ignored (the
  applier's anchors and file list among them); clippy over xtask with no
  finding in `std_overlay.rs`.
- `3ec83fc` alone builds from a clean worktree: `cargo xtask std
  --arch x86-64 --program rhello` there, rc 0.
- UNSAFE-AUDIT: the userland table's `raw.rs` row 12 → 22 blocks, 8 →
  9 unsafe fns; the forbid row gains the two backends; a "Filesystem
  delta" section.

## Findings for the kernel (none fixed — `port/src` is diff-first)

1. **A file server's reason does not reach the program.**
   `port/src/devmnt.rs:622-629`: a `Rerror` from the server is printed
   on the console (`devmnt: server error: <ename>`) and the syscall
   returns the fixed `devmnt: server error`, because the kernel's
   `Result<T, &'static str>` cannot carry the server's string.  Plan 9
   relays the server's own words (`remove /tmp/fstest.full` would say
   `directory not empty`).  So `std::io::Error` cannot show a file
   server's reason, and no kind can be read off it: the leg pins the
   refusal and that the directory stays, not the kind.  The console line
   was the loud substitute (`check_reply`'s doc: "Rerror maps to a loud
   errstr with the server's ename on the serial log"), and it costs:
   216 lines in this leg's capture alone.  Every create of a new file
   through a mount is one: the kernel's own `create` probes the final
   component by a walk first and creates on any error
   (`x86_64/src/syscall.rs:1619`, `aarch64/src/syscall.rs:1857` — the
   donor's Acreate shape), so the server's "file does not exist" is a
   reply the kernel asked for — 200 of the 215, from the `dir-many`
   check's `fs::write`s.  The last is `directory not empty`.  The
   overlay's open-first for `.create(true)` would cost the same line for
   a new file; the one check that uses it opens a file that exists.
2. **`fd2path` loses the device of a name walked from a device root.**
   `#c/pid` is `/pid` and `#c/cons` is `/cons` — names that do not walk
   again.  The leg pins `#c/pid` → `/pid` and `/dev/pid` → `/dev/pid`.
   `is_terminal` carries `/cons` beside the name that fixes this will
   give.
3. **`..` is the file server's own through a mount.**
   `port/src/namec.rs:266`: the kernel does not walk `..` through its
   devices, and through a mount the server resolves it.  ramfs's root is
   its own parent, so `/tmp/..` is ramfs's root and not `/`.  The leg
   pins both (`chdir /tmp/..` then `current_dir()` = `/tmp/..`;
   `canonicalize("/tmp/..")` = `/tmp/..`).

Finding 3 forced the one design the plan had left open.  A `canonicalize`
that only cleans lexically was written first, and a raw probe
(`fd2path` of `/tmp/../tmp`) showed the result names a directory that
does not exist.  `resolved` cleans lexically and keeps the cleaned name
only when its file is the file the kernel walked — `stat` of both, the
records' `dev` and `qid` (bytes 4..21) equal; otherwise the kernel's own
name is the answer.  Two `stat`s a `canonicalize`.

## Limits, recorded

- `rename`, `set_permissions` and `set_times` answer the kernel's `wstat`
  refusal (`Unsupported`).  Every device refuses `wstat` today, so this
  is a kernel-wide limit, not the overlay's; the requirement's text does
  not name rename, and the plan's risk section foresaw it.
- DMAPPEND and DMEXCL: recognised in the bits — the constants, `Debug`'s
  names, kept whole in a permission word — and nothing can ask for them.
  `OpenOptions` has no field for Plan 9's file modes, and without a
  `std::os::r9` module there is no `OpenOptionsExt` to carry one.  The
  plan's truth says "refused in OpenOptions"; there is nothing to
  refuse.  The kernel defines neither bit (grep: DMDIR alone).
- No truncate of an open handle, no file locks, no `created()` time, no
  hard or symbolic links.
- An append handle needs a seekable file (a seek to the end before each
  write); `canonicalize` opens for reading; `fs::copy` carries the
  permission bits in the create and ignores the refused `fwstat` that
  follows.
- A directory's removal and a rename depend on the kernel's words, which
  today hide the server's (finding 1).

## What differs from the plan

- `sys/fs/mod.rs` and `sys/io/mod.rs` are the applier's dispatch edits,
  not files in the tree — the overlay's method since plan 09-01.
- The plan's artifact "fd2path and the Dir decoder" in `pal/r9/`: the
  decoder is `fs/r9.rs`'s (`record`), where its one reader is; `fd2path`
  is the pal's.
- `raw.rs` grew by a third wrapper form and ten calls; the plan's
  `files_modified` did not list it.
- ramfs in the chain image (the venue).
- **No `std::os::fd` in this plan.** Enabling the module needs about
  twelve more dispatch edits, most of them temporary exclusions of the
  net and pipe types until plans 09-11 and 09-12; the plan that first
  needs `OwnedFd` takes it.  Until then `IsTerminal` goes through
  `Console`.

## Found while verifying: the overlay's lints were never enforced (`09-07-LINTCAP.log`)

This summary's first draft said the two new backends hold no `unsafe` and
carry `#![forbid(unsafe_code)]`, and a check was made of what the build
does with that attribute.  **Nothing.**  cargo compiles every crate
`-Zbuild-std` rebuilds with `--cap-lints allow` — the rustc commands
`cargo rustc … -v` prints carry it, `std`, `core` and `alloc` alike —
and under that cap no lint fires from any source: a probe with a
deliberate `unsafe { 0 }` appended to `fs/r9.rs` (the attribute at its
line 27) and an undocumented block appended to `raw.rs` built clean, rc
0, `rhello.aout` written.  On one file, `rustc --cap-lints allow`
silences a `#![forbid(unsafe_code)]` and a command-line `-F unsafe_code`
alike.  So since plan 09-01 the overlay's eight
`#![forbid(unsafe_code)]` and three `#![deny(undocumented_unsafe_blocks)]`
have been declarations: counted by the audit's grep, never read by the
compiler.  A second defect under the first: `undocumented_unsafe_blocks`
is not a rustc lint at all — it is clippy's, the kernel's lint legs'
(`clippy::undocumented_unsafe_blocks`), and rustc answers `unknown lint`
to it — and two overlay files spell it `undocumented_unsafe_code`, which
is nothing.

What the cap hid, by one build with it lifted (a scratch wrapper in a
scratch worktree; nothing of it is committed):

- three errors, by std's own crate attribute `#![deny(fuzzy_provenance_casts)]`
  (`library/std/src/lib.rs:248`), against integer-to-pointer casts in
  the overlay — `alloc/r9.rs:60` (the new span's base out of the break),
  `rt.rs:61` (`argv` out of its atomic), `thread_local/key/r9.rs:64` (a
  value out of the table);
- twenty-one warnings: the five unknown lints, two unused imports
  (`Ordering` in `r9err.rs`; `Dir` in `fs/unsupported.rs`, which this
  plan mounts by path), an unnecessary `unsafe` block
  (`alloc/r9.rs:46`), `page_size` never used, and the floors built ahead
  of their plans and not used yet (`sys0`, `rfork`, `await_child`,
  `segattach`, `segdetach`, `segfree`, `OTRUNC`, `AWAIT`, the rfork and
  segattach numbers).

What stands: the audit's counts are greps, and they are right — no
`unsafe` is in a file that forbids it; the three casts are a policy of
std's own (for Miri's strict mode and CHERI), not a defect on this
machine.  UNSAFE-AUDIT's userland section carries the correction.

The repair is `056bf9c`, its own commit after these records, before
plan 09-08 adds to the floors:

- **rustc's lints, enforced by the build.**  `cargo xtask std` sets
  `RUSTC_WRAPPER` to the xtask binary, and the wrapper drops
  `--cap-lints allow` from the `std` crate's command alone
  (`xtask/src/std_build.rs`: `uncapped`, `wrap_rustc`, two tests); every
  other crate's command is passed on as cargo wrote it.  With it the
  probe is `error: usage of an `unsafe` block` — the level defined by
  the file's own `#![forbid(unsafe_code)]` — and a deliberate
  integer-to-pointer cast in `raw.rs` is `error: strict provenance
  disallows casting integer`.
- **the SAFETY rule, by `cargo xtask test`** (`xtask/src/overlay_lints.rs`,
  six tests): a file that holds `unsafe` is one of the five named floors,
  a floor that holds none fails, every other file forbids `unsafe`, and
  every `unsafe` block, function, impl, trait or extern block has a
  `// SAFETY:` comment above it, or a `# Safety` section.
- **the overlay clean under the lifted cap** (no warning from `std`):
  `argv` and the key table's values are pointers now, not addresses cast
  back; the allocator's new span is converted by
  `ptr::with_exposed_provenance_mut` (memory no pointer of this program
  has seen, as std's xous, solid and motor backends convert what their
  kernels hand back); the five unknown lints are gone;
  `(&raw const _end).addr()` needed no `unsafe` block; the `GlobalAlloc`
  impl and its four methods have their comments where the rule reads
  them; `r9err.rs` imports `Ordering` once; `raw.rs` allows dead code at
  the module and says why (its wrappers are built ahead of the plans
  that call them, and a raw program includes the file by path).
- **verified**: the std gate's 64 stages under KVM and under TCG, the
  smoke gate's 38 under KVM, `cargo xtask test` 1,563 passed, 0 failed,
  4 ignored (eight new), the commit built from a clean worktree.

## Open

- A push of the two commits and these records needs its word; CI runs the
  std gate with its eighteen new stages.
- STD-02's tick: the owner's.  What stands between the Progress note and
  Done is the owner's reading of the recorded limits; the suite covers
  the backend again in plan 09-13, and aarch64 is plan 09-14's.
- The three kernel findings: the owner's to weigh (a `port/src` diff
  needs approval).
- rhello's unused-import warning (`BufRead`) predates this plan.
- **Formatting — a correction (2026-12-04).**  This list first said
  `rustfmt --check` was clean on every file the plan touched.  That
  check had not run: `rustfmt` was not on the shell's PATH, and a command
  that fails was counted as zero diffs.  Run for real — the devshell's
  `rustfmt`, the repository's `rustfmt.toml`: every line the plan wrote
  is clean; four files it touched carry drift that predates the plan, on
  lines the plan did not write, the same counts at `697211a` —
  `xtask/src/std_overlay.rs` 7, `xtask/src/std_build.rs` 5,
  `io/error/r9.rs` 1, `pal/r9/rt.rs` 1 — and were left alone.  (The
  repository's repo-wide `cargo fmt --check` is a recorded deferred
  item.)
