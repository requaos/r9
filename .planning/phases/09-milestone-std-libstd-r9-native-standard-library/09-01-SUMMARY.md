---
phase: 09-milestone-std-libstd-r9-native-standard-library
plan: 01
subsystem: userland-std
tags: [std, overlay, build-std, a-out, elf2aout, manifest, gate, x86_64]

# Dependency graph
requires:
  - phase: 05
    provides: "a kernel that boots the Harvey chain image at -smp 2; the image engine and the gate apps"
provides:
  - "sys/src/libstd_r9/: the r9 std overlay (ten files, nine dispatch edits), the x86_64 target, the link layout, the example rhello"
  - "xtask/src/elf2aout.rs: ELF to the Plan 9 a.out the kernel loads (amd64 and arm64)"
  - "xtask/src/std_overlay.rs, xtask/src/std_build.rs, `cargo xtask std`: the overlay applied to a copy of the pinned sources and a program built with it"
  - "the image engine's new-member rule: a `rust` entry with no `replaces` is an std build's artifact at an unoccupied path, built by the assembler"
  - "the gate boot-r9-std-x64 and its CI job: a std program runs on r9 at -smp 2"
affects: [09-02 (the spawn leg's program), 09-07 to 09-12 (the backends, on this overlay), 09-14 (aarch64's target and stubs), 09-15]

# Actuals (chars/4 over the realized diff).
actuals:
  tokens: 24000
  tasks: 7
  commits: 1
  plan_head_before: c211131
  plan_head_after: (the commit this summary rides in)

tech-stack:
  added:
    - "dlmalloc 0.2.10, a dependency of std for r9 by the overlay (already in rust-src's lock)"
  patterns:
    - "A std backend as an overlay: files path-for-path over std's tree and exact-string dispatch edits, each anchor counted; a toolchain that moved fails by name"
    - "The overlay's unsafe policy carried by the files' attributes: the syscall floor offers safe typed calls; the rest forbids unsafe code"
    - "The assembler builds the r9-built members an image declares before the bake, so no gate script changes"

key-files:
  created:
    - sys/src/libstd_r9/README.md
    - sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/{mod,os,r9err,raw,rt}.rs
    - sys/src/libstd_r9/overlay/files/std/src/sys/{alloc/r9.rs,io/error/r9.rs,random/r9.rs,thread_local/key/r9.rs,stdio/r9.rs,args/r9.rs}
    - sys/src/libstd_r9/targets/x86_64-unknown-r9.json
    - sys/src/libstd_r9/ld/x86_64-r9-user.ld
    - sys/src/libstd_r9/examples/rhello/{Cargo.toml,Cargo.lock,src/main.rs}
    - xtask/src/elf2aout.rs
    - xtask/src/std_overlay.rs
    - xtask/src/std_build.rs
    - nix/gates/std-r9-x64.sh
    - gates/x86_64/std-r9.expect
  modified:
    - xtask/src/main.rs
    - xtask/src/lib.rs
    - xtask/src/image.rs
    - xtask/manifests/amd64/chain.toml
    - flake.nix
    - .github/workflows/gates.yml
    - README.md
    - HowItWorks.md
    - UNSAFE-AUDIT.md

key-decisions:
  - "The entry point lives in the overlay (pal/r9/rt.rs, module assembly in .text._start), so a program is `fn main` and links nothing but std; std::rt::lang_start is private, so _start calls the C main rustc generates"
  - "The overlay's unsafe lives in raw, rt and the allocator; the other six files forbid unsafe code — the error table and the key table behind std's own mutex. D-08's tls floor was not needed; the allocator's took its place, as globalalloc is a floor in port/"
  - "The assembler builds the program: `cargo xtask image` runs `cargo xtask std` for every new rust member, so every gate that assembles the chain image stages a fresh artifact"
  - "The overlay is applied to a copy whose source timestamps are preserved and an unchanged edit is not rewritten, so a second build skips std (4 s, byte-identical a.out)"
  - "The gate types no `=`: the kernel's console path mis-delivers it (below). The example takes a decimal exit code (rhello 7), not exit=N"
  - "After the prompt every gate stage waits 120 s, not 600: a lost line should fail in a minute, and say which leg"

patterns-established:
  - "A new r9-built image member: `[[file]] source = \"rust\" from = \"target/std/<arch>/<program>.aout\"`, no replaces; provenance requires it under target/std/ at a path no entry and no Harvey file occupies"
  - "The reference comparison reports r9-built members (`r9-built:` lines) and never differs over them"
  - "Gate drivers: expect's braced block starts at the brace (first pattern on the next line); the console's lines end CR CR LF; R9_STD_TYPE_MS paces typed characters"

requirements-completed: [STD-01 (x86_64; aarch64 with 09-14), STD-K05]

