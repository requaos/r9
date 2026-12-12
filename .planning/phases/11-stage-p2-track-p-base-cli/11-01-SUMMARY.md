---
phase: 11-stage-p2-track-p-base-cli
plan: 01
subsystem: std-overlay
tags: [r9, libstd_r9, stat, metadata, exec, notes, 9p, stdsuite]

requires:
  - phase: 09-milestone-std-libstd-r9-native-standard-library
    provides: the overlay's floors (raw, rt, os), the stdsuite, the suite gate
  - phase: 13-phase-13
    provides: the mount table, the union listing, the copy engine the tools rest on

provides:
  - "std::os::r9::fs::MetadataExt and Qid over a FileAttr that keeps the stat record's owners"
  - "std::os::r9::exit(&[u8]) — the donor's exits, the status as a message"
  - "std::os::r9::process::CommandExt::exec — in-process exec with no descriptor sweep and no note group"
  - "std::os::r9::note::on_note — the process's one handler, NCONT/NDFLT, the std's wake note answered first"
  - "std::os::r9::mount's aname as bytes (impl AsRef<[u8]>)"
  - "the guest stdsuite pins for all five, and 11-01-DIFF.patch as the overlay half's one diff"

affects: [11-02, 11-03, 11-04, 11-05, 11-06, 11-07, 11-10, 11-11, 11-12]

actuals:
  tokens: 13644
  tasks: 3
  commits: 6

tech-stack:
  added: []
  patterns:
    - "a stat(5) record decoded whole: fixed part, name and owners, every length bounded"
    - "a public enum in os/r9 with the floor holding only a fixed-signature thunk"
    - "an in-process exec that applies only what the caller set"

key-files:
  created:
    - sys/src/libstd_r9/overlay/files/std/src/os/r9/process.rs
    - sys/src/libstd_r9/overlay/files/std/src/os/r9/note.rs
    - .planning/phases/11-stage-p2-track-p-base-cli/11-01-DIFF.patch
    - .planning/phases/11-stage-p2-track-p-base-cli/11-01-RED.log
  modified:
    - sys/src/libstd_r9/overlay/files/std/src/sys/fs/r9.rs
    - sys/src/libstd_r9/overlay/files/std/src/os/r9/fs.rs
    - sys/src/libstd_r9/overlay/files/std/src/os/r9/mod.rs
    - sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/os.rs
    - sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/raw.rs
    - sys/src/libstd_r9/overlay/files/std/src/sys/process/r9.rs
    - sys/src/libstd_r9/tests/stdsuite/os_r9.rs
    - sys/src/libstd_r9/tests/stdsuite/process.rs

key-decisions:
  - "FileAttr keeps the record's owners (option A: drop Copy, keep Clone); B (re-stat) and C (DirEntryExt) refused"
  - "The note handler is read from an OnceLock (one atomic load, no lock in the interrupted thread); the floor stores only a thunk of one fixed type"
  - "The floor's fn-pointer conversion stays in raw.rs; #[stable] cannot appear there (raw.rs is included by path in raw programs), so the public Action lives in os/r9/note.rs"
  - "A stat whose owner tail runs past the record is InvalidData, pinned through a hand-built 9P server, not a unit test of the private decoder"

patterns-established:
  - "A guest pin that needs a server: a pipe, post_service, mount, and a thread answering hand-built 9P frames"
  - "A seam's public type lives in os/r9 (stable); the floor takes a fixed-signature thunk"

requirements-completed: []
# The plan's `requirements` (CLI-01..CLI-06) name the seams' consumers: each stays Pending in
# REQUIREMENTS.md until its tool plan (11-02..11-12) lands — this plan ships only what they compile
# against, so ticking them here would mark a tool "runs as a Rust binary" before it exists.

coverage:
  - id: D1
    description: "std::os::r9::fs::MetadataExt answers dev, qid, mode, length, atime, mtime, type_, uid, gid and muid from one Metadata; a directory entry's owners cost no second stat"
    requirement: CLI-06
    verification:
      - kind: e2e
        ref: "guest stdsuite: os_r9::metadata_ext_answers_the_record_s_fixed_fields, os_r9::metadata_ext_answers_a_ramfs_file_s_record, os_r9::a_directory_entry_answers_its_name_and_its_owners_in_one_pass"
        status: pass
      - kind: e2e
        ref: "guest stdsuite: os_r9::a_stat_record_that_is_not_one_is_invalid_data (hand-built 9P server)"
        status: pass
    human_judgment: false
  - id: D2
    description: "std::os::r9::exit(&[u8]) ends the process with the message as its status, read back byte-for-byte by wait()"
    requirement: CLI-01
    verification:
      - kind: e2e
        ref: "guest stdsuite: process::a_message_exit_is_the_child_s_status"
        status: pass
    human_judgment: false
  - id: D3
    description: "std::os::r9::process::CommandExt::exec replaces the process, returns the kernel's reason on failure, sweeps no descriptor at 3+, changes no note group, applies cwd"
    requirement: CLI-01
    verification:
      - kind: e2e
        ref: "guest stdsuite: process::exec_replaces_the_process_with_the_program_it_names, process::exec_leaves_a_descriptor_at_three_or_above_open, process::exec_applies_the_command_s_directory_and_leaves_the_parent_s, process::a_failed_exec_returns_the_kernel_s_reason_and_the_child_lives"
        status: pass
    human_judgment: false
  - id: D4
    description: "std::os::r9::note::on_note installs the one handler; Continue/Default are NCONT/NDFLT; the std's wake note is answered before the handler; the seam never prints"
    requirement: CLI-01
    verification:
      - kind: e2e
        ref: "guest stdsuite: os_r9::a_note_reaches_the_installed_handler_and_continue_goes_on, os_r9::a_default_handler_ends_the_process_with_the_note_as_its_message, os_r9::a_timed_park_s_wake_note_is_answered_before_the_handler"
        status: pass
    human_judgment: false
  - id: D5
    description: "mount's aname travels as bytes (impl AsRef<[u8]>)"
    requirement: CLI-03
    verification:
      - kind: e2e
        ref: "guest stdsuite: os_r9::a_stat_record_that_is_not_one_is_invalid_data mounts with an &str aname; srvtest (nix run .#boot-r9-std-a64) mounts with \"\" and \"srvtest\""
        status: pass
    human_judgment: false
  - id: D6
    description: "The whole suite gate is green on both architectures and 11-01-DIFF.patch is one overlay+tests diff"
    verification:
      - kind: other
        ref: "nix run .#boot-r9-std-suite-a64 — blocked at fs::a_path_past_2048_characters_is_made_walked_and_opened (deep-path stat wedge; reproduced with the base overlay)"
        status: fail
      - kind: other
        ref: "nix run .#boot-r9-std-suite-x64 — pending at landing: venue x86_64 (CI or the owner's Linux host)"
        status: unknown
      - kind: other
        ref: "11-01-DIFF.patch: 10 files, all under sys/src/libstd_r9/{overlay,tests}; the path guard names 0 kernel-side paths"
        status: pass
    human_judgment: true
    rationale: "The aarch64 suite gate cannot complete on this host for a pre-existing reason (a deep-path stat wedge that the base image reproduces), and the x86_64 venue is not this host's; the owner must run the x86_64 leg and re-run the aarch64 gate when the wedge is fixed."

# Metrics
duration: 1h32m
completed: 2026-12-12
status: complete
commits: 7
plan_head_before: 12bee7fd00bc7f33142add88ca4ebce853c0010b
plan_head_after: 47f7d1eb
---

# Phase 11 Plan 01: libstd_r9 seams Summary

**The five seams every Phase 11 tool compiles against — `MetadataExt` over a stat record that keeps its owners, `exit(&[u8])`, `CommandExt::exec`, `note::on_note`, and a byte `aname` — pinned in the guest and shown as one overlay diff.**

## Performance

- **Duration:** 1h 32m
- **Started:** 2026-12-12T01:32:28Z
- **Completed:** 2026-12-12T03:04:08Z
- **Tasks:** 3
- **Files modified:** 13 (8 overlay, 2 stdsuite, RED log, DIFF patch, summary)

## Accomplishments