coverage:
  - id: T1
    kind: unit
    refs: "xtask/src/elf2aout.rs tests (amd64 and arm64 images, six refusals)"
  - id: T2
    kind: unit
    refs: "xtask/src/std_overlay.rs tests (anchors once; missing or twice named; the toolchain's own sources; copy follows symlinks)"
  - id: T3
    kind: unit
    refs: "xtask/src/image.rs tests (a new member's four cases; the comparison's r9-built report; std_programs)"
  - id: T4
    kind: build
    refs: "cargo xtask std --arch x86-64 --program rhello: std in 14 s cold, 4 s warm, the a.out byte-identical across builds"
  - id: T5
    kind: gate
    refs: "nix run .#boot-r9-std-x64: RED once, GREEN three times under KVM (44, 12, 9 s), twice under TCG (10, 10 s) and once under TCG on two cores (15 s), 15 stages each"
  - id: T6
    kind: host-suite
    refs: "cargo xtask check, both clippy legs, cargo xtask test: 150 lib tests, the bin suites, test-9p"

# Tasks

| # | Task | Status | Notes |
|---|---|---|---|
| 1 | The scratch into the tree | done | `sys/src/libstd_r9/`; the entry point moved into the overlay; `r9` joined `std/build.rs`'s stable list (a ninth edit) |
| 2 | `xtask/src/elf2aout.rs` | done | amd64 and arm64; every refusal named; unit tests |
| 3 | `xtask/src/std_overlay.rs` | done | the nine edits, each anchor counted; the drift guard against the devshell's own sources; timestamps preserved |
| 4 | `xtask/src/std_build.rs`, `cargo xtask std` | done | arm64 refused by name until plan 14 |
| 5 | The manifest and the image engine | done | `chain.toml` gains `/amd64/bin/rhello`; a new member's provenance; the assembler builds it; the comparison reports it |
| 6 | The gate | done | app, driver, flake, CI job; RED then GREEN |
| 7 | Records | done | UNSAFE-AUDIT's userland delta, HowItWorks, README, the roadmap, STATE.md, the research |

# Verification

- **RED** (`09-01-RED-task6.log`, kept): with the overlay's `Stdout::write` made to
  discard, the program ran — its stderr line and its clean exit are in the
  capture — but no stdout line came; the gate stopped at
  `TIMEOUT at stage: rhello-banner` and said `std FAILED`.
- **GREEN** on the restored overlay (`target/ap-debug/p9-01-gates.txt`):
  KVM 44 s, 12 s, 9 s; TCG 10 s, 10 s; TCG pinned to two efficiency cores
  15 s — 15 stages each, `ALL STAGES PASS`.
- **Host**: `cargo xtask check` clean; both clippy legs clean with their
  usual counts (xtask's lib 11 warnings, one fewer than before);
  `cargo xtask test`: the lib 150 tests (16 more than before), the bins and
  `test-9p` as before.

# Deviations

- The plan said the RED would be "the image refuses by name": the
  assembler builds the program, so an absent artifact is never refused.
  The RED is a std that cannot print — the regression the gate exists for.
- D-08 named `tls` a floor module. The key table needed no unsafe code
  (behind `std`'s mutex); the allocator did. Recorded in `UNSAFE-AUDIT.md`.
- The example's exit-code argument is a decimal (`rhello 7`), not
  `exit=N`: see the first finding below.

# Findings for the phase

1. **The kernel's console path mis-delivers `=`** (deterministic, in one
   write and character by character; `09-RESEARCH.md` §1).  The gate keeps
   `=` out of what it types.  A kernel defect for the phase to place.
   **Corrected 2026-12-01: not a kernel defect, and the console delivers
   every character intact.**  In Plan 9's rc `=` ends a word and an
   assignment may only lead a command, so an unquoted `ab=cd` after
   `echo` is a syntax error of the shell's own — `rc: #d/0: token '=b':
   syntax error`, the token text being the lexer's buffer with `=` written
   over the last word's first character.  Proven in the guest without the
   console in the loop: `rc -c 'echo ab=cd'`, the string arriving by
   argv, fails the same way, and `echo 'ab=cd'` prints; and on the host
   `9 rc -Y -c 'echo ab=cd'` (Plan 9's syntax) answers the same error
   while plan9port's default syntax prints `ab=cd`.  Quote it, or join
   with carets.  The gate's header and the example's comment say so.
2. **A program's read of the console returns 0 bytes at once.**  For
   plan 09-11 to establish; recorded in the research.
   **Fixed 2026-12-01.**  Not the console's either: the overlay gave the
   standard input a buffer of no bytes (`STDIN_BUF_SIZE: usize = 0`), and
   a `BufReader` with no buffer reads into an empty slice, so every
   `BufRead` method — `read_line`, `lines`, `read_until`, `fill_buf` —
   saw end of file at once; a plain `Read::read`, which bypasses an empty
   buffer, was the only path that reached the kernel (the trace of the
   syscalls showed `pread(0, 0x1, 0)`).  The overlay takes upstream's
   8 KiB; `rhello` gains `read` and `readline` modes and the std gate a
   `stdin` leg of six stages (forty-six in all), RED on the old constant
   (`09-01-CONSOLE-RED.log`: `readline: 0 bytes: []` before the line was
   consumed), then GREEN twice under KVM and once under TCG.  One
   observation left as it is: a zero-length read of the console waits for
   a line, then returns 0 and leaves the line queued.
3. **A pre-existing flake in the xtask suite**: 1 in 480 runs of the lib
   test binary on four cores,
   `image::tests::a_second_bake_overwrites_the_creds_with_new_values`
   fails `spawn …/fake-authdomain-gen …: Text file busy`.  Not this plan's
   code; not fixed.