- **`std::os::r9::fs::MetadataExt` and `Qid`.** `FileAttr` now keeps the stat(5) record's variable tail — uid, gid and muid as `OsString`s — so `ls -l/-q/-m/-s/-t/-u` answer from one `Metadata`; `DirEntry::metadata()` clones the record the directory read already holds (no second stat). `record()` decodes name and owners with every length bounds-checked; a tail that runs past the record is `InvalidData`, pinned by a hand-built 9P server over a pipe.
- **`std::os::r9::exit(&[u8])`.** `exit`'s first half (family threads ended, descriptors released) then `raw::exits(message)`: the donor's `exits`, the status as a message `wait()` reads back byte-for-byte.
- **`std::os::r9::process::CommandExt::exec`.** In-process `exec(2)` that builds everything before the call, dups only the streams the caller set, applies cwd/env, returns the kernel's reason on failure — and never sweeps descriptors 3+, never joins a note group (proved by a child that execs `/bin/cat /fd/N` on a descriptor opened before the fork).
- **`std::os::r9::note::on_note`.** The process's one handler. The std's wake note is answered `NCONT` before the handler is consulted; `Continue`/`Default` are `NCONT`/`NDFLT`; a `Default` handler ends the process with the note as its status. The seam never prints — 11-11's `dotrap` will.
- **`mount`'s `aname` as bytes.** `impl AsRef<[u8]>`: a word that is not UTF-8 reaches the kernel unchanged; every string literal still compiles.
- **One owner-visible diff** (`11-01-DIFF.patch`, 54,574 bytes): 8 overlay files and 2 stdsuite files, no kernel-side path, no `Cargo.lock` change, no new floor.

## Task Commits

Each task was committed atomically (RED first, then the seam):

1. **Task 1: the stat record's owners and `MetadataExt`**
   - `a40c0ec2` (test) — the stdsuite pins
   - `3f097c4d` (feat) — `record()` whole-record decode; `FileAttr` owners; `MetadataExt`/`Qid`
2. **Task 2: `exit(&[u8])`, `CommandExt::exec`, byte `aname`**
   - `d2a64490` (test) — the exit/exec/mount pins
   - `2258189e` (feat) — the three seams
3. **Task 3: `note::on_note`**
   - `9ef498fc` (test) — the three note pins
   - `47f7d1eb` (feat) — `Action`, the OnceLock seam, the floor's thunk

**Plan metadata:** the summary/STATE/ROADMAP commit follows this file.

## Gates run, and their venues

| Gate | Venue | Result |
|---|---|---|
| `nix develop -c cargo test -p xtask` | this host (darwin-arm64) | **green** — 199 + 1 + 93 + 8 + 7 + 7 + 10 passed, `the_overlay_keeps_its_policy` among them |
| `nix develop -c cargo xtask check` | this host | **green** (only the pre-existing `ds` dead-code warning) |
| `nix develop -c cargo xtask std --arch aarch64 --program rhello` | this host | **green** — `target/std/aarch64/rhello.elf` |
| `nix develop -c cargo xtask std --arch aarch64 --program segtest` | this host | **green** — a raw program including `raw.rs` by path still builds (the floor's new code is `#[stable]`-free) |
| the 12 new pins, each run in the guest | aarch64 guest, hvf, 2 CPUs, ramfs on `/tmp` | **12/12 pass, twice** (once per task, once combined) |
| `nix run .#boot-r9-std-suite-a64` | aarch64 guest, hvf | **FAILED — pre-existing wedge**, see below |
| `nix run .#boot-r9-std-suite-x64` | CI or the owner's Linux host | **pending at landing: venue x86_64** |
| `nix run .#boot-r9-std-a64` (srvtest and the std stages) | aarch64 guest, hvf | **green** — `std-r9-a64: ALL STAGES PASS`, `srvtest: PASS 28 checks` (it mounts with `""` and `"srvtest"` through the byte `aname`), `factotumtest: PASS 12 checks` |

### The aarch64 suite gate is blocked by a pre-existing wedge

`nix run .#boot-r9-std-suite-a64` built the suite image and ran it; the suite
wedged in `fs::a_path_past_2048_characters_is_made_walked_and_opened`.
Instrumentation narrowed it: `fs::create_dir` through 175 nested directories,
`fs::write` and `fs::read` all return; the **`stat` of the deep path** (2,311
characters) blocks in the kernel with the ramfs server idle — the kernel's own
`wedgedbg: ~100s fully idle — dumping (pipe-RPC wedge shape)`.

The control run decides whose defect it is: with **Task 1's overlay reverted to
the phase base** (the two `sys/fs` files at `HEAD`), the image was rebuilt and
the same test hung at the same point. The wedge is therefore **not this plan's**
— it is a kernel/venue defect in a path longer than 2,048 characters, present
at the phase base. Recorded for the owner; no kernel edit was made (D-11).

Because the suite binary cannot get past that test (it runs before `os_r9` and
`process` alphabetically), the plan's twelve new pins were run **individually
and with `--nocapture`** in the same suite image through a probe driver: each
printed `test result: ok. 1 passed` and the driver read the prompt back. They
were run twice: once after each task's implementation, and once combined after
the last commit (12/12 both times). The suite's own budget and fatal-word rules
were not bypassed — the run was simply a selective one.

## Files Created/Modified

- `sys/src/libstd_r9/overlay/files/std/src/sys/fs/r9.rs` — `record()` decodes the whole record (name + uid/gid/muid, bounded); `FileAttr` keeps the owners, drops `Copy`; private accessors for the `MetadataExt` fields; `DirEntry::metadata` clones.
- `sys/src/libstd_r9/overlay/files/std/src/os/r9/fs.rs` — `Qid` and `MetadataExt` (dev, qid, mode, length, atime, mtime, type_, uid, gid, muid) for `crate::fs::Metadata`.
- `sys/src/libstd_r9/overlay/files/std/src/os/r9/mod.rs` — `pub mod note; pub mod process;`, `exit(&[u8])`, `mount(aname: impl AsRef<[u8]>)`, module docs.
- `sys/src/libstd_r9/overlay/files/std/src/os/r9/process.rs` *(new)* — `CommandExt::exec`.
- `sys/src/libstd_r9/overlay/files/std/src/os/r9/note.rs` *(new)* — `Action`, the `OnceLock` handler, `on_note`.
- `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/os.rs` — `exit_with_message`.
- `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/raw.rs` — `USER_NOTE`, `set_note_handler(thunk)`, `user_action`, `note_taken` answering the wake note first.
- `sys/src/libstd_r9/overlay/files/std/src/sys/process/r9.rs` — `Command::exec` (no sweep, no status pipe, no note-group change), `last_error_io`.
- `sys/src/libstd_r9/tests/stdsuite/os_r9.rs` — 7 new pins: the record fields, a ramfs file, a directory entry, a hand-built malformed record (and its 9P server), the note handler's Continue and Default, the wake note.
- `sys/src/libstd_r9/tests/stdsuite/process.rs` — 5 new pins: message exit, exec, failed exec, the kept descriptor, cwd.
- `.planning/phases/11-stage-p2-track-p-base-cli/11-01-RED.log` — each task's pins failing before its seam (compile-level for the absent APIs, as the stdsuite is built against the overlay).
- `.planning/phases/11-stage-p2-track-p-base-cli/11-01-DIFF.patch` — the overlay half, one diff.

## Decisions Made

- **FileAttr keeps the owners; option A.** `Copy` is dropped for `Clone`. B (re-stat per entry) contradicts the "no second stat" promise and costs a 9P round trip per entry; C (`DirEntryExt`) cannot serve `fs::metadata(path)` for `ls`'s non-directory arguments. Reversibility: costly — this becomes userland ABI.
- **The public `Action` lives in `os/r9/note.rs`; the floor stores a thunk.** The research sketched `Action` in the floor and a `transmute` straight to it. That cannot compile: `raw.rs` is included by path in raw programs, and a `#[stable]` item there is `E0734` outside std (measured with `segtest`). So the floor stores `fn(&[u8]) -> usize` (the `noted(2)` code, its own convention), `os/r9/note.rs` holds the stable enum and a thunk, and the handler is read from a `OnceLock` — one atomic load, no lock on the interrupted thread.
- **Install-once, not replace.** The research/plan said a second `on_note` replaces the first; a lock-free safe read cannot replace (`OnceLock`). The first handler installed stands; a later call is a no-op. Documented in the module; no tool installs twice. Deviates from the plan's letter, keeps T-11-01 (no lock, no allocation in the handler).
- **The malformed tail is pinned through a real 9P server.** The decoder is private to `sys/fs/r9.rs` and no test crate can call it; a server over a pipe, `post_service`, `mount` and `Tstat` is the honest end-to-end pin and adds no dependency.
- **`exec`'s failure uses the kernel's errstr interned at the call**, not `io::Error::last_os_error()` as the plan sketched: on r9 the slot `last_os_error` reads is only refreshed by interning, so the sketch would have reported a stale message.

## Deviations from Plan

### Auto-fixed Issues

**1. [Rule 1 - Bug] `exec` would have returned a stale error**
- **Found during:** Task 2.
- **Issue:** `sys::pal::r9::errno()` returns the last *interned* slot; `Exec::exec` returns a bool and only sets `errstr`, so `io::Error::last_os_error()` after it reports the previous error.
- **Fix:** `last_error_io()` — `cvt(-1).unwrap_err()` — interns the kernel's message at the failure point, as every failed call does.
- **Files modified:** `sys/src/libstd_r9/overlay/files/std/src/sys/process/r9.rs`.
- **Committed in:** `2258189e`.

**2. [Rule 1 - Bug] The note seam's stability and the raw-program constraint**
- **Found during:** Task 3 (the first build: 11 `missing stability attribute` errors, then `E0734` in `segtest`).
- **Issue:** a `#[stable]` enum in `raw.rs` compiles in std and fails every raw program that includes the floor by path.
- **Fix:** the public enum moved to `os/r9/note.rs`; the floor stores a thunk of its own fixed type; the handler is read from an `OnceLock`.
- **Files modified:** `raw.rs`, `os/r9/note.rs`.
- **Verification:** `cargo xtask std --arch aarch64 --program segtest` green; the note pins pass in the guest.
- **Committed in:** `47f7d1eb`.

**3. [Rule 1 - Bug] Plan's venue facts corrected in the pins**
- **Found during:** the guest pin runs.
- **Issue:** (a) devroot's device is 0 (`port/src/dat.rs`: `DEV_ROOT = 0`) and Harvey's ramfs leaves `Dir.dev` unset, so "a nonzero dev" is not a fact to pin; (b) a failed exec on the root tree says `devroot: name not found`, not the 9P walk's `file does not exist`.
- **Fix:** the pins assert the device is answered and shared with the directory (and print the ramfs one), and assert the kernel's actual words; the intent — the field reaches userland from the record, and the failure is the kernel's reason — is kept.
- **Files modified:** `tests/stdsuite/os_r9.rs`, `tests/stdsuite/process.rs`.
- **Committed in:** `a40c0ec2`/`3f097c4d` and `d2a64490`/`2258189e`.

---

**Total deviations:** 3 auto-fixed (3 Rule 1) plus the two plan-letter departures recorded under Decisions (install-once; the enum's home).
**Impact on plan:** All fixes are correctness or the floor's compile contract; the public signatures the tool plans consume are unchanged.

**Requirement IDs not ticked.** The plan's frontmatter names CLI-01..CLI-06; `REQUIREMENTS.md`
keeps them **Pending** and this summary's `requirements-completed` is empty. Each requirement is a
tool running as a Rust binary (`rc`, `bind`, `mount`, `cat`, `echo`, `ls`), and this plan ships only
the seams those tools compile against — ticking them now would mark a tool done before it exists.
The mark belongs to the tool plans and 11-13's audit.

## Issues Encountered

- **The aarch64 suite gate wedges in a pre-existing test.** `fs::a_path_past_2048_characters_is_made_walked_and_opened`: the `stat` of a 2,311-character path blocks in the kernel with the ramfs server idle. The base overlay reproduces it (control run); it is not this plan's defect, and no kernel edit was made. The plan's twelve new pins were verified selectively in the guest instead (12/12, twice). The owner must fix the wedge (or the test's venue assumption) before the full suite gate can be green; 11-13 cannot read the suite green until then.
- **x86_64 suite leg.** `nix run .#boot-r9-std-suite-x64` is not this host's: recorded as `pending at landing: venue x86_64` per D-09.
- **srvtest (`nix run .#boot-r9-std-a64`) is green.** `std-r9-a64: ALL STAGES PASS`, `srvtest: PASS 28 checks` (it mounts with `""` and `"srvtest"` through the byte `aname`, and unmounts by name), `factotumtest: PASS 12 checks`.
- **`cargo test -p xtask` on a cold `target/`** rebuilds xtask and its doctests; it was run once green before the changes and twice after.

## User Setup Required

None — no external service configuration. The x86_64 suite leg needs the owner's Linux host or CI (`nix run .#boot-r9-std-suite-x64`).

## Next Phase Readiness

- The five seams are built, linted and pinned; the tool plans (11-02…11-11) can compile against them. `11-01-DIFF.patch` is the owner-visible overlay half.
- **Blocker for the phase's close:** the pre-existing deep-path stat wedge keeps the full aarch64 suite gate red; the x86_64 leg is pending at landing. Both are recorded here and must be resolved before 11-13's audit.

---
*Phase: 11-stage-p2-track-p-base-cli*
*Completed: 2026-12-12*

## Self-Check: PASSED

- `11-01-SUMMARY.md`, `11-01-DIFF.patch`, `11-01-RED.log` exist and are non-empty.
- Commits `a40c0ec2`, `3f097c4d`, `d2a64490`, `2258189e`, `9ef498fc`, `47f7d1eb` are ancestors of HEAD; the plan made 7 commits over `12bee7fd`.
- `11-01-DIFF.patch` names 10 files, all under `sys/src/libstd_r9/{overlay,tests}`; 0 kernel-side paths.
